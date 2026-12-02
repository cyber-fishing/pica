//! Windowed layout of a huge top-level block (#130).
//!
//! The leaves of a block are cut into groups (see [`lazy_plan`]). Only the
//! groups a view needs are styled and shaped, by the same [`layout_block`]
//! that lays out every other block; the others are placeholder leaves whose
//! heights are estimated, or the ones measured when the group was last
//! shaped. Measured extents are remembered per block in [`LazyHeights`], so
//! positions stay put while the view moves, and the change of the extents
//! above the view is reported as drift for the scroll anchor to cancel.
//!
//! Laying out a group alone is exact: the group is laid out together with the
//! leaf after it (which supplies the gap and the container continuation) and
//! then moved to where the whole block puts it. Callout cards are cut at the
//! group's edges (see [`Part`]).
//!
//! An edit gives the block a new key and may change its number of leaves; the
//! measured extents are carried over to the new groups ([`Measured::carry`]),
//! so only what the edit touched is estimated again.

use std::collections::BTreeSet;
use std::ops::Range;

use pica_buffer::{BufferOffset, Rope};
use pica_editor::{BlockPresentation, Leaf, LeafKind, ViewportProjection, present_block_selected};

use std::sync::Arc;

use crate::canvas::build::{BuildContext, layout_part};
use crate::canvas::cache::{BlockLayoutCache, LayoutKey};
use crate::canvas::decor::Part;
use crate::canvas::layout::{BlockLayout, LeafLayout};
use crate::canvas::lazy_heights::{BlockState, group_for};
use crate::canvas::lazy_plan::{self, GROUP_LEAVES, Measured};

pub use crate::canvas::lazy_heights::{Focus, LazyHeights, Viewing};
use crate::canvas::style::leaf_style;
use crate::canvas::textmap::{BlockOffset, LeafText};
use crate::canvas::vertical::{BlockGap, leaf_gap};

/// Blocks at least this long (in bytes) are laid out by window.
pub const LAZY_MIN_BYTES: usize = 64 * 1024;

/// What windowed layout reads besides the build context.
pub struct LazySource<'a> {
    /// The shaping context.
    pub build: &'a BuildContext<'a>,
    /// The document text.
    pub text: &'a Rope,
    /// The folds.
    pub map: &'a ViewportProjection,
    /// The top-level block's index.
    pub index: usize,
    /// Where the block starts.
    pub origin: BufferOffset,
    /// The block ends the document.
    pub at_document_end: bool,
    /// The spacing at this block boundary.
    pub(crate) gap: BlockGap,
    /// The ranges whose syntax is revealed (selections, IME composition).
    pub reveal: &'a [Range<BufferOffset>],
}

/// A windowed layout and how far its content above the view moved.
pub struct Windowed {
    /// The layout; leaves outside the window are unshaped placeholders.
    pub layout: BlockLayout,
    /// The change of height of the content above the view top since the
    /// previous layout of the block; zero for its first one.
    pub drift: f32,
}

