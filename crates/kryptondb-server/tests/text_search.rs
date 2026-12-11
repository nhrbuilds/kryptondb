//! `$text` search semantics: the tokenizer, the Snowball stemmer, the
//! document side scoring formula of `mongod` and the query side matcher.
//!
//! Every expectation in this file is a value that a real `mongod` 8.3.9
//! produced (the scores were taken from `$meta: "textScore"` of a live
//! server); the scores of the generated corpus are recomputed here from the
//! formula of mongod's string-scoring v2 spec, without using the module
//! under test.

use std::collections::HashMap;

use bson::{doc, Bson, Document};
use kryptondb_core::text::{
    is_stop_word, is_supported_language, matches, parse_query, score, score_field, tokenize,
    TextIndexSpec, TextOptions,
};
use kryptondb_core::Engine;

/// A text index over a single field `t`.
fn spec() -> TextIndexSpec {
    TextIndexSpec {
        fields: vec!["t".to_string()],
        weights: vec![],
        default_language: "english".to_string(),
        language_override: None,
    }
}

/// The default (case and diacritic insensitive) options.
fn opts() -> TextOptions {
    TextOptions::default()
}

/// The score of one term of one field value.
fn term_score(value: &str, term: &str) -> f64 {
    score_field(value, "english", 1.0, opts())
        .into_iter()
        .find(|(name, _)| name == term)
        .map(|(_, score)| score)
        .unwrap_or(0.0)
}

// ---------------------------------------------------------------------------
// the scoring formula of mongod
// ---------------------------------------------------------------------------

/// The scores `mongod` reports for a single field value.
///
/// `mongod` scores a field value with
/// `coeff = 0.5 * count / numTokens + 0.5`, a frequency of
/// `1 + 1/2 + 1/4 + ...` and a boost of 1.1 when the whole value is the
/// term itself.
#[test]
fn document_side_scores_match_mongod() {
    assert_eq!(term_score("alpha", "alpha"), 1.1);
    assert_eq!(term_score("alpha alpha", "alpha"), 1.5);
    assert_eq!(term_score("alpha alpha alpha", "alpha"), 1.75);
    assert_eq!(
        term_score("alpha zeta eta theta iota kappa", "alpha"),
        0.5833333333333334
    );
    // The stop words "the" and "over" are not tokens, so the value has six
    // tokens and the coefficient is 0.5 * 1 / 6 + 0.5.
    assert_eq!(
        term_score("the quick brown fox jumps over the lazy dog", "fox"),
        0.5833333333333334
    );
}

/// The score of a whole document is the sum of the scores of its terms.
#[test]
fn document_scores_match_mongod() {
    let spec = spec();
    let doc = doc! { "t": "the quick brown fox jumps over the lazy dog" };

    let fox = parse_query("fox", "english", opts());
    assert!(matches(&doc, &spec, &fox));
    assert_eq!(score(&doc, &spec, &fox), 0.5833333333333334);

    let both = parse_query("fox dog", "english", opts());
    assert!(matches(&doc, &spec, &both));
    assert_eq!(score(&doc, &spec, &both), 1.1666666666666667);

    // A negated term rejects the document.
    let negated = parse_query("fox -dog", "english", opts());
    assert!(!matches(&doc, &spec, &negated));
    assert_eq!(score(&doc, &spec, &negated), 0.0);

    // A phrase scores like the terms it consists of.
    let phrase = parse_query("\"quick brown\"", "english", opts());
    assert!(matches(&doc, &spec, &phrase));
    assert_eq!(score(&doc, &spec, &phrase), 1.1666666666666667);
}

/// The boost of a field that is exactly the term is applied once, and the
/// scores of a term accumulate over the indexed fields.
#[test]
fn scores_accumulate_over_fields_and_use_the_weights() {
    let spec = TextIndexSpec {
        fields: vec!["t".to_string(), "u".to_string()],
        weights: vec![("t".to_string(), 5), ("u".to_string(), 2)],
        default_language: "english".to_string(),
        language_override: None,
    };
    let doc = doc! { "t": "alpha", "u": "alpha" };

    let query = parse_query("alpha", "english", opts());
    // t: 5 * 1 * 1.0 * 1.1, u: 2 * 1 * 1.0 * 1.1
    assert_eq!(score(&doc, &spec, &query), 5.5 + 2.2);
}

// ---------------------------------------------------------------------------
// the tokenizer
// ---------------------------------------------------------------------------

