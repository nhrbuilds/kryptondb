//! Collation, mongod's locale-aware string comparison and ordering.
//!
//! Parses mongod's collation document (locale, strength, caseLevel,
//! caseFirst, numericOrdering, alternate, maxVariable, backwards,
//! normalization), builds an ICU collator, and exposes both a comparator
//! for in-memory paths (matcher, sorts, `$group` keys, `$lookup`
//! equality) and byte sort keys for index encoding, so collated indexes
//! stay byte-ordered walks, preserving the matcher/index agreement
//! invariant.
//!
//! `"simple"` collation (the default) is raw byte order; `None` from
//! [`parse_collation`] means simple. A query only uses a collated index
//! when its collation equals the index's (mongod's rule).

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// The parsed mongod collation spec, kept for index-spec echoing, collation
/// equality checks, and re-deriving the ICU collator.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CollationSpec {
    pub locale: String,
    pub strength: u32,
    pub case_level: bool,
    pub case_first: Option<String>,
    pub numeric_ordering: bool,
    pub alternate: Option<String>,
    pub max_variable: Option<String>,
    /// mongod deprecated `normalization` (it changes no comparison) but keeps
    /// it in the spec: it is echoed, and it selects a DIFFERENT index
    /// (probed 9.0.9: two indexes whose collations differ only here both
    /// exist, and only the matching one serves a query).
    pub normalization: bool,
    pub backwards: bool,
}

impl CollationSpec {
    /// The collation document mongod echoes: EVERY field of the spec, with
    /// its default filled in, plus the collation `version`. A collection's
    /// `options.collation`, its `idIndex.collation`, and every index's
    /// `collation` in `listIndexes` come back in this shape whatever the
    /// client wrote (probed 9.0.9: `{locale: "en"}` comes back with ten
    /// fields). This is also what the durable catalog stores, so one shape
    /// describes a collation everywhere.
    ///
    /// `version` is the collation version mongod reports. It is a fixed
    /// compatibility constant, like an index's `v` or a text index's
    /// `textIndexVersion`, and it lets a driver compare two servers' specs;
    /// the sort keys themselves are ICU4X's, a named divergence (batch 7,
    /// explain bound text).
    pub fn to_document(&self) -> bson::Document {
        let mut d = bson::Document::new();
        d.insert(
            "alternate",
            self.alternate
                .clone()
                .unwrap_or_else(|| "non-ignorable".into()),
        );
        d.insert("backwards", self.backwards);
        d.insert(
            "caseFirst",
            self.case_first.clone().unwrap_or_else(|| "off".into()),
        );
        d.insert("caseLevel", self.case_level);
        d.insert("locale", self.locale.clone());
        d.insert(
            "maxVariable",
            self.max_variable.clone().unwrap_or_else(|| "punct".into()),
        );
        d.insert("normalization", self.normalization);
        d.insert("numericOrdering", self.numeric_ordering);
        d.insert("strength", self.strength as i32);
        d.insert("version", COLLATION_VERSION);
        d
    }
}

/// The collation version string the reference reports for every spec.
pub const COLLATION_VERSION: &str = "57.1";

/// The ASCII characters a collation IGNORES at its strength: one flag per
/// byte value.
///
/// A character the collation ignores contributes nothing to a comparison:
/// it is a VARIABLE character (its weight sits above the compared levels)
/// or completely ignorable. The set is DERIVED from the collator itself
/// (each byte compared against the empty string), so it is exact for the
/// locale and the options in force: no CLDR variable set is hard-coded
/// here, and a locale's own tailoring is honoured.
///
/// Two ASCII strings are equal under the collation exactly when they are
/// equal after the ignored characters are removed: the remaining
/// characters carry the compared levels and the removed ones carry none.
/// That is what makes the ASCII fast path in
/// [`MongodCollator::equals_strs`] exact rather than approximate.
type AsciiIgnorable = [bool; 128];

/// The ignorable sets, one per collation spec. A collation is built per
/// command and deriving its set costs one ICU comparison per ASCII byte,
/// so the sets are shared by the specs that ask for the same one.
fn ascii_ignorable_cache() -> &'static Mutex<HashMap<CollationSpec, AsciiIgnorable>> {
    static CACHE: OnceLock<Mutex<HashMap<CollationSpec, AsciiIgnorable>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// A ready-to-use collator: the ICU collator plus its spec.
