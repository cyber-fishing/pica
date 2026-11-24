//! Native Tree-sitter backend. Configurations are global and immutable;
//! highlighters (and therefore parsers) are reused within each worker thread.

use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};

use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};

use super::store::{CANCELLED, HighlightError};
use super::{CodeScope, HighlightRequest, ScopeResult, ScopeSpan};

thread_local! {
    static HIGHLIGHTER: RefCell<Highlighter> = RefCell::new(Highlighter::new());
}

/// Shared capture names. Their indices never enter the cache: events are
/// immediately reduced to grammar-independent [`CodeScope`] values.
const HIGHLIGHT_NAMES: &[&str] = &[
    "attribute",
    "boolean",
    "character",
    "comment",
    "comment.documentation",
    "constant",
    "constant.builtin",
    "constructor",
    "embedded",
    "escape",
    "field",
    "float",
    "function",
    "function.builtin",
    "function.macro",
    "function.method",
    "keyword",
    "label",
    "method",
    "module",
    "number",
    "operator",
    "property",
    "property.builtin",
    "punctuation",
    "punctuation.bracket",
    "punctuation.delimiter",
    "punctuation.special",
    "string",
    "string.escape",
    "string.regexp",
    "string.special",
    "string.special.symbol",
    "tag",
    "type",
    "type.builtin",
    "type.parameter",
    "variable",
    "variable.builtin",
    "variable.member",
    "variable.parameter",
];

struct LanguageConfiguration {
    id: &'static str,
    config: HighlightConfiguration,
}

static CONFIGURATIONS: OnceLock<Result<Vec<LanguageConfiguration>, String>> = OnceLock::new();

pub(super) fn canonical_language(language: &str) -> Option<&'static str> {
    let language = language.trim().to_ascii_lowercase();
    match language.as_str() {
        "rust" | "rs" => Some("rust"),
        "javascript" | "js" | "jsx" | "mjs" | "cjs" | "node" => Some("javascript"),
        "python" | "py" | "python3" => Some("python"),
        "json" | "jsonc" => Some("json"),
        _ => None,
    }
}

fn build(id: &'static str) -> Result<HighlightConfiguration, String> {
    let mut config = match id {
        "rust" => HighlightConfiguration::new(
            tree_sitter_rust::LANGUAGE.into(),
            "rust",
            tree_sitter_rust::HIGHLIGHTS_QUERY,
            tree_sitter_rust::INJECTIONS_QUERY,
            "",
        ),
        "javascript" => HighlightConfiguration::new(
            tree_sitter_javascript::LANGUAGE.into(),
            "javascript",
            &format!(
                "{}\n{}",
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_javascript::JSX_HIGHLIGHT_QUERY
            ),
            tree_sitter_javascript::INJECTIONS_QUERY,
            tree_sitter_javascript::LOCALS_QUERY,
        ),
        "python" => HighlightConfiguration::new(
            tree_sitter_python::LANGUAGE.into(),
            "python",
            tree_sitter_python::HIGHLIGHTS_QUERY,
            "",
            "",
        ),
        "json" => HighlightConfiguration::new(
            tree_sitter_json::LANGUAGE.into(),
            "json",
            tree_sitter_json::HIGHLIGHTS_QUERY,
            "",
            "",
        ),
        _ => return Err(format!("unknown canonical language {id}")),
    }
    .map_err(|error| error.to_string())?;
    config.configure(HIGHLIGHT_NAMES);
    Ok(config)
}

fn configurations() -> Result<&'static [LanguageConfiguration], Arc<str>> {
    CONFIGURATIONS
        .get_or_init(|| {
            ["rust", "javascript", "python", "json"]
                .into_iter()
                .map(|id| {
                    Ok(LanguageConfiguration {
                        id,
                        config: build(id)?,
                    })
                })
                .collect()
        })
        .as_ref()
        .map(Vec::as_slice)
        .map_err(|error| Arc::from(error.as_str()))
}