#[test]
fn tokens_are_split_on_punctuation_and_whitespace() {
    assert_eq!(
        tokenize("hello,world!", "english", opts()),
        ["hello", "world"]
    );
    // The hyphen is a delimiter; the underscore is not (Pattern_Syntax is
    // the ASCII punctuation except `_`), pinned by a live mongod probe.
    assert_eq!(
        tokenize("one-two_three", "english", opts()),
        ["one", "two_thre"]
    );
    assert_eq!(
        tokenize("one\ttwo\nthree", "english", opts()),
        ["one", "two", "three"]
    );
    assert_eq!(
        tokenize("  alpha  gamma  ", "english", opts()),
        ["alpha", "gamma"]
    );
}

/// The Unicode delimiter properties mongod generates: math symbols and
/// currency signs outside `Pattern_Syntax` behave differently, and the
/// diacritic map keeps `Mn` code points that are not `Diacritic`.
#[test]
fn unicode_delimiters_and_diacritics_match_mongod() {
    // `+` and `≤` carry Pattern_Syntax; `€` does not, so it stays inside the
    // token. All three were pinned against mongod 8.3.9.
    assert_eq!(tokenize("foo+bar", "english", opts()), ["foo", "bar"]);
    assert_eq!(
        tokenize("foo\u{2264}bar", "english", opts()),
        ["foo", "bar"]
    );
    assert_eq!(
        tokenize("foo\u{20ac}bar", "english", opts()),
        ["foo\u{20ac}bar"]
    );
    // A lone combining acute is a pure diacritic and disappears; the
    // Devanagari vowel sign U+093E is not a `Diacritic` and survives.
    assert_eq!(tokenize("cafe\u{301}", "english", opts()), ["cafe"]);
    assert_eq!(
        tokenize("\u{915}\u{93e}", "english", opts()),
        ["\u{915}\u{93e}"]
    );
}

/// The apostrophe only separates words outside of English.
#[test]
fn the_apostrophe_is_a_delimiter_outside_of_english() {
    assert_eq!(tokenize("cat's", "english", opts()), ["cat"]);
    assert_eq!(tokenize("cat's", "spanish", opts()), ["cat", "s"]);
}

#[test]
fn tokens_are_lower_cased_unless_the_index_is_case_sensitive() {
    assert_eq!(tokenize("Alpha", "english", opts()), ["alpha"]);
    let sensitive = TextOptions {
        case_sensitive: true,
        ..TextOptions::default()
    };
    assert_eq!(tokenize("Alpha", "english", sensitive), ["Alpha"]);
}

#[test]
fn diacritics_are_stripped_unless_the_index_is_diacritic_sensitive() {
    assert_eq!(tokenize("café", "english", opts()), ["cafe"]);
    let sensitive = TextOptions {
        diacritic_sensitive: true,
        ..TextOptions::default()
    };
    assert_eq!(tokenize("café", "english", sensitive), ["café"]);
}

#[test]
fn stop_words_are_removed() {
    assert_eq!(
        tokenize("the quick brown fox", "english", opts()),
        ["quick", "brown", "fox"]
    );
    assert!(is_stop_word("the", "english"));
    assert!(is_stop_word("THE", "english"));
    // Only the English list is embedded.
    assert!(!is_stop_word("the", "spanish"));
    assert!(!is_stop_word("fox", "english"));
}

#[test]
fn the_supported_languages_are_the_ones_of_mongod() {
    for language in [
        "none",
        "danish",
        "dutch",
        "english",
        "finnish",
        "french",
        "german",
        "hungarian",
        "italian",
        "norwegian",
        "portuguese",
        "romanian",
        "russian",
        "spanish",
        "swedish",
        "turkish",
    ] {
        assert!(is_supported_language(language), "{language}");
        assert!(
            is_supported_language(&language.to_uppercase()),
            "{language}"
        );
    }
    for alias in [
        "da", "nl", "en", "fi", "fr", "de", "hu", "it", "nb", "pt", "ro", "ru", "es", "sv", "tr",
    ] {
        assert!(is_supported_language(alias), "{alias}");
    }
    assert!(!is_supported_language("klingon"));
    assert!(!is_supported_language(""));
}

// ---------------------------------------------------------------------------
// the stemmer
// ---------------------------------------------------------------------------

