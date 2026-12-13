//! Sparse queries keep ordinary ranges. When those ranges would take more
//! space than two bitmaps, mark the first and last byte of each nonempty
//! match. Regex iteration is ordered and non-overlapping, so the two bitmaps
//! have exactly the same ordering even across UTF-8 and word boundaries.
use std::ops::Range;
use std::sync::OnceLock;

use pica_buffer::BufferOffset;

type Hit = Range<BufferOffset>;
const WORD: usize = u64::BITS as usize;

#[derive(Debug)]
struct Word {
    before: usize,
    bits: u64,
}

#[derive(Debug, Default)]
struct Positions {
    words: Vec<Word>,
    len: usize,
}

impl Positions {
    fn push(&mut self, byte: usize) {
        let i = byte / WORD;
        while self.words.len() <= i {
            self.words.push(Word {
                before: self.len,
                bits: 0,
            });
        }
        self.words[i].bits |= 1 << (byte % WORD);
        self.len += 1;
    }

    /// Count the marks strictly before this byte.
    fn before(&self, byte: usize) -> usize {
        let Some(word) = self.words.get(byte / WORD) else {
            return self.len;
        };
        let mask = (1 << (byte % WORD)) - 1;
        word.before + (word.bits & mask).count_ones() as usize
    }

    /// Seek once to the word containing the given ordinal and scan set bits.
    fn from(&self, ordinal: usize) -> impl Iterator<Item = usize> + '_ {
        let first = self
            .words
            .partition_point(|w| w.before <= ordinal)
            .saturating_sub(1);
        let skip = self.words.get(first).map_or(0, |w| ordinal - w.before);
        self.words[first..]
            .iter()
            .enumerate()
            .flat_map(move |(i, word)| {
                let mut bits = word.bits;
                std::iter::from_fn(move || {
                    if bits == 0 {
                        return None;
                    }
                    let bit = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    Some((first + i) * WORD + bit)
                })
            })
            .skip(skip)
    }
}

#[derive(Debug, Default)]
struct Dense {
    starts: Positions,
    last_bytes: Positions,
    // Only the legacy API explicitly requesting a contiguous slice needs this.
    flat: OnceLock<Vec<Hit>>,
}

impl Dense {
    fn push(&mut self, hit: Hit) {
        self.starts.push(hit.start.get());
        self.last_bytes.push(hit.end.get() - 1);
    }

    fn from(&self, index: usize) -> impl Iterator<Item = Hit> + '_ {
        self.starts
            .from(index)
            .zip(self.last_bytes.from(index))
            .map(|(start, last)| BufferOffset::new(start)..BufferOffset::new(last + 1))
    }
}

#[derive(Debug)]
pub(super) struct Index {
    sparse: Vec<Hit>,
    dense: Option<Box<Dense>>,
}

impl Index {
    pub(super) const EMPTY: Self = Self::new(Vec::new());

    pub(super) const fn new(sparse: Vec<Hit>) -> Self {
        Self {
            sparse,
            dense: None,
        }
    }

    /// The scan is the sole producer. The threshold bounds conversion work
    /// on small notes and prevents allocating bitmaps for sparse matches.
    pub(super) fn push(&mut self, hit: Hit, bytes: usize) {
        if let Some(dense) = &mut self.dense {
            dense.push(hit);
            return;
        }
        let words = bytes.div_ceil(WORD);
        let crossover = (words * 2 * size_of::<Word>() / size_of::<Hit>()).max(4096);
        if self.sparse.len() < crossover {
            self.sparse.push(hit);
            return;
        }
        let mut dense = Box::<Dense>::default();
        dense.starts.words.reserve_exact(words);
        dense.last_bytes.words.reserve_exact(words);
        for previous in std::mem::take(&mut self.sparse) {
            dense.push(previous);
        }
        dense.push(hit);
        self.dense = Some(dense);
    }

    pub(super) fn len(&self) -> usize {
        self.dense
            .as_ref()
            .map_or(self.sparse.len(), |d| d.starts.len)
    }

    pub(super) fn get(&self, index: usize) -> Option<Hit> {
        if index >= self.len() {
            return None;
        }
        if let Some(d) = &self.dense {
            d.from(index).next()
        } else {
            self.sparse.get(index).cloned()
        }
    }