/// What a windowed layout is made for.
enum Need<'a> {
    View(&'a Range<f32>),
    Around(&'a Focus),
}

/// A layout with what it measured.
struct Shaped {
    layout: BlockLayout,
    measured: Measured,
    shaped: BTreeSet<usize>,
    drift: f32,
}

/// Lays out the block for `view` and remembers what it measured. `None` when
/// the block has too few leaves to be worth windowing; lay it out whole then.
#[must_use]
pub fn layout_windowed(
    source: &LazySource<'_>,
    heights: &mut LazyHeights,
    key: LayoutKey,
    view: &Range<f32>,
) -> Option<Windowed> {
    let previous = heights.previous(&key, source.index).cloned();
    let Shaped {
        layout,
        measured,
        shaped,
        drift,
    } = shape(source, previous.as_ref(), &Need::View(view))?;
    let frame = heights.frame;
    heights
        .by_block
        .insert(source.index, (measured.clone(), frame));
    heights.states.insert(
        key,
        BlockState {
            measured,
            shaped,
            used_in: frame,
        },
    );
    Some(Windowed { layout, drift })
}

/// Lays out the block around `focus` without remembering anything.
#[must_use]
fn layout_around(
    source: &LazySource<'_>,
    heights: &LazyHeights,
    key: &LayoutKey,
    focus: &Focus,
) -> Option<BlockLayout> {
    let previous = heights.previous(key, source.index);
    shape(source, previous, &Need::Around(focus)).map(|shaped| shaped.layout)
}

fn shape(source: &LazySource<'_>, previous: Option<&Measured>, need: &Need<'_>) -> Option<Shaped> {
    let mut skeleton_info = None;
    let mut wanted = BTreeSet::new();
    let presentation = present_block_selected(
        source.text,
        source.build.syntax,
        source.map,
        source.index,
        &mut |leaves: &[Leaf]| {
            let estimate = Estimate::of(source, leaves);
            let starts = starts_of(leaves);
            let carried =
                previous.map(|old| old.carry(&starts, leaves.len(), &estimate.group_extents));
            let extents = carried
                .as_ref()
                .map_or_else(|| estimate.group_extents.clone(), |c| c.extents.clone());
            wanted = if leaves.len() <= 2 * GROUP_LEAVES {
                (0..extents.len()).collect()
            } else {
                match need {
                    Need::View(view) => lazy_plan::needed(&extents, &starts, view, source.reveal),
                    Need::Around(focus) => lazy_plan::needed_around(
                        group_for(focus, &starts),
                        &starts,
                        extents.len(),
                        source.reveal,
                    ),
                }
            };
            let ranges = wanted
                .iter()
                .map(|group| lazy_plan::group_leaves(*group, leaves.len()))
                .collect();
            skeleton_info = Some((estimate, extents, starts, carried));
            ranges
        },
    )?;
    let (estimate, mut extents, starts, carried) = skeleton_info?;
    let BlockPresentation { range, leaves } = presentation;
    if leaves.len() <= 2 * GROUP_LEAVES {
        return None;
    }
    let mut shaped: Vec<(usize, Vec<LeafLayout>)> = Vec::new();
    let mut deps = Deps::default();
    for group in &wanted {
        let span = lazy_plan::group_leaves(*group, leaves.len());
        let last_group = span.end == leaves.len();
        let slice = leaves
            .get(span.start..(span.end + 1).min(leaves.len()))
            .unwrap_or_default()
            .to_vec();
        let presentation = BlockPresentation {
            range: range.clone(),
            leaves: slice,
        };
        let before = span.start.checked_sub(1).and_then(|at| leaves.get(at));
        let own = span.len();
        let mut laid = layout_part(
            source.build,
            source.text,
            source.origin,
            &presentation,
            source.at_document_end && last_group,
            None,
            Part { before, own },
        );
        let extent = match laid.leaves.get(own) {
            Some(next) => next.top,
            None => laid
                .leaves
                .last()
                .map_or(0.0, |last| last.top + last.height),
        };
        laid.leaves.truncate(own);
        if let Some(slot) = extents.get_mut(*group) {
            *slot = extent;
        }
        deps.take(&mut laid);
        shaped.push((*group, laid.leaves));
    }
    let tops = lazy_plan::tops(&extents);
    let mut placed: Vec<LeafLayout> = Vec::with_capacity(leaves.len());
    let mut shaped = shaped.into_iter().peekable();
    for group in 0..extents.len() {
        let span = lazy_plan::group_leaves(group, leaves.len());
        let top = tops.get(group).copied().unwrap_or(0.0);
        if shaped.peek().is_some_and(|(shaped, _)| *shaped == group)
            && let Some((_, mut laid)) = shaped.next()
        {
            for leaf in &mut laid {
                leaf.translate_y(top);
            }
            placed.extend(laid);
            continue;
        }
        let scale = match (extents.get(group), estimate.group_extents.get(group)) {
            (Some(extent), Some(estimated)) if *estimated > 0.0 => extent / estimated,
            _ => 1.0,
        };
        let mut y = top;
        for index in span {
            let Some(leaf) = leaves.get(index) else {
                continue;
            };
            let height = estimate.leaf_heights.get(index).copied().unwrap_or(0.0) * scale;
            placed.push(placeholder(source, leaf, y, height));
            y += height + estimate.leaf_gaps.get(index).copied().unwrap_or(0.0) * scale;
        }
    }
    let total = tops.last().copied().unwrap_or(0.0);
    let drift = match (previous, &carried, need) {
        (Some(old), Some(carried), Need::View(view)) => {
            lazy_plan::drift(old, carried, view.start, total, |leaf| {
                placed.get(leaf).map(|leaf| leaf.top)
            })
        }
        _ => 0.0,
    };
    let len = BufferOffset::range_len(&range);
    let layout = BlockLayout {
        height: source.gap.with_body_height(total, &leaves, &placed),
        leaves: placed,
        range: BlockOffset::ZERO..BlockOffset::relative(source.origin, source.origin + len),
        math: deps.math,
        media: deps.media,
        mermaid: deps.mermaid,
        highlight: None,
        windowed: true,
    };
    Some(Shaped {
        layout,
        measured: Measured {
            extents,
            starts,
            leaves: leaves.len(),
        },
        shaped: wanted,
        drift,
    })
}

/// The dependency lists collected from the groups, in order.
#[derive(Default)]
struct Deps {
    math: Vec<crate::canvas::layout::MathDep>,
    media: Vec<crate::canvas::layout::MediaDep>,
    mermaid: Vec<crate::canvas::layout::MermaidDep>,
}

impl Deps {
    fn take(&mut self, layout: &mut BlockLayout) {
        self.math.append(&mut layout.math);
        self.media.append(&mut layout.media);
        self.mermaid.append(&mut layout.mermaid);
    }
}

/// The start offset of every group of `leaves`.
fn starts_of(leaves: &[Leaf]) -> Vec<BufferOffset> {
    (0..lazy_plan::group_count(leaves.len()))
        .filter_map(|group| {
            let first = lazy_plan::group_leaves(group, leaves.len()).start;
            leaves.get(first).map(|leaf| leaf.range.start)
        })
        .collect()
}

/// An unshaped stand-in for `leaf`: it owns its range and takes its estimated
/// room, but has no rows, so nothing paints or hit-tests in it.
fn placeholder(source: &LazySource<'_>, leaf: &Leaf, top: f32, height: f32) -> LeafLayout {
    let map = LeafText::build_with_scopes(
        source.text,
        source.origin,
        leaf.content_range.start,
        &[],
        &[],
        None,
    )
    .map;
    LeafLayout {
        range: BlockOffset::relative(source.origin, leaf.range.start)
            ..BlockOffset::relative(source.origin, leaf.range.end),
        top,
        height,
        box_left: 0.0,
        text_left: 0.0,
        text_top: top,
        surface: None,
        rule: false,
        decorations: Vec::new(),
        rows: Vec::new(),
        map,
        math: Vec::new(),
        media: Vec::new(),
        players: Vec::new(),
        mermaid: Vec::new(),
        grid: None,
        table: None,
        frontmatter: None,
        newline_width: 0.0,
        at_document_end: false,
    }
}

/// Estimated heights of every leaf and group, from the leaves' sizes alone.
struct Estimate {
    /// Height of each leaf.
    leaf_heights: Vec<f32>,
    /// The gap after each leaf.
    leaf_gaps: Vec<f32>,
    /// Height of each group, gaps included.
    group_extents: Vec<f32>,
}

impl Estimate {
    fn of(source: &LazySource<'_>, leaves: &[Leaf]) -> Self {
        let theme = source.build.theme;
        let mut leaf_heights = Vec::with_capacity(leaves.len());
        let mut leaf_gaps = Vec::with_capacity(leaves.len());
        for (index, leaf) in leaves.iter().enumerate() {
            let (size, line) = leaf_style(&leaf.kind, source.build.mode)
                .size
                .text_metrics(theme);
            let per_line = ((source.build.width / (size * 0.55)) as usize).max(8);
            let bytes = BufferOffset::range_len(&leaf.range);
            let rows = if matches!(leaf.kind, LeafKind::Blank) {
                // A blank leaf may contain consecutive source lines. The final
                // line break also owns an EOF caret if it ends the document.
                let starts = source.text.offset_to_point(leaf.range.start).row;
                let end = if source.at_document_end && leaf.range.end == source.text.end() {
                    leaf.range.end
                } else {
                    leaf.range.end.saturating_sub(1).max(leaf.range.start)
                };
                let ends = source.text.offset_to_point(end).row;
                (ends.saturating_sub(starts) + 1) as usize
            } else {
                bytes.div_ceil(per_line).max(1)
            };
            leaf_heights.push(line * rows as f32);
            leaf_gaps.push(leaf_gap(
                theme,
                source.build.mode,
                leaf,
                leaves.get(index + 1),
            ));
        }
        let group_extents = (0..lazy_plan::group_count(leaves.len()))
            .map(|group| {
                lazy_plan::group_leaves(group, leaves.len())
                    .map(|index| leaf_heights[index] + leaf_gaps[index])
                    .sum()
            })
            .collect();
        Self {
            leaf_heights,
            leaf_gaps,
            group_extents,
        }
    }
}

/// One block to lay out through the cache.
pub struct Request<'a> {
    /// What windowed layout reads.
    pub source: LazySource<'a>,
    /// The cache key.
    pub key: LayoutKey,
    /// The part of the block in view, or the place caret motion needs.
    pub viewing: &'a Viewing,
    /// Whether a cached layout still matches what the layout depends on
    /// besides the view (revealed formulas, scale).
    pub is_current: &'a dyn Fn(&BlockLayout) -> bool,
    /// Lays the whole block out.
    pub eager: &'a dyn Fn() -> BlockLayout,
}

