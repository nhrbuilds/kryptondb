//! MongoDB `$text` full-text search: tokenizer, stemmer, scorer and matcher.
//!
//! This module re-implements the semantics of a MongoDB `text` index
//! (text index version 3, the default since MongoDB 4.2) as they behave in
//! `mongod` 8.x.
//!
//! # Provenance
//!
//! This module is an independent implementation. Every rule in it was
//! written from the **observed behaviour** of a live `mongod` 8.3.9 and
//! from the tests in this repository that pin those answers
//! (`crates/kryptondb-server/tests/text_search.rs`,
//! `crates/kryptondb-server/tests/text_weights.rs` and
//! `crates/kryptondb-server/tests/geo_text_wiring.rs`). The probes that
//! produced the observations live in
//! `scripts/provenance/text/probe_text_*.py`.
//!
//! Writing this module used no MongoDB source. This describes the
//! current file only: earlier forms of it in this repository's history did
//! derive from MongoDB source, and the `NOTICE` file at the repository
//! root records what that was and when it entered.
//!
//! # Pipeline
//!
//! A *document side* field value is turned into terms like this:
//!
//! 1. split the value into tokens on Unicode delimiters;
//! 2. lower-case each token (Turkish casing for the `turkish` language);
//! 3. drop stop words (the language's stop list, English by default);
//! 4. keep the original case when the index is case sensitive;
//! 5. stem the token with the language's Snowball stemmer (`none` = no stemmer);
//! 6. strip diacritics unless the index is diacritic sensitive.
//!
//! The *query side* (the `$search` string) is parsed like this: the string
//! is split on whitespace, `-` negates the rest of the token, `"` delimits
//! a phrase, everything else is a positive term. Terms are then tokenized
//! exactly like document values.
//!
//! # Scoring
//!
//! For one field value with `numTokens` tokens, each distinct term with
//! `count` occurrences gets
//!
//! ```text
//! freq  = 1 + 1/2 + 1/4 + ...            (count terms)
//! coeff = 0.5 * count / numTokens + 0.5
//! adj   = 1.1 if the whole raw value equals the term (ASCII case-insensitive)
//! score = ((weight * freq) * coeff) * adj
//! ```
//!
//! Every part of that formula was measured against a live `mongod` 8.3.9:
//!
//! * **The token count leaves the stop words out.** The value
//!   "the quick brown fox jumps over the lazy dog" has six tokens, and the
//!   term "fox" scores `0.5833333333333334` over it, which is
//!   `0.5 * 1 / 6 + 0.5`.
//! * **The frequency decays geometrically.** The term "alpha" scores
//!   `1.5` in the value "alpha alpha" and `1.75` in "alpha alpha alpha",
//!   which is `1 + 1/2` and `1 + 1/2 + 1/4`.
//! * **The coefficient is the term's share of the field.** The term
//!   "alpha" scores `0.75` in the value "alpha beta" and `0.6` in
//!   "alpha beta gamma delta epsilon".
//! * **The boost of `1.1` belongs to the whole value, not to a token.**
//!   The value "alpha" scores `1.1`, the value "alpha beta" scores
//!   `0.75`; a value that differs from its term by a space ("alpha ") is
//!   not the term any more and scores `1.0`.
//! * **That comparison folds the ASCII case only.** "Alpha" scores
//!   `1.1`, a value whose only difference from its term is the case of a
//!   non-ASCII letter ("Øre" against the term "øre") scores `1.0`.
//! * **The arithmetic runs in the order of the line above.** Over 108
//!   combinations of weight, term count and token count the score of
//!   `mongod` and the score of this module agree bit for bit.
//!
//! The score of a term depends on the document alone: it does not change
//! when other documents join the collection (probed with fifty extra
//! documents) and it does not change when the query carries the term more
//! than once (probed with the searches "alpha", "alpha alpha" and "alpha
//! beta"). There is no idf and no collection statistic in the score.
//!
//! Scores for the same term accumulate across the indexed fields of a
//! document; a document's score for a query is the sum of the document side
//! scores of the query terms that are present. A phrase scores the sum of
//! the scores of the terms it consists of (probed: the value "quick
//! brown" scores `1.5` for the phrase "quick brown").
//!
//! # Tokenizer parity
//!
//! The delimiter set is the exact one `mongod` generates: the Unicode 8.0.0
//! properties `White_Space`, `Dash`, `Hyphen`, `Quotation_Mark`,
//! `Terminal_Punctuation`, `Pattern_Syntax` and `STerm`, with the apostrophe
//! removed only for English. Every language mongod registers has its stop
//! word list and Snowball stemmer here (15 languages). Diacritics are folded
//! with mongod's per-code-point rule: NFD, drop the `Diacritic` property, NFC,
//! keep the result only when it is one code point.
//!
//! # Known deviation from `mongod`
//!
//! * **Phrases**: `mongod` matches a phrase as *raw text* anchored at a token
//!   start of the field value (so `"jump"` matches the value `jumping`, while
//!   `"quick jump brown"` does not match `quick jumping brown`). The phrase
//!   vectors produced by [`parse_query`] hold the phrase's tokens; the phrase
//!   text is rebuilt from them by joining with a single space, so a phrase
//!   that contains a non-space delimiter (`"quick-brown"`) is compared in
//!   its canonical, space separated form.
//! * **The weighted fields that are not part of the index key.** mongod
//!   indexes and scores the fields of its weight map, even the ones the
//!   key does not name: with the key `{t: "text"}` and the weight map
//!   `{u: 5}` the document `{t: "beta", u: "alpha"}` matches the
//!   search "alpha" and scores `5.5` (probed). This module only scores
//!   the fields of the key, so a term that only occurs in a weighted field
//!   outside the key does not match here.