    pub(super) fn starts_before(&self, at: BufferOffset) -> usize {
        match &self.dense {
            Some(d) => d.starts.before(at.get()),
            None => self.sparse.partition_point(|m| m.start < at),
        }
    }

    pub(super) fn through(&self, at: BufferOffset) -> usize {
        match &self.dense {
            Some(d) => d.last_bytes.before(at.get()),
            None => self.sparse.partition_point(|m| m.end <= at),
        }
    }

    pub(super) fn from(&self, index: usize) -> impl Iterator<Item = Hit> + '_ {
        self.sparse
            .get(index..)
            .unwrap_or_default()
            .iter()
            .cloned()
            .chain(self.dense.iter().flat_map(move |d| d.from(index)))
    }

    pub(super) fn slice(&self) -> &[Hit] {
        match &self.dense {
            None => &self.sparse,
            Some(d) => d.flat.get_or_init(|| d.from(0).collect()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FindOptions, FindState};
    use pica_buffer::{Revision, Rope};

    #[test]
    fn dense_navigation_and_paint_never_expand_the_full_list() {
        let text = format!(
            "{}{}{}",
            " \r\n".repeat(87),
            "a猫🙂bb\r\n".repeat(2500),
            "\n".repeat(85)
        );
        let rope = Rope::from(text.as_str());
        let mut state = FindState::new();
        state
            .set_query(
                ".",
                FindOptions {
                    regex: true,
                    ..FindOptions::default()
                },
            )
            .expect("regex");
        let revision = Revision::new(2);
        state.search(&rope, revision);
        let expected = state.job().scan(&rope, || false).expect("complete");
        assert_eq!(state.match_count(), expected.len());
        let index = state.hits.index();
        assert_eq!(index.from(0).collect::<Vec<_>>(), expected);
        for n in (0..=text.len() + 1).step_by(13) {
            let offset = BufferOffset::new(n);
            assert_eq!(
                index.starts_before(offset),
                expected.partition_point(|r| r.start < offset)
            );
            assert_eq!(
                index.through(offset),
                expected.partition_point(|r| r.end <= offset)
            );
        }
        for i in (0..expected.len()).step_by(37) {
            let range = &expected[i];
            assert_eq!(state.match_at(i).as_ref(), Some(range));
            assert_eq!(state.select_next(range.start).as_ref(), Some(range));
            assert_eq!(state.select_previous(range.end).as_ref(), Some(range));
            state.sync_selection(range);
            assert_eq!(state.active(), Some(i));
            let hits = state.highlights(revision);
            assert_eq!(
                hits.paint_ranges(range).collect::<Vec<_>>(),
                [(range.clone(), true)]
            );
        }
        let last = expected.last().expect("matches");
        state.sync_selection(last);
        assert_eq!(
            state
                .highlights(revision)
                .paint_ranges(&(last.start.saturating_sub(1)..last.end))
                .count(),
            2
        );
        assert!(state.replace_active(&rope, "z").is_some());
        assert_eq!(state.select_next(rope.end()), expected.first().cloned());
        assert_eq!(
            state.select_previous(BufferOffset::ZERO),
            Some(last.clone())
        );
        assert_eq!(state.match_at(expected.len()), None);
        let d = state.hits.index().dense.as_ref().expect("compact");
        assert!(d.flat.get().is_none());
        assert!(
            d.starts.words.len() * 2 * size_of::<Word>() < expected.len() * size_of::<Hit>() / 4
        );
        assert_eq!(state.matches(), expected);
    }

    #[test]
    fn a_cancelled_dense_query_leaves_the_last_complete_results_in_place() {
        let mut state = FindState::new();
        state.set_query("x", FindOptions::default()).expect("query");
        let rev = Revision::new(1);
        state.search(&Rope::from("ax"), rev);
        state.select_next(BufferOffset::ZERO);
        let count = std::cell::Cell::new(0);
        assert!(!state.search_cancellable(
            &Rope::from("x".repeat(20_000).as_str()),
            Revision::new(2),
            || {
                count.set(count.get() + 1);
                count.get() > 10_000
            }
        ));
        assert_eq!(state.searched_revision(), Some(rev));
        assert_eq!(state.match_count(), 1);
        assert_eq!(state.active(), Some(0));
    }
}