#[test]
fn words_are_stemmed_the_way_mongod_stems_them() {
    // The Snowball (Porter2) stems, as libstemmer produces them.
    assert_eq!(tokenize("jumping", "english", opts()), ["jump"]);
    assert_eq!(tokenize("jumps", "english", opts()), ["jump"]);
    assert_eq!(tokenize("dogs", "english", opts()), ["dog"]);
    assert_eq!(tokenize("flies", "english", opts()), ["fli"]);
    assert_eq!(tokenize("ponies", "english", opts()), ["poni"]);
    assert_eq!(tokenize("generously", "english", opts()), ["generous"]);
    assert_eq!(tokenize("caresses", "english", opts()), ["caress"]);
}

#[test]
fn a_stemmed_word_matches_its_inflections() {
    let spec = spec();

    let jumping = doc! { "t": "jumping" };
    let jumps = parse_query("jumps", "english", opts());
    assert!(matches(&jumping, &spec, &jumps));
    assert_eq!(score(&jumping, &spec, &jumps), 1.0);

    let dogs = doc! { "t": "dogs" };
    let dog = parse_query("dog", "english", opts());
    assert!(matches(&dogs, &spec, &dog));
    // The boost of 1.1 is only given when the whole value is the term, and
    // the term of "dogs" is "dog".
    assert_eq!(score(&dogs, &spec, &dog), 1.0);

    // A word with another stem does not match.
    let other = doc! { "t": "careful" };
    assert!(!matches(&other, &spec, &dog));
}

// ---------------------------------------------------------------------------
// the query parser
// ---------------------------------------------------------------------------

#[test]
fn queries_are_split_into_terms_negations_and_phrases() {
    let query = parse_query("fox dog", "english", opts());
    assert_eq!(query.positive_terms, ["fox", "dog"]);
    assert!(query.negative_terms.is_empty());
    assert!(query.positive_phrases.is_empty());

    let query = parse_query("fox -dog", "english", opts());
    assert_eq!(query.positive_terms, ["fox"]);
    assert_eq!(query.negative_terms, ["dog"]);

    // A negation only lasts until the next whitespace.
    let query = parse_query("-dog fox", "english", opts());
    assert_eq!(query.positive_terms, ["fox"]);
    assert_eq!(query.negative_terms, ["dog"]);

    // "quick brown" is a phrase; its words are terms as well, exactly like
    // mongod's query parser feeds them into the term sentence.
    let query = parse_query("\"quick brown\"", "english", opts());
    assert_eq!(
        query.positive_phrases,
        [vec!["quick".to_string(), "brown".to_string()]]
    );
    assert_eq!(query.positive_terms, ["quick", "brown"]);

    // A negated phrase.
    let query = parse_query("fox -\"quick brown\"", "english", opts());
    assert_eq!(
        query.negative_phrases,
        [vec!["quick".to_string(), "brown".to_string()]]
    );
    assert_eq!(query.positive_terms, ["fox"]);

    // An empty search matches nothing.
    let query = parse_query("", "english", opts());
    assert!(query.positive_terms.is_empty());
    assert!(query.negative_terms.is_empty());
    assert!(query.positive_phrases.is_empty());
    assert!(query.negative_phrases.is_empty());
    let spec = spec();
    let doc = doc! { "t": "fox" };
    assert!(!matches(&doc, &spec, &query));
    assert_eq!(score(&doc, &spec, &query), 0.0);

    // A search of stop words only matches nothing either.
    let query = parse_query("the", "english", opts());
    assert!(query.positive_terms.is_empty());
    assert!(!matches(&doc, &spec, &query));
}

// ---------------------------------------------------------------------------
// the matcher
// ---------------------------------------------------------------------------

#[test]
fn a_phrase_has_to_appear_in_one_field_value() {
    let spec = spec();

    let doc = doc! { "t": "the quick brown fox" };
    assert!(matches(
        &doc,
        &spec,
        &parse_query("\"quick brown\"", "english", opts())
    ));
    // The words are not consecutive.
    assert!(!matches(
        &doc,
        &spec,
        &parse_query("\"brown quick\"", "english", opts())
    ));
    // A phrase that is not in the document at all.
    assert!(!matches(
        &doc,
        &spec,
        &parse_query("\"lazy dog\"", "english", opts())
    ));
}

#[test]
fn a_document_without_a_positive_term_does_not_match() {
    let spec = spec();
    let doc = doc! { "t": "a slow green turtle sleeps" };
    assert!(!matches(
        &doc,
        &spec,
        &parse_query("fox", "english", opts())
    ));
    // Only a negated term: nothing can match.
    assert!(!matches(
        &doc,
        &spec,
        &parse_query("-fox", "english", opts())
    ));
}