use std::collections::HashMap;

use bson::{Bson, Document};
use rust_stemmers::{Algorithm, Stemmer};

/// Default weight of an indexed field.
pub const DEFAULT_WEIGHT: i32 = 1;

/// The description of a `text` index.
#[derive(Clone, Debug, PartialEq)]
pub struct TextIndexSpec {
    /// The indexed fields, in declaration order.
    pub fields: Vec<String>,
    /// Per field weights; fields that are not listed weigh `1`.
    ///
    /// mongod's weights are integers: every numeric weight is converted to
    /// an int32 (probed against mongod 8.3.9), so the map holds the
    /// converted values, not the client's own numeric type.
    pub weights: Vec<(String, i32)>,
    /// The language used for documents that carry no language override.
    pub default_language: String,
    /// The document field that holds a per-document language override.
    pub language_override: Option<String>,
}

impl TextIndexSpec {
    /// The weight of `field`, or `1` when the field has no explicit weight.
    pub fn weight_for(&self, field: &str) -> f64 {
        self.weights
            .iter()
            .find(|(name, _)| name == field)
            .map(|(_, weight)| *weight as f64)
            .unwrap_or(DEFAULT_WEIGHT as f64)
    }
}

/// mongod's conversion of a text index weight to an int32, probed against
/// mongod 8.3.9:
///
/// * an int32 is taken as it is;
/// * an int64 saturates at the int32 range (2147483648 → 2147483647,
///   -2147483649 → -2147483648);
/// * a double truncates toward zero (1.5 → 1, -2.7 → -2, NaN → 0, and the
///   infinities saturate);
/// * a decimal128 rounds half to even (2.5 → 2, 3.5 → 4, 99999.5 → 100000).
///
/// `None` for a value that is not a number at all.
pub fn weight_to_int32(value: &Bson) -> Option<i32> {
    match value {
        Bson::Int32(i) => Some(*i),
        Bson::Int64(i) => Some(if *i > i32::MAX as i64 {
            i32::MAX
        } else if *i < i32::MIN as i64 {
            i32::MIN
        } else {
            *i as i32
        }),
        Bson::Double(d) => Some(double_to_int32(*d)),
        Bson::Decimal128(d) => Some(crate::dec128::dec_to_i32_half_even(d)),
        _ => None,
    }
}

