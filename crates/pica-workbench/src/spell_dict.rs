//! Compact offline English lexicon, curated developer/tech vocabulary, and
//! atomically persisted user custom dictionary for Pica's spell & grammar engine.
//!
//! The embedded English lexicon (`assets/en_lexicon.bin`) is derived from
//! Automattic's Harper (`harper-core` v3.2.0, Apache-2.0; see
//! `assets/NOTICE-HARPER-DICTIONARY.txt`), pre-expanded offline into a compact
//! front-coded ASCII table so Pica needs zero third-party crates, zero MPL-2.0
//! dependencies, and zero external Markdown parsers.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use pica_markdown::{damerau_levenshtein_distance, rank_suggestions};
use pica_settings::{SettingsError, user_dictionary_path, write_atomic};

/// Maximum UTF-8 byte length accepted for a custom user dictionary entry.
pub const MAX_USER_DICT_WORD_BYTES: usize = 64;

/// Magic header and format version for `assets/en_lexicon.bin`.
const LEXICON_MAGIC: &[u8; 9] = b"PICADICT\x01";

/// Pre-expanded front-coded English lexicon derived from Harper `dictionary.dict` (Apache-2.0).
static EN_LEXICON_BYTES: &[u8] = include_bytes!("../assets/en_lexicon.bin");

/// Lazy process-wide English lexicon (never allocated while spellcheck is `Off`).
static EN_LEXICON: OnceLock<EnglishLexicon> = OnceLock::new();

/// Curated developer, Markdown, Rust, and Pica technical vocabulary (strictly
/// sorted lowercase ASCII for binary search).
#[rustfmt::skip]
const DEV_TECH_WORDS: &[&str] = &[
    "accesskit", "appkit", "async", "backlink", "backlinks", "callout", "callouts", "cjk", "cli",
    "clippy", "commonmark", "config", "configs", "const", "crate", "crates", "cst", "debounce",
    "debounced", "debouncing", "delimiters", "deserialize", "deserialized", "deserializing",
    "devtools", "diff", "diffs", "dir", "dirs", "doc", "docs", "docx", "enum", "enums", "feishu",
    "fenced", "fences", "frontmatter", "fullscreen", "gfm", "git", "github", "gitlab", "glibc",
    "gpu", "gpus", "hayro", "hotkey", "hotkeys", "html", "http", "https", "ime", "impl", "inline",
    "inlining", "ipc", "json", "katex", "keybinding", "keybindings", "keystroke", "keystrokes",
    "latex", "lexer", "linter", "linters", "linux", "localhost", "lru", "macos", "markdown",
    "mathjax", "mcp", "memoization", "memoized", "menubar", "mermaid", "metadata", "minimap",
    "monorepo", "monospace", "multiline", "mut", "namespace", "namespaces", "nullable", "oauth",
    "offline", "oklch", "overscan", "pandoc", "param", "params", "parser", "parsers", "pdf",
    "pica", "pixel", "pixels", "plugin", "plugins", "png", "popover", "popovers", "preedit",
    "prefetch", "prewarm", "profiler", "protobuf", "quickfix", "ratex", "readonly", "refactor",
    "refactored", "refactoring", "regex", "regexes", "relayout", "reparse", "reparsed",
    "reparsing", "repo", "repos", "resize", "resvg", "rgba", "roadmap", "rope", "rust", "rustc",
    "rustfmt", "sandboxed", "scrollbar", "scrollbars", "sdk", "semver", "serde", "serialize",
    "serialized", "serializing", "sha", "shas", "shortcut", "shortcuts", "sidebar", "sidecar",
    "sidecars", "simd", "snippet", "snippets", "spellcheck", "spellchecker", "spellchecking",
    "sqlite", "squiggle", "squiggles", "ssh", "stderr", "stdin", "stdout", "struct", "structs",
    "subagent", "subagents", "submenu", "submenus", "svg", "symlink", "symlinks", "sync",
    "synced", "syncing", "textarea", "titlebar", "todo", "todos", "tokenizer", "toml", "toolbar",
    "tooltip", "tooltips", "tsx", "tuple", "tuples", "typst", "ui", "unclosed", "unicode",
    "unmount", "unmounted", "untracked", "uri", "uris", "url", "urls", "utf", "uuid", "uuids",
    "ux", "vec", "viewport", "viewports", "virtualized", "vulkan", "wasm", "wayland", "webdav",
    "webview", "wgpu", "whitespace", "wifi", "winit", "workflow", "workflows", "workspace",
    "workspaces", "wysiwyg", "xwayland", "yaml", "yml", "zoomable",
];

