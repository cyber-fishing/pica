//! What a `$$` block shows (docs §8.4): the typeset formula, a one-line
//! placeholder while it renders, or its source.

use std::sync::Arc;

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_editor::{Leaf, LeafKind};

use super::source::{block_body, touched};
use super::store::{MathImage, MathKey};
use super::{MathContext, Slot};
use crate::canvas::{BlockOffset, MathDep};
use crate::theme::Theme;

/// How a math block leaf is presented.
pub enum BlockMath {
    /// Not touched by a selection and typeset: only the image is shown.
    Rendered(Arc<MathImage>),
    /// Not touched, still rendering: an empty one-line surface.
    Placeholder,
    /// The editable source, because a selection touches the block or the
    /// formula is broken.
    Source {
        /// The typeset formula to show below the source, when it is ready.
        preview: Option<Arc<MathImage>>,
        /// The formula cannot be typeset: mark the block with the error tint.
        failed: bool,
    },
}

/// The extent of `leaf` whose being touched reveals the source: the node
/// without its final line ending, so a caret at the start of the next line
/// does not.
fn reveal_range(text: &Rope, leaf: &Leaf) -> std::ops::Range<BufferOffset> {
    let content = &leaf.content_range;
    let tail = text.slice(content.end.saturating_sub(2).max(content.start)..content.end);
    let trim = if tail.ends_with("\r\n") {
        2
    } else {
        usize::from(tail.ends_with('\n'))
    };
    content.start..content.end.saturating_sub(trim)
}

/// The presentation of `leaf` when it is a math block with a formula, and the
/// dependency it adds to `deps`; `None` for any other leaf.
pub fn present(
    cx: &MathContext<'_>,
    theme: &Theme,
    text: &Rope,
    origin: BufferOffset,
    leaf: &Leaf,
    deps: &mut Vec<MathDep>,
) -> Option<BlockMath> {
    if !matches!(leaf.kind, LeafKind::MathBlock) {
        return None;
    }
    let source = text.slice(block_body(&leaf.runs)?);
    if source.trim().is_empty() {
        return None;
    }
    let size = theme.base_font_size * theme.math_block_scale;
    let key = MathKey::new(&source, true, size, theme.text, cx.scale);
    let range = reveal_range(text, leaf);
    let revealed = touched(cx.reveal, &range);
    let slot = cx.store.lookup(&key);
    deps.push(MathDep {
        range: BlockOffset::relative(origin, range.start)..BlockOffset::relative(origin, range.end),
        revealed,
        key,
        pending: matches!(slot, Slot::Pending),
    });
    Some(match (revealed, slot) {
        (_, Slot::Failed(_)) => BlockMath::Source {
            preview: None,
            failed: true,
        },
        (false, Slot::Ready(image)) => BlockMath::Rendered(image),
        (false, Slot::Pending) => BlockMath::Placeholder,
        (true, Slot::Ready(image)) => BlockMath::Source {
            preview: Some(image),
            failed: false,
        },
        (true, Slot::Pending) => BlockMath::Source {
            preview: None,
            failed: false,
        },
    })
}