pub(super) fn render(request: &HighlightRequest) -> ScopeResult {
    if request.cancel.load(Ordering::SeqCst) & CANCELLED != 0 {
        return Err(HighlightError::Cancelled);
    }
    let configs = configurations().map_err(HighlightError::Backend)?;
    let config = configs
        .iter()
        .find(|config| request.key.language.as_ref() == config.id)
        .ok_or(HighlightError::Unsupported)?;
    let source = request.source.content.as_bytes();
    HIGHLIGHTER.with(|highlighter| {
        let mut highlighter = highlighter.borrow_mut();
        highlighter.parser.reset();
        let events = highlighter
            .highlight(
                &config.config,
                source,
                Some(request.cancel.as_ref()),
                // Fenced bodies are already one language. Do not recursively
                // parse injections without an explicit language allowlist.
                |_| None,
            )
            .map_err(|error| HighlightError::Backend(Arc::from(error.to_string())))?;
        let mut active = Vec::new();
        let mut spans: Vec<ScopeSpan> = Vec::new();
        for event in events {
            let event = event.map_err(|error| {
                if request.cancel.load(Ordering::SeqCst) != 0 {
                    HighlightError::Cancelled
                } else {
                    HighlightError::Backend(Arc::from(error.to_string()))
                }
            })?;
            match event {
                HighlightEvent::HighlightStart(highlight) => active.push(highlight),
                HighlightEvent::HighlightEnd => {
                    active.pop();
                }
                HighlightEvent::Source { start, end } => {
                    if start >= end || end > source.len() {
                        continue;
                    }
                    let Some(scope) = active
                        .last()
                        .and_then(|highlight| HIGHLIGHT_NAMES.get(highlight.0))
                        .and_then(|name| CodeScope::from_name(name))
                    else {
                        continue;
                    };
                    if let Some(previous) = spans.last_mut()
                        && previous.scope == scope
                        && previous.range.end == start
                    {
                        previous.range.end = end;
                    } else {
                        spans.push(ScopeSpan {
                            range: start..end,
                            scope,
                        });
                    }
                }
            }
        }
        highlighter.parser.reset();
        Ok(spans)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::highlight::{CodeKey, CodeSegment, CodeSource};
    use pica_buffer::{BufferOffset, Revision};
    use std::sync::atomic::AtomicUsize;

    fn request(language: &str, content: &str) -> HighlightRequest {
        let source = CodeSource {
            content: Arc::from(content),
            segments: Arc::from([CodeSegment {
                code: 0..content.len(),
                buffer: BufferOffset::ZERO..BufferOffset::new(content.len()),
            }]),
        };
        let language = Arc::from(canonical_language(language).expect("known grammar"));
        HighlightRequest {
            id: 1,
            key: CodeKey::new(&source, language),
            revision: Revision::new(1),
            source,
            cancel: Arc::new(AtomicUsize::new(0)),
        }
    }

    #[test]
    fn aliases_are_canonical_and_unknown_languages_fall_back() {
        assert_eq!(canonical_language(" RS "), Some("rust"));
        assert_eq!(canonical_language("jsx"), Some("javascript"));
        assert_eq!(canonical_language("py"), Some("python"));
        assert_eq!(canonical_language("not-a-language"), None);
    }

    #[test]
    fn grammars_emit_semantic_scopes_for_cjk_emoji_and_crlf() {
        for (language, code, expected) in [
            (
                "rust",
                "// 注释 😀\r\nfn main() { let 名 = \"值\"; }\r\n",
                CodeScope::Comment,
            ),
            (
                "javascript",
                "// 注释 😀\r\nconst 名 = \"值\";\r\n",
                CodeScope::Comment,
            ),
            ("python", "# 注释 😀\r\n名 = \"值\"\r\n", CodeScope::Comment),
            (
                "json",
                "{\"名\": \"值😀\", \"n\": 42}\r\n",
                CodeScope::Number,
            ),
        ] {
            let spans = render(&request(language, code)).expect("grammar highlights code");
            assert!(!spans.is_empty(), "{language}");
            assert!(spans.iter().all(|span| {
                span.range.start < span.range.end
                    && span.range.end <= code.len()
                    && code.is_char_boundary(span.range.start)
                    && code.is_char_boundary(span.range.end)
            }));
            assert!(
                spans.iter().any(|span| span.scope == expected),
                "{language}: {spans:?}"
            );
        }
    }

    #[test]
    fn pre_cancelled_work_does_not_parse() {
        let request = request("rust", "fn main() {}");
        request.cancel.store(CANCELLED, Ordering::SeqCst);
        assert_eq!(render(&request), Err(HighlightError::Cancelled));
    }
}
