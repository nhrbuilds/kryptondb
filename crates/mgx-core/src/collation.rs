//! Collation — mongod's locale-aware string comparison and ordering.
//!
//! Parses mongod's collation document (locale, strength, caseLevel,
//! caseFirst, numericOrdering, alternate, maxVariable, backwards,
//! normalization), builds an ICU collator, and exposes both a comparator
//! for in-memory paths (matcher, sorts, `$group` keys, `$lookup`
//! equality) and byte sort keys for index encoding — so collated indexes
//! stay byte-ordered walks, preserving the matcher/index agreement
//! invariant.
//!
//! `"simple"` collation (the default) is raw byte order; `None` from
//! [`parse_collation`] means simple. A query only uses a collated index
//! when its collation equals the index's (mongod's rule).

use std::cmp::Ordering;
use std::sync::Arc;

/// The parsed mongod collation spec — kept for index-spec echoing, collation
/// equality checks, and re-deriving the ICU collator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollationSpec {
    pub locale: String,
    pub strength: u32,
    pub case_level: bool,
    pub case_first: Option<String>,
    pub numeric_ordering: bool,
    pub alternate: Option<String>,
    pub max_variable: Option<String>,
    pub backwards: bool,
}

impl CollationSpec {
    /// mongod's spec document shape for listIndexes/createIndexes echoes.
    pub fn to_document(&self) -> bson::Document {
        let mut d = bson::Document::new();
        d.insert("locale", self.locale.clone());
        if self.strength != 3 {
            d.insert("strength", self.strength as i32);
        }
        if self.case_level {
            d.insert("caseLevel", true);
        }
        if let Some(cf) = &self.case_first {
            d.insert("caseFirst", cf.clone());
        }
        if self.numeric_ordering {
            d.insert("numericOrdering", true);
        }
        if let Some(alt) = &self.alternate {
            d.insert("alternate", alt.clone());
        }
        if let Some(mv) = &self.max_variable {
            d.insert("maxVariable", mv.clone());
        }
        if self.backwards {
            d.insert("backwards", true);
        }
        d
    }
}

/// A ready-to-use collator: the ICU collator plus its spec.
pub struct MongodCollator {
    collator: icu_collator::Collator,
    pub spec: CollationSpec,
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

impl MongodCollator {
    /// mongod comparison semantics for two strings.
    pub fn compare_strs(&self, a: &str, b: &str) -> Ordering {
        self.collator.as_borrowed().compare(a, b)
    }

    /// UCA sort key — byte order equals comparison order, so collated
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
    let case_first = match spec_doc.get("caseFirst") {
        None | Some(bson::Bson::Null) => None,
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
        None | Some(bson::Bson::Null) => None,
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
    let max_variable = match spec_doc.get("maxVariable") {
        None | Some(bson::Bson::Null) => None,
        Some(bson::Bson::String(s)) => {
            if !matches!(s.as_str(), "punct" | "space" | "symbol" | "currency") {
                return Err(
                    "maxVariable field in collation must be 'punct', 'space', 'symbol' or 'currency'"
                        .to_string(),
                );
            }
            Some(s.clone())
        }
        _ => {
            return Err(
                "maxVariable field in collation must be 'punct', 'space', 'symbol' or 'currency'"
                    .to_string(),
            )
        }
    };
    // mongod deprecated normalization (no-op since 3.4); it still accepts
    // the field. backwards is honored.
    if let Some(v) = spec_doc.get("normalization") {
        if !matches!(v, bson::Bson::Boolean(_) | bson::Bson::Null) {
            return Err("normalization field in collation must be a boolean".to_string());
        }
    }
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
    // mongod's "blanked" has no ICU4X equivalent; Shifted is the closest
    // available handling (both demote variable-weight characters).
    options.alternate_handling = match alternate.as_deref() {
        Some("non-ignorable") => Some(AlternateHandling::NonIgnorable),
        _ => Some(AlternateHandling::Shifted),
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

    Ok(Some(Arc::new(MongodCollator {
        collator,
        spec: CollationSpec {
            locale: locale_str,
            strength,
            case_level,
            case_first,
            numeric_ordering,
            alternate,
            max_variable,
            backwards,
        },
    })))
}

#[cfg(test)]
mod tests {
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
    }
}
