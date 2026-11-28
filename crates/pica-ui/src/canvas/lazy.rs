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
//! then moved to where the whole block puts it.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

use pica_buffer::{BufferOffset, Rope};
use pica_editor::{BlockPresentation, DisplayMap, Leaf, LeafKind, present_block_selected};

use crate::canvas::build::{BuildContext, layout_block};
use std::sync::Arc;

use crate::canvas::cache::{BlockLayoutCache, LayoutKey};
use crate::canvas::layout::{BlockLayout, LeafLayout};
use crate::canvas::lazy_plan::{self, GROUP_LEAVES};
use crate::canvas::style::Mode;
use crate::canvas::textmap::{BlockOffset, LeafText};

/// Blocks at least this long (in bytes) are laid out by window.
pub const LAZY_MIN_BYTES: usize = 64 * 1024;

/// What a block layout is for.
#[derive(Clone, Debug, PartialEq)]
pub enum Viewing {
    /// Every leaf is shaped (caret motion needs the whole block).
    Eager,
    /// Only what shows in this block-local vertical range is shaped.
    Window(Range<f32>),
}

/// What is remembered about a windowed block between layouts.
struct BlockState {
    /// The extent of every group: measured where it was shaped, estimated
    /// elsewhere.
    extents: Vec<f32>,
    /// The buffer offset where every group starts.
    starts: Vec<BufferOffset>,
    /// The groups the last layout shaped.
    shaped: BTreeSet<usize>,
    used_in: u64,
}

/// The measured extents of windowed blocks, keyed like the layout cache.
#[derive(Default)]
pub struct LazyHeights {
    states: HashMap<LayoutKey, BlockState>,
    /// The extents last measured for each top-level block index, with the
    /// frame that used them. An edit gives the block a new key; its groups
    /// keep their measured extents, so typing in a huge block does not move
    /// what is on screen.
    by_block: HashMap<usize, (Vec<f32>, u64)>,
    frame: u64,
}

impl LazyHeights {
    /// Starts a frame; blocks looked up until [`LazyHeights::end_frame`]
    /// count as used by it.
    pub fn begin_frame(&mut self) {
        self.frame += 1;
    }

    /// Forgets the blocks the last frame did not use.
    pub fn end_frame(&mut self) {
        let frame = self.frame;
        self.states.retain(|_, state| state.used_in == frame);
        self.by_block.retain(|_, (_, used_in)| *used_in == frame);
    }

    /// Whether `key` is tracked: laid out by window, or known to be too small
    /// to window.
    #[must_use]
    pub fn is_tracked(&self, key: &LayoutKey) -> bool {
        !self.states.is_empty() && self.states.contains_key(key)
    }

    /// Records that `key` was laid out in full although it is large, so a
    /// view of it never asks for another layout.
    fn mark_whole(&mut self, key: LayoutKey) {
        let used_in = self.frame;
        self.states.insert(
            key,
            BlockState {
                extents: Vec::new(),
                starts: Vec::new(),
                shaped: BTreeSet::new(),
                used_in,
            },
        );
    }

    /// Forgets `key`, which is laid out eagerly from now on.
    pub fn forget(&mut self, key: &LayoutKey) {
        self.states.remove(key);
    }

    /// Whether the layout remembered for `key` has shaped everything `view`
    /// and the revealed ranges need.
    #[must_use]
    pub fn covers(
        &mut self,
        key: &LayoutKey,
        view: &Range<f32>,
        reveal: &[Range<BufferOffset>],
    ) -> bool {
        let frame = self.frame;
        let Some(state) = self.states.get_mut(key) else {
            return false;
        };
        state.used_in = frame;
        lazy_plan::needed(&state.extents, &state.starts, view, reveal).is_subset(&state.shaped)
    }
}

/// What windowed layout reads besides the build context.
pub struct LazySource<'a> {
    /// The shaping context.
    pub build: &'a BuildContext<'a>,
    /// The document text.
    pub text: &'a Rope,
    /// The folds.
    pub map: &'a DisplayMap,
    /// The top-level block's index.
    pub index: usize,
    /// Where the block starts.
    pub origin: BufferOffset,
    /// The block ends the document.
    pub at_document_end: bool,
    /// The ranges whose syntax is revealed (selections, IME composition).
    pub reveal: &'a [Range<BufferOffset>],
}

/// A windowed layout and how far its content above the view moved.
pub struct Windowed {
    /// The layout; leaves outside the window are unshaped placeholders.
    pub layout: BlockLayout,
    /// The change of height of the groups wholly above the view top since the
    /// previous layout of the block; zero for its first one.
    pub drift: f32,
}

