//! False-positive token filters, mixed-language prose heuristics, and
//! Damerau-Levenshtein suggestion ranking for offline spell/grammar checking.
//!
//! All heuristics in this module are pure, deterministic, allocation-light,
//! and completely free of regexes or external dictionaries.

use std::collections::{HashMap, HashSet};

/// Minimum English anchor prose ratio required to run English spell/grammar
/// checks on a paragraph that also contains CJK or other non-Latin prose.
pub const ENGLISH_ANCHOR_SILENCE_THRESHOLD: f32 = 0.35;

/// High-frequency English function and anchor words (strictly sorted for
/// binary search). Presence of these words separates genuine English prose
/// clauses from Chinese/Japanese/Korean notes containing isolated technical
/// acronyms or brand names.
const ENGLISH_ANCHOR_WORDS: &[&str] = &[
    "a",
    "about",
    "above",
    "across",
    "after",
    "again",
    "against",
    "all",
    "almost",
    "alone",
    "along",
    "already",
    "also",
    "although",
    "always",
    "am",
    "among",
    "an",
    "and",
    "another",
    "any",
    "anyone",
    "anything",
    "are",
    "aren't",
    "around",
    "as",
    "at",
    "back",
    "be",
    "because",
    "become",
    "been",
    "before",
    "behind",
    "being",
    "below",
    "beside",
    "between",
    "beyond",
    "both",
    "but",
    "by",
    "can",
    "can't",
    "cannot",
    "could",
    "couldn't",
    "did",
    "didn't",
    "do",
    "does",
    "doesn't",
    "doing",
    "don't",
    "done",
    "down",
    "during",
    "each",
    "either",
    "else",
    "enough",
    "even",
    "ever",
    "every",
    "everyone",
    "everything",
    "few",
    "first",
    "for",
    "from",
    "further",
    "get",
    "gets",
    "getting",
    "give",
    "given",
    "go",
    "goes",
    "going",
    "good",
    "got",
    "great",
    "had",
    "hadn't",
    "has",
    "hasn't",
    "have",
    "haven't",
    "having",
    "he",
    "her",
    "here",
    "hers",
    "herself",
    "him",
    "himself",
    "his",
    "how",
    "however",
    "i",
    "i'm",
    "i've",
    "if",
    "in",
    "indeed",
    "inside",
    "instead",
    "into",
    "is",
    "isn't",
    "it",
    "it's",
    "its",
    "itself",
    "just",
    "keep",
    "know",
    "last",
    "least",
    "less",
    "let",
    "like",
    "likely",
    "long",
    "made",
    "make",
    "makes",
    "making",
    "many",
    "may",
    "maybe",
    "me",
    "might",
    "more",
    "most",
    "mostly",
    "much",
    "must",
    "my",
    "myself",
    "near",
    "need",
    "needs",
    "neither",
    "never",
    "new",
    "next",
    "no",
    "none",
    "nor",
    "not",
    "nothing",
    "now",
    "of",
    "off",
    "often",
    "on",
    "once",
    "one",
    "only",
    "onto",
    "or",
    "other",
    "others",
    "our",
    "ours",
    "ourselves",
    "out",
    "outside",
    "over",
    "own",
    "part",
    "per",
    "perhaps",
    "please",
    "put",
    "quite",
    "rather",
    "really",
    "right",
    "said",
    "same",
    "say",
    "says",
    "second",
    "see",
    "seem",
    "seems",
    "seen",
    "several",
    "shall",
    "she",
    "should",
    "shouldn't",
    "show",
    "since",
    "so",
    "some",
    "someone",
    "something",
    "sometimes",
    "still",
    "such",
    "take",
    "taken",
    "takes",
    "than",
    "that",
    "that's",
    "the",
    "their",
    "theirs",
    "them",
    "themselves",
    "then",
    "there",
    "therefore",
    "these",
    "they",
    "they're",
    "thing",
    "things",
    "think",
    "this",
    "those",
    "though",
    "three",
    "through",
    "throughout",
    "thus",
    "time",
    "to",
    "together",
    "too",
    "toward",
    "towards",
    "two",
    "under",
    "unless",
    "until",
    "up",
    "upon",
    "us",
    "use",
    "used",
    "uses",
    "using",
    "usually",
    "very",
    "via",
    "want",
    "wants",
    "was",
    "wasn't",
    "way",
    "we",
    "we're",
    "well",
    "were",
    "weren't",
    "what",
    "whatever",
    "when",
    "where",
    "whereas",
    "whether",
    "which",
    "while",
    "who",
    "whole",
    "whom",
    "whose",
    "why",
    "will",
    "with",
    "within",
    "without",
    "won't",
    "work",
    "works",
    "would",
    "wouldn't",
    "yes",
    "yet",
    "you",
    "you're",
    "your",
    "yours",
    "yourself",
];

