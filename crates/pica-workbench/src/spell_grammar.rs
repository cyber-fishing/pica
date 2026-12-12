//! Pure-Rust offline English spelling and deterministic grammar linter over
//! CST-extracted prose spans (`pica_markdown::extract_block_spell_ranges`).
//!
//! Strictly consumes plain-text natural-language spans extracted from Pica's
//! single lossless CST — never invokes a second Markdown parser or regex
//! preprocessor.

use std::collections::BTreeSet;
use std::ops::Range;

use pica_markdown::{
    is_code_like_identifier, is_ignorable_token, should_silence_non_english_prose,
};

use crate::spell_dict::{EnglishLexicon, apply_word_casing};

/// Category of an offline or OS spell/grammar diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SpellDiagKind {
    /// Unknown or misspelled word.
    Spelling,
    /// Deterministic English grammar, usage, or punctuation issue.
    Grammar,
}

/// Engine layer that emitted a [`SpellDiagnostic`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SpellDiagSource {
    /// Layer 1: operating-system native spellchecker (`rune::spell` on macOS/Windows).
    System,
    /// Layer 2: Pica's pure-Rust offline English spell & grammar engine.
    OfflineEngine,
}

/// A single non-blocking spell or grammar diagnostic anchored in document UTF-8
/// byte coordinates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpellDiagnostic {
    /// Zero-based index of the top-level CST block containing `range`.
    pub block_index: usize,
    /// Document UTF-8 byte range of the flagged word or phrase.
    pub range: Range<usize>,
    /// Exact source text at `range` (used by revision-fenced `replace_spell_range`).
    pub matched_text: String,
    /// Spelling vs grammar category.
    pub kind: SpellDiagKind,
    /// Engine layer that produced this diagnostic.
    pub source: SpellDiagSource,
    /// Stable rule identifier (e.g. `"spelling"`, `"repeated_word"`, `"indefinite_article"`).
    pub rule_id: &'static str,
    /// Human-readable diagnostic explanation.
    pub message: String,
    /// Ordered one-click replacement suggestions (best first).
    pub suggestions: Vec<String>,
}

#[derive(Clone, Debug)]
struct WordToken<'a> {
    start: usize,
    end: usize,
    raw: &'a str,
    lower: String,
    at_sentence_start: bool,
    after_sentence_punct: bool,
}

/// Common English abbreviations whose trailing period does NOT end a sentence.
const NON_SENTENCE_ABBREVS: &[&str] = &[
    "approx", "dept", "dr", "e.g", "ed", "etc", "fig", "i.e", "inc", "jr", "ltd", "mr", "mrs",
    "ms", "no", "prof", "sr", "st", "vol", "vs",
];

/// Legitimate consecutive word pairs that should not be flagged as accidental
/// repetitions.
const ALLOWED_REPEATED_WORDS: &[&str] = &["had", "that", "buffalo", "blah", "ha", "bye"];

/// Silent-`h` prefixes that take `"an"` in all standard dialects.
const SILENT_H_PREFIXES: &[&str] = &["heir", "honest", "honor", "honour", "hour"];

/// Vowel-letter prefixes pronounced with a consonant `/ju:/` or `/w/` onset
/// (therefore taking `"a"` rather than `"an"`).
const CONSONANT_SOUND_VOWEL_PREFIXES: &[&str] = &[
    "eu", "once", "one", "ouija", "ubiquit", "ukulel", "unifi", "uniform", "unify", "unilat",
    "union", "uniqu", "unison", "unit", "univers", "unix", "urani", "urethr", "urin", "usab",
    "usag", "use", "usual", "usurp", "utensil", "uter", "util", "utopi",
];

