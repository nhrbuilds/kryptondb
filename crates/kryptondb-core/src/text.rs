//! Full-text search: the tokenizer, the term pipeline, the document scorer
//! and the query matcher of a text index (index version 3, the layout every
//! current server version writes).
//!
//! # Where the rules come from
//!
//! Every answer this module produces was measured on a running server and is
//! pinned by the tests in `crates/kryptondb-server/tests/text_search.rs` and
//! `crates/kryptondb-server/tests/text_weights.rs`, by
//! `scripts/perf-campaign/corpus_text.py`, and by the black-box probes in
//! `scripts/probes/text/`. The probes ask a server questions and record
//! its answers; this module was written from those answers and from the
//! tests.
//!
//! # The term pipeline
//!
//! One string travels through four stages, in this order, and every stage is
//! switchable by the index options:
//!
//! 1. **Split** on the delimiter set (see [`is_delimiter`]).
//! 2. **Lower-case** — with the dotted-I rule when the language is Turkish.
//! 3. **Drop** the language's stop words.
//! 4. **Stem** with the language's Snowball stemmer (`none` has none), then
//!    **fold** the diacritics away unless the index keeps them.
//!
//! A case-sensitive index keeps the original case through stage 2; a
//! diacritic-sensitive one keeps the marks through stage 4. The stop words
//! are always matched against the lower-case token, before stemming and
//! before folding (probed: a capitalised stop word is still dropped).
//!
//! A `$search` string is split into words, `"`-quoted phrases and `-`
//! negations first (see [`scan_search`]); each word then goes through the
//! same pipeline, and so do the words inside a phrase.
//!
//! # The score
//!
//! A document's score for a term is built from the indexed field values, one
//! value at a time. For a value with `numTokens` terms, of which one term
//! occurs `count` times:
//!
//! ```text
//! freq  = 1 + 1/2 + 1/4 + ... + 1/2^(count-1)
//! coeff = 0.5 * count / numTokens + 0.5
//! boost = 1.1 when the raw value is the term (ASCII case folded), else 1.0
//! score = ((weight * freq) * coeff) * boost
//! ```
//!
//! The shape of each line is a measurement, not a choice:
//!
//! * `numTokens` counts the terms *after* stop-word removal, so
//!   "the quick brown fox jumps over the lazy dog" has six and the term
//!   "fox" scores `0.5833333333333334` over it.
//! * `freq` grows by halving steps: `1.5` for two occurrences, `1.75` for
//!   three.
//! * `coeff` is the term's share of the value: `0.75` for one of two terms,
//!   `0.6` for one of five.
//! * `boost` belongs to the whole value, so "alpha" scores `1.1` and
//!   "alpha " (one trailing space) scores `1.0`.
//! * The boost comparison folds ASCII case only: "Alpha" is boosted against
//!   the term "alpha", "Øre" is not boosted against "øre".
//!
//! `scripts/perf-campaign/probe_text_order.py`-style enumeration over 108
//! combinations of weight, occurrence count and token count leaves only
//! groupings that agree bit for bit; the parenthesisation above is one of
//! them, and `probe_text_rust_diff.py` compares the crate against a live
//! server on 133 values.
//!
//! A document's score is the sum, over the query's positive terms sorted by
//! code point, of that term's contribution; the sort is visible in the last
//! bit. There is no collection-wide statistic in it — a term's contribution
//! depends on its own document only (probed with extra documents in the
//! collection and with a term repeated in the query).
//!
//! **The score map is always the insensitive one.** A case- or
//! diacritic-sensitive *query* changes which documents match, never how they
//! score: with "Quick quick" indexed, a `$caseSensitive` search for "Quick"
//! scores `1.5`, the count of the folded term (probed). [`score`] therefore
//! looks the query's folded terms up in a map built with folding on.
//!
//! # Phrases
//!
//! A phrase matches a field value when the phrase's text occurs in the value
//! **starting at one of the value's token starts**, and the value token that
//! starts it **stems to the same place as the phrase's first token**. Both
//! halves are needed:
//!
//! * "jump" matches "jumping" — same stem — but not "jumpx" and not "jum";
//! * "ump" does not match "jumping", because the match does not start at a
//!   token start;
//! * "quick brown" does not match "quick, brown." — the phrase is compared
//!   as text, and the value does not contain that text;
//! * "quick-brown" does match "quick-brown", which is why the phrase keeps
//!   its own text rather than a space-joined copy of its tokens.
//!
//! The comparison folds case and diacritics the way the query's options say.
//! A phrase made of stop words only never matches.
//!
//! # Two limits that are recorded here rather than hidden
//!
//! * The words of a weighted field that the index key does not name are not
//!   read. A server with the key `{t: "text"}` and the weights `{u: 5}`
//!   indexes and scores `u` — its document `{t: "beta", u: "alpha"}` matches
//!   the search "alpha" and scores `5.5` — while this module scores the key's
//!   fields only.
//! * A `$text` expression is checked for shape and for placement by
//!   [`read_clause`] and [`check_query_shape`], which cover the refusals the
//!   reference server answers; anything outside them is not modelled.

use std::collections::HashMap;

use bson::{Bson, Document};
use rust_stemmers::{Algorithm, Stemmer};

/// The weight a field carries when the index names none.
pub const DEFAULT_WEIGHT: i32 = 1;

/// The multiplier a field value earns when the value *is* the term.
const WHOLE_VALUE_BOOST: f64 = 1.1;

/// The description of a text index.
#[derive(Clone, Debug, PartialEq)]
pub struct TextIndexSpec {
    /// The indexed fields, in declaration order.
    pub fields: Vec<String>,
    /// The weight of each field the index gives one to.
    ///
    /// A server stores weights as int32: a client's number is converted once,
    /// when the index is created, by [`weight_to_int32`]. The values here are
    /// the converted ones.
    pub weights: Vec<(String, i32)>,
    /// The language of a document that overrides nothing.
    pub default_language: String,
    /// The field a document may name its own language in.
    pub language_override: Option<String>,
}