/// Hyphenated technical prefixes (strictly sorted) that frequently form valid
/// developer compounds (e.g. `non-blocking`, `pre-warm`, `utf-8`, `cjk-friendly`).
const TECHNICAL_COMPOUND_PREFIXES: &[&str] = &[
    "anti", "api", "ascii", "ast", "auto", "back", "bi", "buffer", "cjk", "cli", "co", "cpu",
    "cross", "css", "cst", "de", "dom", "down", "end", "ffi", "front", "full", "git", "gpu",
    "high", "html", "http", "https", "hyper", "ime", "in", "infra", "inter", "intra", "ipc",
    "json", "local", "lock", "low", "lru", "macro", "md", "meta", "micro", "mini", "mono", "multi",
    "neo", "non", "off", "omni", "on", "open", "out", "over", "para", "pdf", "plain", "png",
    "poly", "post", "pre", "pro", "proto", "pseudo", "quasi", "re", "read", "real", "retro",
    "self", "semi", "simd", "single", "sql", "sub", "super", "svg", "thread", "toml", "trans",
    "tri", "type", "ultra", "un", "under", "up", "uri", "url", "utf", "wasm", "well", "write",
    "xml", "yaml", "zero",
];

/// Well-known lowercase file extensions (strictly sorted) used to recognize
/// standalone filenames and single-slash relative paths without false positives
/// on normal English prose like `end.Start`.
const KNOWN_FILE_EXTENSIONS: &[&str] = &[
    "a", "avi", "bash", "bat", "bin", "bmp", "c", "cc", "cfg", "cmake", "conf", "cpp", "cs", "css",
    "csv", "cxx", "dart", "db", "diff", "dll", "doc", "docx", "dylib", "env", "exe", "flac", "gif",
    "go", "gradle", "gz", "h", "hh", "hpp", "htm", "html", "hxx", "ico", "ini", "java", "jpeg",
    "jpg", "js", "json", "json5", "jsonc", "jsx", "kt", "kts", "less", "lock", "log", "lua", "m",
    "m4a", "markdown", "md", "mdx", "mjs", "mkv", "mm", "mov", "mp3", "mp4", "nix", "o", "ogg",
    "otf", "patch", "pdf", "php", "pl", "png", "ppt", "pptx", "proto", "ps1", "py", "pyi", "r",
    "rb", "ron", "rs", "rst", "rtf", "sass", "scala", "scss", "sh", "so", "sql", "sqlite", "svg",
    "swift", "tar", "tex", "tf", "tif", "tiff", "toml", "ts", "tsv", "tsx", "ttf", "txt", "vue",
    "wasm", "wav", "webm", "webp", "woff", "woff2", "xls", "xlsx", "xml", "yaml", "yml", "zig",
    "zip", "zsh",
];

/// Returns `true` when `ch` belongs to a CJK script (Han ideographs,
/// Hiragana, Katakana, Hangul, or Bopomofo).
#[must_use]
pub(crate) fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x1100..=0x11FF   // Hangul Jamo
        | 0x3040..=0x309F // Hiragana
        | 0x30A0..=0x30FF // Katakana
        | 0x3100..=0x312F // Bopomofo
        | 0x3130..=0x318F // Hangul Compatibility Jamo
        | 0x31F0..=0x31FF // Katakana Phonetic Extensions
        | 0x3400..=0x4DBF // CJK Unified Ideographs Extension A
        | 0x4E00..=0x9FFF // CJK Unified Ideographs
        | 0xAC00..=0xD7AF // Hangul Syllables
        | 0xF900..=0xFAFF // CJK Compatibility Ideographs
        | 0x20000..=0x2EBEF // CJK Unified Ideographs Extensions B-F
        | 0x30000..=0x323AF // CJK Unified Ideographs Extensions G-H
    )
}

/// Returns `true` when `ch` is a Latin alphabetic letter (ASCII or Latin-1 /
/// Latin Extended).
fn is_latin_letter(ch: char) -> bool {
    ch.is_ascii_alphabetic()
        || (ch.is_alphabetic()
            && matches!(
                ch as u32,
                0x00C0..=0x024F | 0x1E00..=0x1EFF | 0x2C60..=0x2C7F | 0xA720..=0xA7FF
            ))
}

/// Returns `true` when `ch` is an alphabetic character from a non-Latin script
/// (CJK, Cyrillic, Greek, Arabic, Hebrew, Devanagari, Thai, etc.).
fn is_non_latin_letter(ch: char) -> bool {
    is_cjk_char(ch) || (ch.is_alphabetic() && !is_latin_letter(ch))
}

/// Returns `true` when `text` contains any CJK or other non-Latin alphabetic
/// prose characters.
#[must_use]
pub fn has_non_latin_prose(text: &str) -> bool {
    text.chars().any(is_non_latin_letter)
}