/// Lays out the block for `view`. `None` when the block has too few leaves to
/// be worth windowing; lay it out eagerly then.
#[must_use]
pub fn layout_windowed(
    source: &LazySource<'_>,
    heights: &mut LazyHeights,
    key: LayoutKey,
    view: &Range<f32>,
) -> Option<Windowed> {
    let theme = source.build.theme;
    let frame = heights.frame;
    let previous: Option<Vec<f32>> = heights
        .states
        .remove(&key)
        .map(|state| state.extents)
        .or_else(|| {
            heights
                .by_block
                .remove(&source.index)
                .map(|(extents, _)| extents)
        });
    let mut skeleton_info = None;
    let mut wanted = BTreeSet::new();
    let presentation = present_block_selected(
        source.text,
        source.build.syntax,
        source.map,
        source.index,
        &mut |leaves: &[Leaf]| {
            let estimate = Estimate::of(source, leaves);
            let extents = match &previous {
                Some(known) if known.len() == estimate.group_extents.len() => known.clone(),
                _ => estimate.group_extents.clone(),
            };
            let starts = starts_of(leaves);
            wanted = if leaves.len() <= 2 * GROUP_LEAVES {
                (0..extents.len()).collect()
            } else {
                lazy_plan::needed(&extents, &starts, view, source.reveal)
            };
            let ranges = wanted
                .iter()
                .map(|group| lazy_plan::group_leaves(*group, leaves.len()))
                .collect();
            skeleton_info = Some((estimate, extents, starts));
            ranges
        },
    )?;
    let (estimate, mut extents, starts) = skeleton_info?;
    let BlockPresentation { range, leaves } = presentation;
    if leaves.len() <= 2 * GROUP_LEAVES {
        return None;
    }
    let old_extents = extents.clone();
    let live = source.build.mode == Mode::Live;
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
        let mut laid = layout_block(
            source.build,
            source.text,
            source.origin,
            &presentation,
            source.at_document_end && last_group,
            None,
        );
        let own = span.len();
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
    let all_blank = leaves
        .iter()
        .all(|leaf| matches!(leaf.kind, LeafKind::Blank));
    let spacing = if live && !all_blank {
        theme.block_spacing
    } else {
        0.0
    };
    let drift = match &previous {
        Some(known) if known.len() == extents.len() => {
            lazy_plan::drift(&old_extents, &extents, view.start)
        }
        _ => 0.0,
    };
    let len = BufferOffset::range_len(&range);
    let layout = BlockLayout {
        height: tops.last().copied().unwrap_or(0.0) + spacing,
        leaves: placed,
        range: BlockOffset::ZERO..BlockOffset::relative(source.origin, source.origin + len),
        math: deps.math,
        media: deps.media,
        mermaid: deps.mermaid,
        highlight: None,
    };
    heights
        .by_block
        .insert(source.index, (extents.clone(), frame));
    heights.states.insert(
        key,
        BlockState {
            extents,
            starts,
            shaped: wanted,
            used_in: frame,
        },
    );
    Some(Windowed { layout, drift })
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
        let live = source.build.mode == Mode::Live;
        let line = theme.base_font_size * theme.line_height_ratio;
        let per_line = ((source.build.width / (theme.base_font_size * 0.55)) as usize).max(8);
        let gap = if live { theme.leaf_spacing } else { 0.0 };
        let blank = |leaf: &Leaf| matches!(leaf.kind, LeafKind::Blank);
        let mut leaf_heights = Vec::with_capacity(leaves.len());
        let mut leaf_gaps = Vec::with_capacity(leaves.len());
        for (index, leaf) in leaves.iter().enumerate() {
            let bytes = BufferOffset::range_len(&leaf.range);
            let height = if live && blank(leaf) {
                line * theme.blank_line_ratio
            } else {
                line * bytes.div_ceil(per_line).max(1) as f32
            };
            let spaced = leaves
                .get(index + 1)
                .is_some_and(|next| !blank(leaf) && !blank(next));
            leaf_heights.push(height);
            leaf_gaps.push(if spaced { gap } else { 0.0 });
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
    /// Whole block, or the part in view.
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
/// A block shorter than [`LAZY_MIN_BYTES`], and every block viewed
/// [`Viewing::Eager`], is laid out whole.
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
    let view = match viewing {
        Viewing::Window(view) if large => view,
        _ => {
            let stale = heights.is_tracked(&key);
            if stale {
                heights.forget(&key);
            }
            let layout =
                cache.get_or_insert_checked(key, |layout| !stale && is_current(layout), eager);
            return (layout, 0.0);
        }
    };
    let covered = heights.covers(&key, view, source.reveal);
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
    (layout, drift)
}