/// Common all-caps technical acronyms whose spoken initial sound is
/// unambiguous (`true` = vowel sound -> `"an"`, `false` = consonant sound -> `"a"`).
#[rustfmt::skip]
const ACRONYM_EXPECTS_AN: &[(&str, bool)] = &[
    ("API", true), ("AST", true), ("CLI", false), ("CPU", false), ("CST", false), ("GPU", false),
    ("HTML", true), ("HTTP", true), ("HTTPS", true), ("IDE", true), ("IME", true), ("IPC", true),
    ("JSON", false), ("LLM", true), ("LRU", true), ("MCP", true), ("NDA", true), ("PDF", false),
    ("PNG", false), ("RFC", true), ("RPC", true), ("SDK", true), ("SSH", true), ("SVG", true),
    ("TOML", false), ("UI", false), ("URI", false), ("URL", false), ("UTF", false),
    ("UUID", false), ("UX", false), ("WASM", false), ("XML", true), ("YAML", false),
];

/// Single-word informal/nonstandard contractions & typos mapped directly to
/// grammar suggestions.
#[rustfmt::skip]
const SINGLE_WORD_GRAMMAR: &[(&str, &str, &str)] = &[
    ("alot", "a lot", "Write \"a lot\" as two words."),
    ("arent", "aren't", "Missing apostrophe in contraction."),
    ("couldnt", "couldn't", "Missing apostrophe in contraction."),
    ("didnt", "didn't", "Missing apostrophe in contraction."),
    ("doesnt", "doesn't", "Missing apostrophe in contraction."),
    ("dont", "don't", "Missing apostrophe in contraction."),
    ("hadnt", "hadn't", "Missing apostrophe in contraction."),
    ("hasnt", "hasn't", "Missing apostrophe in contraction."),
    ("havent", "haven't", "Missing apostrophe in contraction."),
    ("irregardless", "regardless", "Use \"regardless\" instead of \"irregardless\"."),
    ("isnt", "isn't", "Missing apostrophe in contraction."),
    ("shouldnt", "shouldn't", "Missing apostrophe in contraction."),
    ("wasnt", "wasn't", "Missing apostrophe in contraction."),
    ("werent", "weren't", "Missing apostrophe in contraction."),
    ("wouldnt", "wouldn't", "Missing apostrophe in contraction."),
];

/// Multi-word deterministic grammar phrases `(words, replacements, message)`.
#[rustfmt::skip]
const MULTI_WORD_GRAMMAR: &[(&[&str], &[&str], &str)] = &[
    (&["could", "of"], &["could have"], "Use \"could have\" instead of \"could of\"."),
    (&["should", "of"], &["should have"], "Use \"should have\" instead of \"should of\"."),
    (&["would", "of"], &["would have"], "Use \"would have\" instead of \"would of\"."),
    (&["must", "of"], &["must have"], "Use \"must have\" instead of \"must of\"."),
    (&["might", "of"], &["might have"], "Use \"might have\" instead of \"might of\"."),
    (&["in", "regards", "to"], &["with regard to", "regarding"], "Use \"with regard to\" or \"regarding\" instead of \"in regards to\"."),
    (&["with", "regards", "to"], &["with regard to", "regarding"], "Use \"with regard to\" or \"regarding\" instead of \"with regards to\"."),
    (&["for", "all", "intensive", "purposes"], &["for all intents and purposes"], "Did you mean \"for all intents and purposes\"?"),
    (&["each", "others"], &["each other's"], "Use possessive \"each other's\"."),
    (&["it's", "own"], &["its own"], "Use possessive \"its own\" without an apostrophe."),
    (&["there", "is", "many"], &["there are many"], "Use plural verb \"there are many\"."),
    (&["there", "is", "several"], &["there are several"], "Use plural verb \"there are several\"."),
];