#[test]
fn every_array_element_is_scored_on_its_own() {
    let spec = spec();
    let doc = doc! { "t": ["alpha beta", "gamma delta"] };
    let query = parse_query("alpha gamma", "english", opts());
    assert!(matches(&doc, &spec, &query));
    // alpha: 0.5 * 1 / 2 + 0.5, gamma: the same, in the second element.
    assert_eq!(score(&doc, &spec, &query), 0.75 + 0.75);
}

#[test]
fn a_non_string_value_contributes_nothing() {
    let spec = spec();
    let doc = doc! { "t": 42 };
    let query = parse_query("alpha", "english", opts());
    assert!(!matches(&doc, &spec, &query));
    assert_eq!(score(&doc, &spec, &query), 0.0);
}

#[test]
fn the_language_override_wins_over_the_index_default() {
    let spec = TextIndexSpec {
        fields: vec!["t".to_string()],
        weights: vec![],
        default_language: "english".to_string(),
        language_override: Some("lang".to_string()),
    };

    let doc = doc! { "t": "ratones", "lang": "spanish" };
    assert_eq!(
        kryptondb_core::text::document_language(&doc, &spec),
        "spanish"
    );
    // The Spanish stem of "ratones" is "raton".
    assert!(matches(
        &doc,
        &spec,
        &parse_query("raton", "english", opts())
    ));
    // The English stem of "ratones" is "raton" as well, but the English
    // stem of "running" is "run" while the Spanish one is "running".
    let doc = doc! { "t": "running", "lang": "spanish" };
    assert!(!matches(
        &doc,
        &spec,
        &parse_query("running", "english", opts())
    ));
}

// ---------------------------------------------------------------------------
// the corpus test
// ---------------------------------------------------------------------------

/// The vocabulary of the generated corpus. Every word is its own Snowball
/// stem, so the expected scores can be computed without a stemmer.
const VOCABULARY: &[&str] = &[
    "alpha", "beta", "gamma", "delta", "fox", "dog", "cat", "tree", "sky", "car", "bus", "cup",
    "hat", "map", "pen", "sun", "owl", "bee", "ant", "log", "ice", "oak", "elm", "fig", "nut",
    "pig", "rat", "yak", "ape", "bee",
];

/// The stop words that the corpus contains.
const CORPUS_STOP_WORDS: &[&str] = &["the", "of", "and", "over", "with"];

/// A deterministic linear congruential generator.
struct Lcg(u64);

impl Lcg {
    fn new(seed: u64) -> Self {
        Lcg(seed)
    }

    /// The next value, taken from the high bits of the state.
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    /// A value below `bound`.
    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
}

/// The document side score of one field value, written from the formula of
/// mongod's string-scoring v2 spec without using the module under test.
fn independent_value_score(value: &str, weight: f64) -> Vec<(String, f64)> {
    let tokens: Vec<String> = value
        .split_whitespace()
        .map(|token| token.to_lowercase())
        .filter(|token| !CORPUS_STOP_WORDS.contains(&token.as_str()))
        .collect();
    let num_tokens = tokens.len();
    if num_tokens == 0 {
        return Vec::new();
    }

    let mut order: Vec<String> = Vec::new();
    let mut stats: HashMap<String, (u32, f64, f64)> = HashMap::new();
    for token in &tokens {
        let slot = match stats.get(token) {
            Some(_) => order.iter().position(|term| term == token).unwrap(),
            None => {
                order.push(token.clone());
                stats.insert(token.clone(), (0, 0.0, 0.0));
                order.len() - 1
            }
        };
        let entry = stats.get_mut(&order[slot]).unwrap();
        if entry.1 != 0.0 {
            entry.1 *= 2.0;
        } else {
            entry.1 = 1.0;
        }
        entry.0 += 1;
        entry.2 += 1.0 / entry.1;
    }

    let mut scored = Vec::new();
    for term in &order {
        let (count, _, freq) = stats[term];
        let coeff = 0.5 * (count as f64) / (num_tokens as f64) + 0.5;
        let adjustment = if value.eq_ignore_ascii_case(term) {
            1.1
        } else {
            1.0
        };
        scored.push((term.clone(), weight * freq * coeff * adjustment));
    }
    scored
}

