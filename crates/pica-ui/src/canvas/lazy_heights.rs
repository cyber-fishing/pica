//! What windowed layout remembers of a block between layouts and what a
//! request for one asks of it.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

use pica_buffer::BufferOffset;

use crate::canvas::cache::LayoutKey;
use crate::canvas::lazy_plan::{self, Measured};

/// Where caret motion needs a block laid out.
#[derive(Clone, Debug, PartialEq)]
pub enum Focus {
    /// Around this buffer position.
    At(BufferOffset),
    /// At the first line of the block.
    Start,
    /// At the last line of the block.
    End,
}

/// What a block layout is for.
#[derive(Clone, Debug, PartialEq)]
pub enum Viewing {
    /// Only what shows in this block-local vertical range is shaped. The
    /// layout is remembered, and moves the scroll anchor when heights above
    /// the view change.
    Window(Range<f32>),
    /// The groups around a position are shaped, for a step of caret motion.
    /// Served from the remembered layout when it shaped them already, and
    /// otherwise laid out for this use alone: remembered heights, the cached
    /// layout and the scroll anchor stay as the last frame left them.
    Around(Focus),
}

/// What is remembered about a windowed block between layouts.
pub(super) struct BlockState {
    /// The extents and starts of the groups: measured where they were shaped,
    /// estimated elsewhere.
    pub(super) measured: Measured,
    /// The groups the last layout shaped.
    pub(super) shaped: BTreeSet<usize>,
    pub(super) used_in: u64,
}

/// The measured extents of windowed blocks, keyed like the layout cache.
#[derive(Default)]
pub struct LazyHeights {
    pub(super) states: HashMap<LayoutKey, BlockState>,
    /// What was last measured for each top-level block index, with the frame
    /// that used it. An edit gives the block a new key; its groups keep their
    /// measured extents, so typing in a huge block does not move what is on
    /// screen. Every frame that looks the block up refreshes it, however
    /// it gets the layout.
    pub(super) by_block: HashMap<usize, (Measured, u64)>,
    pub(super) frame: u64,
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
    pub(super) fn mark_whole(&mut self, key: LayoutKey) {
        let used_in = self.frame;
        self.states.insert(
            key,
            BlockState {
                measured: Measured::default(),
                shaped: BTreeSet::new(),
                used_in,
            },
        );
    }

    /// Forgets `key`, which is laid out whole from now on.
    pub fn forget(&mut self, key: &LayoutKey) {
        self.states.remove(key);
    }

    /// Marks `key` as used by this frame, and what it measured as the latest
    /// of block `index`, and gives its state.
    fn touch(&mut self, index: usize, key: &LayoutKey) -> Option<&BlockState> {
        let frame = self.frame;
        let state = self.states.get_mut(key)?;
        state.used_in = frame;
        if !state.measured.extents.is_empty() {
            self.by_block.insert(index, (state.measured.clone(), frame));
        }
        Some(&*state)
    }

    /// Whether the layout remembered for `key` has shaped everything `view`
    /// and the revealed ranges need.
    #[must_use]
    pub fn covers(
        &mut self,
        index: usize,
        key: &LayoutKey,
        view: &Range<f32>,
        reveal: &[Range<BufferOffset>],
    ) -> bool {
        self.touch(index, key).is_some_and(|state| {
            let Measured {
                extents, starts, ..
            } = &state.measured;
            lazy_plan::needed(extents, starts, view, reveal).is_subset(&state.shaped)
        })
    }

    /// Whether the layout remembered for `key` has shaped the groups around
    /// `focus` and the revealed ranges.
    #[must_use]
    pub(super) fn covers_around(
        &mut self,
        index: usize,
        key: &LayoutKey,
        focus: &Focus,
        reveal: &[Range<BufferOffset>],
    ) -> bool {
        self.touch(index, key).is_some_and(|state| {
            let Measured {
                extents, starts, ..
            } = &state.measured;
            let group = group_for(focus, starts);
            lazy_plan::needed_around(group, starts, extents.len(), reveal).is_subset(&state.shaped)
        })
    }

    /// What was measured of the block before an edit: for the same key, or,
    /// failing that, for the same block index.
    pub(super) fn previous(&self, key: &LayoutKey, index: usize) -> Option<&Measured> {
        self.states
            .get(key)
            .map(|state| &state.measured)
            .or_else(|| self.by_block.get(&index).map(|(measured, _)| measured))
            .filter(|measured| !measured.extents.is_empty())
    }
}

/// The group `focus` points at.
pub(super) fn group_for(focus: &Focus, starts: &[BufferOffset]) -> usize {
    match focus {
        Focus::At(at) => lazy_plan::group_of(starts, *at),
        Focus::Start => 0,
        Focus::End => starts.len().saturating_sub(1),
    }
}