/// Runs offline English spelling and optional deterministic grammar checks on a
/// single CST-extracted prose span (`span_text` located at `span_doc_start`).
#[must_use]
pub fn check_prose_span(
    block_index: usize,
    span_doc_start: usize,
    span_text: &str,
    include_grammar: bool,
    user_words: &BTreeSet<String>,
    extra_words: &BTreeSet<String>,
) -> Vec<SpellDiagnostic> {
    if span_text.trim().is_empty() || should_silence_non_english_prose(span_text) {
        return Vec::new();
    }

    let lexicon = EnglishLexicon::shared();
    let tokens = tokenize_prose_words(span_text);
    let mut diags: Vec<SpellDiagnostic> = Vec::new();

    if include_grammar {
        check_double_punctuation(block_index, span_doc_start, span_text, &mut diags);
        check_multi_word_grammar(block_index, span_doc_start, span_text, &tokens, &mut diags);
        check_repeated_words(block_index, span_doc_start, span_text, &tokens, &mut diags);
        check_indefinite_articles(block_index, span_doc_start, span_text, &tokens, &mut diags);
        check_single_word_grammar(block_index, span_doc_start, &tokens, &mut diags);
        check_sentence_capitalization(block_index, span_doc_start, &tokens, lexicon, &mut diags);
    }

    check_spelling(
        block_index,
        span_doc_start,
        &tokens,
        lexicon,
        user_words,
        extra_words,
        &mut diags,
    );

    diags.sort_by_key(|d| (d.range.start, d.range.end));
    dedup_non_overlapping(diags)
}

fn tokenize_prose_words(text: &str) -> Vec<WordToken<'_>> {
    let mut tokens = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0_usize;
    let mut at_sentence_start = true;
    let mut after_sentence_punct = false;

    while i < bytes.len() {
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        if !ch.is_ascii_alphabetic() {
            if matches!(ch, '.' | '!' | '?') {
                // Only treat `.` as sentence terminator if not immediately
                // following a known abbreviation or single-letter initial.
                let is_abbrev = ch == '.'
                    && tokens.last().is_some_and(|prev: &WordToken<'_>| {
                        prev.end == i
                            && (prev.lower.len() == 1
                                || NON_SENTENCE_ABBREVS
                                    .binary_search(&prev.lower.as_str())
                                    .is_ok())
                    });
                if !is_abbrev {
                    at_sentence_start = true;
                    after_sentence_punct = true;
                }
            } else if ch == '\n' {
                at_sentence_start = true;
                after_sentence_punct = false;
            }
            i += ch.len_utf8();
            continue;
        }

        let start = i;
        while i < bytes.len() {
            let b = bytes[i];
            if b.is_ascii_alphanumeric() || matches!(b, b'\'' | b'-') {
                i += 1;
            } else if text[i..].starts_with('\u{2019}') {
                // Curly apostrophe inside contractions (`don’t`).
                i += '\u{2019}'.len_utf8();
            } else {
                break;
            }
        }
        // Trim trailing punctuation like `word'` or `word-`.
        let mut end = i;
        while end > start {
            if bytes[end - 1] == b'\'' || bytes[end - 1] == b'-' {
                end -= 1;
            } else if text[start..end].ends_with('\u{2019}') {
                end -= '\u{2019}'.len_utf8();
            } else {
                break;
            }
        }
        if end > start {
            let raw = &text[start..end];
            let lower = raw.replace('\u{2019}', "'").to_ascii_lowercase();
            tokens.push(WordToken {
                start,
                end,
                raw,
                lower,
                at_sentence_start,
                after_sentence_punct,
            });
            at_sentence_start = false;
            after_sentence_punct = false;
        }
    }
    tokens
}

fn is_plain_gap(span_text: &str, left_end: usize, right_start: usize) -> bool {
    let Some(gap) = span_text.get(left_end..right_start) else {
        return false;
    };
    !gap.is_empty() && gap.bytes().all(|b| matches!(b, b' ' | b'\t'))
}

