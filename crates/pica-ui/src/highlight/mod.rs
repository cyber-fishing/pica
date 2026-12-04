//! Asynchronous fenced-code highlighting. Markdown structure still comes from
//! `pica-markdown`; Tree-sitter only classifies the literal body of a supported
//! fenced block in Live and Source modes.
//!
//! The cache is keyed by `(content hash, canonical language ID)` and contains
//! semantic scope IDs over code-local UTF-8 byte ranges, never theme colours.
//! Requests separately carry the document revision and cancellation state.

#[cfg(feature = "syntax-highlighting")]
mod backend;
#[cfg(not(feature = "syntax-highlighting"))]
#[path = "backend_disabled.rs"]
mod backend;
mod store;
mod view;

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

use pica_buffer::{BufferOffset, Revision, Rope, TextSource};
use pica_editor::{Run, RunStyle};
use pica_markdown::{RedNode, SyntaxKind};

pub(crate) use store::HighlightSlot;
pub use store::{HighlightCacheStats, HighlightError, HighlightStore};

#[cfg(feature = "syntax-highlighting")]
pub(crate) const PLUGIN: crate::official_plugins::OfficialPlugin =
    crate::official_plugins::OfficialPlugin {
        id: "code_highlighting",
        title_key: "settings.plugin_code_highlighting",
        description_key: "settings.plugin_code_highlighting_description",
        category: crate::official_plugins::PluginCategory::Writing,
        use_hint_key: "settings.plugin_code_highlighting_use",
        contributions: &[],
    };

pub(crate) fn enabled(cx: &gpui::App) -> bool {
    #[cfg(feature = "syntax-highlighting")]
    {
        PLUGIN.enabled(cx)
    }
    #[cfg(not(feature = "syntax-highlighting"))]
    {
        let _ = cx;
        false
    }
}

/// The largest code body submitted to Tree-sitter.
const MAX_CODE_BYTES: usize = 256 * 1024;
/// A line larger than the canvas's shaping chunk is never sent to a parser.
const MAX_CODE_LINE_BYTES: usize = 4 * 1024;

/// Theme-independent semantic scopes shared by every grammar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CodeScope {
    /// Keywords and other control syntax.
    Keyword,
    /// String and character literals.
    String,
    /// Numeric and boolean literals.
    Number,
    /// Comments and documentation comments.
    Comment,
    /// Function and method names.
    Function,
    /// Type, module and constructor names.
    Type,
    /// Variables and parameters.
    Variable,
    /// Fields, members and properties.
    Property,
    /// Operators.
    Operator,
    /// Brackets and punctuation.
    Punctuation,
    /// Constants and built-in values.
    Constant,
    /// Markup tags.
    Tag,
    /// Attributes and annotations.
    Attribute,
    /// Escape sequences and special strings.
    Escape,
    /// Embedded language content.
    Embedded,
}

impl CodeScope {
    #[cfg(feature = "syntax-highlighting")]
    fn from_name(name: &str) -> Option<Self> {
        let root = name.split('.').next().unwrap_or(name);
        match root {
            "keyword" => Some(Self::Keyword),
            "string" => Some(Self::String),
            "number" | "boolean" | "float" => Some(Self::Number),
            "comment" => Some(Self::Comment),
            "function" | "method" => Some(Self::Function),
            "type" | "module" | "constructor" => Some(Self::Type),
            "variable" | "label" => Some(Self::Variable),
            "property" | "field" => Some(Self::Property),
            "operator" => Some(Self::Operator),
            "punctuation" => Some(Self::Punctuation),
            "constant" => Some(Self::Constant),
            "tag" => Some(Self::Tag),
            "attribute" => Some(Self::Attribute),
            "escape" | "character" => Some(Self::Escape),
            "embedded" => Some(Self::Embedded),
            _ => None,
        }
    }
}