/// The score of a document, computed independently of the module.
fn independent_score(doc: &Document, fields: &[(&str, f64)], terms: &[&str]) -> f64 {
    let mut scores: HashMap<String, f64> = HashMap::new();
    for (field, weight) in fields {
        for value in string_values(doc, field) {
            for (term, contribution) in independent_value_score(&value, *weight) {
                *scores.entry(term).or_insert(0.0) += contribution;
            }
        }
    }
    let mut terms: Vec<&str> = terms.to_vec();
    terms.sort_unstable();
    terms
        .iter()
        .map(|term| scores.get(*term).copied().unwrap_or(0.0))
        .sum()
}

/// The string values of a field, arrays included.
fn string_values(doc: &Document, field: &str) -> Vec<String> {
    let mut values = Vec::new();
    match doc.get(field) {
        Some(Bson::String(text)) => values.push(text.clone()),
        Some(Bson::Array(items)) => {
            for item in items {
                if let Bson::String(text) = item {
                    values.push(text.clone());
                }
            }
        }
        _ => {}
    }
    values
}

/// The corpus: 3000 documents with a body and a title.
fn corpus(count: usize) -> Vec<Document> {
    let mut random = Lcg::new(0x5eed_1234_9abc_def0);
    let mut docs = Vec::with_capacity(count);
    for id in 0..count {
        let body_len = 6 + random.below(13);
        let title_len = 2 + random.below(4);
        let mut body = Vec::with_capacity(body_len);
        for _ in 0..body_len {
            body.push(VOCABULARY[random.below(VOCABULARY.len())]);
        }
        let mut title = Vec::with_capacity(title_len);
        for _ in 0..title_len {
            title.push(VOCABULARY[random.below(VOCABULARY.len())]);
        }
        // Every seventh document carries a stop word.
        if id % 7 == 0 {
            body.push(CORPUS_STOP_WORDS[id % CORPUS_STOP_WORDS.len()]);
        }
        docs.push(doc! {
            "_id": id as i32,
            "body": body.join(" "),
            "title": title.join(" "),
        });
    }
    docs
}

/// The scores of a corpus, ranked the way `mongod` ranks them.
#[test]
fn the_ranking_of_a_generated_corpus_matches_mongod() {
    let engine = Engine::new();
    let docs = corpus(3000);
    engine
        .insert_documents("t", "corpus", docs.clone())
        .expect("the corpus is inserted");

    // The documents are read back from the engine, so the test also covers
    // the storage of the corpus.
    let stored = engine
        .find_all_documents("t", "corpus", None)
        .expect("the corpus is readable");
    assert_eq!(stored.len(), 3000);

    let spec = TextIndexSpec {
        fields: vec!["body".to_string(), "title".to_string()],
        weights: vec![("title".to_string(), 3)],
        default_language: "english".to_string(),
        language_override: None,
    };
    let fields = [("body", 1.0), ("title", 3.0)];
    let terms = ["fox", "dog"];

    let query = parse_query("fox dog", "english", opts());
    assert_eq!(query.positive_terms, ["fox", "dog"]);

    let mut expected: Vec<(f64, i32)> = stored
        .iter()
        .map(|doc| {
            (
                independent_score(doc, &fields, &terms),
                doc.get_i32("_id").unwrap_or_default(),
            )
        })
        .filter(|(score, _)| *score > 0.0)
        .collect();
    expected.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());

    let mut actual: Vec<(f64, i32)> = stored
        .iter()
        .map(|doc| {
            (
                score(doc, &spec, &query),
                doc.get_i32("_id").unwrap_or_default(),
            )
        })
        .filter(|(score, _)| *score > 0.0)
        .collect();
    actual.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());

    assert_eq!(actual.len(), expected.len());
    assert!(
        expected.len() > 100,
        "the corpus is too small to be meaningful"
    );
    for (rank, (actual, expected)) in actual.iter().zip(expected.iter()).enumerate() {
        assert_eq!(
            actual.0, expected.0,
            "the score of rank {rank} differs (document {})",
            actual.1
        );
    }

    // The three best documents are the ones with the highest score.
    let best = actual[0];
    let expected_best = expected[0];
    assert_eq!(best.0, expected_best.0);
    assert_eq!(best.1, expected_best.1);
}