/// A double truncated toward zero into the int32 range (NaN is zero).
fn double_to_int32(value: f64) -> i32 {
    if value.is_nan() {
        return 0;
    }
    let truncated = value.trunc();
    if truncated >= i32::MAX as f64 {
        i32::MAX
    } else if truncated <= i32::MIN as f64 {
        i32::MIN
    } else {
        truncated as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// mongod's text index weight conversion, probed against mongod 8.3.9.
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

/// The text index options that influence tokenization.
///
/// (`Copy` cannot be derived: `language` owns a `String`.)
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct TextOptions {
    /// Keep the original case of the tokens.
    pub case_sensitive: bool,
    /// Keep the diacritics of the tokens.
    pub diacritic_sensitive: bool,
    /// The language of the query; `None` means "use the index default".
    pub language: Option<String>,
}

/// A parsed `$search` query.
///
/// The phrase vectors hold the *tokens* of each phrase (not stemmed, exactly
/// like `mongod`, which matches phrases as raw text). The words of a
/// positive phrase are also part of [`TextQuery::positive_terms`], because
/// `mongod`'s query parser feeds them into the term sentence as well; that
/// is why a phrase contributes to the score of a document.
#[derive(Clone, Debug, Default)]
pub struct TextQuery {
    /// The stemmed positive terms.
    pub positive_terms: Vec<String>,
    /// The stemmed negated terms.
    pub negative_terms: Vec<String>,
    /// The positive phrases, one token vector per phrase.
    pub positive_phrases: Vec<Vec<String>>,
    /// The negated phrases, one token vector per phrase.
    pub negative_phrases: Vec<Vec<String>>,
    /// The options the query was parsed with.
    pub options: TextOptions,
}

/// Is `lang` a language name that `mongod` accepts for a text index?
///
/// The names are the text index version 2/3 languages plus their two letter
/// aliases. The comparison is case insensitive.
pub fn is_supported_language(lang: &str) -> bool {
    canonical_language(lang).is_some()
}

/// Tokenize and stem one string exactly like a `mongod` text index does.
///
/// Stop words are removed, the tokens are lower cased (unless
/// [`TextOptions::case_sensitive`]), stemmed with the language's Snowball
/// stemmer and stripped of diacritics (unless
/// [`TextOptions::diacritic_sensitive`]).
pub fn tokenize(text: &str, language: &str, opts: TextOptions) -> Vec<String> {
    tokenize_internal(text, language, &opts, true)
}

/// The boost a field value gets when the value *is* the term.
const WHOLE_VALUE_BOOST: f64 = 1.1;

/// The document side score of one field value: one `(term, score)` pair per
/// distinct term of the value.
///
/// `weight` is the weight of the field the value came from. The returned
/// scores are the contributions of this value alone; they are meant to be
/// accumulated over the indexed fields of a document.
///
/// The formula is the one of the module header: the frequency of the term,
/// its share of the field and the boost of a value that is the term itself,
/// multiplied by the weight of the field.
pub fn score_field(
    text: &str,
    language: &str,
    weight: f64,
    opts: TextOptions,
) -> Vec<(String, f64)> {
    let tokens = tokenize_internal(text, language, &opts, true);
    let token_count = tokens.len();
    if token_count == 0 {
        return Vec::new();
    }

    // The distinct terms of the value, in the order they appear, each with
    // its own counters.
    let mut terms: Vec<(String, TermCounter)> = Vec::new();
    let mut slots: HashMap<String, usize> = HashMap::new();
    for token in tokens {
        let slot = match slots.get(&token) {
            Some(&slot) => slot,
            None => {
                slots.insert(token.clone(), terms.len());
                terms.push((token.clone(), TermCounter::new()));
                terms.len() - 1
            }
        };
        terms[slot].1.record();
    }

    let mut scored: Vec<(String, f64)> = Vec::with_capacity(terms.len());
    for (term, counter) in &terms {
        // The share of the field that the term holds: a term that is rare
        // in a long field weighs less than a term that is the whole field.
        let share = 0.5 * (counter.occurrences as f64) / (token_count as f64) + 0.5;
        // A field value that *is* the term gets a small boost. The
        // comparison is over the raw value and it folds the ASCII case
        // only (probed).
        let boost = if text.eq_ignore_ascii_case(term) {
            WHOLE_VALUE_BOOST
        } else {
            1.0
        };
        // The operations run in the order mongod runs them; over 108
        // combinations of weight, term count and token count the two
        // agree bit for bit.
        let score = weight * counter.frequency * share * boost;
        scored.push((term.clone(), score));
    }
    scored
}

/// Parse a `$search` string into a query.
///
/// The parser follows mongod's full-text query parser: the string
/// is split on whitespace, a leading `-` negates the token that follows it,
/// `"` delimits a phrase and everything else is a positive term. The terms
/// are tokenized like document values, so they are stemmed and stop words are
/// dropped.
///
/// The language is the one of the index; [`TextOptions::language`] overrides
/// it when it is set (that is `mongod`'s `$language` query option).
pub fn parse_query(search: &str, language: &str, opts: TextOptions) -> TextQuery {
    let language = opts
        .language
        .clone()
        .unwrap_or_else(|| language.to_string());
    let language = language.as_str();
    let parsed = parse_search(search);

    let mut query = TextQuery {
        options: opts.clone(),
        ..Default::default()
    };

    // mongod matches with the insensitive tokens when the query is
    // insensitive, and with ONLY the sensitive tokens when it is not: the
    // insensitive pass feeds the index bounds, not the matcher. That is what
    // makes a case-sensitive query reject a differently-cased document.
    let insensitive = TextOptions {
        case_sensitive: false,
        diacritic_sensitive: false,
        language: None,
    };
    let sensitive = opts.case_sensitive || opts.diacritic_sensitive;
    let (pos_tokens, neg_tokens) = if sensitive {
        (
            tokenize_internal(&parsed.positive, language, &opts, true),
            tokenize_internal(&parsed.negative, language, &opts, true),
        )
    } else {
        (
            tokenize_internal(&parsed.positive, language, &insensitive, true),
            tokenize_internal(&parsed.negative, language, &insensitive, true),
        )
    };
    query.positive_terms = pos_tokens;
    query.negative_terms = neg_tokens;

    for phrase in &parsed.positive_phrases {
        query.positive_phrases.push(phrase_tokens(phrase, language));
    }
    for phrase in &parsed.negative_phrases {
        query.negative_phrases.push(phrase_tokens(phrase, language));
    }
    query
}

/// Does `doc` satisfy `query`?
///
/// The document has to hold at least one of the positive terms, must not hold
/// any of the negated terms, every positive phrase has to match one of the
/// indexed field values and no negated phrase may match one of them.
pub fn matches(doc: &Document, spec: &TextIndexSpec, query: &TextQuery) -> bool {
    let language = document_language(doc, spec);
    let values = indexed_values(doc, spec);
    if values.is_empty() {
        return false;
    }

    let token_lists: Vec<Vec<String>> = values
        .iter()
        .map(|value| tokenize_internal(value, &language, &query.options, true))
        .collect();

    // At least one positive term has to be present. A query with phrases but
    // without terms relies on the phrases alone.
    if !query.positive_terms.is_empty() {
        let positive: Vec<&str> = query.positive_terms.iter().map(String::as_str).collect();
        let found = token_lists.iter().any(|tokens| {
            tokens
                .iter()
                .any(|token| positive.contains(&token.as_str()))
        });
        if !found {
            return false;
        }
    } else if query.positive_phrases.is_empty() {
        // Nothing to match: an empty search matches nothing.
        return false;
    }

    // A negated term in the document rejects it.
    if !query.negative_terms.is_empty() {
        let negative: Vec<&str> = query.negative_terms.iter().map(String::as_str).collect();
        let found = token_lists.iter().any(|tokens| {
            tokens
                .iter()
                .any(|token| negative.contains(&token.as_str()))
        });
        if found {
            return false;
        }
    }

    // Every positive phrase has to match, inside a single field value.
    for phrase in &query.positive_phrases {
        if !values
            .iter()
            .any(|value| phrase_matches(value, phrase, &language, &query.options))
        {
            return false;
        }
    }

    // A matching negated phrase rejects the document.
    for phrase in &query.negative_phrases {
        if values
            .iter()
            .any(|value| phrase_matches(value, phrase, &language, &query.options))
        {
            return false;
        }
    }

    true
}

/// The score of `doc` for `query`.
///
/// The score is the sum of the document side scores of the query terms that
/// are present in the document. A document that does not match scores `0.0`.
pub fn score(doc: &Document, spec: &TextIndexSpec, query: &TextQuery) -> f64 {
    if !matches(doc, spec, query) {
        return 0.0;
    }

    let language = document_language(doc, spec);
    // mongod builds the score map of a document with the case and diacritic
    // insensitive tokenizer, no matter how the query was spelled.
    let scoring = TextOptions {
        case_sensitive: false,
        diacritic_sensitive: false,
        language: None,
    };

    let mut scores: HashMap<String, f64> = HashMap::new();
    for field in &spec.fields {
        let weight = spec.weight_for(field);
        for value in field_values(doc, field) {
            for (term, contribution) in score_field(&value, &language, weight, scoring.clone()) {
                *scores.entry(term).or_insert(0.0) += contribution;
            }
        }
    }

    // mongod sums the terms of a sorted set, so the sum is done in sorted
    // order here as well.
    let mut terms: Vec<&str> = query.positive_terms.iter().map(String::as_str).collect();
    terms.sort_unstable();
    terms
        .iter()
        .map(|term| scores.get(*term).copied().unwrap_or(0.0))
        .sum()
}

/// The score of a posting-verified candidate: the sum over the query's
/// sorted positive terms of the term's precomputed contribution for the
/// document, the same sum `score` builds, but from the write-time postings
/// instead of re-tokenizing the document.
pub fn score_from_postings(
    scoring: &im::OrdMap<String, im::OrdMap<Vec<u8>, f64>>,
    dk: &[u8],
    query: &TextQuery,
) -> f64 {
    // mongod sums the terms of a sorted set, so the sum is done in sorted
    // order here as well.
    let mut terms: Vec<&str> = query.positive_terms.iter().map(String::as_str).collect();
    terms.sort_unstable();
    terms
        .iter()
        .map(|term| {
            scoring
                .get(*term)
                .and_then(|p| p.get(dk))
                .copied()
                .unwrap_or(0.0)
        })
        .sum()
}

/// Is `word` a stop word in `language`?
///
/// The word is compared case insensitively but diacritic sensitively, like
/// `mongod` does (the stop word list is checked against the lower cased
/// token, before the diacritics are stripped).
pub fn is_stop_word(word: &str, language: &str) -> bool {
    let Some(list) = canonical_language(language).and_then(super::stop_words_data::stop_words_for)
    else {
        return false;
    };
    // Every generated list is strictly sorted by code point, which is the
    // order `str` compares in, so a binary search is exact.
    list.binary_search(&word.to_lowercase().as_str()).is_ok()
}

/// The language of `doc`: the language override field wins over the index
/// default.
pub fn document_language(doc: &Document, spec: &TextIndexSpec) -> String {
    if let Some(field) = &spec.language_override {
        if let Some(Bson::String(language)) = doc.get(field) {
            return language.clone();
        }
    }
    spec.default_language.clone()
}

// ---------------------------------------------------------------------------
// internals
// ---------------------------------------------------------------------------

/// The counters of one term of a field value.
struct TermCounter {
    /// How often the term occurs in the value.
    occurrences: u32,
    /// The scale of the frequency's next contribution: `1`, `2`, `4`, ...
    scale: f64,
    /// The frequency of the term: `1 + 1/2 + 1/4 + ...`.
    frequency: f64,
}

impl TermCounter {
    /// The counters of a term that did not occur yet.
    fn new() -> Self {
        TermCounter {
            occurrences: 0,
            scale: 1.0,
            frequency: 0.0,
        }
    }

    /// Record one more occurrence of the term.
    ///
    /// The k-th occurrence adds `1 / 2^(k-1)` to the frequency, so a term
    /// that occurs `n` times has the frequency
    /// `1 + 1/2 + 1/4 + ... + 1/2^(n-1)`.
    fn record(&mut self) {
        self.occurrences += 1;
        self.frequency += 1.0 / self.scale;
        self.scale *= 2.0;
    }
}

/// The result of parsing a `$search` string.
struct ParsedSearch {
    positive: String,
    negative: String,
    positive_phrases: Vec<String>,
    negative_phrases: Vec<String>,
}

/// The tokens of a phrase, in the order they appear.
fn phrase_tokens(phrase: &str, language: &str) -> Vec<String> {
    split_tokens(phrase, is_english(language))
        .into_iter()
        .map(str::to_string)
        .collect()
}

/// Does `phrase` match `value`?
///
/// `mongod` matches a phrase as *raw text*: the phrase has to occur in the
/// field value, starting at the beginning of one of the value's tokens. Two
/// further conditions hold:
///
/// * the token of the value that starts the phrase has to have the same stem
///   as the first token of the phrase (so `"jump"` matches the value
///   `jumping`, but not the value `jumpx`);
/// * a phrase that consists of stop words only never matches.
fn phrase_matches(value: &str, phrase: &[String], language: &str, opts: &TextOptions) -> bool {
    if phrase.is_empty() {
        return false;
    }
    if phrase.iter().all(|token| is_stop_word(token, language)) {
        return false;
    }

    let phrase_text = phrase.join(" ");
    let phrase_text = normalize_for_match(&phrase_text, language, opts);
    if phrase_text.is_empty() {
        return false;
    }
    let value_text = normalize_for_match(value, language, opts);

    // The stem of the first token of the phrase decides which token of the
    // field value can start the phrase.
    let first = normalize_for_match(&phrase[0], language, opts);
    let stemmer = stemmer_for(language);
    let first_stem = stem_word(&first, stemmer.as_ref());

    for (offset, token) in tokens_with_offsets(&value_text, is_english(language)) {
        if stem_word(token, stemmer.as_ref()) != first_stem {
            continue;
        }
        if value_text[offset..].starts_with(&phrase_text) {
            return true;
        }
    }
    false
}

/// The tokens of `text` with the byte offset they start at.
fn tokens_with_offsets(text: &str, english: bool) -> Vec<(usize, &str)> {
    let mut tokens = Vec::new();
    let mut start: Option<usize> = None;
    for (offset, c) in text.char_indices() {
        if is_delimiter(c, english) {
            if let Some(begin) = start.take() {
                tokens.push((begin, &text[begin..offset]));
            }
        } else if start.is_none() {
            start = Some(offset);
        }
    }
    if let Some(begin) = start {
        tokens.push((begin, &text[begin..]));
    }
    tokens
}

/// The stem of a single word.
fn stem_word(word: &str, stemmer: Option<&Stemmer>) -> String {
    match stemmer {
        Some(stemmer) => stemmer.stem(word).into_owned(),
        None => word.to_string(),
    }
}

/// The case and diacritic folding used when a phrase is compared with a
/// field value.
fn normalize_for_match(text: &str, language: &str, opts: &TextOptions) -> String {
    let lowered = if opts.case_sensitive {
        text.to_string()
    } else {
        to_lower(text, is_turkish(language))
    };
    if opts.diacritic_sensitive {
        lowered
    } else {
        strip_diacritics(&lowered)
    }
}

/// The string values of `field` that the index scores.
///
/// An array valued field contributes one value per string element, exactly
/// like `mongod`: every element is scored as its own field value, with its
/// own token count. Nested arrays are traversed as well.
pub(crate) fn field_values(doc: &Document, field: &str) -> Vec<String> {
    let mut values = Vec::new();
    // Dotted paths resolve through nested documents, like the matcher's.
    for value in crate::document::get_path_values(doc, field) {
        collect_strings(value, &mut values);
    }
    values
}

/// All the indexed values of a document.
fn indexed_values(doc: &Document, spec: &TextIndexSpec) -> Vec<String> {
    let mut values = Vec::new();
    for field in &spec.fields {
        // Dotted paths resolve through nested documents, like mongod's
        // element iterator walks the indexed fields.
        for value in crate::document::get_path_values(doc, field) {
            collect_strings(value, &mut values);
        }
    }
    values
}

/// Collect the strings of a (possibly nested) array value.
fn collect_strings(value: &Bson, out: &mut Vec<String>) {
    match value {
        Bson::String(text) => out.push(text.clone()),
        Bson::Array(items) => {
            for item in items {
                collect_strings(item, out);
            }
        }
        _ => {}
    }
}

/// Tokenize `text` the way `mongod`'s unicode tokenizer does.
///
/// When `filter_stop_words` is set the stop words of the language are
/// dropped; `mongod` filters them for the index and for the query terms but
/// not for the phrase comparison.
fn tokenize_internal(
    text: &str,
    language: &str,
    opts: &TextOptions,
    filter_stop_words: bool,
) -> Vec<String> {
    let english = is_english(language);
    let turkish = is_turkish(language);
    let stemmer = stemmer_for(language);
    let mut tokens = Vec::new();
    for raw in split_tokens(text, english) {
        let lower = to_lower(raw, turkish);
        if filter_stop_words && is_stop_word(&lower, language) {
            continue;
        }
        // mongod keeps the original case of the token for a case sensitive
        // index and query.
        let token = if opts.case_sensitive {
            raw.to_string()
        } else {
            lower
        };
        let token = match &stemmer {
            Some(stemmer) => stemmer.stem(&token).into_owned(),
            None => token,
        };
        // The stemmer is diacritic sensitive, the diacritics are removed
        // afterwards.
        let token = if opts.diacritic_sensitive {
            token
        } else {
            strip_diacritics(&token)
        };
        tokens.push(token);
    }
    tokens
}

/// Split `text` into the raw tokens, on the Unicode delimiters.
fn split_tokens(text: &str, english: bool) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut start: Option<usize> = None;
    for (offset, c) in text.char_indices() {
        if is_delimiter(c, english) {
            if let Some(begin) = start.take() {
                tokens.push(&text[begin..offset]);
            }
        } else if start.is_none() {
            start = Some(offset);
        }
    }
    if let Some(begin) = start {
        tokens.push(&text[begin..]);
    }
    tokens
}

/// Is `c` a delimiter?
///
/// The ASCII delimiters are the ASCII whitespace and the ASCII punctuation;
/// the apostrophe is a delimiter in every language but English. Above ASCII
/// the delimiter set is the Unicode whitespace plus the punctuation
/// categories `Pc, Pd, Pe, Pf, Pi, Ps, Po` (see the table below).
fn is_delimiter(c: char, english: bool) -> bool {
    if c.is_ascii() {
        // The generated property lists, with mongod's apostrophe exception:
        // English never splits on `'`, other languages do.
        if c == '\'' {
            return !english;
        }
        return matches!(
            c,
            '\t' | '\n'
                | '\x0B'
                | '\x0C'
                | '\r'
                | ' '
                | '!'
                | '"'
                | '#'
                | '$'
                | '%'
                | '&'
                | '('
                | ')'
                | '*'
                | '+'
                | ','
                | '-'
                | '.'
                | '/'
                | ':'
                | ';'
                | '<'
                | '='
                | '>'
                | '?'
                | '@'
                | '['
                | '\\'
                | ']'
                | '^'
                | '`'
                | '{'
                | '|'
                | '}'
                | '~'
        );
    }
    in_ranges(c as u32, NON_ASCII_DELIMITER_RANGES)
}

/// Is the code point inside one of the sorted ranges?
fn in_ranges(code_point: u32, ranges: &[(u32, u32)]) -> bool {
    ranges
        .binary_search_by(|&(start, end)| {
            if code_point < start {
                std::cmp::Ordering::Greater
            } else if code_point > end {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// Lower case `text`, with the Turkish casing rules when `turkish` is set.
fn to_lower(text: &str, turkish: bool) -> String {
    if !turkish {
        return text.to_lowercase();
    }
    let mut lower = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            // Turkish: I lower cases to the dotless i.
            'I' => lower.push('\u{0131}'),
            // Turkish: capital I with dot lower cases to i.
            '\u{0130}' => lower.push('i'),
            _ => lower.extend(c.to_lowercase()),
        }
    }
    lower
}

/// Remove the diacritics of `text` exactly like `mongod`'s case-folding
/// diacritic stripper does: each code point is looked up in
/// the generated diacritic map. A pure diacritic disappears, a mapped code
/// point is replaced by its stripped form, and an unmapped code point is
/// kept unchanged. (The map is generated from the Unicode decomposition
/// data; it also folds compatibility ideographs and ligatures.)
fn strip_diacritics(text: &str) -> String {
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

/// The Snowball stemmer of `language`, every language mongod 8.3 registers
/// has one (mongod calls `sb_stemmer_new(lang, "UTF_8")` for the canonical
/// name; probe 15 pinned each language's stems, including the negatives:
/// Dutch "huizen" does NOT stem to "huis", French "avions" not to "avion").
fn stemmer_for(language: &str) -> Option<Stemmer> {
    let algo = match canonical_language(language)? {
        "danish" => Algorithm::Danish,
        "dutch" => Algorithm::Dutch,
        "english" => Algorithm::English,
        "finnish" => Algorithm::Finnish,
        "french" => Algorithm::French,
        "german" => Algorithm::German,
        "hungarian" => Algorithm::Hungarian,
        "italian" => Algorithm::Italian,
        "norwegian" => Algorithm::Norwegian,
        "portuguese" => Algorithm::Portuguese,
        "romanian" => Algorithm::Romanian,
        "russian" => Algorithm::Russian,
        "spanish" => Algorithm::Spanish,
        "swedish" => Algorithm::Swedish,
        "turkish" => Algorithm::Turkish,
        _ => return None,
    };
    Some(Stemmer::create(algo))
}

/// Is `language` the English language?
fn is_english(language: &str) -> bool {
    canonical_language(language) == Some("english")
}

/// Is `language` the Turkish language?
fn is_turkish(language: &str) -> bool {
    canonical_language(language) == Some("turkish")
}

/// The canonical name of a language, `None` when it is not supported.
fn canonical_language(language: &str) -> Option<&'static str> {
    let lower = language.to_lowercase();
    Some(match lower.as_str() {
        "none" => "none",
        "da" | "danish" => "danish",
        "nl" | "dutch" => "dutch",
        "en" | "english" => "english",
        "fi" | "finnish" => "finnish",
        "fr" | "french" => "french",
        "de" | "german" => "german",
        "hu" | "hungarian" => "hungarian",
        "it" | "italian" => "italian",
        "nb" | "norwegian" => "norwegian",
        "pt" | "portuguese" => "portuguese",
        "ro" | "romanian" => "romanian",
        "ru" | "russian" => "russian",
        "es" | "spanish" => "spanish",
        "sv" | "swedish" => "swedish",
        "tr" | "turkish" => "turkish",
        _ => return None,
    })
}

/// Parse a `$search` string.
///
/// Mirrors mongod's full-text query parser: whitespace separates
/// the tokens, `-` negates the token that follows it and `"` delimits a
/// phrase.
fn parse_search(search: &str) -> ParsedSearch {
    let mut parsed = ParsedSearch {
        positive: String::new(),
        negative: String::new(),
        positive_phrases: Vec::new(),
        negative_phrases: Vec::new(),
    };

    let bytes = search.as_bytes();
    let mut pos = 0usize;
    let mut in_negation = false;
    let mut in_phrase = false;
    let mut quote_offset = 0usize;

    // `previous_white_space` tells whether the next token is preceded by
    // whitespace; the first token of a search counts as preceded, exactly
    // like in mongod's query parser.
    let mut previous_white_space = true;
    while pos < bytes.len() {
        // Whitespace separates the tokens. Note that mongod does not treat
        // the tab as whitespace in a query string.
        while pos < bytes.len() && is_query_whitespace(bytes[pos]) {
            pos += 1;
            previous_white_space = true;
        }
        if pos >= bytes.len() {
            break;
        }
        let token_white_space = previous_white_space;
        previous_white_space = false;

        let start = pos;
        let delimiter = matches!(bytes[pos], b'-' | b'"');
        if delimiter {
            pos += 1;
        } else {
            while pos < bytes.len()
                && !is_query_whitespace(bytes[pos])
                && !matches!(bytes[pos], b'-' | b'"')
            {
                pos += 1;
            }
        }
        let text = &search[start..pos];

        if delimiter {
            match text {
                "-" => {
                    // A negation only starts at a word boundary and never
                    // inside a phrase.
                    if !in_phrase && token_white_space {
                        in_negation = true;
                    }
                }
                _ => {
                    if in_phrase {
                        // The end of a phrase: the phrase is the raw text
                        // between the quotes.
                        let phrase_start = quote_offset + 1;
                        let phrase = &search[phrase_start..start];
                        if in_negation {
                            parsed.negative_phrases.push(phrase.to_string());
                        } else {
                            parsed.positive_phrases.push(phrase.to_string());
                        }
                        // The negation is not reset here: it lasts until the
                        // next whitespace.
                        in_phrase = false;
                    } else {
                        in_phrase = true;
                        // A "-" only negates a phrase when it is directly in
                        // front of it.
                        if in_negation && token_white_space {
                            in_negation = false;
                        }
                        quote_offset = start;
                    }
                }
            }
        } else if in_phrase && in_negation {
            // The words of a negated phrase are not terms.
        } else {
            // A negation only lasts until the next whitespace.
            if in_negation && token_white_space {
                in_negation = false;
            }
            if in_negation {
                parsed.negative.push_str(text);
                parsed.negative.push(' ');
            } else {
                parsed.positive.push_str(text);
                parsed.positive.push(' ');
            }
        }
    }

    parsed
}

/// Is `byte` whitespace in a query string?
fn is_query_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\n' | b'\x0B' | b'\x0C' | b'\r')
}

// The exact delimiter set mongod 8.3 uses (`gen_delimiter_list.py` over
// Unicode 8.0.0 PropList.txt): White_Space, Dash, Hyphen, Quotation_Mark,
// Terminal_Punctuation, Pattern_Syntax and STerm. ASCII is handled by the
// generated property table below, with the apostrophe removed for English.
static NON_ASCII_DELIMITER_RANGES: &[(u32, u32)] = &[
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