/// Estimates the share (`0.0..=1.0`) of English prose units in `text`, anchored
/// by common English function/anchor words.
///
/// Technical tokens (URLs, file paths, Git SHAs, semver, `@handle`, hex
/// literals, code-like identifiers, and ALL-CAPS acronyms) are excluded so
/// Chinese/Japanese/Korean notes referencing `Rust`, `API`, `CST`, or `README`
/// do not falsely inflate the English ratio.
///
/// When `text` contains no English anchor words at all (for example a Chinese
/// sentence mentioning `Pica`, `Markdown`, and `LaTeX`, or a non-English
/// Latin-script sentence), this returns `0.0`.
#[must_use]
pub fn english_anchor_ratio(text: &str) -> f32 {
    let mut non_latin_units = 0_usize;
    let mut natural_english_words = 0_usize;
    let mut non_natural_latin_words = 0_usize;
    let mut anchor_words = 0_usize;

    let mut chars = text.char_indices().peekable();
    let mut at_sentence_start = true;

    while let Some(&(start, ch)) = chars.peek() {
        if is_cjk_char(ch) {
            non_latin_units += 1;
            chars.next();
            at_sentence_start = false;
            continue;
        }
        if ch.is_alphabetic() && !is_latin_letter(ch) {
            // Space-delimited non-Latin word (Cyrillic, Arabic, Greek, etc.).
            non_latin_units += 1;
            while let Some(&(_, next_ch)) = chars.peek() {
                if next_ch.is_alphabetic() && !is_latin_letter(next_ch) && !is_cjk_char(next_ch) {
                    chars.next();
                } else {
                    break;
                }
            }
            at_sentence_start = false;
            continue;
        }
        if ch.is_whitespace() {
            chars.next();
            continue;
        }
        if matches!(ch, '.' | '!' | '?' | '\n' | '\r' | '。' | '！' | '？') {
            at_sentence_start = true;
            chars.next();
            continue;
        }
        if !ch.is_ascii()
            || (!ch.is_ascii_alphanumeric() && !matches!(ch, '@' | '/' | '~' | '.' | '-' | '\\'))
        {
            chars.next();
            continue;
        }

        // Collect one contiguous ASCII non-whitespace token (stopping before CJK/non-Latin).
        let mut end = start;
        while let Some(&(idx, next_ch)) = chars.peek() {
            if next_ch.is_whitespace() || !next_ch.is_ascii() {
                break;
            }
            end = idx + next_ch.len_utf8();
            chars.next();
        }
        let raw_token = &text[start..end];
        let trimmed = trim_token_wrappers(raw_token);
        if trimmed.is_empty() {
            continue;
        }
        if is_ignorable_token(trimmed) || is_code_like_identifier(trimmed) {
            at_sentence_start = raw_token.ends_with(['.', '!', '?']);
            continue;
        }

        // Extract alphabetic word segments inside punctuation-joined runs (e.g. `hello,world`).
        for word in trimmed.split(|c: char| !c.is_ascii_alphabetic() && c != '\'') {
            let word = word.trim_matches('\'');
            if word.is_empty() {
                continue;
            }
            // Skip pure ALL-CAPS acronyms of length >= 2 (e.g. API, CST, GFM, CLI).
            let is_all_caps_acronym =
                word.len() >= 2 && word.bytes().all(|b| b.is_ascii_uppercase());
            if is_all_caps_acronym {
                non_natural_latin_words += 1;
                continue;
            }

            let lower = word.to_ascii_lowercase();
            let is_anchor = ENGLISH_ANCHOR_WORDS.binary_search(&lower.as_str()).is_ok();
            if is_anchor {
                anchor_words += 1;
                natural_english_words += 1;
            } else {
                let starts_upper = word.as_bytes().first().is_some_and(u8::is_ascii_uppercase);
                let rest_lower = word.as_bytes()[1..]
                    .iter()
                    .all(|b| b.is_ascii_lowercase() || *b == b'\'');
                let all_lower = word
                    .as_bytes()
                    .iter()
                    .all(|b| b.is_ascii_lowercase() || *b == b'\'');
                if all_lower || (at_sentence_start && starts_upper && rest_lower) {
                    natural_english_words += 1;
                } else {
                    // Mid-sentence proper noun / brand name (e.g. Rust, Markdown, Pica).
                    non_natural_latin_words += 1;
                }
            }
            at_sentence_start = false;
        }

        if raw_token.ends_with(['.', '!', '?']) {
            at_sentence_start = true;
        }
    }

    let total_units = non_latin_units + natural_english_words + non_natural_latin_words;
    if total_units == 0 || anchor_words == 0 {
        return 0.0;
    }

    #[allow(clippy::cast_precision_loss)]
    {
        (natural_english_words as f32 / total_units as f32).clamp(0.0, 1.0)
    }
}

/// Returns `true` when `text` contains CJK or other non-Latin prose and its
/// English anchor prose share is below [`ENGLISH_ANCHOR_SILENCE_THRESHOLD`]
/// (`0.35`).
///
/// Pure Latin/English paragraphs always return `false` so legitimate English
/// prose is never silenced by this heuristic.
#[must_use]
pub fn should_silence_non_english_prose(text: &str) -> bool {
    has_non_latin_prose(text) && english_anchor_ratio(text) < ENGLISH_ANCHOR_SILENCE_THRESHOLD
}