/// The ranking of a corpus that is filtered by a negated term.
#[test]
fn a_negated_term_removes_documents_from_a_corpus() {
    let engine = Engine::new();
    let docs = corpus(500);
    engine
        .insert_documents("t", "corpus", docs.clone())
        .expect("the corpus is inserted");
    let stored = engine
        .find_all_documents("t", "corpus", None)
        .expect("the corpus is readable");

    let spec = TextIndexSpec {
        fields: vec!["body".to_string(), "title".to_string()],
        weights: vec![("title".to_string(), 3)],
        default_language: "english".to_string(),
        language_override: None,
    };
    let fields = [("body", 1.0), ("title", 3.0)];

    let query = parse_query("fox -dog", "english", opts());
    let expected: Vec<f64> = stored
        .iter()
        .map(|doc| {
            let mut value = independent_score(doc, &fields, &["fox"]);
            if independent_score(doc, &fields, &["dog"]) > 0.0 {
                value = 0.0;
            }
            value
        })
        .filter(|score| *score > 0.0)
        .collect();
    let actual: Vec<f64> = stored
        .iter()
        .map(|doc| score(doc, &spec, &query))
        .filter(|score| *score > 0.0)
        .collect();

    assert_eq!(actual.len(), expected.len());
    let mut actual_sorted = actual.clone();
    let mut expected_sorted = expected.clone();
    actual_sorted.sort_by(|a, b| b.partial_cmp(a).unwrap());
    expected_sorted.sort_by(|a, b| b.partial_cmp(a).unwrap());
    assert_eq!(actual_sorted, expected_sorted);
}

// ---------------------------------------------------------------------------
// the server layer
// ---------------------------------------------------------------------------

/// The `$text` search through the wire protocol.
#[test]
fn text_search_through_the_router() {
    use kryptondb_protocol::OpMsg;
    use kryptondb_server::Router;
    use std::sync::Arc;

    let engine = Arc::new(Engine::new());
    let router = Router::new(engine);
    let reply = router
        .handle(OpMsg::with_body(
            doc! {
                "insert": "c",
                "documents": [
                    { "_id": 1, "t": "the quick brown fox" },
                    { "_id": 2, "t": "a slow green turtle" },
                ],
                "$db": "t",
            },
            1,
            0,
        ))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");

    let reply = router
        .handle(OpMsg::with_body(
            doc! {
                "createIndexes": "c",
                "indexes": [{ "key": { "t": "text" }, "name": "t_text" }],
                "$db": "t",
            },
            1,
            0,
        ))
        .body;
    assert_eq!(reply.get("ok"), Some(&Bson::Double(1.0)), "{reply:?}");

    let reply = router
        .handle(OpMsg::with_body(
            doc! {
                "find": "c",
                "filter": { "$text": { "$search": "fox" } },
                "$db": "t",
            },
            1,
            0,
        ))
        .body;
    let batch = reply
        .get_document("cursor")
        .ok()
        .and_then(|cursor| cursor.get_array("firstBatch").ok())
        .expect("a cursor");
    assert_eq!(batch.len(), 1, "{reply:?}");
}

// ------------------------------------------------ mongod 8.3 language set ---

fn op(body: Document) -> kryptondb_protocol::OpMsg {
    kryptondb_protocol::OpMsg::with_body(body, 1, 0)
}

fn router() -> kryptondb_server::Router {
    kryptondb_server::Router::new(std::sync::Arc::new(Engine::new()))
}
// Probes 15/15b/15c against live mongod 8.3.9 (:27099). mongod registers
// "none" plus 15 languages with 2-letter aliases (norwegian's alias is "nb";
// "no" is V1-only). arabic/persian are NOT valid, the "17 languages" figure
// was wrong; the surface is exactly these 15.