/// Finds the literal code body below a top-level block, including fences nested
/// in quotes, lists or callouts.
pub(crate) fn code_body_range(block: &RedNode) -> Option<Range<BufferOffset>> {
    let mut stack = vec![block.clone()];
    while let Some(node) = stack.pop() {
        if node.kind() == SyntaxKind::CodeBody {
            return Some(node.range());
        }
        let mut children: Vec<_> = node.child_nodes().collect();
        stack.extend(children.drain(..).rev());
    }
    None
}

/// One contiguous mapping between code-local bytes and original buffer bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeSegment {
    /// The range in the extracted code string.
    pub code: Range<usize>,
    /// The corresponding range in the document.
    pub buffer: Range<BufferOffset>,
}

/// Code extracted from a CST code body, without fences or container prefixes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeSource {
    /// The exact bytes sent to Tree-sitter.
    pub content: Arc<str>,
    /// Ordered one-to-one UTF-8 byte mappings back to the Rope.
    pub segments: Arc<[CodeSegment]>,
}

impl CodeSource {
    /// Extracts code-body runs. `body` comes from the same block's `CodeBody`
    /// CST node, so this never guesses at Markdown syntax.
    #[must_use]
    pub fn from_runs(text: &Rope, body: &Range<BufferOffset>, runs: &[Run]) -> Option<Self> {
        let mut content = String::new();
        let mut segments: Vec<CodeSegment> = Vec::new();
        for run in runs {
            if !run.style.contains(RunStyle::CODE) || run.style.contains(RunStyle::SYNTAX) {
                continue;
            }
            let buffer = run.range.start.max(body.start)..run.range.end.min(body.end);
            if buffer.start >= buffer.end {
                continue;
            }
            let start = content.len();
            content.push_str(&text.slice(buffer.clone()));
            let code = start..content.len();
            if let Some(previous) = segments.last_mut()
                && previous.code.end == code.start
                && previous.buffer.end == buffer.start
            {
                previous.code.end = code.end;
                previous.buffer.end = buffer.end;
            } else {
                segments.push(CodeSegment { code, buffer });
            }
        }
        // Live layouts end the last code line before its line ending and
        // Source layouts include it; drop it so both share one cache entry.
        // A trailing line ending never changes the scopes of the code.
        while content.ends_with(['\n', '\r']) {
            content.pop();
            if let Some(last) = segments.last_mut() {
                last.code.end -= 1;
                last.buffer.end = BufferOffset::new(last.buffer.end.get() - 1);
                if last.code.is_empty() {
                    segments.pop();
                }
            }
        }
        if content.is_empty()
            || content.len() > MAX_CODE_BYTES
            || content
                .as_bytes()
                .split(|byte| *byte == b'\n')
                .any(|line| line.len() > MAX_CODE_LINE_BYTES)
        {
            return None;
        }
        Some(Self {
            content: Arc::from(content),
            segments: Arc::from(segments),
        })
    }

    /// Maps one code-local scope to original buffer ranges, splitting it at
    /// container-prefix boundaries. All ranges remain UTF-8 boundaries because
    /// both Tree-sitter and the CST report byte offsets.
    #[must_use]
    pub fn map_scope(&self, range: &Range<usize>, scope: CodeScope) -> Vec<BufferScopeSpan> {
        let mut mapped: Vec<BufferScopeSpan> = Vec::new();
        for segment in self.segments.iter() {
            let start = range.start.max(segment.code.start);
            let end = range.end.min(segment.code.end);
            if start >= end {
                continue;
            }
            let buffer_start = segment.buffer.start + (start - segment.code.start);
            let buffer_end = segment.buffer.start + (end - segment.code.start);
            if let Some(previous) = mapped.last_mut()
                && previous.scope == scope
                && previous.range.end == buffer_start
            {
                previous.range.end = buffer_end;
            } else {
                mapped.push(BufferScopeSpan {
                    range: buffer_start..buffer_end,
                    scope,
                });
            }
        }
        mapped
    }
}

/// A semantic scope over original document bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BufferScopeSpan {
    /// The buffer range to colour.
    pub range: Range<BufferOffset>,
    /// Its grammar-independent semantic scope.
    pub scope: CodeScope,
}