/// Returns the UTF-8 byte range `(start, end)` inside `raw` after stripping
/// outer prose wrapper punctuation without destroying path prefixes
/// (`./`, `../`, `/`, `~/`, `C:\`), `@handle` prefixes, or CLI flags (`--flag`).
pub(crate) fn trim_token_wrappers_bounds(raw: &str) -> Option<(usize, usize)> {
    let mut start = 0_usize;
    let mut end = raw.len();

    while start < end {
        let first = raw[start..end].chars().next()?;
        if matches!(
            first,
            '(' | '[' | '{' | '<' | '"' | '\'' | '`' | ',' | ';' | '!' | '?' | ':'
        ) {
            start += first.len_utf8();
        } else {
            break;
        }
    }
    while start < end {
        let slice = &raw[start..end];
        let last = slice.chars().next_back()?;
        let strip = match last {
            ',' | ';' | ':' | '!' | '?' | '"' | '\'' | '`' | ']' | '}' | '>' | '.' => true,
            ')' => {
                // Keep balanced closing parens (e.g. Wikipedia URLs), strip unmatched wrappers.
                let opens = slice.bytes().filter(|&b| b == b'(').count();
                let closes = slice.bytes().filter(|&b| b == b')').count();
                closes > opens
            }
            _ => false,
        };
        if strip {
            end -= last.len_utf8();
        } else {
            break;
        }
    }
    // Strip trailing empty call parens `foo()` -> `foo`.
    if raw[start..end].ends_with("()") && end - start > 2 {
        end -= 2;
    }
    (start < end).then_some((start, end))
}

/// Strips balanced/outer prose wrapper punctuation around a raw token without
/// destroying path prefixes (`./`, `../`, `/`, `~/`, `C:\`), `@handle`
/// prefixes, or CLI flags (`--flag`).
pub(crate) fn trim_token_wrappers(raw: &str) -> &str {
    match trim_token_wrappers_bounds(raw) {
        Some((start, end)) => &raw[start..end],
        None => "",
    }
}

/// Returns `true` when `token` is a technical non-prose token that should be
/// ignored by English spell/grammar checkers:
/// - Git SHA hex hashes (7–40 or 64 hex chars with digits+letters, or >= 8 hex chars)
/// - Semver tokens (`v1.2.3-beta.1`, `0.31.2`)
/// - `@handle` mentions (`@alice_dev`, `@team-core`)
/// - URLs and email addresses (`https://...`, `www.example.com`, `a@b.com`)
/// - Local file paths (`./foo/bar.png`, `/usr/local/bin`, `crates/pica-ui/src/lib.rs`, `C:\...`)
/// - Hex/binary/octal literals (`0xDEAD_BEEF`, `0b1010`, `0o755`) and Unicode scalar literals (`U+FEFF`)
/// - Technical hyphenated compound prefixes (`non-blocking`, `pre-warm`, `utf-8`, `cjk-friendly`)
#[must_use]
pub fn is_ignorable_token(token: &str) -> bool {
    let token = trim_token_wrappers(token);
    if token.is_empty() {
        return false;
    }
    is_at_handle(token)
        || is_url_or_email(token)
        || is_local_file_path(token)
        || is_hex_or_radix_literal(token)
        || is_semver_token(token)
        || is_git_sha(token)
        || is_technical_compound(token)
}

/// Returns `true` when `token` looks like a Git commit SHA hex hash (7–40 hex
/// chars, or 64-char SHA-256).
///
/// Seven-character tokens consisting purely of hex letters `a-f` (such as the
/// English word `defaced`) require at least one decimal digit, whereas 8+ char
/// all-hex tokens (such as `deadbeef`) or any 7+ char token mixing digits and
/// hex letters (such as `76a81aa`, `7e77045`) are accepted.
#[must_use]
pub fn is_git_sha(token: &str) -> bool {
    let token = trim_token_wrappers(token);
    let len = token.len();
    if !((7..=40).contains(&len) || len == 64) {
        return false;
    }
    if !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let has_digit = token.bytes().any(|b| b.is_ascii_digit());
    let has_hex_alpha = token.bytes().any(|b| b.is_ascii_alphabetic());
    // Reject mixed-case 8-char words that are all alpha unless uniform case.
    if has_digit && has_hex_alpha {
        return true;
    }
    if !has_hex_alpha {
        // 7+ pure digits (e.g. numeric commit/ID hash), while short numbers like 2026 stay prose.
        return true;
    }
    // Pure hex letters (`a-f` / `A-F`): require >= 8 chars and uniform case to avoid English words
    // like `defaced`, `effaced`, `acceded` (7 chars).
    len >= 8
        && (token.bytes().all(|b| b.is_ascii_lowercase())
            || token.bytes().all(|b| b.is_ascii_uppercase()))
}