impl TextIndexSpec {
    /// The weight of `field`, defaulting to [`DEFAULT_WEIGHT`].
    pub fn weight_for(&self, field: &str) -> f64 {
        let named = self
            .weights
            .iter()
            .find_map(|(name, weight)| (name == field).then_some(*weight));
        f64::from(named.unwrap_or(DEFAULT_WEIGHT))
    }
}

/// The int32 an index weight becomes.
///
/// Probed shape, one rule per incoming numeric type:
///
/// * an int32 is itself;
/// * an int64 is clipped to the int32 interval (`2147483648` → `2147483647`,
///   `-2147483649` → `-2147483648`);
/// * a double is truncated toward zero, NaN becomes `0`, and the infinities
///   clip;
/// * a decimal128 rounds half to even (`2.5` → `2`, `3.5` → `4`,
///   `99999.5` → `100000`).
///
/// `None` for anything that is not a number (`true`, a string, a document).
pub fn weight_to_int32(value: &Bson) -> Option<i32> {
    match value {
        Bson::Int32(narrow) => Some(*narrow),
        Bson::Int64(wide) => Some((*wide).clamp(i32::MIN as i64, i32::MAX as i64) as i32),
        Bson::Double(real) => Some(double_to_int32(*real)),
        Bson::Decimal128(decimal) => Some(crate::dec128::dec_to_i32_half_even(decimal)),
        _ => None,
    }
}

/// A double cut down to an int32: truncate, then clip (NaN is `0`).
fn double_to_int32(value: f64) -> i32 {
    if value.is_nan() {
        return 0;
    }
    value.trunc().clamp(i32::MIN as f64, i32::MAX as f64) as i32
}

/// The index options that decide how a token becomes a term.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct TextOptions {
    /// Keep the case of every token.
    pub case_sensitive: bool,
    /// Keep the diacritics of every token.
    pub diacritic_sensitive: bool,
    /// The language of this query; `None` means the index default.
    pub language: Option<String>,
}

/// The options every query is *scored* with, whatever it is matched with.
fn folding_options() -> TextOptions {
    TextOptions::default()
}

/// A `$search` string, parsed.
///
/// The phrase vectors hold the *tokens* of each phrase — not stemmed, because
/// a phrase is compared as text. `positive_phrase_text` and
/// `negative_phrase_text` carry the phrase as it was written, which is what
/// the comparison actually uses; the token vectors exist for the inverted
/// index, which keys a phrase by its terms.
#[derive(Clone, Debug, Default)]
pub struct TextQuery {
    /// The positive terms, through the index's term pipeline.
    pub positive_terms: Vec<String>,
    /// The negated terms, likewise.
    pub negative_terms: Vec<String>,
    /// The tokens of each positive phrase.
    pub positive_phrases: Vec<Vec<String>>,
    /// The tokens of each negated phrase.
    pub negative_phrases: Vec<Vec<String>>,
    /// The text of each positive phrase, as written between its quotes.
    pub positive_phrase_text: Vec<String>,
    /// The text of each negated phrase.
    pub negative_phrase_text: Vec<String>,
    /// The positive terms as the *scorer* sees them: folded, because the map
    /// a document's scores live in is always built with folding on.
    pub scoring_terms: Vec<String>,
    /// The options the query was parsed with.
    pub options: TextOptions,
}

/// Is `lang` a language a text index accepts?
///
/// The surface is `none` plus fifteen languages, each also reachable by its
/// two-letter alias (`nb`, not `no`, for Norwegian). Case is ignored.
pub fn is_supported_language(lang: &str) -> bool {
    Language::named(lang).is_some()
}

/// The terms of one string, in the order they appear, stop words dropped.
pub fn tokenize(text: &str, language: &str, opts: TextOptions) -> Vec<String> {
    Pipeline::new(language, &opts).terms(text)
}

/// The contribution of each distinct term of one field value.
///
/// The scores are this value's own; a document sums them over its indexed
/// fields. See the module header for the formula and for why each line of it
/// looks the way it does.
pub fn score_field(
    text: &str,
    language: &str,
    weight: f64,
    opts: TextOptions,
) -> Vec<(String, f64)> {
    score_value(text, &Pipeline::new(language, &opts), weight)
}

/// Parse a `$search` string.
///
/// `language` is the index's language; [`TextOptions::language`] overrides it.
/// The words are run through the term pipeline as they are, the phrases are
/// kept as text and also tokenized (a phrase's words are query terms too, and
/// that is what makes a phrase contribute to a score).
pub fn parse_query(search: &str, language: &str, opts: TextOptions) -> TextQuery {
    let language = opts
        .language
        .clone()
        .unwrap_or_else(|| language.to_string());
    let parsed = scan_search(search);
    // A sensitive query is matched with its sensitive tokens, but the server
    // scores every document in the folded form, so both forms are kept.
    let matching = if opts.case_sensitive || opts.diacritic_sensitive {
        Pipeline::new(&language, &opts)
    } else {
        Pipeline::new(&language, &folding_options())
    };
    let folding = Pipeline::new(&language, &folding_options());
    TextQuery {
        positive_terms: matching.terms(&parsed.positive),
        negative_terms: matching.terms(&parsed.negative),
        positive_phrases: parsed
            .positive_phrases
            .iter()
            .map(|text| phrase_tokens(text, &language))
            .collect(),
        negative_phrases: parsed
            .negative_phrases
            .iter()
            .map(|text| phrase_tokens(text, &language))
            .collect(),
        positive_phrase_text: parsed.positive_phrases,
        negative_phrase_text: parsed.negative_phrases,
        scoring_terms: folding.terms(&parsed.positive),
        options: opts,
    }
}

