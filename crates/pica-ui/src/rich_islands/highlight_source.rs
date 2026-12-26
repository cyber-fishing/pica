//! Extracted fenced-code source buffers and CST `CodeBody` lookup helpers for [`super`].

use std::ops::Range;
use std::sync::Arc;

use pica_buffer::{BufferOffset, Rope, TextSource};
#[cfg(test)]
use pica_editor::Run;
use pica_editor::RunStyle;
use pica_markdown::{RedNode, SyntaxKind};

use super::{BufferScopeSpan, MAX_CODE_BYTES, MAX_CODE_LINE_BYTES};
use crate::theme::CodeScope;

/// One contiguous mapping between code-local UTF-8 bytes and document buffer offsets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CodeSegment {
    /// Byte range inside [`CodeSource::content`].
    pub code: Range<usize>,
    /// Corresponding byte range inside the document [`Rope`].
    pub buffer: Range<BufferOffset>,
}

/// Extracted literal code body of a fenced block without fences or quote/list prefixes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CodeSource {
    /// Exact UTF-8 code bytes passed to the syntax highlighter.
    pub content: Arc<str>,
    /// Ordered segment mapping back to document buffer offsets.
    pub segments: Arc<[CodeSegment]>,
}

impl CodeSource {
    /// Extracts the code body from `runs` clipped to a CST `CodeBody` range `body`.
    ///
    /// Trailing `\r`/`\n` characters are stripped so Live and Source projections share
    /// the exact same cache key. Returns `None` for empty bodies or bodies exceeding
    /// [`MAX_CODE_BYTES`] or [`MAX_CODE_LINE_BYTES`].
    #[cfg(test)]
    #[must_use]
    pub(crate) fn from_runs(text: &Rope, body: &Range<BufferOffset>, runs: &[Run]) -> Option<Self> {
        Self::from_styled_ranges(text, body, runs.iter().map(|r| (r.range.clone(), r.style)))
    }

    /// Extracts the code body from arbitrary `(range, style)` runs clipped to a CST
    /// `CodeBody` range `body`, skipping `SYNTAX` container prefixes and fences while
    /// preserving per-segment buffer mappings.
    #[must_use]
    pub(crate) fn from_styled_ranges(
        text: &Rope,
        body: &Range<BufferOffset>,
        runs: impl IntoIterator<Item = (Range<BufferOffset>, RunStyle)>,
    ) -> Option<Self> {
        let mut content = String::new();
        let mut segments: Vec<CodeSegment> = Vec::new();
        for (run_range, style) in runs {
            if !style.contains(RunStyle::CODE) || style.contains(RunStyle::SYNTAX) {
                continue;
            }
            let buffer = run_range.start.max(body.start)..run_range.end.min(body.end);
            if buffer.start >= buffer.end {
                continue;
            }
            let start = content.len();
            content.push_str(&text.slice(buffer.clone()));
            let code = start..content.len();
            if let Some(prev) = segments.last_mut()
                && prev.code.end == code.start
                && prev.buffer.end == buffer.start
            {
                prev.code.end = code.end;
                prev.buffer.end = buffer.end;
            } else {
                segments.push(CodeSegment { code, buffer });
            }
        }
        while content.ends_with(['\n', '\r']) {
            content.pop();
            if let Some(last) = segments.last_mut() {
                last.code.end = last.code.end.saturating_sub(1);
                last.buffer.end = BufferOffset::new(last.buffer.end.get().saturating_sub(1));
                if last.code.is_empty() {
                    segments.pop();
                }
            }
        }
        if !within_limits(&content) {
            return None;
        }
        Some(Self {
            content: Arc::from(content),
            segments: Arc::from(segments),
        })
    }

    /// Builds a [`CodeSource`] directly from contiguous code text anchored at `origin`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn from_plain(code: &str, origin: BufferOffset) -> Option<Self> {
        let trimmed = code.trim_end_matches(['\n', '\r']);
        if !within_limits(trimmed) {
            return None;
        }
        let len = trimmed.len();
        Some(Self {
            content: Arc::from(trimmed),
            segments: Arc::from([CodeSegment {
                code: 0..len,
                buffer: origin..(origin + len),
            }]),
        })
    }

    /// Maps one code-local UTF-8 byte range to document buffer ranges, splitting cleanly
    /// across container prefixes (blockquotes, lists, callouts).
    #[must_use]
    pub(crate) fn map_scope(&self, range: &Range<usize>, scope: CodeScope) -> Vec<BufferScopeSpan> {
        let mut mapped: Vec<BufferScopeSpan> = Vec::new();
        let first = self
            .segments
            .partition_point(|seg| seg.code.end <= range.start);
        for segment in &self.segments[first..] {
            if segment.code.start >= range.end {
                break;
            }
            let start = range.start.max(segment.code.start);
            let end = range.end.min(segment.code.end);
            if start >= end {
                continue;
            }
            let buf_start = segment.buffer.start + (start - segment.code.start);
            let buf_end = segment.buffer.start + (end - segment.code.start);
            if let Some(prev) = mapped.last_mut()
                && prev.scope == scope
                && prev.range.end == buf_start
            {
                prev.range.end = buf_end;
            } else {
                mapped.push(BufferScopeSpan {
                    range: buf_start..buf_end,
                    scope,
                });
            }
        }
        mapped
    }
}

pub(super) fn within_limits(content: &str) -> bool {
    !content.is_empty()
        && content.len() <= MAX_CODE_BYTES
        && !content
            .as_bytes()
            .split(|byte| *byte == b'\n')
            .any(|line| line.len() > MAX_CODE_LINE_BYTES)
}

/// Finds the literal `SyntaxKind::CodeBody` range beneath a top-level CST block,
/// including fenced blocks nested inside quotes, lists, or callouts.
#[cfg(test)]
#[must_use]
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

/// Finds the literal `SyntaxKind::CodeBody` range beneath `block` that lies within
/// `leaf_range`, disambiguating containers (blockquotes, lists, callouts) holding
/// multiple fenced code blocks.
#[must_use]
pub(crate) fn code_body_range_in(
    block: &RedNode,
    leaf_range: &Range<BufferOffset>,
) -> Option<Range<BufferOffset>> {
    let mut stack = vec![block.clone()];
    while let Some(node) = stack.pop() {
        let range = node.range();
        if range.end <= leaf_range.start || range.start >= leaf_range.end {
            continue;
        }
        if node.kind() == SyntaxKind::CodeBody
            && range.start >= leaf_range.start
            && range.end <= leaf_range.end
        {
            return Some(range);
        }
        let mut children: Vec<_> = node.child_nodes().collect();
        stack.extend(children.drain(..).rev());
    }
    None
}