/// The identity of cached scopes. Revisions deliberately do not participate:
/// the same code and language have the same scopes wherever they appear.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CodeKey {
    /// A digest of the exact extracted code.
    pub content_hash: u64,
    /// The canonical grammar ID, not a user-supplied alias.
    pub language: Arc<str>,
    /// Content length makes accidental digest collisions still less likely.
    pub content_len: usize,
}

impl CodeKey {
    /// Builds a cache identity for an extracted code body.
    #[must_use]
    pub fn new(source: &CodeSource, language: Arc<str>) -> Self {
        let mut hasher = DefaultHasher::new();
        source.content.hash(&mut hasher);
        Self {
            content_hash: hasher.finish(),
            language,
            content_len: source.content.len(),
        }
    }
}

/// A queued background parse.
#[derive(Clone)]
pub(crate) struct HighlightRequest {
    pub id: u64,
    pub key: CodeKey,
    pub revision: Revision,
    pub source: CodeSource,
    pub cancel: Arc<std::sync::atomic::AtomicUsize>,
}

/// The spans produced by one background parse, still code-local.
pub(crate) type ScopeResult = Result<Vec<ScopeSpan>, HighlightError>;

/// One semantic scope over code-local UTF-8 bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScopeSpan {
    pub range: Range<usize>,
    pub scope: CodeScope,
}

pub(crate) fn canonical_language(language: &str) -> Option<&'static str> {
    backend::canonical_language(language)
}

pub(crate) fn render_request(request: &HighlightRequest) -> ScopeResult {
    backend::render(request)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_editor::{DisplayMap, ProjectionPolicy, present_block};
    use pica_markdown::{DialectFlags, SyntaxTree};

    fn code(markdown: &str) -> Option<CodeSource> {
        let text = Rope::from(markdown);
        let tree = SyntaxTree::parse(&text, DialectFlags::pica());
        let node = tree.top_level_block(0)?;
        let body = code_body_range(&node)?;
        let map = DisplayMap::build(&text, &tree, ProjectionPolicy::RawSource, &[], None);
        let block = present_block(&text, &tree, &map, 0)?;
        CodeSource::from_runs(&text, &body, &block.leaves.first()?.runs)
    }

    #[test]
    fn extraction_excludes_fences_and_quote_prefixes_and_maps_crlf() {
        let source = code("> ```rust\r\n> fn 名() { 😀 }\r\n> ```\r\n")
            .expect("supported-sized code source");
        assert_eq!(source.content.as_ref(), "fn 名() { 😀 }");
        let function = source.content.find("名").expect("CJK identifier");
        let mapped = source.map_scope(&(function..function + "名".len()), CodeScope::Function);
        assert_eq!(mapped.len(), 1);
        assert_eq!(mapped[0].range.start.get(), 16);
        assert_eq!(mapped[0].range.end.get(), 19);
    }

    #[test]
    fn long_lines_and_oversized_bodies_are_not_submitted() {
        let long = format!("```text\n{}\n```", "x".repeat(MAX_CODE_LINE_BYTES + 1));
        assert!(code(&long).is_none());
        let huge = format!("```text\n{}\n```", "x\n".repeat(MAX_CODE_BYTES / 2 + 1));
        assert!(code(&huge).is_none());
    }

    #[test]
    fn scope_mapping_splits_at_discontiguous_container_segments() {
        let source = CodeSource {
            content: Arc::from("abcd"),
            segments: Arc::from([
                CodeSegment {
                    code: 0..2,
                    buffer: BufferOffset::new(10)..BufferOffset::new(12),
                },
                CodeSegment {
                    code: 2..4,
                    buffer: BufferOffset::new(20)..BufferOffset::new(22),
                },
            ]),
        };
        let mapped = source.map_scope(&(0..4), CodeScope::String);
        assert_eq!(
            mapped
                .iter()
                .map(|span| span.range.start.get()..span.range.end.get())
                .collect::<Vec<_>>(),
            [10..12, 20..22]
        );
    }
}
