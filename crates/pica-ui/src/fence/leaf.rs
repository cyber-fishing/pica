//! What a previewable fence shows in Live mode: an image, a placeholder,
//! or its editable source with an optional preview or error message.

use std::sync::Arc;

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_editor::{Leaf, LeafKind, RunStyle};

use super::FenceContext;
use super::store::{FenceImage, FenceKey, MAX_SOURCE_BYTES};
use crate::canvas::{BlockOffset, FenceDep};
use crate::render_queue::Slot;
use crate::reveal::{block_range, touched};
use crate::theme::Theme;

/// The Live presentation of a fence with an active renderer.
pub(crate) enum FencePreview {
    /// The source is untouched; only the static image is shown.
    Rendered(Arc<FenceImage>),
    /// The source is untouched and the first render is pending.
    Placeholder,
    /// The source is editable, with a preview below it when one is ready.
    Source {
        /// The ready preview, if any.
        preview: Option<Arc<FenceImage>>,
        /// A parse, resource-limit or timeout error to show below the source.
        error: Option<Arc<str>>,
    },
}

/// Returns the preview presentation of `leaf`; ordinary code fences and Source
/// mode never enter this path.
pub(crate) fn present(
    cx: &FenceContext<'_>,
    theme: &Theme,
    text: &Rope,
    origin: BufferOffset,
    leaf: &Leaf,
    deps: &mut Vec<FenceDep>,
) -> Option<FencePreview> {
    let LeafKind::CodeBlock {
        language: Some(language),
    } = &leaf.kind
    else {
        return None;
    };
    let renderer = cx.store.renderer(language)?;
    let source = code_source(text, leaf, renderer.max_source_bytes.min(MAX_SOURCE_BYTES))?;
    let key = FenceKey::new(renderer, &source, theme, cx.scale);
    let range = block_range(text, &leaf.content_range);
    let revealed = touched(cx.reveal, &range);
    let slot = cx.store.lookup(&key);
    deps.push(FenceDep {
        range: BlockOffset::relative(origin, range.start)..BlockOffset::relative(origin, range.end),
        revealed,
        key,
        pending: matches!(slot, Slot::Pending),
    });
    Some(match (revealed, slot) {
        (_, Slot::Failed(error)) => FencePreview::Source {
            preview: None,
            error: Some(Arc::from(format!(
                "{}: {error}",
                crate::i18n::tr(renderer.error_key)
            ))),
        },
        (false, Slot::Ready(image)) => FencePreview::Rendered(image),
        (false, Slot::Pending) => FencePreview::Placeholder,
        (true, Slot::Ready(image)) => FencePreview::Source {
            preview: Some(image),
            error: None,
        },
        (true, Slot::Pending) => FencePreview::Source {
            preview: None,
            error: None,
        },
    })
}

/// Concatenates this leaf's CST-derived code runs, excluding fences and
/// container prefixes. At most one Unicode scalar beyond the source limit is
/// copied: the host returns a size error through the same visible
/// error path as every other failure without allocating an enormous source.
fn code_source(text: &Rope, leaf: &Leaf, limit: usize) -> Option<String> {
    let mut source = String::new();
    for run in &leaf.runs {
        if !run.style.contains(RunStyle::CODE) || run.style.contains(RunStyle::SYNTAX) {
            continue;
        }
        let part = text.slice(run.range.clone());
        let remaining = limit + 1 - source.len();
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