// Snowball stems, pinned against live mongod. The NEGATIVE pins matter as
// much as the positives: they prove the stemmer matches mongod's libstemmer
// exactly, not just approximately.
#[test]
fn per_language_stem_vectors_match_mongod() {
    // (language, inflected doc word, searched word, does mongod match them?)
    // Every row is a probe-15 result against live mongod 8.3.9. The
    // NEGATIVE pins matter as much as the positives: they prove the stemmer
    // matches mongod's libstemmer exactly, not just approximately.
    let cases: &[(&str, &str, &str, bool)] = &[
        ("danish", "huse", "hus", true),
        ("danish", "spiser", "spise", true),
        ("danish", "husene", "hus", true),
        ("dutch", "huizen", "huis", false),
        ("dutch", "draait", "draai", false),
        ("dutch", "lopen", "loop", true),
        ("finnish", "talossa", "talo", true),
        ("finnish", "talot", "talo", true),
        ("finnish", "kirjassa", "kirja", true),
        ("french", "avions", "avion", false),
        ("french", "églises", "église", true),
        ("french", "couraient", "courir", true),
        ("german", "häuser", "haus", true),
        ("german", "waldes", "wald", true),
        ("german", "bäume", "baum", true),
        ("hungarian", "házak", "ház", true),
        ("hungarian", "könyvek", "könyv", true),
        ("italian", "case", "casa", true),
        ("italian", "cieli", "cielo", true),
        ("italian", "libri", "libro", true),
        ("norwegian", "husene", "hus", true),
        ("norwegian", "bokser", "boks", true),
        ("norwegian", "leser", "lese", true),
        ("portuguese", "pedras", "pedra", true),
        ("portuguese", "meninos", "menino", true),
        ("portuguese", "corriam", "correr", true),
        ("romanian", "pâini", "pâine", true),
        ("romanian", "copacilor", "copac", true),
        ("romanian", "casați", "casa", false),
        ("russian", "книги", "книга", true),
        ("russian", "книг", "книга", true),
        ("russian", "столы", "стол", true),
        ("spanish", "casas", "casa", true),
        ("spanish", "niños", "niño", true),
        ("spanish", "corriendo", "correr", true),
        ("swedish", "husen", "hus", true),
        ("swedish", "blommor", "blomma", true),
        ("swedish", "läser", "läsa", true),
        ("turkish", "kitaplar", "kitap", true),
        ("turkish", "evler", "ev", true),
        ("turkish", "arabalar", "araba", false),
    ];
    for (lang, inflected, base, should_match) in cases {
        let router = seed_text_index(lang);
        router.handle(op(doc! {
            "insert": "c", "documents": [{ "_id": 1, "t": inflected }], "$db": "t",
        }));
        let hits = search_count(&router, base);
        assert_eq!(
            hits,
            usize::from(*should_match),
            "{lang}: searching '{base}' against doc '{inflected}'"
        );
    }
}

fn seed_text_index(default_language: &str) -> kryptondb_server::Router {
    let router = router();
    router.handle(op(doc! { "create": "c", "$db": "t" }));
    let reply = router.handle(op(doc! {
        "createIndexes": "c",
        "indexes": [{ "key": { "t": "text" }, "name": "tx",
                      "default_language": default_language }],
        "$db": "t",
    }));
    assert_eq!(
        reply.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        reply.body
    );
    router
}

fn search_count(router: &kryptondb_server::Router, term: &str) -> usize {
    let reply = router.handle(op(doc! {
        "find": "c", "filter": { "$text": { "$search": term } }, "$db": "t",
    }));
    reply
        .body
        .get_document("cursor")
        .unwrap()
        .get_array("firstBatch")
        .unwrap()
        .len()
}

// Every language drops its own stop words (probe 15d: searching the stop
// word alone hits nothing; the real word beside it hits).
#[test]
fn per_language_stop_words_are_dropped() {
    let cases: &[(&str, &str)] = &[
        ("danish", "og"),
        ("dutch", "de"),
        ("finnish", "ja"),
        ("french", "le"),
        ("german", "der"),
        ("hungarian", "és"),
        ("italian", "di"),
        ("norwegian", "og"),
        ("portuguese", "de"),
        ("russian", "и"),
        ("spanish", "el"),
        ("swedish", "och"),
        ("turkish", "ve"),
        // mongod's romanian list has no "și" (probe 15d: it matched),
        // so nothing is dropped here, pinned as-is.
    ];
    for (lang, stop) in cases {
        let router = seed_text_index(lang);
        router.handle(op(doc! {
            "insert": "c",
            "documents": [{ "_id": 1, "t": format!("{stop} zebra") }],
            "$db": "t",
        }));
        assert_eq!(
            search_count(&router, stop),
            0,
            "{lang}: '{stop}' is a stop word"
        );
        assert_eq!(
            search_count(&router, "zebra"),
            1,
            "{lang}: 'zebra' is indexed"
        );
    }
    // …and mongod's romanian list indeed does NOT contain "și".
    let router = seed_text_index("romanian");
    router.handle(op(doc! {
        "insert": "c", "documents": [{ "_id": 1, "t": "și zebra" }], "$db": "t",
    }));
    assert_eq!(
        search_count(&router, "și"),
        1,
        "romanian keeps 'și' indexed"
    );
}