/// Persistent user custom spellcheck dictionary stored atomically in
/// `user-dictionary.txt` inside Pica's user config directory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserDictionary {
    path: Option<PathBuf>,
    words: BTreeSet<String>,
}

impl UserDictionary {
    /// Creates an empty in-memory dictionary (used by isolated tests).
    #[must_use]
    pub const fn in_memory() -> Self {
        Self {
            path: None,
            words: BTreeSet::new(),
        }
    }

    /// Loads the default platform user dictionary (`PICA_CONFIG_DIR/user-dictionary.txt`).
    /// A missing or unreadable file yields an empty dictionary without failing.
    #[must_use]
    pub fn load_default() -> Self {
        Self::load(user_dictionary_path())
    }

    /// Loads a custom dictionary from `path`. Missing files start empty and are
    /// created atomically on the first [`Self::add_word`] call.
    #[must_use]
    pub fn load(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let mut words = BTreeSet::new();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            for line in raw.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    continue;
                }
                if let Some(norm) = Self::normalize_word(trimmed) {
                    words.insert(norm);
                }
            }
        }
        Self {
            path: Some(path),
            words,
        }
    }

    /// Normalizes a candidate word (trims whitespace, lowercases, and rejects
    /// empty, over-long, whitespace-containing, or control-character inputs).
    #[must_use]
    pub fn normalize_word(raw: &str) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.len() > MAX_USER_DICT_WORD_BYTES
            || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return None;
        }
        Some(trimmed.to_lowercase())
    }

    /// Backing file path on disk, if persistent.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Returns `true` when `word` is present (case-insensitive).
    #[must_use]
    pub fn contains(&self, word: &str) -> bool {
        Self::normalize_word(word).is_some_and(|w| self.words.contains(&w))
    }

    /// Adds `word` to the dictionary and atomically persists when file-backed.
    /// Returns `Ok(true)` when newly added, `Ok(false)` when already present or
    /// invalid/blank.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::Io`] if atomic persistence fails (leaving the
    /// in-memory set rolled back to its previous state).
    pub fn add_word(&mut self, word: &str) -> Result<bool, SettingsError> {
        let Some(norm) = Self::normalize_word(word) else {
            return Ok(false);
        };
        if !self.words.insert(norm.clone()) {
            return Ok(false);
        }
        if let Err(err) = self.persist() {
            self.words.remove(&norm);
            return Err(err);
        }
        Ok(true)
    }

    /// Removes `word` from the dictionary and atomically persists when
    /// file-backed. Returns `Ok(true)` when removed, `Ok(false)` if absent.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::Io`] if atomic persistence fails (leaving the
    /// in-memory set rolled back to its previous state).
    pub fn remove_word(&mut self, word: &str) -> Result<bool, SettingsError> {
        let Some(norm) = Self::normalize_word(word) else {
            return Ok(false);
        };
        if !self.words.remove(&norm) {
            return Ok(false);
        }
        if let Err(err) = self.persist() {
            self.words.insert(norm);
            return Err(err);
        }
        Ok(true)
    }

    /// Returns all persisted custom words in deterministic sorted order.
    #[must_use]
    pub fn list_words(&self) -> Vec<String> {
        self.words.iter().cloned().collect()
    }

    /// Returns a cloned snapshot of normalized words for background workers.
    #[must_use]
    pub fn snapshot(&self) -> BTreeSet<String> {
        self.words.clone()
    }

    /// Number of custom dictionary words.
    #[must_use]
    pub fn len(&self) -> usize {
        self.words.len()
    }

    /// Returns `true` when no custom dictionary words are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    fn persist(&self) -> Result<(), SettingsError> {
        let Some(path) = self.path.as_deref() else {
            return Ok(());
        };
        let mut out = String::from("# Pica custom spellcheck dictionary (one word per line)\n");
        for word in &self.words {
            out.push_str(word);
            out.push('\n');
        }
        write_atomic(path, out.as_bytes())
    }
}