/// Returns the layout of a block from `cache`, laying it out when it is
/// missing, stale or lacks part of what the view needs, together with the
/// drift of the content above the view top (zero unless windowed).
///
/// A block shorter than [`LAZY_MIN_BYTES`] is laid out whole, and a whole
/// layout is the only one that is current for it: a windowed one (left in a
/// cache that was set aside, say) is stale.
pub fn layout_cached(
    cache: &mut BlockLayoutCache<BlockLayout>,
    heights: &mut LazyHeights,
    request: Request<'_>,
) -> (Arc<BlockLayout>, f32) {
    let Request {
        source,
        key,
        viewing,
        is_current,
        eager,
    } = request;
    let large = source.text.len() >= LAZY_MIN_BYTES
        && source
            .build
            .syntax
            .top_level_block(source.index)
            .is_some_and(|block| BufferOffset::range_len(&block.range()) >= LAZY_MIN_BYTES);
    if !large {
        let stale = heights.is_tracked(&key);
        if stale {
            heights.forget(&key);
        }
        let layout = cache.get_or_insert_checked(
            key,
            |layout| !stale && !layout.windowed && is_current(layout),
            eager,
        );
        return (layout, 0.0);
    }
    let focus = match viewing {
        Viewing::Window(view) => {
            let covered = heights.covers(source.index, &key, view, source.reveal);
            let mut drift = 0.0;
            let layout = cache.get_or_insert_checked(
                key.clone(),
                |layout| covered && is_current(layout),
                || match layout_windowed(&source, heights, key.clone(), view) {
                    Some(windowed) => {
                        drift = windowed.drift;
                        windowed.layout
                    }
                    None => {
                        heights.mark_whole(key.clone());
                        eager()
                    }
                },
            );
            return (layout, drift);
        }
        Viewing::Around(focus) => focus,
    };
    if heights.covers_around(source.index, &key, focus, source.reveal)
        && let Some(layout) = cache.get_checked(&key, is_current)
    {
        return (layout, 0.0);
    }
    if let Some(layout) = layout_around(&source, heights, &key, focus) {
        return (Arc::new(layout), 0.0);
    }
    heights.mark_whole(key.clone());
    let layout =
        cache.get_or_insert_checked(key, |layout| !layout.windowed && is_current(layout), eager);
    (layout, 0.0)
}
