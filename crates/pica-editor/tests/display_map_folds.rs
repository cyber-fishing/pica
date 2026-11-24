//! `DisplayMap::from_folds`: mapping tables, replacement folds and errors.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ops::Range;

use pica_buffer::{Bias, BufferOffset};
use pica_editor::{DisplayMap, DisplayMapError, DisplayOffset, Fold, FoldKind};

fn fold(range: Range<usize>, display_len: usize) -> Fold {
    Fold {
        range: BufferOffset::new(range.start)..BufferOffset::new(range.end),
        display_len,
        kind: FoldKind::InlineDelimiter,
    }
}

fn map(buffer_len: usize, folds: &[(Range<usize>, usize)]) -> DisplayMap {
    let folds = folds.iter().cloned().map(|(r, d)| fold(r, d)).collect();
    DisplayMap::from_folds(buffer_len, folds).unwrap()
}

fn d(map: &DisplayMap, offset: usize, bias: Bias) -> usize {
    map.to_display(BufferOffset::new(offset), bias).get()
}

fn b(map: &DisplayMap, offset: usize, bias: Bias) -> usize {
    map.to_buffer(DisplayOffset::new(offset), bias).get()
}

#[test]
fn empty_map_is_identity() {
    let m = map(10, &[]);
    assert_eq!(
        (m.buffer_len(), m.display_len(), m.fold_count()),
        (10, 10, 0)
    );
    for o in 0..=10 {
        for bias in [Bias::Left, Bias::Right] {
            assert_eq!(d(&m, o, bias), o);
            assert_eq!(b(&m, o, bias), o);
        }
    }
}

#[test]
fn empty_document() {
    let m = map(0, &[]);
    assert_eq!((m.buffer_len(), m.display_len()), (0, 0));
    assert_eq!(d(&m, 0, Bias::Left), 0);
    assert_eq!(b(&m, 0, Bias::Right), 0);
    assert_eq!(m.fold_at(BufferOffset::ZERO), None);
    assert!(
        m.folds_in(&(BufferOffset::ZERO..BufferOffset::ZERO))
            .next()
            .is_none()
    );
}

#[test]
fn hidden_fold_in_the_middle() {
    // "ab[cd]ef" with [2,4) hidden.
    let m = map(8, &[(2..4, 0)]);
    assert_eq!(m.display_len(), 6);
    let expected = [
        // buffer offset: (left, right)
        (0, (0, 0)),
        (1, (1, 1)),
        (2, (2, 2)),
        (3, (2, 2)),
        (4, (2, 2)),
        (5, (3, 3)),
        (8, (6, 6)),
    ];
    for (offset, (left, right)) in expected {
        assert_eq!(d(&m, offset, Bias::Left), left, "left {offset}");
        assert_eq!(d(&m, offset, Bias::Right), right, "right {offset}");
    }
    // Display 2 shows both edges of the hidden fold.
    assert_eq!(b(&m, 2, Bias::Left), 2);
    assert_eq!(b(&m, 2, Bias::Right), 4);
    assert_eq!(b(&m, 1, Bias::Left), 1);
    assert_eq!(b(&m, 1, Bias::Right), 1);
    assert_eq!(b(&m, 3, Bias::Left), 5);
    assert_eq!(b(&m, 6, Bias::Right), 8);
}

#[test]
fn replacement_fold_longer_than_its_display() {
    // [2,7) is shown as 2 display bytes.
    let m = map(10, &[(2..7, 2)]);
    assert_eq!(m.display_len(), 7);
    assert_eq!(d(&m, 2, Bias::Left), 2);
    assert_eq!(d(&m, 2, Bias::Right), 2);
    for o in 3..7 {
        assert_eq!(d(&m, o, Bias::Left), 2, "{o}");
        assert_eq!(d(&m, o, Bias::Right), 4, "{o}");
    }
    assert_eq!(d(&m, 7, Bias::Left), 4);
    assert_eq!(d(&m, 7, Bias::Right), 4);
    assert_eq!(d(&m, 10, Bias::Left), 7);
    // Back: the edges round-trip, the inside snaps by bias.
    assert_eq!(b(&m, 2, Bias::Left), 2);
    assert_eq!(b(&m, 2, Bias::Right), 2);
    assert_eq!(b(&m, 3, Bias::Left), 2);
    assert_eq!(b(&m, 3, Bias::Right), 7);
    assert_eq!(b(&m, 4, Bias::Left), 7);
    assert_eq!(b(&m, 4, Bias::Right), 7);
    assert_eq!(b(&m, 7, Bias::Right), 10);
}

#[test]
fn replacement_fold_longer_than_its_buffer_range() {
    // [1,2) is shown as 4 display bytes.
    let m = map(4, &[(1..2, 4)]);
    assert_eq!(m.display_len(), 7);
    assert_eq!(d(&m, 1, Bias::Left), 1);
    assert_eq!(d(&m, 2, Bias::Left), 5);
    assert_eq!(d(&m, 4, Bias::Left), 7);
    assert_eq!(b(&m, 1, Bias::Left), 1);
    assert_eq!(b(&m, 3, Bias::Left), 1);
    assert_eq!(b(&m, 3, Bias::Right), 2);
    assert_eq!(b(&m, 5, Bias::Left), 2);
    assert_eq!(b(&m, 6, Bias::Right), 3);
}

