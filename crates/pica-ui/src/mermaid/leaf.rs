//! What a Mermaid fence shows in Live mode: a static diagram, a placeholder,
//! or its editable source with an optional preview or error message.

use std::ops::Range;
use std::sync::Arc;

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_editor::{Leaf, LeafKind, RunStyle};

use super::MermaidContext;
use super::render::MAX_SOURCE_BYTES;
use super::store::{MermaidImage, MermaidKey};
use crate::canvas::{BlockOffset, MermaidDep};
use crate::math::{Slot, source::touched};
use crate::theme::Theme;

/// The Live presentation of one Mermaid code fence.
pub(crate) enum MermaidBlock {
    /// The source is untouched; only the static image is shown.
    Rendered(Arc<MermaidImage>),
    /// The source is untouched and the first render is pending.
    Placeholder,
    /// The source is editable, with a preview below it when one is ready.
    Source {
        /// The ready preview, if any.
        preview: Option<Arc<MermaidImage>>,
        /// A parse, resource-limit or timeout error to show below the source.
        error: Option<Arc<str>>,
    },
}

/// Returns the Mermaid presentation of `leaf`; ordinary code fences and Source
/// mode never enter this path.
pub(crate) fn present(
    cx: &MermaidContext<'_>,
    theme: &Theme,
    text: &Rope,
    origin: BufferOffset,
    leaf: &Leaf,
    deps: &mut Vec<MermaidDep>,
) -> Option<MermaidBlock> {
    let LeafKind::CodeBlock {
        language: Some(language),
    } = &leaf.kind
    else {
        return None;
    };
    if !language.eq_ignore_ascii_case("mermaid") {
        return None;
    }
    let source = code_source(text, leaf)?;
    let key = MermaidKey::new(&source, theme, cx.scale);
    let range = reveal_range(text, leaf);
    let revealed = touched(cx.reveal, &range);
    let slot = cx.store.lookup(&key);
    deps.push(MermaidDep {
        range: BlockOffset::relative(origin, range.start)..BlockOffset::relative(origin, range.end),
        revealed,
        key,
        pending: matches!(slot, Slot::Pending),
    });
    Some(match (revealed, slot) {
        (_, Slot::Failed(error)) => MermaidBlock::Source {
            preview: None,
            error: Some(error),
        },
        (false, Slot::Ready(image)) => MermaidBlock::Rendered(image),
        (false, Slot::Pending) => MermaidBlock::Placeholder,
        (true, Slot::Ready(image)) => MermaidBlock::Source {
            preview: Some(image),
            error: None,
        },
        (true, Slot::Pending) => MermaidBlock::Source {
            preview: None,
            error: None,
        },
    })
}

/// Concatenates this leaf's CST-derived code runs, excluding fences and
/// container prefixes. At most one Unicode scalar beyond the source limit is
/// copied: the renderer then returns `TooLong`, which follows the same visible
/// error path as every other failure without allocating an enormous source.
fn code_source(text: &Rope, leaf: &Leaf) -> Option<String> {
    let mut source = String::new();
    for run in &leaf.runs {
        if !run.style.contains(RunStyle::CODE) || run.style.contains(RunStyle::SYNTAX) {
            continue;
        }
        let part = text.slice(run.range.clone());
        let remaining = MAX_SOURCE_BYTES + 1 - source.len();
        if part.len() >= remaining {
            let mut end = remaining;
            while end < part.len() && !part.is_char_boundary(end) {
                end += 1;
            }
            source.push_str(&part[..end]);
            return Some(source);
        }
        source.push_str(&part);
    }
    (!source.trim().is_empty()).then_some(source)
}

/// The fence without its final line ending, so a caret at the next block does
/// not reveal this source. CRLF is trimmed as one line ending.
fn reveal_range(text: &Rope, leaf: &Leaf) -> Range<BufferOffset> {
    let content = &leaf.content_range;
    let tail = text.slice(content.end.saturating_sub(2).max(content.start)..content.end);
    let trim = if tail.ends_with("\r\n") {
        2
    } else {
        usize::from(tail.ends_with('\n'))
    };
    content.start..content.end.saturating_sub(trim)
}