/// Does `doc` satisfy `query`?
///
/// The document must hold one of the positive terms, must hold none of the
/// negated ones, must carry every positive phrase in one field value and
/// must carry no negated phrase in any.
pub fn matches(doc: &Document, spec: &TextIndexSpec, query: &TextQuery) -> bool {
    let language = document_language(doc, spec);
    let pipeline = Pipeline::new(&language, &query.options);
    let values = indexed_values(doc, spec);
    if values.is_empty() {
        return false;
    }
    let prepared: Vec<ValueTerms> = values
        .iter()
        .map(|value| ValueTerms::new(value, &pipeline))
        .collect();

    let wanted = &query.positive_terms;
    let holds = |term: &str| {
        prepared
            .iter()
            .any(|value| value.terms.iter().any(|found| found == term))
    };

    if !wanted.is_empty() {
        if !wanted.iter().any(|term| holds(term)) {
            return false;
        }
    } else if query.positive_phrase_text.is_empty() {
        // Neither a term nor a phrase: nothing can match.
        return false;
    }

    if query.negative_terms.iter().any(|term| holds(term)) {
        return false;
    }

    for text in &query.positive_phrase_text {
        let Some(phrase) = Phrase::prepare(text, &language, &pipeline) else {
            return false;
        };
        if !prepared
            .iter()
            .any(|value| phrase.occurs_in(&value.folded, &pipeline))
        {
            return false;
        }
    }
    for text in &query.negative_phrase_text {
        let Some(phrase) = Phrase::prepare(text, &language, &pipeline) else {
            continue;
        };
        if prepared
            .iter()
            .any(|value| phrase.occurs_in(&value.folded, &pipeline))
        {
            return false;
        }
    }
    true
}

/// The score of `doc` for `query`, or `0.0` when the document does not match.
///
/// The document's per-term scores are built with folding on — the query's own
/// sensitivity decides what matches, never how much a match is worth — and
/// the answer sums the query's terms in code-point order.
pub fn score(doc: &Document, spec: &TextIndexSpec, query: &TextQuery) -> f64 {
    if !matches(doc, spec, query) {
        return 0.0;
    }
    let language = document_language(doc, spec);
    let pipeline = Pipeline::new(&language, &folding_options());
    let mut totals: HashMap<String, f64> = HashMap::new();
    for field in &spec.fields {
        let weight = spec.weight_for(field);
        for value in field_values(doc, field) {
            for (term, contribution) in score_value(&value, &pipeline, weight) {
                *totals.entry(term).or_insert(0.0) += contribution;
            }
        }
    }
    sum_terms(&query.scoring_terms, &totals)
}

/// The same score read out of the write-time postings instead of the document.
///
/// The candidate set a `$text` plan narrows to is a superset of the matches;
/// for a phrase-less, folding query it is exactly the match set, and each
/// candidate already carries its per-term contributions, so the document does
/// not have to be tokenized again.
pub fn score_from_postings(
    scoring: &im::OrdMap<String, im::OrdMap<Vec<u8>, f64>>,
    dk: &[u8],
    query: &TextQuery,
) -> f64 {
    let mut terms = query.scoring_terms.clone();
    terms.sort_unstable();
    terms
        .iter()
        .map(|term| {
            scoring
                .get(term.as_str())
                .and_then(|per_document| per_document.get(dk))
                .copied()
                .unwrap_or(0.0)
        })
        .sum()
}

/// The index terms of a phrase's text.
///
/// A phrase is stored in the inverted index under its terms, and those come
/// out of the same pipeline as a document's; [`TextQuery::positive_phrases`]
/// holds unstemmed tokens instead, because the phrase *comparison* is textual.
/// A `$text` plan narrowing its candidates by phrase uses this.
pub fn phrase_index_terms(text: &str, language: &str, opts: &TextOptions) -> Vec<String> {
    Pipeline::new(language, opts).terms(text)
}

/// Is `word` a stop word of `language`?
///
/// The word is folded to lower case and looked up as it is, without stemming
/// and without diacritic folding.
pub fn is_stop_word(word: &str, language: &str) -> bool {
    Language::named(language).is_some_and(|language| language.drops(&word.to_lowercase()))
}

/// The language `doc` is indexed in: its override field wins over the index.
pub fn document_language(doc: &Document, spec: &TextIndexSpec) -> String {
    let override_language = spec
        .language_override
        .as_deref()
        .and_then(|field| doc.get_str(field).ok());
    match override_language {
        Some(language) => language.to_string(),
        None => spec.default_language.clone(),
    }
}

// ---------------------------------------------------------------------------
// refusals
// ---------------------------------------------------------------------------

/// A refusal a server answers for a `$text` expression or for where it sits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextRefusal {
    code: i32,
    message: String,
}

impl TextRefusal {
    fn new(code: i32, message: impl Into<String>) -> Self {
        TextRefusal {
            code,
            message: message.into(),
        }
    }

    /// The status code the refusal carries.
    pub fn code(&self) -> i32 {
        self.code
    }

    /// The sentence the refusal carries.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The status name that goes with the code.
    pub fn code_name(&self) -> &'static str {
        match self.code {
            2 => "BadValue",
            4 => "NoSuchKey",
            14 => "TypeMismatch",
            27 => "IndexNotFound",
            _ => "Location",
        }
    }
}

/// A `$text` expression with its options checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextClause {
    /// The `$search` string.
    pub search: String,
    /// The `$language` option, when the query named one.
    pub language: Option<String>,
    /// `$caseSensitive`, defaulting to `false`.
    pub case_sensitive: bool,
    /// `$diacriticSensitive`, defaulting to `false`.
    pub diacritic_sensitive: bool,
}

/// Read a `$text` argument, refusing what a server refuses.
///
/// The checks, in the order a server applies them: the argument is an object
/// (`2`), it carries `$search` (`4`), `$search` is a string (`14`), no field
/// other than the four named ones is present (`2`), the two flags are
/// booleans (`14`) and `$language` is a string (`14`).
pub fn read_clause(clause: &Bson) -> Result<TextClause, TextRefusal> {
    let Bson::Document(fields) = clause else {
        return Err(TextRefusal::new(2, "$text expects an object"));
    };
    let Some(search) = fields.get("$search") else {
        return Err(TextRefusal::new(4, "Missing expected field \"$search\""));
    };
    let Bson::String(search) = search else {
        return Err(wrong_type("$search", "string", search));
    };
    for name in fields.keys() {
        if !matches!(
            name.as_str(),
            "$search" | "$language" | "$caseSensitive" | "$diacriticSensitive"
        ) {
            return Err(TextRefusal::new(2, "extra fields in $text"));
        }
    }
    let case_sensitive = match fields.get("$caseSensitive") {
        None => false,
        Some(Bson::Boolean(flag)) => *flag,
        Some(other) => return Err(wrong_type("$caseSensitive", "bool", other)),
    };
    let diacritic_sensitive = match fields.get("$diacriticSensitive") {
        None => false,
        Some(Bson::Boolean(flag)) => *flag,
        Some(other) => return Err(wrong_type("$diacriticSensitive", "bool", other)),
    };
    let language = match fields.get("$language") {
        None => None,
        Some(Bson::String(name)) => Some(name.clone()),
        Some(other) => return Err(wrong_type("$language", "string", other)),
    };
    Ok(TextClause {
        search: search.clone(),
        language,
        case_sensitive,
        diacritic_sensitive,
    })
}