// arabic and persian are not registered on text index version 2/3: the
// default_language is rejected with mongod's fixed-echo shape (code 67), a
// bad language_override is rejected per document at INSERT time (17262), a
// non-string override is 17261, and $language at query time is code 2.
#[test]
fn unsupported_languages_follow_mongod() {
    let router = router();
    // mongod allows ONE text index per collection, so every case gets its own.
    router.handle(op(doc! { "create": "c", "$db": "t" }));
    let reply = router.handle(op(doc! {
        "createIndexes": "c",
        "indexes": [{ "key": { "t": "text" }, "name": "tx",
                      "default_language": "arabic" }],
        "$db": "t",
    }));
    assert_eq!(
        reply.body.get("code").and_then(|v| v.as_i32()),
        Some(67),
        "{:?}",
        reply.body
    );
    assert_eq!(
        reply.body.get_str("errmsg").ok(),
        Some("Error in specification { key: { t: \"text\" }, name: \"tx\", default_language: \"arabic\", v: 2 } :: caused by :: default_language is not valid"),
        "{:?}",
        reply.body
    );
    // The norwegian alias is "nb"; "no" is version-1 only (own collections,
    // one text index per collection).
    router.handle(op(doc! { "create": "c_no", "$db": "t" }));
    let reply = router.handle(op(doc! {
        "createIndexes": "c_no",
        "indexes": [{ "key": { "t": "text" }, "name": "tx",
                      "default_language": "no" }],
        "$db": "t",
    }));
    assert_eq!(reply.body.get("code").and_then(|v| v.as_i32()), Some(67));
    router.handle(op(doc! { "create": "c_nb", "$db": "t" }));
    let reply = router.handle(op(doc! {
        "createIndexes": "c_nb",
        "indexes": [{ "key": { "t": "text" }, "name": "tx",
                      "default_language": "nb" }],
        "$db": "t",
    }));
    assert_eq!(
        reply.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        reply.body
    );
    // language_override: unsupported values fail the INSERT (probed 15c).
    router.handle(op(doc! { "create": "ov", "$db": "t" }));
    let reply = router.handle(op(doc! {
        "createIndexes": "ov",
        "indexes": [{ "key": { "t": "text" }, "name": "tx",
                      "language_override": "lang" }],
        "$db": "t",
    }));
    assert_eq!(
        reply.body.get("ok"),
        Some(&Bson::Double(1.0)),
        "{:?}",
        reply.body
    );
    let reply = router.handle(op(doc! {
        "insert": "ov",
        "documents": [{ "_id": 1, "t": "a" }, { "_id": 2, "t": "b", "lang": "klingon" },
                      { "_id": 3, "t": "c" }],
        "ordered": false, "$db": "t",
    }));
    let errs = reply.body.get_array("writeErrors").unwrap().clone();
    assert_eq!(errs.len(), 1, "{:?}", reply.body);
    let err = errs[0].as_document().unwrap();
    assert_eq!(err.get_i32("code").ok(), Some(17262));
    assert_eq!(
        err.get_str("errmsg").ok(),
        Some("language override unsupported: klingon")
    );
    // A non-string override value is 17261.
    let reply = router.handle(op(doc! {
        "insert": "ov", "documents": [{ "_id": 4, "t": "d", "lang": 5 }], "$db": "t",
    }));
    let errs = reply.body.get_array("writeErrors").unwrap().clone();
    assert_eq!(errs.len(), 1, "{:?}", reply.body);
    let err = errs[0].as_document().unwrap();
    assert_eq!(err.get_i32("code").ok(), Some(17261));
    assert_eq!(
        err.get_str("errmsg").ok(),
        Some("found language override field in document with non-string type")
    );
    // $language at query time: code 2 with mongod's message.
    router.handle(op(doc! { "create": "q", "$db": "t" }));
    router.handle(op(doc! {
        "createIndexes": "q",
        "indexes": [{ "key": { "t": "text" }, "name": "tx" }], "$db": "t",
    }));
    router.handle(op(doc! {
        "insert": "q", "documents": [{ "_id": 5, "t": "zebra" }], "$db": "t",
    }));
    let reply = router.handle(op(doc! {
        "find": "q",
        "filter": { "$text": { "$search": "zebra", "$language": "arabic" } },
        "$db": "t",
    }));
    assert_eq!(
        reply.body.get("code").and_then(|v| v.as_i32()),
        Some(2),
        "{:?}",
        reply.body
    );
    assert_eq!(
        reply.body.get_str("errmsg").ok(),
        Some("unsupported language: \"arabic\" for text index version 3")
    );
}