/// Compact in-memory English lexicon decoded lazily from `assets/en_lexicon.bin`.
///
/// Stores all ~135k lowercase words in one contiguous UTF-8 arena (`~1.6 MiB`)
/// plus per-word byte spans and 26-bit ASCII letter masks so exact lookup is
/// `O(log N)` and edit-1 / edit-2 suggestion generation needs zero secondary
/// hash-table memory.
pub struct EnglishLexicon {
    arena: String,
    spans: Vec<(u32, u32)>,
    masks: Vec<u32>,
}

impl EnglishLexicon {
    /// Returns the shared process-wide lexicon, decoding it on first access.
    #[must_use]
    pub fn shared() -> &'static Self {
        EN_LEXICON.get_or_init(|| Self::decode(EN_LEXICON_BYTES))
    }

    /// Returns `true` if the process-wide lexicon has already been initialized.
    #[must_use]
    pub fn is_loaded() -> bool {
        EN_LEXICON.get().is_some()
    }

    fn decode(bytes: &[u8]) -> Self {
        if bytes.len() < LEXICON_MAGIC.len() + 4 || &bytes[..LEXICON_MAGIC.len()] != LEXICON_MAGIC {
            return Self {
                arena: String::new(),
                spans: Vec::new(),
                masks: Vec::new(),
            };
        }
        let count_bytes = &bytes[LEXICON_MAGIC.len()..LEXICON_MAGIC.len() + 4];
        let count = u32::from_le_bytes([
            count_bytes[0],
            count_bytes[1],
            count_bytes[2],
            count_bytes[3],
        ]) as usize;

        let mut arena = String::with_capacity(count.saturating_mul(9));
        let mut spans = Vec::with_capacity(count);
        let mut masks = Vec::with_capacity(count);
        let mut prev = String::with_capacity(64);
        let mut cursor = LEXICON_MAGIC.len() + 4;

        while cursor + 2 <= bytes.len() {
            let prefix_len = usize::from(bytes[cursor]);
            let suffix_len = usize::from(bytes[cursor + 1]);
            cursor += 2;
            if cursor + suffix_len > bytes.len() || prefix_len > prev.len() {
                break;
            }
            prev.truncate(prefix_len);
            if let Ok(suffix) = std::str::from_utf8(&bytes[cursor..cursor + suffix_len]) {
                prev.push_str(suffix);
                let start = arena.len() as u32;
                arena.push_str(&prev);
                let end = arena.len() as u32;
                spans.push((start, end));
                masks.push(ascii_letter_mask(prev.as_bytes()));
            }
            cursor += suffix_len;
        }

        Self {
            arena,
            spans,
            masks,
        }
    }

    /// Total number of words in the built-in English lexicon.
    #[must_use]
    pub fn len(&self) -> usize {
        self.spans.len()
    }

    /// Returns `true` when the built-in lexicon is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    #[inline]
    fn word_at(&self, index: usize) -> &str {
        let (start, end) = self.spans[index];
        &self.arena[start as usize..end as usize]
    }

    /// Exact lowercase lookup against the built-in English lexicon and curated
    /// developer/tech vocabulary.
    #[must_use]
    pub fn contains_lower(&self, lower: &str) -> bool {
        self.contains_base_lower(lower) || DEV_TECH_WORDS.binary_search(&lower).is_ok()
    }

    #[inline]
    fn contains_base_lower(&self, lower: &str) -> bool {
        self.spans
            .binary_search_by(|&(s, e)| self.arena[s as usize..e as usize].cmp(lower))
            .is_ok()
    }

    /// Checks whether `lower` is known in the merged dictionary (built-in
    /// English lexicon + dev/tech vocabulary + `user_words` + `extra_words`).
    #[must_use]
    pub fn contains_merged(
        &self,
        lower: &str,
        user_words: &BTreeSet<String>,
        extra_words: &BTreeSet<String>,
    ) -> bool {
        self.contains_lower(lower) || user_words.contains(lower) || extra_words.contains(lower)
    }

    /// Generates up to `max_suggestions` ranked spelling suggestions for
    /// `original`, prioritizing Damerau-Levenshtein distance-1 transpositions
    /// and edits via [`pica_markdown::rank_suggestions`].
    #[must_use]
    pub fn suggest(
        &self,
        original: &str,
        user_words: &BTreeSet<String>,
        extra_words: &BTreeSet<String>,
        max_suggestions: usize,
    ) -> Vec<String> {
        if max_suggestions == 0 || !original.is_ascii() || original.len() < 2 || original.len() > 40
        {
            return Vec::new();
        }
        let lower = original.to_ascii_lowercase();
        let mut raw_candidates: Vec<String> = Vec::with_capacity(24);
        let mut seen: BTreeSet<String> = BTreeSet::new();

        let mut push_if_known = |cand: &str| {
            if cand != lower
                && self.contains_merged(cand, user_words, extra_words)
                && seen.insert(cand.to_owned())
            {
                raw_candidates.push(cand.to_owned());
            }
        };

        // 1. Fast O(26 * len * log N) distance-1 edits (transpositions,
        //    deletions, substitutions, insertions).
        let bytes = lower.as_bytes();
        let len = bytes.len();
        let mut scratch = String::with_capacity(len + 1);

        // Adjacent transpositions first (`teh` -> `the`, `recieve` -> `receive`).
        for i in 0..len.saturating_sub(1) {
            if bytes[i] == bytes[i + 1] {
                continue;
            }
            scratch.clear();
            scratch.push_str(&lower[..i]);
            scratch.push(char::from(bytes[i + 1]));
            scratch.push(char::from(bytes[i]));
            scratch.push_str(&lower[i + 2..]);
            push_if_known(&scratch);
        }

        // Single-character deletions (`helllo` -> `hello`, `untill` -> `until`).
        for i in 0..len {
            scratch.clear();
            scratch.push_str(&lower[..i]);
            scratch.push_str(&lower[i + 1..]);
            push_if_known(&scratch);
        }

        // Single-character substitutions (`seperate` -> `separate`, `grammer` -> `grammar`).
        for i in 0..len {
            for ch in b'a'..=b'z' {
                if ch == bytes[i] {
                    continue;
                }
                scratch.clear();
                scratch.push_str(&lower[..i]);
                scratch.push(char::from(ch));
                scratch.push_str(&lower[i + 1..]);
                push_if_known(&scratch);
            }
        }

        // Single-character insertions (`occured` -> `occurred`, `speling` -> `spelling`).
        for i in 0..=len {
            for ch in (b'a'..=b'z').chain(std::iter::once(b'\'')) {
                scratch.clear();
                scratch.push_str(&lower[..i]);
                scratch.push(char::from(ch));
                scratch.push_str(&lower[i..]);
                push_if_known(&scratch);
            }
        }

        // Always inspect tiny user/extra/dev sets for distance <= 2.
        for word in user_words
            .iter()
            .map(String::as_str)
            .chain(extra_words.iter().map(String::as_str))
            .chain(DEV_TECH_WORDS.iter().copied())
        {
            if word.len().abs_diff(len) <= 2
                && word != lower
                && damerau_levenshtein_distance(&lower, word) <= 2
                && seen.insert(word.to_owned())
            {
                raw_candidates.push(word.to_owned());
            }
        }

        // 2. If distance-1 yielded fewer than `max_suggestions` candidates, run
        //    a bitmask-pruned distance-2 scan over the compact arena.
        if raw_candidates.len() < max_suggestions && len >= 4 {
            let q_mask = ascii_letter_mask(bytes);
            let q_first = bytes[0];
            let q_second = bytes[1];
            for (idx, &(s, e)) in self.spans.iter().enumerate() {
                let w_len = (e - s) as usize;
                if w_len.abs_diff(len) > 2 {
                    continue;
                }
                if (self.masks[idx] ^ q_mask).count_ones() > 4 {
                    continue;
                }
                let cand = self.word_at(idx);
                let cb = cand.as_bytes();
                // Require at least one of the first two characters to overlap
                // for longer words so scan stays sub-millisecond.
                if len >= 5 && cb[0] != q_first && cb[0] != q_second && cb.get(1) != Some(&q_first)
                {
                    continue;
                }
                if damerau_levenshtein_distance(&lower, cand) <= 2 && seen.insert(cand.to_owned()) {
                    raw_candidates.push(cand.to_owned());
                    if raw_candidates.len() >= 48 {
                        break;
                    }
                }
            }
        }

        // 3. Apply original word casing and rank via `#503-PR1`'s Damerau-Levenshtein ranker.
        let cased: Vec<String> = raw_candidates
            .iter()
            .map(|c| apply_word_casing(original, c))
            .collect();
        let mut ranked = rank_suggestions(original, &cased);
        ranked.truncate(max_suggestions);
        ranked
    }
}