/// The type-mismatch sentence: `"<field>" had the wrong type. Expected
/// <wanted>, found <found>`.
fn wrong_type(field: &str, wanted: &str, found: &Bson) -> TextRefusal {
    TextRefusal::new(
        14,
        format!(
            "\"{field}\" had the wrong type. Expected {wanted}, found {}",
            type_name(found)
        ),
    )
}

/// The BSON type names a refusal spells, in the words the server uses.
fn type_name(value: &Bson) -> &'static str {
    match value {
        Bson::Double(_) => "double",
        Bson::String(_) => "string",
        Bson::Array(_) => "array",
        Bson::Document(_) => "object",
        Bson::Boolean(_) => "bool",
        Bson::Null => "null",
        Bson::Int32(_) => "int",
        Bson::Int64(_) => "long",
        Bson::Timestamp(_) => "timestamp",
        Bson::Binary(_) => "binData",
        Bson::ObjectId(_) => "objectId",
        Bson::DateTime(_) => "date",
        Bson::RegularExpression(_) => "regex",
        Bson::Decimal128(_) => "decimal",
        Bson::JavaScriptCode(_) => "javascript",
        Bson::JavaScriptCodeWithScope(_) => "javascriptWithScope",
        Bson::Symbol(_) => "symbol",
        Bson::Undefined => "undefined",
        Bson::MaxKey => "maxKey",
        Bson::MinKey => "minKey",
        Bson::DbPointer(_) => "dbPointer",
    }
}

/// The parts of a query other than its filter that decide whether a `$text`
/// clause may sit in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextPlacement {
    /// The query sorts by `{$natural: 1|-1}`.
    pub natural_sort: bool,
    /// The query carries a `hint`.
    pub hint: bool,
}

/// Check every `$text` clause of a filter and where it sits.
///
/// `has_text_index` is what the collection says: the index requirement is
/// applied to the language check's position in the sequence, so a query with
/// no text index is refused for that reason even when its clause is also
/// malformed elsewhere. The order is the one a server applies:
///
/// 1. each clause's own shape ([`read_clause`]), in tree order;
/// 2. more than one clause — `Too many text expressions`;
/// 3. a clause under `$nor` — `text expression not allowed in nor`;
/// 4. `$natural` sort — `text expression not allowed with $natural sort`;
/// 5. a hint — `text and hint not allowed in same query`;
/// 6. the text index, and the language against it.
pub fn check_query_shape(
    filter: &Document,
    placement: TextPlacement,
    has_text_index: bool,
) -> Result<(), TextRefusal> {
    let mut clauses = Vec::new();
    let mut under_nor = false;
    collect_clauses(filter, false, &mut clauses, &mut under_nor);
    if clauses.is_empty() {
        return Ok(());
    }
    for clause in &clauses {
        read_clause(clause)?;
    }
    if clauses.len() > 1 {
        return Err(TextRefusal::new(2, "Too many text expressions"));
    }
    if under_nor {
        return Err(TextRefusal::new(2, "text expression not allowed in nor"));
    }
    if placement.natural_sort {
        return Err(TextRefusal::new(
            2,
            "text expression not allowed with $natural sort order",
        ));
    }
    if placement.hint {
        return Err(TextRefusal::new(
            2,
            "text and hint not allowed in same query",
        ));
    }
    if !has_text_index {
        return Err(TextRefusal::new(27, "text index required for $text query"));
    }
    Ok(())
}