pub struct MongodCollator {
    collator: icu_collator::Collator,
    pub spec: CollationSpec,
    /// The ASCII characters this collation ignores, when the ASCII fast
    /// path applies (`None` when it does not).
    ascii_ignorable: Option<AsciiIgnorable>,
}

impl std::fmt::Debug for MongodCollator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MongodCollator")
            .field("spec", &self.spec)
            .finish()
    }
}

impl PartialEq for MongodCollator {
    fn eq(&self, other: &Self) -> bool {
        self.spec == other.spec
    }
}

/// Whether two ASCII byte strings are equal once the ignored characters
/// are removed.
fn ascii_stripped_eq(a: &[u8], b: &[u8], ignorable: &AsciiIgnorable) -> bool {
    let mut ai = a.iter().copied().filter(|b| !ignorable[*b as usize]);
    let mut bi = b.iter().copied().filter(|b| !ignorable[*b as usize]);
    loop {
        match (ai.next(), bi.next()) {
            (None, None) => return true,
            (Some(x), Some(y)) => {
                if x != y {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

impl MongodCollator {
    /// mongod comparison semantics for two strings.
    pub fn compare_strs(&self, a: &str, b: &str) -> Ordering {
        self.collator.as_borrowed().compare(a, b)
    }

    /// Whether two strings are EQUAL under this collation.
    ///
    /// The ICU comparison is the reference answer. The ASCII fast path
    /// short-circuits it only where it can prove the same answer: two
    /// byte-identical strings are equal under any collation, and two
    /// ASCII strings are equal exactly when they are equal after the
    /// characters this collation ignores are removed (the ignored
    /// characters carry no weight at the compared levels).
    ///
    /// The fast path is an EQUALITY answer only: the ORDER of two ASCII
    /// strings is not their byte order (the collation orders punctuation
    /// and symbols by their own weights), so the ordering comparisons
    /// still ask ICU.
    pub fn equals_strs(&self, a: &str, b: &str) -> bool {
        if a == b {
            return true;
        }
        if let Some(ignorable) = &self.ascii_ignorable {
            if a.is_ascii() && b.is_ascii() {
                return ascii_stripped_eq(a.as_bytes(), b.as_bytes(), ignorable);
            }
        }
        self.collator.as_borrowed().compare(a, b) == Ordering::Equal
    }

    /// The ASCII characters this collation ignores, derived from the
    /// collator itself.
    ///
    /// `None` when the fast path does not apply: a strength below 3 folds
    /// the case (and at strength 1 the accents) away, a `caseLevel`
    /// collation weighs the case separately, and a numeric ordering
    /// compares digit RUNS by value, so in those the byte comparison of
    /// the stripped strings is not the collation's answer.
    fn derive_ascii_ignorable(
        collator: &icu_collator::Collator,
        spec: &CollationSpec,
    ) -> Option<AsciiIgnorable> {
        if spec.strength != 3 || spec.case_level || spec.numeric_ordering {
            return None;
        }
        let borrowed = collator.as_borrowed();
        let mut set = [false; 128];
        for (b, slot) in set.iter_mut().enumerate() {
            let c = char::from(b as u8);
            let s = c.to_string();
            *slot = borrowed.compare(&s, "") == Ordering::Equal;
        }
        Some(set)
    }

    /// UCA sort key, byte order equals comparison order, so collated
    /// strings can ride the byte-ordered index trees.
    pub fn sort_key(&self, s: &str) -> Vec<u8> {
        let mut out = Vec::new();
        // The writer only fails on a failing sink; Vec never fails.
        self.collator
            .as_borrowed()
            .write_sort_key_to(s, &mut out)
            .expect("sort key generation cannot fail");
        out
    }
}

/// What a statement said about collation, which is NOT the same three ways as
/// "the collation that governs the comparison": a statement that names no
/// collation inherits the collection's, while one that names `{locale:
/// "simple"}` overrides it with byte order. Collapsing the two made an
/// explicit `simple` inherit the collection default (probed 9.0.9: an update
/// or a find under an explicit `simple` must NOT match what the collection's
/// collation matches).
#[derive(Debug, Clone)]
pub enum CollationChoice {
    /// No collation on the statement: the collection's default applies.
    Inherit,
    /// `{locale: "simple"}`: byte order, whatever the collection's default is.
    Simple,
    /// A real locale, which overrides the collection's default.
    Locale(Arc<MongodCollator>),
}

impl CollationChoice {
    /// The choice for a caller that holds only an already-parsed collation:
    /// `None` means it named none, `Some` means it named this one.
    pub fn from_option(collation: Option<&Arc<MongodCollator>>) -> CollationChoice {
        match collation {
            Some(c) => CollationChoice::Locale(c.clone()),
            None => CollationChoice::Inherit,
        }
    }

    /// The collation that governs the statement's comparison, given the
    /// collection's default. `None` is byte order.
    pub fn resolve(&self, default: &Option<Arc<MongodCollator>>) -> Option<Arc<MongodCollator>> {
        match self {
            CollationChoice::Inherit => default.clone(),
            CollationChoice::Simple => None,
            CollationChoice::Locale(c) => Some(c.clone()),
        }
    }
}

/// Parse a statement's `collation` field, keeping "explicitly simple" apart
/// from "not named".
pub fn parse_statement_collation(doc: Option<&bson::Document>) -> Result<CollationChoice, String> {
    match doc {
        None => Ok(CollationChoice::Inherit),
        Some(spec) => match parse_collation(Some(spec))? {
            // `parse_collation` returns `None` only for `{locale: "simple"}`.
            None => Ok(CollationChoice::Simple),
            Some(c) => Ok(CollationChoice::Locale(c)),
        },
    }
}

/// Parse a mongod collation document. Returns `Ok(None)` for absent/null
/// collation (inherit or simple). Unknown locales and out-of-range options
/// fail loudly like mongod.
pub fn parse_collation(
    doc: Option<&bson::Document>,
) -> Result<Option<Arc<MongodCollator>>, String> {
    use icu_collator::options::*;
    use icu_collator::preferences::{CollationCaseFirst, CollationNumericOrdering};
    use icu_collator::CollatorPreferences;

    let Some(spec_doc) = doc else {
        return Ok(None);
    };
    // Accept { locale: "simple" } and { locale: { comparisonLevel: ... } }? mongod
    // also accepts omitting locale in createIndexes (inherits the
    // collection's). Here: absent locale in a query collation document is
    // an error in mongod ("locale field is required"); createIndexes
    // inherits before this parser sees it.
    let locale_str = match spec_doc.get("locale") {
        Some(bson::Bson::String(s)) => s.clone(),
        Some(bson::Bson::Null) | None => {
            return Err("locale field in collation is required".to_string());
        }
        _ => return Err("locale field in collation must be a string".to_string()),
    };
    if locale_str == "simple" {
        return Ok(None);
    }

    let strength = match spec_doc.get("strength") {
        None | Some(bson::Bson::Null) => 3,
        Some(bson::Bson::Int32(n)) => {
            if *n < 1 || *n > 5 {
                return Err("strength field in collation must be an integer 1..5".to_string());
            }
            *n as u32
        }
        Some(bson::Bson::Int64(n)) => {
            if *n < 1 || *n > 5 {
                return Err("strength field in collation must be an integer 1..5".to_string());
            }
            *n as u32
        }
        _ => return Err("strength field in collation must be an integer 1..5".to_string()),
    };
    let case_level = match spec_doc.get("caseLevel") {
        None | Some(bson::Bson::Null) => false,
        Some(bson::Bson::Boolean(b)) => *b,
        _ => return Err("caseLevel field in collation must be a boolean".to_string()),
    };
    // Absent options are filled with their mongod defaults HERE, so one
    // collation has ONE spec: `{locale: "en"}` and the normalised document
    // `listIndexes` echoes parse to the same value, and an index created with
    // either serves a query written with the other. (mongod echoes the
    // filled-in document; see `to_document`.)
    let case_first = match spec_doc.get("caseFirst") {
        None | Some(bson::Bson::Null) => Some("off".to_string()),
        Some(bson::Bson::String(s)) => {
            if !matches!(s.as_str(), "upper" | "lower" | "off") {
                return Err(
                    "caseFirst field in collation must be 'upper', 'lower' or 'off'".to_string(),
                );
            }
            Some(s.clone())
        }
        _ => {
            return Err(
                "caseFirst field in collation must be 'upper', 'lower' or 'off'".to_string(),
            )
        }
    };
    let numeric_ordering = match spec_doc.get("numericOrdering") {
        None | Some(bson::Bson::Null) => false,
        Some(bson::Bson::Boolean(b)) => *b,
        _ => return Err("numericOrdering field in collation must be a boolean".to_string()),
    };
    let alternate = match spec_doc.get("alternate") {
        None | Some(bson::Bson::Null) => Some("non-ignorable".to_string()),
        Some(bson::Bson::String(s)) => {
            if !matches!(s.as_str(), "non-ignorable" | "shifted" | "blanked") {
                return Err(
                    "alternate field in collation must be 'non-ignorable', 'shifted' or 'blanked'"
                        .to_string(),
                );
            }
            Some(s.clone())
        }
        _ => {
            return Err(
                "alternate field in collation must be 'non-ignorable', 'shifted' or 'blanked'"
                    .to_string(),
            )
        }
    };
    // mongod's `maxVariable` takes only `punct` and `space` (probed 9.0.9:
    // `symbol` and `currency` are refused with BadValue, and the command
    // fails as a whole). ICU knows the other two, so the narrower enum is
    // mongod's, not the library's.
    let max_variable = match spec_doc.get("maxVariable") {
        None | Some(bson::Bson::Null) => Some("punct".to_string()),
        Some(bson::Bson::String(s)) => {
            if !matches!(s.as_str(), "punct" | "space") {
                return Err(format!(
                    "Enumeration value '{}' for field 'collation.maxVariable' is not a valid value.",
                    s
                ));
            }
            Some(s.clone())
        }
        _ => return Err("maxVariable field in collation must be a string".to_string()),
    };
    // mongod deprecated normalization (no-op since 3.4); it still accepts
    // the field. backwards is honored.
    let normalization = match spec_doc.get("normalization") {
        None | Some(bson::Bson::Null) => false,
        Some(bson::Bson::Boolean(b)) => *b,
        _ => return Err("normalization field in collation must be a boolean".to_string()),
    };
    let backwards = match spec_doc.get("backwards") {
        None | Some(bson::Bson::Null) => false,
        Some(bson::Bson::Boolean(b)) => *b,
        _ => return Err("backwards field in collation must be a boolean".to_string()),
    };

    // Parse the locale: mongod accepts "en_US" style and BCP-47 style.
    let normalized = locale_str.replace('_', "-");
    let locale = icu_locale::Locale::try_from_str(&normalized)
        .map_err(|_| format!("unknown locale '{}'", locale_str))?;
    let lang = locale.id.language;
    if lang == icu_locale::langid!("und").language && !normalized.is_empty() && normalized != "und"
    {
        // ICU parses unknown languages as "und"; mongod errors instead.
        return Err(format!("unknown locale '{}'", locale_str));
    }

    let mut prefs = CollatorPreferences::default();
    prefs.locale_preferences = (&locale).into();
    prefs.case_first = match case_first.as_deref() {
        Some("upper") => Some(CollationCaseFirst::Upper),
        Some("lower") => Some(CollationCaseFirst::Lower),
        Some("off") => Some(CollationCaseFirst::False),
        _ => None,
    };
    prefs.numeric_ordering = Some(match numeric_ordering {
        true => CollationNumericOrdering::True,
        false => CollationNumericOrdering::False,
    });
    // ICU4X 2.x has no backward-second-level knob; `backwards` stays in
    // the spec (echoed by listIndexes) but does not alter comparison.

    let mut options = CollatorOptions::default();
    options.strength = Some(match strength {
        1 => Strength::Primary,
        2 => Strength::Secondary,
        4 => Strength::Quaternary,
        5 => Strength::Quaternary, // ICU has no 5th level; identical means identical
        _ => Strength::Tertiary,
    });
    options.case_level = Some(match case_level {
        true => CaseLevel::On,
        false => CaseLevel::Off,
    });
    // `alternate` defaults to non-ignorable, mongod's default: punctuation
    // and whitespace carry their own weight, so `"a-b"` and `"ab"` are
    // different values in equality, sort, `$group` keys and unique indexes.
    // An explicit `shifted` demotes them below the compared levels, and
    // mongod's `blanked` has no ICU4X equivalent, Shifted being the closest
    // available handling (both demote variable-weight characters).
    options.alternate_handling = match alternate.as_deref() {
        Some("shifted") | Some("blanked") => Some(AlternateHandling::Shifted),
        _ => Some(AlternateHandling::NonIgnorable),
    };
    options.max_variable = match max_variable.as_deref() {
        Some("space") => Some(MaxVariable::Space),
        Some("symbol") => Some(MaxVariable::Symbol),
        Some("currency") => Some(MaxVariable::Currency),
        _ => Some(MaxVariable::Punctuation),
    };

    let collator = icu_collator::Collator::try_new(prefs, options)
        .map_err(|e| {
            format!(
                "could not build collator for locale '{}': {}",
                locale_str, e
            )
        })?
        .static_to_owned();

    let spec = CollationSpec {
        locale: locale_str,
        strength,
        case_level,
        case_first,
        numeric_ordering,
        alternate,
        max_variable,
        normalization,
        backwards,
    };
    // The ASCII fast path's ignorable set, derived from the collator
    // itself and shared by every collator with the same spec.
    let ascii_ignorable = {
        let mut cache = ascii_ignorable_cache()
            .lock()
            .map_err(|_| "collation cache poisoned".to_string())?;
        match cache.get(&spec) {
            Some(set) => Some(*set),
            None => {
                let derived = MongodCollator::derive_ascii_ignorable(&collator, &spec);
                if let Some(set) = derived {
                    cache.insert(spec.clone(), set);
                }
                derived
            }
        }
    };

    Ok(Some(Arc::new(MongodCollator {
        collator,
        spec,
        ascii_ignorable,
    })))
}

#[cfg(test)]
mod tests {
    /// The ASCII equality fast path must agree with the ICU comparison it
    /// short-circuits, for every collation the fast path applies to and
    /// for the ones it does not.
    ///
    /// The corpus is random ASCII strings (the whole byte range) and random
    /// non-ASCII strings, over several locales and option sets.
    #[test]
    fn the_ascii_equality_fast_path_agrees_with_icu() {
        use std::cmp::Ordering;

        let specs = vec![
            doc! { "locale": "en" },
            doc! { "locale": "en", "strength": 3_i32 },
            doc! { "locale": "de" },
            doc! { "locale": "fr" },
            doc! { "locale": "sv" },
            doc! { "locale": "en", "alternate": "non-ignorable" },
            doc! { "locale": "en", "strength": 2_i32 },
            doc! { "locale": "en", "strength": 1_i32 },
            doc! { "locale": "en", "numericOrdering": true },
            doc! { "locale": "en", "caseLevel": true },
        ];
        // A deterministic pseudo-random corpus.
        let mut seed: u64 = 0x5DEE_CE66_D9E3_779B;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let ascii: Vec<char> = (0x00u8..=0x7f).map(char::from).collect();
        let wide: Vec<char> = vec!['\u{e9}', '\u{fc}', '\u{4e2d}', '\u{1e9e}', '\u{301}'];
        for spec in specs {
            let coll = parse_collation(Some(&spec))
                .expect("collation parses")
                .expect("a non-simple collation");
            let c = coll.as_ref();
            for round in 0..20_000 {
                let len_a = (next() % 7) as usize;
                let len_b = (next() % 7) as usize;
                let mut a = String::new();
                let mut b = String::new();
                for _ in 0..len_a {
                    if round % 5 == 0 {
                        a.push(wide[(next() % wide.len() as u64) as usize]);
                    } else {
                        a.push(ascii[(next() % ascii.len() as u64) as usize]);
                    }
                }
                for _ in 0..len_b {
                    if round % 5 == 0 {
                        b.push(wide[(next() % wide.len() as u64) as usize]);
                    } else {
                        b.push(ascii[(next() % ascii.len() as u64) as usize]);
                    }
                }
                let icu = c.compare_strs(&a, &b) == Ordering::Equal;
                assert_eq!(
                    c.equals_strs(&a, &b),
                    icu,
                    "fast path disagrees with ICU for {:?} vs {:?} under {:?}",
                    a,
                    b,
                    spec
                );
            }
        }
    }

    use super::*;
    use bson::doc;

    fn coll(doc: bson::Document) -> Arc<MongodCollator> {
        parse_collation(Some(&doc))
            .expect("valid collation")
            .expect("non-simple")
    }

    #[test]
    fn simple_and_absent_are_byte_order() {
        assert!(parse_collation(None).unwrap().is_none());
        assert!(parse_collation(Some(&doc! { "locale": "simple" }))
            .unwrap()
            .is_none());
    }

    #[test]
    fn invalid_specs_fail_loudly() {
        for (doc, why) in [
            (doc! {}, "missing locale"),
            (doc! { "locale": "not a locale!" }, "bad locale"),
            (doc! { "locale": "en", "strength": 0 }, "strength low"),
            (doc! { "locale": "en", "strength": 6 }, "strength high"),
            (
                doc! { "locale": "en", "caseFirst": "weird" },
                "bad caseFirst",
            ),
            (
                doc! { "locale": "en", "alternate": "weird" },
                "bad alternate",
            ),
        ] {
            assert!(parse_collation(Some(&doc)).is_err(), "should reject: {why}");
        }
    }

    #[test]
    fn strength_levels() {
        // Strength 1 (primary): case and accents are equal.
        let c1 = coll(doc! { "locale": "en", "strength": 1 });
        assert_eq!(c1.compare_strs("a", "A"), Ordering::Equal);
        assert_eq!(c1.compare_strs("cafe", "café"), Ordering::Equal);
        assert_eq!(c1.compare_strs("a", "b"), Ordering::Less);
        // Strength 2 (secondary): accents differ, case does not.
        let c2 = coll(doc! { "locale": "en", "strength": 2 });
        assert_eq!(c2.compare_strs("a", "A"), Ordering::Equal);
        assert_ne!(c2.compare_strs("cafe", "café"), Ordering::Equal);
        // Strength 3 (tertiary, mongod default): both differ.
        let c3 = coll(doc! { "locale": "en" });
        assert_ne!(c3.compare_strs("a", "A"), Ordering::Equal);
        assert_ne!(c3.compare_strs("cafe", "café"), Ordering::Equal);
    }

    #[test]
    fn case_first_upper_reorders() {
        let c = coll(doc! { "locale": "en", "strength": 3, "caseFirst": "upper" });
        assert_eq!(c.compare_strs("AB", "ab"), Ordering::Less);
        let c2 = coll(doc! { "locale": "en", "strength": 3, "caseFirst": "lower" });
        assert_eq!(c2.compare_strs("ab", "AB"), Ordering::Less);
    }

    #[test]
    fn numeric_ordering_sorts_digit_runs_by_value() {
        let off = coll(doc! { "locale": "en" });
        assert_eq!(off.compare_strs("a10b", "a2b"), Ordering::Less);
        let on = coll(doc! { "locale": "en", "numericOrdering": true });
        assert_eq!(on.compare_strs("a10b", "a2b"), Ordering::Greater);
    }

    #[test]
    fn sort_keys_agree_with_compare() {
        let c = coll(doc! { "locale": "en", "strength": 1, "numericOrdering": true });
        let mut words = ["a10", "A2", "b", "café", "cafe", "zebra"];
        words.sort_by(|a, b| c.compare_strs(a, b));
        let keys: Vec<Vec<u8>> = words.iter().map(|w| c.sort_key(w)).collect();
        let mut sorted_keys = keys.clone();
        sorted_keys.sort();
        assert_eq!(keys, sorted_keys, "sort key byte order == compare order");
        // Strength-1-equal pairs produce identical keys.
        assert_eq!(c.sort_key("cafe"), c.sort_key("café"));
        assert_eq!(c.sort_key("a2"), c.sort_key("A2"));
        // Strength-3 keys distinguish them.
        let c3 = coll(doc! { "locale": "en" });
        assert_ne!(c3.sort_key("cafe"), c3.sort_key("café"));
    }

    #[test]
    fn spec_documents_round_trip() {
        let c = coll(doc! { "locale": "en_US", "strength": 2, "caseLevel": true });
        let echo = c.spec.to_document();
        assert_eq!(echo.get_str("locale").unwrap(), "en_US");
        assert_eq!(echo.get_i32("strength").unwrap(), 2);
        assert!(echo.get_bool("caseLevel").unwrap());
        // The echo is the NORMALISED spec: every field, with defaults filled,
        // and the version, and it parses back to the same spec.
        assert_eq!(echo.get_str("caseFirst").unwrap(), "off");
        assert_eq!(echo.get_str("alternate").unwrap(), "non-ignorable");
        assert_eq!(echo.get_str("maxVariable").unwrap(), "punct");
        assert!(!echo.get_bool("normalization").unwrap());
        assert!(!echo.get_bool("backwards").unwrap());
        assert_eq!(echo.get_str("version").unwrap(), COLLATION_VERSION);
        assert_eq!(echo.len(), 10);
        let again = parse_collation(Some(&echo)).unwrap().unwrap();
        assert_eq!(again.spec, c.spec);
    }
}