/// Returns `true` when `token` is a semantic version string such as `1.2.3`,
/// `v1.2.3`, `v1.2.3-beta.1`, `3.2.0-rc.1+build.42`, or `v2.0`.
#[must_use]
pub fn is_semver_token(token: &str) -> bool {
    let token = trim_token_wrappers(token);
    let (has_v, rest) = if let Some(stripped) = token.strip_prefix(['v', 'V']) {
        (true, stripped)
    } else {
        (false, token)
    };
    if rest.is_empty() {
        return false;
    }
    // Split off optional `+build` then optional `-prerelease`.
    let (before_build, build) = match rest.split_once('+') {
        Some((left, right)) => (left, Some(right)),
        None => (rest, None),
    };
    if let Some(b) = build
        && (b.is_empty()
            || !b
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-')))
    {
        return false;
    }
    let (core, pre) = match before_build.split_once('-') {
        Some((left, right)) => (left, Some(right)),
        None => (before_build, None),
    };
    if let Some(p) = pre
        && (p.is_empty()
            || !p
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-')))
    {
        return false;
    }

    let mut parts = core.split('.');
    let Some(major) = parts.next() else {
        return false;
    };
    let Some(minor) = parts.next() else {
        return false;
    };
    let patch = parts.next();
    if parts.next().is_some() {
        return false;
    }

    let is_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !is_digits(major) || !is_digits(minor) {
        return false;
    }
    match patch {
        Some(p) => is_digits(p),
        None => has_v,
    }
}

/// Returns `true` when `token` is an `@handle` mention such as `@octocat`,
/// `@alice_dev`, or `@team-core`.
#[must_use]
pub fn is_at_handle(token: &str) -> bool {
    let token = trim_token_wrappers(token);
    let Some(rest) = token.strip_prefix('@') else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    let Some(first) = rest.as_bytes().first() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() && *first != b'_' {
        return false;
    }
    let has_alnum = rest.bytes().any(|b| b.is_ascii_alphanumeric());
    has_alnum
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        && !rest.ends_with('.')
}

/// Returns `true` when `token` is a URL (`https://...`, `www....`, `mailto:...`)
/// or email address (`name@example.com`).
#[must_use]
pub fn is_url_or_email(token: &str) -> bool {
    let token = trim_token_wrappers(token);
    if token.len() < 4 || !token.is_ascii() {
        return false;
    }
    if let Some((scheme, after)) = token.split_once("://") {
        let valid_scheme = !scheme.is_empty()
            && scheme.as_bytes()[0].is_ascii_alphabetic()
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
        return valid_scheme && !after.is_empty();
    }
    if token.len() > 7 && token[..7].eq_ignore_ascii_case("mailto:") && token[7..].contains('@') {
        return true;
    }
    if token.len() > 4 && token[..4].eq_ignore_ascii_case("www.") {
        let domain = &token[4..];
        return domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.');
    }
    // Plain email address: `local@domain.tld`.
    if let Some((local, domain)) = token.split_once('@')
        && !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && let Some((host, tld)) = domain.rsplit_once('.')
        && !host.is_empty()
        && tld.len() >= 2
        && tld.bytes().all(|b| b.is_ascii_alphabetic())
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-'))
        && domain
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    {
        return true;
    }
    false
}

/// Returns `true` when `token` is a local filesystem path or well-known
/// filename (e.g. `./foo/bar.png`, `/usr/local/bin`,
/// `crates/pica-ui/src/lib.rs`, `C:\Users\alice\notes.md`, `Cargo.toml`).
///
/// Ordinary slash-separated prose like `and/or`, `read/write`, or `yes/no`
/// returns `false`.
#[must_use]
pub fn is_local_file_path(token: &str) -> bool {
    let token = trim_token_wrappers(token);
    if token.len() < 2 || token.contains("://") {
        return false;
    }
    let bytes = token.as_bytes();

    // Windows drive path: `C:\...` or `C:/...`
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
    {
        return bytes.len() > 3 || bytes[2] == b'\\';
    }
    // Windows UNC path: `\\server\share`
    if let Some(rest) = token.strip_prefix("\\\\") {
        return !rest.is_empty() && rest.contains('\\') && rest.bytes().all(is_path_byte);
    }
    // Explicit relative or rooted POSIX path: `./...`, `../...`, `~/...`, `/...`
    if let Some(rest) = token
        .strip_prefix("./")
        .or_else(|| token.strip_prefix("../"))
        .or_else(|| token.strip_prefix("~/"))
        .or_else(|| token.strip_prefix('/'))
    {
        return !rest.is_empty()
            && rest
                .bytes()
                .any(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_')
            && rest.bytes().all(is_path_byte);
    }
    // Backslash-separated relative Windows path (`foo\bar\baz.rs`).
    if token.contains('\\')
        && token.bytes().all(is_path_byte)
        && token.split('\\').filter(|seg| !seg.is_empty()).count() >= 2
        && token.bytes().any(|b| b.is_ascii_alphabetic())
    {
        return true;
    }
    // Relative POSIX path without leading `./` (e.g. `crates/pica-ui/src/lib.rs`, `docs/README.md`).
    if token.contains('/') && token.bytes().all(is_path_byte) {
        let segments: Vec<&str> = token.split('/').filter(|s| !s.is_empty()).collect();
        if segments.len() >= 3 && token.bytes().any(|b| b.is_ascii_alphabetic()) {
            return true;
        }
        if segments.len() == 2 {
            let last = segments[1];
            if has_known_file_extension(last)
                || segments
                    .iter()
                    .any(|seg| seg.starts_with('.') || seg.contains('_'))
            {
                return true;
            }
        }
        return false;
    }
    // Standalone filename with well-known extension (e.g. `Cargo.toml`, `lib.rs`, `.pica-syntax.toml`).
    token.bytes().all(is_filename_byte) && has_known_file_extension(token)
}

fn is_path_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'/' | b'\\' | b'.' | b'_' | b'-' | b'~' | b'@' | b'+' | b':'
        )
}

fn is_filename_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')
}