/// Collect every `$text` value of a filter, and whether one sits under `$nor`.
fn collect_clauses<'a>(
    filter: &'a Document,
    in_nor: bool,
    out: &mut Vec<&'a Bson>,
    under_nor: &mut bool,
) {
    for (key, value) in filter {
        match key.as_str() {
            "$text" => {
                out.push(value);
                *under_nor |= in_nor;
            }
            "$and" | "$or" | "$nor" => {
                let child_nor = in_nor || key == "$nor";
                if let Bson::Array(clauses) = value {
                    for clause in clauses {
                        if let Bson::Document(document) = clause {
                            collect_clauses(document, child_nor, out, under_nor);
                        }
                    }
                }
            }
            "$not" => {
                if let Bson::Document(document) = value {
                    collect_clauses(document, in_nor, out, under_nor);
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// the languages
// ---------------------------------------------------------------------------

/// The languages a text index registers, plus `none`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Language {
    /// `none`: no stop list, no stemmer.
    Plain,
    Danish,
    Dutch,
    English,
    Finnish,
    French,
    German,
    Hungarian,
    Italian,
    Norwegian,
    Portuguese,
    Romanian,
    Russian,
    Spanish,
    Swedish,
    Turkish,
}

impl Language {
    /// The language a name or alias spells, case folded (`None` if unknown).
    fn named(name: &str) -> Option<Language> {
        let name = name.to_lowercase();
        Some(match name.as_str() {
            "none" => Language::Plain,
            "da" | "danish" => Language::Danish,
            "nl" | "dutch" => Language::Dutch,
            "en" | "english" => Language::English,
            "fi" | "finnish" => Language::Finnish,
            "fr" | "french" => Language::French,
            "de" | "german" => Language::German,
            "hu" | "hungarian" => Language::Hungarian,
            "it" | "italian" => Language::Italian,
            "nb" | "norwegian" => Language::Norwegian,
            "pt" | "portuguese" => Language::Portuguese,
            "ro" | "romanian" => Language::Romanian,
            "ru" | "russian" => Language::Russian,
            "es" | "spanish" => Language::Spanish,
            "sv" | "swedish" => Language::Swedish,
            "tr" | "turkish" => Language::Turkish,
            _ => return None,
        })
    }

    /// The canonical name, the key the stop-word table is asked for.
    fn name(self) -> &'static str {
        match self {
            Language::Plain => "none",
            Language::Danish => "danish",
            Language::Dutch => "dutch",
            Language::English => "english",
            Language::Finnish => "finnish",
            Language::French => "french",
            Language::German => "german",
            Language::Hungarian => "hungarian",
            Language::Italian => "italian",
            Language::Norwegian => "norwegian",
            Language::Portuguese => "portuguese",
            Language::Romanian => "romanian",
            Language::Russian => "russian",
            Language::Spanish => "spanish",
            Language::Swedish => "swedish",
            Language::Turkish => "turkish",
        }
    }

    /// The language's Snowball stemmer (`none` has none).
    fn stemmer(self) -> Option<Stemmer> {
        let algorithm = match self {
            Language::Plain => return None,
            Language::Danish => Algorithm::Danish,
            Language::Dutch => Algorithm::Dutch,
            Language::English => Algorithm::English,
            Language::Finnish => Algorithm::Finnish,
            Language::French => Algorithm::French,
            Language::German => Algorithm::German,
            Language::Hungarian => Algorithm::Hungarian,
            Language::Italian => Algorithm::Italian,
            Language::Norwegian => Algorithm::Norwegian,
            Language::Portuguese => Algorithm::Portuguese,
            Language::Romanian => Algorithm::Romanian,
            Language::Russian => Algorithm::Russian,
            Language::Spanish => Algorithm::Spanish,
            Language::Swedish => Algorithm::Swedish,
            Language::Turkish => Algorithm::Turkish,
        };
        Some(Stemmer::create(algorithm))
    }

    /// Does the stop list of this language hold `lowered`?
    fn drops(self, lowered: &str) -> bool {
        super::stop_words_data::stop_words_for(self.name())
            .is_some_and(|list| list.binary_search(&lowered).is_ok())
    }

    /// Does this language split a token on the apostrophe?
    ///
    /// Every language but English does.
    fn splits_apostrophe(self) -> bool {
        self != Language::English
    }

    /// Does lower-casing this language turn `I` into a dotless `ı`?
    fn dotted_i(self) -> bool {
        self == Language::Turkish
    }
}

/// Does `language` (by name) split a token on the apostrophe?
fn splits_apostrophe(language: &str) -> bool {
    Language::named(language).is_none_or(Language::splits_apostrophe)
}

/// Lower-case `text`, with the Turkish dotted-I rules when `turkish`.
fn lowercase(text: &str, turkish: bool) -> String {
    if !turkish {
        return text.to_lowercase();
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            'I' => out.push('\u{0131}'),
            '\u{0130}' => out.push('i'),
            _ => out.extend(c.to_lowercase()),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// the term pipeline
// ---------------------------------------------------------------------------

/// One language and one set of options, resolved once and applied to every
/// string of a document or a query.
struct Pipeline {
    language: Option<Language>,
    keep_case: bool,
    keep_marks: bool,
    stemmer: Option<Stemmer>,
}

impl Pipeline {
    fn new(language: &str, opts: &TextOptions) -> Self {
        let language = Language::named(language);
        Pipeline {
            stemmer: language.and_then(Language::stemmer),
            language,
            keep_case: opts.case_sensitive,
            keep_marks: opts.diacritic_sensitive,
        }
    }

    /// Do this pipeline's tokens split on the apostrophe?
    fn splits_apostrophe(&self) -> bool {
        self.language.is_none_or(Language::splits_apostrophe)
    }

    /// The raw tokens of a string, in order.
    fn words<'a>(&self, text: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        Words::new(text, self.splits_apostrophe()).map(|(_, word)| word)
    }

    /// The lower-case form of a whole string.
    fn lowered(&self, text: &str) -> String {
        lowercase(text, self.language.is_some_and(Language::dotted_i))
    }

    /// Is this already-lower-case token a stop word?
    fn stopped(&self, lowered: &str) -> bool {
        self.language
            .is_some_and(|language| language.drops(lowered))
    }

    /// The token as stage 2 leaves it.
    fn keep_case_word(&self, word: &str, lowered: Option<&str>) -> String {
        if self.keep_case {
            word.to_string()
        } else {
            lowered.map_or_else(|| self.lowered(word), str::to_string)
        }
    }

    /// Stage 4: stem, then fold the diacritics away unless they are kept.
    fn stem(&self, mut token: String) -> String {
        if let Some(stemmer) = &self.stemmer {
            token = stemmer.stem(&token).into_owned();
        }
        if self.keep_marks {
            token
        } else {
            fold_marks(&token)
        }
    }

    /// Every term of a string, stop words dropped, in order.
    fn terms(&self, text: &str) -> Vec<String> {
        let mut terms = Vec::new();
        for word in self.words(text) {
            let lowered = self.lowered(word);
            if self.stopped(&lowered) {
                continue;
            }
            terms.push(self.stem(self.keep_case_word(word, Some(&lowered))));
        }
        terms
    }

    /// The form in which a phrase is compared with a field value: the same
    /// case and diacritic folding a term gets, without stemming.
    fn fold(&self, text: &str) -> String {
        let folded = self.keep_case_word(text, None);
        if self.keep_marks {
            folded
        } else {
            fold_marks(&folded)
        }
    }
}

/// Replace every code point the diacritic table maps, dropping the pure
/// diacritics (`Some(0)`).
fn fold_marks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match crate::diacritic_map::lookup(c) {
            None => out.push(c),
            Some(0) => {}
            Some(replacement) => match char::from_u32(replacement) {
                Some(mapped) => out.push(mapped),
                None => out.push(c),
            },
        }
    }
    out
}

// ---------------------------------------------------------------------------
// splitting
// ---------------------------------------------------------------------------

/// The raw tokens of a string, as byte ranges into it.
///
/// A token is a run of characters that are not delimiters; nothing else
/// separates two tokens, so `"a---b"` is two tokens and `"a b"` is two.
struct Words<'a> {
    text: &'a str,
    at: usize,
    apostrophe_splits: bool,
}

impl<'a> Words<'a> {
    fn new(text: &'a str, apostrophe_splits: bool) -> Self {
        Words {
            text,
            at: 0,
            apostrophe_splits,
        }
    }
}

impl<'a> Iterator for Words<'a> {
    type Item = (usize, &'a str);

    fn next(&mut self) -> Option<(usize, &'a str)> {
        let text = self.text;
        let mut at = self.at;
        while at < text.len() {
            let c = text[at..].chars().next()?;
            if !is_delimiter(c, self.apostrophe_splits) {
                break;
            }
            at += c.len_utf8();
        }
        if at >= text.len() {
            self.at = at;
            return None;
        }
        let start = at;
        let mut end = text.len();
        for (offset, c) in text[at..].char_indices() {
            if is_delimiter(c, self.apostrophe_splits) {
                end = at + offset;
                break;
            }
        }
        self.at = end;
        Some((start, &text[start..end]))
    }
}

/// The tokens of a phrase, unstemmed and unlowered.
fn phrase_tokens(text: &str, language: &str) -> Vec<String> {
    Words::new(text, splits_apostrophe(language))
        .map(|(_, word)| word.to_string())
        .collect()
}

/// Is `c` a delimiter?
///
/// Below `0x80` the delimiter set is the ASCII whitespace plus the ASCII
/// punctuation, with two exceptions: `_` never splits (`+`, `*` and the rest
/// of `Pattern_Syntax` do), and the apostrophe splits in every language but
/// English.
///
/// At and above `0x80` the set is the one in [`NON_ASCII_DELIMITERS`]: the
/// code points the Unicode properties `White_Space`, `Dash`, `Hyphen`,
/// `Quotation_Mark`, `Terminal_Punctuation`, `Pattern_Syntax` and `STerm`
/// cover in the 8.0.0 Unicode data. Currency signs (`€`) carry none of them
/// and stay inside a token; mathematical operators (`≤`) carry
/// `Pattern_Syntax` and split.
fn is_delimiter(c: char, apostrophe_splits: bool) -> bool {
    if c.is_ascii() {
        return match c {
            '\'' => apostrophe_splits,
            '_' => false,
            // `is_ascii_whitespace` leaves out the vertical tab, which the
            // property data does call whitespace.
            _ => c.is_ascii_whitespace() || c.is_ascii_punctuation() || c == '\u{0B}',
        };
    }
    let code_point = c as u32;
    let candidate = NON_ASCII_DELIMITERS.partition_point(|&(_, end)| end < code_point);
    NON_ASCII_DELIMITERS
        .get(candidate)
        .is_some_and(|&(start, end)| start <= code_point && code_point <= end)
}

/// The non-ASCII delimiters, as sorted inclusive ranges.
///
/// Derived from Unicode property data, not transcribed from a server: the
/// union of `White_Space`, `Dash`, `Hyphen`, `Quotation_Mark`,
/// `Terminal_Punctuation`, `Pattern_Syntax` and `STerm` in Unicode 8.0.0's
/// `PropList.txt`, restricted to U+0080 and above and folded into ranges.
/// `scripts/probes/text/gen_delimiters.py` reproduces this table exactly
/// from `scripts/probes/candidates/PropList-8.0.0.txt` (`--check` fails
/// if the two disagree). Unicode 8.0.0 is the version mongod's own reading of
/// these properties follows, so code points added after it are deliberately
/// absent. The set a `$text` index actually splits on was measured too, by
/// `scripts/probes/text/probe_delimiters.py`: it asks a running server
/// about every code point here and a sample outside it, and the server splits
/// on all 2,993 of these and none of the sampled others (0 disagreements).
static NON_ASCII_DELIMITERS: &[(u32, u32)] = &[
    (0x0085, 0x0085),
    (0x00A0, 0x00A7),
    (0x00A9, 0x00A9),
    (0x00AB, 0x00AE),
    (0x00B0, 0x00B1),
    (0x00B6, 0x00B6),
    (0x00BB, 0x00BB),
    (0x00BF, 0x00BF),
    (0x00D7, 0x00D7),
    (0x00F7, 0x00F7),
    (0x037E, 0x037E),
    (0x0387, 0x0387),
    (0x0589, 0x058A),
    (0x05BE, 0x05BE),
    (0x05C3, 0x05C3),
    (0x060C, 0x060C),
    (0x061B, 0x061B),
    (0x061F, 0x061F),
    (0x06D4, 0x06D4),
    (0x0700, 0x070A),
    (0x070C, 0x070C),
    (0x07F8, 0x07F9),
    (0x0830, 0x083E),
    (0x085E, 0x085E),
    (0x0964, 0x0965),
    (0x0E5A, 0x0E5B),
    (0x0F08, 0x0F08),
    (0x0F0D, 0x0F12),
    (0x104A, 0x104B),
    (0x1361, 0x1368),
    (0x1400, 0x1400),
    (0x166D, 0x166E),
    (0x1680, 0x1680),
    (0x16EB, 0x16ED),
    (0x1735, 0x1736),
    (0x17D4, 0x17D6),
    (0x17DA, 0x17DA),
    (0x1802, 0x1806),
    (0x1808, 0x1809),
    (0x1944, 0x1945),
    (0x1AA8, 0x1AAB),
    (0x1B5A, 0x1B5B),
    (0x1B5D, 0x1B5F),
    (0x1C3B, 0x1C3F),
    (0x1C7E, 0x1C7F),
    (0x2000, 0x200A),
    (0x2010, 0x2029),
    (0x202F, 0x203E),
    (0x2041, 0x2053),
    (0x2055, 0x205F),
    (0x207B, 0x207B),
    (0x208B, 0x208B),
    (0x2190, 0x245F),
    (0x2500, 0x2775),
    (0x2794, 0x2BFF),
    (0x2E00, 0x2E7F),
    (0x3000, 0x3003),
    (0x3008, 0x3020),
    (0x3030, 0x3030),
    (0x30A0, 0x30A0),
    (0x30FB, 0x30FB),
    (0xA4FE, 0xA4FF),
    (0xA60D, 0xA60F),
    (0xA6F3, 0xA6F7),
    (0xA876, 0xA877),
    (0xA8CE, 0xA8CF),
    (0xA92F, 0xA92F),
    (0xA9C7, 0xA9C9),
    (0xAA5D, 0xAA5F),
    (0xAADF, 0xAADF),
    (0xAAF0, 0xAAF1),
    (0xABEB, 0xABEB),
    (0xFD3E, 0xFD3F),
    (0xFE31, 0xFE32),
    (0xFE41, 0xFE46),
    (0xFE50, 0xFE52),
    (0xFE54, 0xFE58),
    (0xFE63, 0xFE63),
    (0xFF01, 0xFF02),
    (0xFF07, 0xFF07),
    (0xFF0C, 0xFF0E),
    (0xFF1A, 0xFF1B),
    (0xFF1F, 0xFF1F),
    (0xFF61, 0xFF65),
    (0x1039F, 0x1039F),
    (0x103D0, 0x103D0),
    (0x10857, 0x10857),
    (0x1091F, 0x1091F),
    (0x10A56, 0x10A57),
    (0x10AF0, 0x10AF5),
    (0x10B3A, 0x10B3F),
    (0x10B99, 0x10B9C),
    (0x11047, 0x1104D),
    (0x110BE, 0x110C1),
    (0x11141, 0x11143),
    (0x111C5, 0x111C6),
    (0x111CD, 0x111CD),
    (0x111DE, 0x111DF),
    (0x11238, 0x1123C),
    (0x112A9, 0x112A9),
    (0x115C2, 0x115C5),
    (0x115C9, 0x115D7),
    (0x11641, 0x11642),
    (0x1173C, 0x1173E),
    (0x12470, 0x12474),
    (0x16A6E, 0x16A6F),
    (0x16AF5, 0x16AF5),
    (0x16B37, 0x16B39),
    (0x16B44, 0x16B44),
    (0x1BC9F, 0x1BC9F),
    (0x1DA87, 0x1DA8A),
];

// ---------------------------------------------------------------------------
// scoring
// ---------------------------------------------------------------------------

/// The frequency a term of `count` occurrences contributes.
///
/// The first occurrence is worth `1`, each further one half of the one
/// before: `1 + 1/2 + 1/4 + ...`.
fn frequency(count: u32) -> f64 {
    let mut total = 0.0;
    let mut step = 1.0;
    for _ in 0..count {
        total += 1.0 / step;
        step *= 2.0;
    }
    total
}

/// The distinct terms of one value, with how often each occurs.
#[derive(Default)]
struct TermTable {
    order: Vec<String>,
    counts: HashMap<String, u32>,
}

impl TermTable {
    fn add(&mut self, term: &str) {
        match self.counts.get_mut(term) {
            Some(count) => *count += 1,
            None => {
                self.counts.insert(term.to_string(), 1);
                self.order.push(term.to_string());
            }
        }
    }
}

/// One field value, scored: `(term, contribution)` per distinct term.
fn score_value(text: &str, pipeline: &Pipeline, weight: f64) -> Vec<(String, f64)> {
    let terms = pipeline.terms(text);
    let token_count = terms.len();
    if token_count == 0 {
        return Vec::new();
    }
    let mut table = TermTable::default();
    for term in &terms {
        table.add(term);
    }
    let mut scored = Vec::with_capacity(table.order.len());
    for term in &table.order {
        let count = table.counts[term];
        let share = 0.5 * (f64::from(count)) / (token_count as f64) + 0.5;
        let boost = if text.eq_ignore_ascii_case(term) {
            WHOLE_VALUE_BOOST
        } else {
            1.0
        };
        scored.push((term.clone(), weight * frequency(count) * share * boost));
    }
    scored
}

/// The sum of `terms`' contributions, in code-point order.
fn sum_terms(terms: &[String], contributions: &HashMap<String, f64>) -> f64 {
    let mut sorted = terms.to_vec();
    sorted.sort_unstable();
    sorted
        .iter()
        .map(|term| contributions.get(term).copied().unwrap_or(0.0))
        .sum()
}

// ---------------------------------------------------------------------------
// matching
// ---------------------------------------------------------------------------

/// One indexed string value, prepared once for a whole document's match.
struct ValueTerms {
    /// The value's terms.
    terms: Vec<String>,
    /// The value in the form phrases are compared with.
    folded: String,
}

impl ValueTerms {
    fn new(value: &str, pipeline: &Pipeline) -> Self {
        ValueTerms {
            terms: pipeline.terms(value),
            folded: pipeline.fold(value),
        }
    }
}

/// A phrase, ready to be looked for in folded field values.
struct Phrase {
    /// The phrase text, folded; compared as raw text.
    text: String,
    /// The stem of the phrase's first token: the value token the phrase
    /// starts on has to stem to the same place.
    anchor: String,
}

impl Phrase {
    /// Prepare a phrase, or `None` when it can never match: an empty phrase,
    /// or one made of nothing but stop words.
    fn prepare(text: &str, language: &str, pipeline: &Pipeline) -> Option<Self> {
        let tokens = phrase_tokens(text, language);
        if tokens.is_empty() {
            return None;
        }
        if tokens.iter().all(|token| is_stop_word(token, language)) {
            return None;
        }
        let folded = pipeline.fold(text);
        if folded.is_empty() {
            return None;
        }
        let anchor = pipeline.stem(pipeline.fold(&tokens[0]));
        Some(Phrase {
            text: folded,
            anchor,
        })
    }

    /// Does the phrase occur in an already-folded field value?
    fn occurs_in(&self, folded: &str, pipeline: &Pipeline) -> bool {
        for (start, token) in Words::new(folded, pipeline.splits_apostrophe()) {
            if !folded[start..].starts_with(&self.text) {
                continue;
            }
            let stem = match &pipeline.stemmer {
                Some(stemmer) => stemmer.stem(token).into_owned(),
                None => token.to_string(),
            };
            if stem == self.anchor {
                return true;
            }
        }
        false
    }
}

/// The string values of `field` the index scores.
///
/// An array is one value per string element, nesting flattened, and any other
/// type contributes nothing — a numeric field is not indexed at all.
pub(crate) fn field_values(doc: &Document, field: &str) -> Vec<String> {
    crate::document::get_path_values(doc, field)
        .into_iter()
        .flat_map(strings_of)
        .collect()
}

/// The string values every indexed field of `doc` holds.
fn indexed_values(doc: &Document, spec: &TextIndexSpec) -> Vec<String> {
    spec.fields
        .iter()
        .flat_map(|field| field_values(doc, field))
        .collect()
}

/// The strings a value holds, depth first.
fn strings_of(value: &Bson) -> Vec<String> {
    match value {
        Bson::String(text) => vec![text.clone()],
        Bson::Array(items) => items.iter().flat_map(strings_of).collect(),
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// the search string
// ---------------------------------------------------------------------------

/// A `$search` string, split into the four things the query grammar holds.
#[derive(Default)]
struct ParsedSearch {
    positive: String,
    negative: String,
    positive_phrases: Vec<String>,
    negative_phrases: Vec<String>,
}

/// One piece of a `$search` string.
enum PieceKind<'a> {
    /// A run of characters that is neither whitespace nor `-` nor `"`.
    Word(&'a str),
    /// A `-`, which negates the token it starts.
    Dash,
    /// A `"`, which opens or closes a phrase.
    Quote,
}

/// A piece, with the position it starts at and whether it starts a token.
struct Piece<'a> {
    kind: PieceKind<'a>,
    at: usize,
    starts_token: bool,
}

/// Split a `$search` string into pieces.
///
/// The whitespace of a search string is the ASCII whitespace *except* the
/// tab, which a token may contain (probed). `-` and `"` are their own pieces
/// wherever they occur.
struct Pieces<'a> {
    search: &'a str,
    at: usize,
    after_space: bool,
}

impl<'a> Pieces<'a> {
    fn new(search: &'a str) -> Self {
        Pieces {
            search,
            at: 0,
            after_space: true,
        }
    }
}

impl<'a> Iterator for Pieces<'a> {
    type Item = Piece<'a>;

    fn next(&mut self) -> Option<Piece<'a>> {
        let search = self.search;
        let mut at = self.at;
        while at < search.len() {
            let c = search[at..].chars().next()?;
            if !is_search_whitespace(c) {
                break;
            }
            at += c.len_utf8();
            self.after_space = true;
        }
        if at >= search.len() {
            self.at = at;
            return None;
        }
        let starts_token = self.after_space;
        self.after_space = false;
        let first = search[at..].chars().next()?;
        let (kind, end) = match first {
            '-' => (PieceKind::Dash, at + 1),
            '"' => (PieceKind::Quote, at + 1),
            _ => {
                let mut end = search.len();
                for (offset, c) in search[at..].char_indices() {
                    if is_search_whitespace(c) || c == '-' || c == '"' {
                        end = at + offset;
                        break;
                    }
                }
                (PieceKind::Word(&search[at..end]), end)
            }
        };
        self.at = end;
        Some(Piece {
            kind,
            at,
            starts_token,
        })
    }
}

/// The whitespace of a search string: every ASCII whitespace but the tab.
fn is_search_whitespace(c: char) -> bool {
    matches!(c, ' ' | '\n' | '\u{0B}' | '\u{0C}' | '\r')
}

/// Split a `$search` string into terms and phrases.
///
/// The grammar, as the server's parser implements it: a `-` that starts a
/// token negates the token or phrase right after it and nothing else; a `"`
/// opens a phrase, the next `"` closes it, and the phrase is the text between
/// them — its words are query terms as well, unless the phrase is negated; an
/// unclosed `"` leaves its words as plain terms. A negation that is never
/// consumed by a token expires at the next one.
fn scan_search(search: &str) -> ParsedSearch {
    let mut parsed = ParsedSearch::default();
    let mut negate = false;
    // The open phrase: (offset of its quote, is it negated).
    let mut phrase: Option<(usize, bool)> = None;

    for piece in Pieces::new(search) {
        match piece.kind {
            PieceKind::Dash => {
                if phrase.is_none() && piece.starts_token {
                    negate = true;
                }
            }
            PieceKind::Quote => match phrase.take() {
                Some((opening, negated)) => {
                    let text = &search[opening + 1..piece.at];
                    if negated {
                        parsed.negative_phrases.push(text.to_string());
                    } else {
                        parsed.positive_phrases.push(text.to_string());
                    }
                }
                None => {
                    if negate && piece.starts_token {
                        negate = false;
                    }
                    phrase = Some((piece.at, negate));
                }
            },
            PieceKind::Word(word) => {
                if matches!(phrase, Some((_, true))) {
                    // The words of a negated phrase are not terms.
                    continue;
                }
                if negate && piece.starts_token {
                    negate = false;
                }
                let target = if negate {
                    &mut parsed.negative
                } else {
                    &mut parsed.positive
                };
                target.push_str(word);
                target.push(' ');
            }
        }
    }
    parsed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A weight becomes an int32 the way the server converts one.
    #[test]
    fn a_weight_becomes_an_int32_like_mongod() {
        assert_eq!(weight_to_int32(&Bson::Int32(5)), Some(5));
        assert_eq!(weight_to_int32(&Bson::Int64(2147483648)), Some(2147483647));
        assert_eq!(
            weight_to_int32(&Bson::Int64(-2147483649)),
            Some(-2147483648)
        );
        assert_eq!(weight_to_int32(&Bson::Double(1.5)), Some(1));
        assert_eq!(weight_to_int32(&Bson::Double(99.5)), Some(99));
        assert_eq!(weight_to_int32(&Bson::Double(-2.7)), Some(-2));
        assert_eq!(weight_to_int32(&Bson::Double(f64::NAN)), Some(0));
        assert_eq!(
            weight_to_int32(&Bson::Double(f64::INFINITY)),
            Some(2147483647)
        );
        assert_eq!(weight_to_int32(&Bson::Double(1e20)), Some(2147483647));
        assert_eq!(
            weight_to_int32(&Bson::Decimal128("2.5".parse().unwrap())),
            Some(2)
        );
        assert_eq!(
            weight_to_int32(&Bson::Decimal128("99999.5".parse().unwrap())),
            Some(100000)
        );
        assert_eq!(weight_to_int32(&Bson::Boolean(true)), None);
        assert_eq!(weight_to_int32(&Bson::String("x".into())), None);
    }
}