fn check_double_punctuation(
    block_index: usize,
    doc_start: usize,
    text: &str,
    out: &mut Vec<SpellDiagnostic>,
) {
    let bytes = text.as_bytes();
    let mut i = 0_usize;
    while i + 1 < bytes.len() {
        if (bytes[i] == b',' && bytes[i + 1] == b',') || (bytes[i] == b';' && bytes[i + 1] == b';')
        {
            let ch = char::from(bytes[i]);
            let start = i;
            while i < bytes.len() && bytes[i] == bytes[start] {
                i += 1;
            }
            let matched = text[start..i].to_owned();
            out.push(SpellDiagnostic {
                block_index,
                range: (doc_start + start)..(doc_start + i),
                matched_text: matched,
                kind: SpellDiagKind::Grammar,
                source: SpellDiagSource::OfflineEngine,
                rule_id: "double_punctuation",
                message: format!("Repeated punctuation \"{ch}{ch}\"."),
                suggestions: vec![ch.to_string()],
            });
        } else {
            i += 1;
        }
    }
}

fn check_repeated_words(
    block_index: usize,
    doc_start: usize,
    span_text: &str,
    tokens: &[WordToken<'_>],
    out: &mut Vec<SpellDiagnostic>,
) {
    for pair in tokens.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if a.lower != b.lower || a.lower.is_empty() || !is_plain_gap(span_text, a.end, b.start) {
            continue;
        }
        if ALLOWED_REPEATED_WORDS.contains(&a.lower.as_str()) {
            continue;
        }
        let matched = span_text[a.start..b.end].to_owned();
        out.push(SpellDiagnostic {
            block_index,
            range: (doc_start + a.start)..(doc_start + b.end),
            matched_text: matched,
            kind: SpellDiagKind::Grammar,
            source: SpellDiagSource::OfflineEngine,
            rule_id: "repeated_word",
            message: format!("Repeated word \"{}\".", b.raw),
            suggestions: vec![a.raw.to_owned()],
        });
    }
}

fn check_indefinite_articles(
    block_index: usize,
    doc_start: usize,
    span_text: &str,
    tokens: &[WordToken<'_>],
    out: &mut Vec<SpellDiagnostic>,
) {
    for pair in tokens.windows(2) {
        let (article, next) = (&pair[0], &pair[1]);
        if !matches!(article.lower.as_str(), "a" | "an")
            || !is_plain_gap(span_text, article.end, next.start)
        {
            continue;
        }
        if next.raw.len() < 2
            || next.raw.bytes().any(|b| b.is_ascii_digit())
            || is_ignorable_token(next.raw)
            || is_code_like_identifier(next.raw)
        {
            continue;
        }
        let Some(needs_an) = expects_an_article(next.raw, &next.lower) else {
            continue;
        };
        let is_an = article.lower == "an";
        if is_an == needs_an {
            continue;
        }
        let replacement = apply_word_casing(article.raw, if needs_an { "an" } else { "a" });
        out.push(SpellDiagnostic {
            block_index,
            range: (doc_start + article.start)..(doc_start + article.end),
            matched_text: article.raw.to_owned(),
            kind: SpellDiagKind::Grammar,
            source: SpellDiagSource::OfflineEngine,
            rule_id: "indefinite_article",
            message: format!(
                "Use \"{replacement}\" instead of \"{}\" before \"{}\".",
                article.raw, next.raw
            ),
            suggestions: vec![replacement],
        });
    }
}

/// Returns `Some(true)` if `raw` clearly takes `"an"`, `Some(false)` if it
/// clearly takes `"a"`, or `None` for ambiguous abbreviations/acronyms.
fn expects_an_article(raw: &str, lower: &str) -> Option<bool> {
    let is_all_caps = raw.len() >= 2 && raw.bytes().all(|b| b.is_ascii_uppercase());
    if is_all_caps {
        return ACRONYM_EXPECTS_AN
            .binary_search_by_key(&raw, |&(k, _)| k)
            .ok()
            .map(|idx| ACRONYM_EXPECTS_AN[idx].1);
    }
    if SILENT_H_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return Some(true);
    }
    if CONSONANT_SOUND_VOWEL_PREFIXES
        .iter()
        .any(|p| lower.starts_with(p))
    {
        return Some(false);
    }
    let first = lower.as_bytes().first().copied()?;
    Some(matches!(first, b'a' | b'e' | b'i' | b'o' | b'u'))
}