fn has_known_file_extension(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() || ext.is_empty() || ext.len() > 8 {
        return false;
    }
    // Require lowercase extension so `sentence.Next` never matches.
    if !ext
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return false;
    }
    // Require at least one alphanumeric char in stem.
    if !stem.bytes().any(|b| b.is_ascii_alphanumeric()) {
        return false;
    }
    KNOWN_FILE_EXTENSIONS.binary_search(&ext).is_ok()
}

/// Returns `true` when `token` is a hex (`0x...`), binary (`0b...`), octal
/// (`0o...`), or Unicode codepoint (`U+FEFF`) literal.
#[must_use]
pub fn is_hex_or_radix_literal(token: &str) -> bool {
    let token = trim_token_wrappers(token);
    if let Some(hex) = token
        .strip_prefix("0x")
        .or_else(|| token.strip_prefix("0X"))
    {
        return !hex.is_empty()
            && hex.bytes().any(|b| b.is_ascii_hexdigit())
            && hex.bytes().all(|b| b.is_ascii_hexdigit() || b == b'_');
    }
    if let Some(bin) = token
        .strip_prefix("0b")
        .or_else(|| token.strip_prefix("0B"))
    {
        return !bin.is_empty()
            && bin.bytes().any(|b| matches!(b, b'0' | b'1'))
            && bin.bytes().all(|b| matches!(b, b'0' | b'1' | b'_'));
    }
    if let Some(oct) = token
        .strip_prefix("0o")
        .or_else(|| token.strip_prefix("0O"))
    {
        return !oct.is_empty()
            && oct.bytes().any(|b| (b'0'..=b'7').contains(&b))
            && oct.bytes().all(|b| (b'0'..=b'7').contains(&b) || b == b'_');
    }
    if let Some(cp) = token
        .strip_prefix("U+")
        .or_else(|| token.strip_prefix("u+"))
    {
        return (4..=6).contains(&cp.len()) && cp.bytes().all(|b| b.is_ascii_hexdigit());
    }
    false
}

/// Returns `true` when `token` is a hyphenated technical compound starting with
/// a recognized developer prefix (e.g. `non-blocking`, `pre-warm`, `utf-8`,
/// `cjk-friendly`, `zero-copy`).
#[must_use]
pub fn is_technical_compound(token: &str) -> bool {
    let token = trim_token_wrappers(token);
    let Some((prefix, rest)) = token.split_once('-') else {
        return false;
    };
    if prefix.is_empty() || rest.is_empty() {
        return false;
    }
    if !prefix.bytes().all(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    if !rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') || rest.ends_with('-') {
        return false;
    }
    let lower = prefix.to_ascii_lowercase();
    TECHNICAL_COMPOUND_PREFIXES
        .binary_search(&lower.as_str())
        .is_ok()
}

/// Returns `true` when `token` looks like a programming identifier:
/// `snake_case`, `UPPER_SNAKE`, `camelCase`, multi-hump `PascalCase`
/// (`SyntaxTree`, `NSSpellChecker`), Rust/C++ scoped paths
/// (`El::spellcheck_skip`), or CLI long flags (`--no-default-features`).
///
/// Ordinary English words (lowercase `hello` or single-initial-capital
/// `Markdown`, `Hello`) return `false`.
#[must_use]
pub fn is_code_like_identifier(token: &str) -> bool {
    let token = trim_token_wrappers(token);
    if token.len() < 2 || !token.is_ascii() {
        return false;
    }
    // CLI long flags: `--no-default-features`, `--locked`.
    if let Some(flag) = token.strip_prefix("--") {
        return !flag.is_empty()
            && flag.bytes().any(|b| b.is_ascii_alphabetic())
            && flag
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    }
    // Rust / C++ scoped paths: `El::spellcheck_skip`, `SyntaxKind::CodeSpan`.
    if token.contains("::") {
        let mut segments = token.split("::");
        let mut count = 0_usize;
        let all_valid = segments.all(|seg| {
            count += 1;
            !seg.is_empty()
                && (seg.as_bytes()[0].is_ascii_alphabetic() || seg.as_bytes()[0] == b'_')
                && seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        });
        return count >= 2 && all_valid;
    }
    // Must be a valid ASCII identifier (or with internal underscores).
    if !token
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return false;
    }
    let has_alpha = token.bytes().any(|b| b.is_ascii_alphabetic());
    if !has_alpha {
        return false;
    }
    // `snake_case`, `UPPER_SNAKE`, `_private`
    if token.contains('_') {
        let segments = token.split('_').filter(|s| !s.is_empty()).count();
        return segments >= 2 || token.starts_with('_');
    }
    // `camelCase` (`fooBar`, `macOS`, `iOS`) or multi-hump `PascalCase` (`SyntaxTree`, `NSSpellChecker`).
    let bytes = token.as_bytes();
    let has_lower = bytes.iter().any(u8::is_ascii_lowercase);
    if !has_lower {
        return false;
    }
    // Any uppercase after index 0 with at least one lowercase anywhere catches
    // `camelCase`, `SyntaxTree`, `LaTeX`, `macOS`, `NSSpellChecker`, `iOS`, `GitHub`.
    let has_internal_upper = bytes[1..].iter().any(u8::is_ascii_uppercase);
    if has_internal_upper {
        // Distinguish `NSSpellChecker` / `SyntaxTree` / `camelCase` / `macOS` from
        // simple initial-capital words (`Hello` has zero internal uppers).
        return true;
    }
    // Mixed letters + digits identifier like `vmd001`, `sha256`, `utf8`, `h264`, `es2022`.
    let has_digit = bytes.iter().any(u8::is_ascii_digit);
    has_digit && bytes[0].is_ascii_alphabetic()
}