#[inline]
fn ascii_letter_mask(bytes: &[u8]) -> u32 {
    let mut mask = 0_u32;
    for &b in bytes {
        let lower = b.to_ascii_lowercase();
        if lower.is_ascii_lowercase() {
            mask |= 1_u32 << (lower - b'a');
        }
    }
    mask
}

/// Applies the capitalization pattern of `template` (`ALLCAPS`, `Titlecase`, or
/// `lowercase`) onto `candidate`.
#[must_use]
pub fn apply_word_casing(template: &str, candidate: &str) -> String {
    let mut chars = template.chars();
    let Some(first) = chars.next() else {
        return candidate.to_owned();
    };
    let all_upper = template.chars().filter(|c| c.is_alphabetic()).count() >= 2
        && template
            .chars()
            .filter(|c| c.is_alphabetic())
            .all(char::is_uppercase);
    if all_upper {
        return candidate.to_ascii_uppercase();
    }
    if first.is_uppercase() {
        let mut out = String::with_capacity(candidate.len());
        let mut c_chars = candidate.chars();
        if let Some(cf) = c_chars.next() {
            for up in cf.to_uppercase() {
                out.push(up);
            }
            out.push_str(c_chars.as_str());
            return out;
        }
    }
    candidate.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dev_tech_words_are_strictly_sorted() {
        assert!(DEV_TECH_WORDS.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn lexicon_decodes_and_ranks_transpositions_first() {
        let lex = EnglishLexicon::shared();
        assert!(lex.len() > 100_000);
        assert!(lex.contains_lower("grammar"));
        assert!(lex.contains_lower("markdown"));
        assert!(lex.contains_lower("quickfix"));
        assert!(!lex.contains_lower("teh"));
        assert!(!lex.contains_lower("recieve"));

        let empty = BTreeSet::new();
        let teh = lex.suggest("teh", &empty, &empty, 5);
        assert_eq!(teh.first().map(String::as_str), Some("the"));

        let title = lex.suggest("Teh", &empty, &empty, 5);
        assert_eq!(title.first().map(String::as_str), Some("The"));

        let recieve = lex.suggest("recieve", &empty, &empty, 5);
        assert_eq!(recieve.first().map(String::as_str), Some("receive"));
    }

    #[test]
    fn user_dictionary_persists_atomically_and_reloads() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("user-dictionary.txt");
        let mut dict = UserDictionary::load(&path);
        assert!(dict.is_empty());
        assert!(dict.add_word("PicaCustomTerm").expect("add"));
        assert!(!dict.add_word("picacustomterm").expect("dedup"));
        assert!(!dict.add_word("   ").expect("blank ignored"));
        assert!(!dict.add_word("two words").expect("whitespace rejected"));
        assert!(dict.contains("PICACUSTOMTERM"));

        let reloaded = UserDictionary::load(&path);
        assert_eq!(reloaded.list_words(), vec!["picacustomterm".to_owned()]);

        assert!(dict.remove_word("PicaCustomTerm").expect("remove"));
        assert!(UserDictionary::load(&path).is_empty());
    }
}
