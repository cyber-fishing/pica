//! `rune-highlights` language resolution, scope classification, and off-thread runner.

#[cfg(feature = "syntax-highlighting")]
mod enabled {
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use rune_highlights::{Highlighter, Lang, Token};

    #[cfg(test)]
    use super::super::within_limits;
    use super::super::{CANCELLED, HighlightError, HighlightRequest, ScopeSpan};
    use crate::theme::CodeScope;

    thread_local! {
        static HIGHLIGHTER: RefCell<Highlighter> = RefCell::new(Highlighter::new());
    }

    fn resolve_lang(language: &str) -> Option<Lang> {
        let trimmed = language.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(lang) = Lang::from_name(trimmed) {
            return (lang != Lang::PLAIN).then_some(lang);
        }
        let mapped = match trimmed.to_ascii_lowercase().as_str() {
            "postgres" | "postgresql" | "psql" | "mysql" | "sqlite" | "tsql" => "sql",
            "ksh" => "shellscript",
            "plist" | "xaml" => "xml",
            "nasm" => "asm",
            "wast" => "wasm",
            "bazel" | "bzl" | "starlark" | "python3" => "python",
            "node" => "javascript",
            _ => return None,
        };
        Lang::from_name(mapped).filter(|&lang| lang != Lang::PLAIN)
    }

    pub(in super::super) fn canonical_language(language: &str) -> Option<&'static str> {
        resolve_lang(language).map(Lang::name)
    }

    fn scope_from_token(token: Token) -> Option<CodeScope> {
        let name = token.name();
        match name {
            "none" | "background" | "foreground" | "primary" | "text.jsx" | "predictive"
            | "hint" => return None,
            "string.escape" => return Some(CodeScope::Escape),
            "text.literal" | "link_text" | "link_uri" => return Some(CodeScope::String),
            "title" | "emphasis" | "emphasis.strong" => return Some(CodeScope::Keyword),
            "diff.plus" => return Some(CodeScope::String),
            "diff.minus" => return Some(CodeScope::Attribute),
            _ => {}
        }
        let root = name.split('.').next().unwrap_or(name);
        match root {
            "keyword" => Some(CodeScope::Keyword),
            "string" => Some(CodeScope::String),
            "number" | "float" => Some(CodeScope::Number),
            "boolean" | "constant" | "variant" => Some(CodeScope::Constant),
            "comment" => Some(CodeScope::Comment),
            "function" | "method" => Some(CodeScope::Function),
            "type" | "module" | "constructor" | "namespace" | "enum" => Some(CodeScope::Type),
            "variable" | "label" => Some(CodeScope::Variable),
            "property" | "field" => Some(CodeScope::Property),
            "operator" => Some(CodeScope::Operator),
            "punctuation" => Some(CodeScope::Punctuation),
            "tag" | "selector" => Some(CodeScope::Tag),
            "attribute" | "preproc" | "diff" => Some(CodeScope::Attribute),
            "escape" | "character" => Some(CodeScope::Escape),
            "embedded" => Some(CodeScope::Embedded),
            _ => None,
        }
    }

    pub(in super::super) fn render(
        request: &HighlightRequest,
    ) -> Result<Vec<ScopeSpan>, HighlightError> {
        run_highlight(
            request.key.language.as_ref(),
            request.source.content.as_ref(),
            &request.cancel,
        )
    }

    #[cfg(test)]
    pub(in super::super) fn highlight_sync(
        language: &str,
        code: &str,
    ) -> Result<Vec<ScopeSpan>, HighlightError> {
        let Some(canonical) = canonical_language(language) else {
            return Err(HighlightError::Unsupported);
        };
        let trimmed = code.trim_end_matches(['\n', '\r']);
        if !within_limits(trimmed) {
            return Ok(Vec::new());
        }
        let cancel = AtomicUsize::new(0);
        run_highlight(canonical, trimmed, &cancel)
    }

    fn run_highlight(
        canonical: &str,
        source_text: &str,
        cancel: &AtomicUsize,
    ) -> Result<Vec<ScopeSpan>, HighlightError> {
        if cancel.load(Ordering::SeqCst) & CANCELLED != 0 {
            return Err(HighlightError::Cancelled);
        }
        let Some(lang) = resolve_lang(canonical) else {
            return Err(HighlightError::Unsupported);
        };
        let tokens = HIGHLIGHTER.with(|cell| cell.borrow_mut().highlight(lang, source_text));
        if cancel.load(Ordering::SeqCst) & CANCELLED != 0 {
            return Err(HighlightError::Cancelled);
        }
        let len = source_text.len();
        let mut spans: Vec<ScopeSpan> = Vec::with_capacity(tokens.len());
        for (range, token) in tokens {
            if range.start >= range.end || range.end > len {
                continue;
            }
            let Some(scope) = scope_from_token(token) else {
                continue;
            };
            if let Some(prev) = spans.last_mut()
                && prev.scope == scope
                && prev.range.end == range.start
            {
                prev.range.end = range.end;
            } else {
                spans.push(ScopeSpan { range, scope });
            }
        }
        Ok(spans)
    }
}

#[cfg(feature = "syntax-highlighting")]
pub(super) use enabled::*;

#[cfg(not(feature = "syntax-highlighting"))]
mod disabled {
    use super::super::{HighlightError, HighlightRequest, ScopeSpan};

    pub(in super::super) fn canonical_language(_language: &str) -> Option<&'static str> {
        None
    }

    pub(in super::super) fn render(
        request: &HighlightRequest,
    ) -> Result<Vec<ScopeSpan>, HighlightError> {
        let _ = &request.source;
        Ok(Vec::new())
    }

    #[cfg(test)]
    pub(in super::super) fn highlight_sync(
        _language: &str,
        _code: &str,
    ) -> Result<Vec<ScopeSpan>, HighlightError> {
        Ok(Vec::new())
    }
}

#[cfg(not(feature = "syntax-highlighting"))]
pub(super) use disabled::*;