/// Computes the true (unrestricted) Damerau-Levenshtein edit distance between
/// `a` and `b` over Unicode scalar values (`char`s).
///
/// Insertions, deletions, substitutions, and adjacent character transpositions
/// each have cost `1` (e.g. `damerau_levenshtein_distance("teh", "the") == 1`).
#[must_use]
pub fn damerau_levenshtein_distance(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let m = a_chars.len();
    let n = b_chars.len();
    if m == 0 {
        return n;
    }
    if n == 0 {
        return m;
    }

    let max_dist = m + n;
    let cols = n + 2;
    let mut d = vec![0_usize; (m + 2) * cols];
    d[0] = max_dist;
    for i in 0..=m {
        d[(i + 1) * cols] = max_dist;
        d[(i + 1) * cols + 1] = i;
    }
    for j in 0..=n {
        d[j + 1] = max_dist;
        d[cols + j + 1] = j;
    }

    let mut da: HashMap<char, usize> = HashMap::with_capacity(m);
    for i in 1..=m {
        let mut db = 0_usize;
        for j in 1..=n {
            let i1 = da.get(&b_chars[j - 1]).copied().unwrap_or(0);
            let j1 = db;
            let cost = if a_chars[i - 1] == b_chars[j - 1] {
                db = j;
                0
            } else {
                1
            };
            let subst = d[i * cols + j] + cost;
            let insert = d[(i + 1) * cols + j] + 1;
            let delete = d[i * cols + (j + 1)] + 1;
            let transpose = d[i1 * cols + j1] + (i - i1 - 1) + 1 + (j - j1 - 1);
            d[(i + 1) * cols + (j + 1)] = subst.min(insert).min(delete).min(transpose);
        }
        da.insert(a_chars[i - 1], i);
    }

    d[(m + 1) * cols + (n + 1)]
}