#[test]
fn adjacent_hidden_folds_share_one_display_offset() {
    // [1,3) and [3,6) hidden, touching.
    let m = map(8, &[(1..3, 0), (3..6, 0)]);
    assert_eq!(m.display_len(), 3);
    for o in 1..=6 {
        assert_eq!(d(&m, o, Bias::Left), 1, "{o}");
        assert_eq!(d(&m, o, Bias::Right), 1, "{o}");
    }
    assert_eq!(b(&m, 1, Bias::Left), 1);
    assert_eq!(b(&m, 1, Bias::Right), 6);
    assert_eq!(b(&m, 2, Bias::Left), 7);
    assert_eq!(m.fold_count(), 2);
}

#[test]
fn folds_at_document_start_and_end() {
    let m = map(6, &[(0..2, 0), (4..6, 0)]);
    assert_eq!(m.display_len(), 2);
    assert_eq!(d(&m, 0, Bias::Left), 0);
    assert_eq!(d(&m, 2, Bias::Right), 0);
    assert_eq!(d(&m, 4, Bias::Left), 2);
    assert_eq!(d(&m, 6, Bias::Left), 2);
    assert_eq!(b(&m, 0, Bias::Left), 0);
    assert_eq!(b(&m, 0, Bias::Right), 2);
    assert_eq!(b(&m, 2, Bias::Left), 4);
    assert_eq!(b(&m, 2, Bias::Right), 6);
}

#[test]
fn whole_document_hidden() {
    let m = map(5, &[(0..5, 0)]);
    assert_eq!(m.display_len(), 0);
    assert_eq!(b(&m, 0, Bias::Left), 0);
    assert_eq!(b(&m, 0, Bias::Right), 5);
    assert_eq!(d(&m, 3, Bias::Right), 0);
}

#[test]
fn out_of_range_inputs_clamp() {
    let m = map(8, &[(2..4, 0)]);
    assert_eq!(d(&m, 99, Bias::Left), 6);
    assert_eq!(b(&m, 99, Bias::Left), 8);
    assert_eq!(b(&m, 99, Bias::Right), 8);
}

#[test]
fn fold_queries() {
    let m = map(20, &[(2..4, 0), (10..13, 1), (13..15, 0)]);
    let at = |o: usize| {
        m.fold_at(BufferOffset::new(o))
            .map(|f| f.range.start.get()..f.range.end.get())
    };
    assert_eq!(at(1), None);
    assert_eq!(at(2), Some(2..4));
    assert_eq!(at(3), Some(2..4));
    assert_eq!(at(4), None);
    assert_eq!(at(12), Some(10..13));
    assert_eq!(at(13), Some(13..15));
    assert_eq!(at(15), None);

    let list = |r: Range<usize>| -> Vec<Range<usize>> {
        m.folds_in(&(BufferOffset::new(r.start)..BufferOffset::new(r.end)))
            .map(|f| f.range.start.get()..f.range.end.get())
            .collect()
    };
    assert_eq!(list(0..20), vec![2..4, 10..13, 13..15]);
    assert_eq!(list(0..2), Vec::<Range<usize>>::new());
    assert_eq!(list(3..11), vec![2..4, 10..13]);
    assert_eq!(list(4..10), Vec::<Range<usize>>::new());
    assert_eq!(list(12..12), vec![10..13]);
    assert_eq!(list(10..10), Vec::<Range<usize>>::new());
    assert_eq!(list(14..99), vec![13..15]);
    assert_eq!(m.fold_count(), 3);
    assert_eq!(m.fold_at(BufferOffset::new(12)).unwrap().display_len, 1);
}

#[test]
fn range_mapping_includes_cut_folds() {
    let m = map(10, &[(2..5, 0)]);
    let r = m.buffer_range_to_display_range(&(BufferOffset::new(3)..BufferOffset::new(8)));
    assert_eq!((r.start.get(), r.end.get()), (2, 5));
}

#[test]
fn invalid_folds_are_rejected() {
    let from = |buffer_len: usize, folds: &[(usize, usize)]| {
        DisplayMap::from_folds(
            buffer_len,
            folds.iter().map(|&(s, e)| fold(s..e, 0)).collect(),
        )
        .map(|_| ())
    };
    assert_eq!(
        from(10, &[(3, 3)]),
        Err(DisplayMapError::EmptyFold { index: 0 })
    );
    assert_eq!(
        from(10, &[(1, 2), (5, 4)]),
        Err(DisplayMapError::EmptyFold { index: 1 })
    );
    assert_eq!(
        from(10, &[(5, 6), (1, 2)]),
        Err(DisplayMapError::Unsorted { index: 1 })
    );
    assert_eq!(
        from(10, &[(1, 4), (3, 6)]),
        Err(DisplayMapError::Overlap { index: 1 })
    );
    assert_eq!(
        from(10, &[(1, 4), (4, 11)]),
        Err(DisplayMapError::OutOfRange {
            index: 1,
            end: 11,
            buffer_len: 10
        })
    );
    assert!(from(10, &[(1, 4), (4, 6)]).is_ok());
    assert!(matches!(
        from(0, &[(0, 1)]),
        Err(DisplayMapError::OutOfRange { .. })
    ));
}