fn check_multi_word_grammar(
    block_index: usize,
    doc_start: usize,
    span_text: &str,
    tokens: &[WordToken<'_>],
    out: &mut Vec<SpellDiagnostic>,
) {
    for &(pattern, replacements, message) in MULTI_WORD_GRAMMAR {
        let pat_len = pattern.len();
        if tokens.len() < pat_len {
            continue;
        }
        for win in tokens.windows(pat_len) {
            let words_match = win
                .iter()
                .zip(pattern.iter())
                .all(|(tok, pat)| tok.lower == *pat);
            if !words_match {
                continue;
            }
            let gaps_plain = win
                .windows(2)
                .all(|p| is_plain_gap(span_text, p[0].end, p[1].start));
            if !gaps_plain {
                continue;
            }
            let start = win[0].start;
            let end = win[pat_len - 1].end;
            let suggestions = replacements
                .iter()
                .map(|r| apply_phrase_casing(win[0].raw, r))
                .collect();
            out.push(SpellDiagnostic {
                block_index,
                range: (doc_start + start)..(doc_start + end),
                matched_text: span_text[start..end].to_owned(),
                kind: SpellDiagKind::Grammar,
                source: SpellDiagSource::OfflineEngine,
                rule_id: "grammar_phrase",
                message: message.to_owned(),
                suggestions,
            });
        }
    }
}

fn apply_phrase_casing(first_word_template: &str, phrase: &str) -> String {
    let starts_upper = first_word_template
        .chars()
        .next()
        .is_some_and(char::is_uppercase);
    if !starts_upper {
        return phrase.to_owned();
    }
    let mut chars = phrase.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(phrase.len());
    for up in first.to_uppercase() {
        out.push(up);
    }
    out.push_str(chars.as_str());
    out
}

fn check_single_word_grammar(
    block_index: usize,
    doc_start: usize,
    tokens: &[WordToken<'_>],
    out: &mut Vec<SpellDiagnostic>,
) {
    for tok in tokens {
        if let Ok(idx) =
            SINGLE_WORD_GRAMMAR.binary_search_by_key(&tok.lower.as_str(), |&(w, _, _)| w)
        {
            let (_, suggestion, message) = SINGLE_WORD_GRAMMAR[idx];
            out.push(SpellDiagnostic {
                block_index,
                range: (doc_start + tok.start)..(doc_start + tok.end),
                matched_text: tok.raw.to_owned(),
                kind: SpellDiagKind::Grammar,
                source: SpellDiagSource::OfflineEngine,
                rule_id: "grammar_word",
                message: message.to_owned(),
                suggestions: vec![apply_word_casing(tok.raw, suggestion)],
            });
        }
    }
}

fn check_sentence_capitalization(
    block_index: usize,
    doc_start: usize,
    tokens: &[WordToken<'_>],
    lexicon: &EnglishLexicon,
    out: &mut Vec<SpellDiagnostic>,
) {
    for tok in tokens {
        if !tok.after_sentence_punct || tok.raw.len() < 2 {
            continue;
        }
        if !tok.raw.bytes().all(|b| b.is_ascii_lowercase()) {
            continue;
        }
        if !lexicon.contains_lower(&tok.lower) {
            continue;
        }
        let capitalized = apply_phrase_casing("A", tok.raw);
        out.push(SpellDiagnostic {
            block_index,
            range: (doc_start + tok.start)..(doc_start + tok.end),
            matched_text: tok.raw.to_owned(),
            kind: SpellDiagKind::Grammar,
            source: SpellDiagSource::OfflineEngine,
            rule_id: "sentence_capitalization",
            message: format!("Capitalize \"{}\" at the start of a sentence.", tok.raw),
            suggestions: vec![capitalized],
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn check_spelling(
    block_index: usize,
    doc_start: usize,
    tokens: &[WordToken<'_>],
    lexicon: &EnglishLexicon,
    user_words: &BTreeSet<String>,
    extra_words: &BTreeSet<String>,
    out: &mut Vec<SpellDiagnostic>,
) {
    for tok in tokens {
        let doc_range = (doc_start + tok.start)..(doc_start + tok.end);
        if out
            .iter()
            .any(|d| d.range.start < doc_range.end && doc_range.start < d.range.end)
        {
            continue;
        }
        if tok.raw.len() < 2
            || tok.raw.bytes().any(|b| b.is_ascii_digit())
            || is_ignorable_token(tok.raw)
            || is_code_like_identifier(tok.raw)
        {
            continue;
        }
        // Skip short ALL-CAPS acronyms (API, GDPR, OKLCH, WASM).
        if (2..=6).contains(&tok.raw.len()) && tok.raw.bytes().all(|b| b.is_ascii_uppercase()) {
            continue;
        }
        if is_known_word(&tok.lower, lexicon, user_words, extra_words) {
            continue;
        }
        // Avoid false positives on mid-sentence proper nouns / brand names (`Alice`, `Shanghai`),
        // while still checking sentence-start capitalized typos (`Teh quick...`) and all lowercase words.
        let is_mid_sentence_proper = !tok.at_sentence_start
            && tok
                .raw
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_uppercase)
            && tok.raw.as_bytes()[1..]
                .iter()
                .all(|b| b.is_ascii_lowercase());
        if is_mid_sentence_proper {
            continue;
        }

        let suggestions = lexicon.suggest(tok.raw, user_words, extra_words, 5);
        let message = match suggestions.first() {
            Some(best) => format!(
                "Possible spelling error: \"{}\". Did you mean \"{best}\"?",
                tok.raw
            ),
            None => format!("Unknown word \"{}\".", tok.raw),
        };
        out.push(SpellDiagnostic {
            block_index,
            range: doc_range,
            matched_text: tok.raw.to_owned(),
            kind: SpellDiagKind::Spelling,
            source: SpellDiagSource::OfflineEngine,
            rule_id: "spelling",
            message,
            suggestions,
        });
    }
}

fn is_known_word(
    lower: &str,
    lexicon: &EnglishLexicon,
    user_words: &BTreeSet<String>,
    extra_words: &BTreeSet<String>,
) -> bool {
    if lexicon.contains_merged(lower, user_words, extra_words) {
        return true;
    }
    // Possessive forms (`pica's`, `user's`, `developers'`).
    if let Some(stem) = lower.strip_suffix("'s")
        && !stem.is_empty()
        && lexicon.contains_merged(stem, user_words, extra_words)
    {
        return true;
    }
    // Hyphenated compounds where every part is individually known (`real-time`, `note-taking`).
    if lower.contains('-') {
        let parts: Vec<&str> = lower.split('-').collect();
        if parts.len() >= 2
            && parts
                .iter()
                .all(|p| !p.is_empty() && lexicon.contains_merged(p, user_words, extra_words))
        {
            return true;
        }
    }
    false
}

fn dedup_non_overlapping(diags: Vec<SpellDiagnostic>) -> Vec<SpellDiagnostic> {
    let mut kept: Vec<SpellDiagnostic> = Vec::with_capacity(diags.len());
    for diag in diags {
        if let Some(last) = kept.last()
            && diag.range.start < last.range.end
        {
            continue;
        }
        kept.push(diag);
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_grammar_tables_are_strictly_sorted() {
        assert!(NON_SENTENCE_ABBREVS.windows(2).all(|w| w[0] < w[1]));
        assert!(ACRONYM_EXPECTS_AN.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(SINGLE_WORD_GRAMMAR.windows(2).all(|w| w[0].0 < w[1].0));
    }
}