/// Returns `true` when `a` and `b` have equal char length and differ by exactly
/// one swap of two adjacent characters.
fn is_single_adjacent_transposition(a: &str, b: &str) -> bool {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    if a_chars.len() != b_chars.len() || a_chars.len() < 2 {
        return false;
    }
    let mut diffs = Vec::with_capacity(3);
    for (idx, (&ac, &bc)) in a_chars.iter().zip(b_chars.iter()).enumerate() {
        if ac != bc {
            diffs.push(idx);
            if diffs.len() > 2 {
                return false;
            }
        }
    }
    if diffs.len() != 2 {
        return false;
    }
    let (i, j) = (diffs[0], diffs[1]);
    j == i + 1 && a_chars[i] == b_chars[j] && a_chars[j] == b_chars[i]
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct SuggestionRank {
    dist: usize,
    edit_tier: u8,
    first_mismatch: u8,
    len_diff: usize,
    case_dist: usize,
    orig_idx: usize,
}

/// Ranks spelling `candidates` for `word`, prioritizing:
/// 1. Lower case-insensitive Damerau-Levenshtein distance (distance 0 case-fix,
///    then distance 1, then distance 2, ...)
/// 2. Adjacent single-character transpositions among distance-1 matches (e.g.
///    `"the"` before `"ten"` / `"tea"` for `"teh"`)
/// 3. Matching initial character, smaller length delta, closer casing, and
///    stable original candidate order as tie-breakers.
///
/// Empty strings, exact duplicates, and candidates byte-identical to `word`
/// are omitted.
#[must_use]
pub fn rank_suggestions(word: &str, candidates: &[String]) -> Vec<String> {
    let word_lower = word.to_lowercase();
    let word_first = word_lower.chars().next();
    let word_len = word_lower.chars().count();

    let mut seen: HashSet<&str> = HashSet::with_capacity(candidates.len());
    let mut scored: Vec<(SuggestionRank, &String)> = Vec::with_capacity(candidates.len());

    for (orig_idx, cand) in candidates.iter().enumerate() {
        if cand.is_empty() || cand == word || !seen.insert(cand.as_str()) {
            continue;
        }
        let cand_lower = cand.to_lowercase();
        let dist = damerau_levenshtein_distance(&word_lower, &cand_lower);
        let edit_tier = if dist == 0
            || (dist == 1 && is_single_adjacent_transposition(&word_lower, &cand_lower))
        {
            0_u8
        } else if dist == 1 {
            1_u8
        } else {
            2_u8
        };
        let first_mismatch = u8::from(cand_lower.chars().next() != word_first);
        let len_diff = word_len.abs_diff(cand_lower.chars().count());
        let case_dist = damerau_levenshtein_distance(word, cand);
        scored.push((
            SuggestionRank {
                dist,
                edit_tier,
                first_mismatch,
                len_diff,
                case_dist,
                orig_idx,
            },
            cand,
        ));
    }

    scored.sort_by_key(|(key, _)| *key);
    scored.into_iter().map(|(_, cand)| cand.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_lookup_tables_are_strictly_sorted() {
        assert!(
            ENGLISH_ANCHOR_WORDS.windows(2).all(|w| w[0] < w[1]),
            "ENGLISH_ANCHOR_WORDS must be strictly sorted"
        );
        assert!(
            TECHNICAL_COMPOUND_PREFIXES.windows(2).all(|w| w[0] < w[1]),
            "TECHNICAL_COMPOUND_PREFIXES must be strictly sorted"
        );
        assert!(
            KNOWN_FILE_EXTENSIONS.windows(2).all(|w| w[0] < w[1]),
            "KNOWN_FILE_EXTENSIONS must be strictly sorted"
        );
    }

    #[test]
    fn ignorable_token_covers_technical_patterns_and_keeps_prose() {
        for tok in [
            "76a81aa",
            "7e77045",
            "deadbeef",
            "0123456789abcdef0123456789abcdef01234567",
            "v1.2.3-beta.1",
            "0.31.2",
            "3.2.0-rc.1+build.42",
            "@octocat",
            "@alice_dev",
            "@team-core",
            "https://example.com/path?x=1",
            "www.example.com/docs",
            "alice@example.com",
            "./foo/bar.png",
            "../README.md",
            "/usr/local/bin",
            "~/notes/todo.md",
            "crates/pica-ui/src/lib.rs",
            r"C:\Users\alice\notes.md",
            "0xDEAD_BEEF",
            "0b1010_0101",
            "0o755",
            "U+FEFF",
            "non-blocking",
            "pre-warm",
            "utf-8",
            "cjk-friendly",
        ] {
            assert!(is_ignorable_token(tok), "expected ignorable token: {tok}");
        }

        for prose in [
            "hello",
            "Markdown",
            "defaced",
            "recieve",
            "teh",
            "and/or",
            "read/write",
            "yes/no",
            "2026",
            "a",
            "I",
        ] {
            assert!(
                !is_ignorable_token(prose),
                "ordinary prose token should not be ignored: {prose}"
            );
        }
    }

    #[test]
    fn code_like_identifier_detection() {
        for ident in [
            "spell_ranges",
            "MAX_WORDS",
            "camelCase",
            "SyntaxTree",
            "NSSpellChecker",
            "El::spellcheck_skip",
            "--no-default-features",
            "sha256",
        ] {
            assert!(
                is_code_like_identifier(ident),
                "expected code identifier: {ident}"
            );
        }
        for prose in ["Hello", "world", "Rust", "Markdown", "teh", "mispeled"] {
            assert!(
                !is_code_like_identifier(prose),
                "prose word should not be code identifier: {prose}"
            );
        }
    }

    #[test]
    fn damerau_levenshtein_and_suggestion_ranking() {
        assert_eq!(damerau_levenshtein_distance("teh", "the"), 1);
        assert_eq!(damerau_levenshtein_distance("recieve", "receive"), 1);
        assert_eq!(damerau_levenshtein_distance("ca", "abc"), 2);
        assert_eq!(damerau_levenshtein_distance("你好", "你好"), 0);
        assert_eq!(damerau_levenshtein_distance("你好", "好你"), 1);

        let candidates: Vec<String> = ["tech", "ten", "tea", "the", "there", "teh"]
            .into_iter()
            .map(String::from)
            .collect();
        let ranked = rank_suggestions("teh", &candidates);
        assert_eq!(ranked.first().map(String::as_str), Some("the"));
        assert!(!ranked.iter().any(|c| c == "teh"));
        assert_eq!(ranked.last().map(String::as_str), Some("there"));
    }

    #[test]
    fn mixed_cjk_and_english_silencing() {
        let zh_only = "这是一个纯中文段落，用于验证英文拼写静默策略。";
        assert!(should_silence_non_english_prose(zh_only));
        assert!(english_anchor_ratio(zh_only) < ENGLISH_ANCHOR_SILENCE_THRESHOLD);

        let zh_with_acronyms =
            "我们在 Pica 中使用 Rust、CST 和 Rope 解析 Markdown 文档，支持 API 和 CLI 调用。";
        assert!(should_silence_non_english_prose(zh_with_acronyms));
        assert!(english_anchor_ratio(zh_with_acronyms) < ENGLISH_ANCHOR_SILENCE_THRESHOLD);

        let zh_with_short_en = "这是一段中文说明文档，里面顺便提到了 this is a test，其余内容全部是中文，不应触发英文拼写误报。";
        assert!(should_silence_non_english_prose(zh_with_short_en));
        assert!(english_anchor_ratio(zh_with_short_en) < ENGLISH_ANCHOR_SILENCE_THRESHOLD);

        let en_majority =
            "This paragraph is written in English and mentions 中文 once with a teh typo.";
        assert!(!should_silence_non_english_prose(en_majority));
        assert!(english_anchor_ratio(en_majority) >= ENGLISH_ANCHOR_SILENCE_THRESHOLD);

        let en_pure = "Quick brown fox jumps over lazy dog.";
        assert!(!should_silence_non_english_prose(en_pure));
    }
}
