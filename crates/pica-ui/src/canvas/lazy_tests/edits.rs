//! What windowed layout keeps across frames and edits, how it cuts callout
//! cards and what it answers to caret motion.

use std::ops::Range;
use std::sync::Arc;

use gpui::TestAppContext;
use pica_buffer::BufferOffset;
use pica_editor::present_block;

use super::{Fixture, eager, shaped, windowed, with_context};
use crate::canvas::cache::BlockLayoutCache;
use crate::canvas::decor::Decoration;
use crate::canvas::layout::BlockLayout;
use crate::canvas::lazy::{Focus, LazyHeights, LazySource, Request, Viewing, layout_cached};
use crate::canvas::lazy_plan::{GROUP_LEAVES, group_count};

/// A list of equally tall items.
fn uniform(items: usize) -> String {
    (0..items)
        .map(|index| format!("- 项目{index} 🙂 e\u{301}\n"))
        .collect()
}

/// `text` with one more item before item `at`.
fn inserted(text: &str, at: usize) -> String {
    let mut lines: Vec<&str> = text.split_inclusive('\n').collect();
    lines.insert(at, "- 新增 👩🏽\u{200d}💻\n");
    lines.concat()
}

fn leaf_count(fixture: &Fixture) -> usize {
    present_block(&fixture.rope, &fixture.syntax, &fixture.map, 0)
        .expect("a block")
        .leaves
        .len()
}

#[gpui::test]
fn measured_heights_outlive_frames_that_reuse_the_cached_layout(cx: &mut TestAppContext) {
    let before = Fixture::new(&super::list("\n"));
    let after = Fixture::new(&super::list("\n").replacen("项目0 ", "项目0 改", 1));
    let mut heights = LazyHeights::default();
    let view = 12_000.0..12_700.0;
    let measured = with_context(cx, &before, |build, fixture| {
        let mut layout = None;
        for _ in 0..5 {
            heights.begin_frame();
            layout = Some(windowed(build, fixture, &mut heights, view.clone()).layout);
            heights.end_frame();
        }
        // Frames that find the layout in the cache do not lay out again.
        for _ in 0..3 {
            heights.begin_frame();
            assert!(heights.covers(0, &fixture.key(), &view, &[]));
            heights.end_frame();
        }
        layout.expect("laid out")
    });
    heights.begin_frame();
    let edited = with_context(cx, &after, |build, fixture| {
        windowed(build, fixture, &mut heights, view.clone())
    });
    assert!(
        (edited.layout.height - measured.height).abs() < 0.5,
        "{} vs {}",
        edited.layout.height,
        measured.height
    );
    assert!(edited.drift.abs() < 0.01, "drift {}", edited.drift);
}

/// The group-aligned item count whose list has a multiple of 64 leaves.
fn aligned_items() -> usize {
    (900..)
        .find(|items| leaf_count(&Fixture::new(&uniform(*items))).is_multiple_of(GROUP_LEAVES))
        .expect("an aligned list")
}

/// Measures `before` around its middle (after its top), then lays `after` out
/// for the same view; the leaf at the view top is `shift` leaves further on in
/// `after`.
fn assert_view_holds_still(
    cx: &mut TestAppContext,
    (before, after): (&Fixture, &Fixture),
    shift: isize,
) -> f32 {
    let mut heights = LazyHeights::default();
    let (probe, probe_top, view) = with_context(cx, before, |build, fixture| {
        let top = windowed(build, fixture, &mut heights, 0.0..400.0);
        let middle = top.layout.height / 2.0;
        let mut layout = top.layout;
        for _ in 0..4 {
            layout = windowed(build, fixture, &mut heights, middle..middle + 600.0).layout;
        }
        let view_top = middle + 5.0;
        let probe = layout
            .leaves
            .iter()
            .position(|leaf| leaf.top <= view_top && view_top < leaf.top + leaf.height)
            .expect("a leaf at the view top");
        (probe, layout.leaves[probe].top, view_top..view_top + 600.0)
    });
    assert_ne!(
        group_count(leaf_count(before)),
        group_count(leaf_count(after)),
        "the edit changes the number of groups"
    );
    let edited = with_context(cx, after, |build, fixture| {
        windowed(build, fixture, &mut heights, view.clone())
    });
    let moved = edited.layout.leaves[probe.checked_add_signed(shift).expect("a leaf")].top;
    assert!(
        (moved - probe_top - edited.drift).abs() < 0.5,
        "the leaf at the view top moved by {} but drift is {}",
        moved - probe_top,
        edited.drift
    );
    edited.drift
}

#[gpui::test]
fn an_item_inserted_below_the_view_changes_the_group_count_and_nothing_above(
    cx: &mut TestAppContext,
) {
    let text = uniform(aligned_items());
    let (before, after) = (Fixture::new(&text), Fixture::new(&inserted(&text, 800)));
    let drift = assert_view_holds_still(cx, (&before, &after), 0);
    assert!(
        drift.abs() < 0.01,
        "nothing above the view changed: {drift}"
    );
    let (before, after) = (Fixture::new(&inserted(&text, 800)), Fixture::new(&text));
    let drift = assert_view_holds_still(cx, (&before, &after), 0);
    assert!(
        drift.abs() < 0.01,
        "nothing above the view changed: {drift}"
    );
}

#[gpui::test]
fn an_item_inserted_or_removed_above_the_view_moves_it_by_about_an_item(cx: &mut TestAppContext) {
    let text = uniform(aligned_items());
    let (before, after) = (Fixture::new(&text), Fixture::new(&inserted(&text, 200)));
    let drift = assert_view_holds_still(cx, (&before, &after), 1);
    assert!(drift > 5.0, "an item was inserted above: {drift}");
    let (before, after) = (Fixture::new(&inserted(&text, 200)), Fixture::new(&text));
    let drift = assert_view_holds_still(cx, (&before, &after), -1);
    assert!(drift < -5.0, "an item was removed above: {drift}");
}

/// The fills of `layout`, tint and bar of every callout card, by position.
fn fills(layout: &BlockLayout) -> Vec<(f32, f32, f32, f32, f32)> {
    let mut fills: Vec<_> = layout
        .leaves
        .iter()
        .flat_map(|leaf| &leaf.decorations)
        .filter_map(|decoration| match decoration {
            Decoration::Fill { rect, radius, .. } => {
                Some((rect.x, rect.y, rect.w, rect.h, *radius))
            }
            _ => None,
        })
        .collect();
    fills.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    fills
}

#[gpui::test]
fn a_callout_cut_into_groups_paints_the_same_card_as_the_whole_block(cx: &mut TestAppContext) {
    let body: String = (0..250)
        .map(|index| format!("> 行 {index} 🙂\n>\n"))
        .collect();
    let fixture = Fixture::new(&format!("> [!NOTE]\n{body}"));
    with_context(cx, &fixture, |build, fixture| {
        let whole = eager(build, fixture);
        let all = windowed(build, fixture, &mut LazyHeights::default(), -1.0..1e9);
        assert!(all.layout.leaves.len() > 4 * GROUP_LEAVES);
        let (whole, cut) = (fills(&whole), fills(&all.layout));
        // One tint and one bar for the whole card.
        assert_eq!(whole.len(), 2, "{whole:?}");
        let pieces = all.layout.leaves.len().div_ceil(GROUP_LEAVES);
        assert_eq!(cut.len(), 2 * pieces, "{cut:?}");
        for (kind, x) in [("tint", whole[0].0), ("bar", whole[1].0)] {
            let mut run: Vec<_> = cut.iter().filter(|fill| fill.0 == x).collect();
            run.sort_by(|a, b| a.1.total_cmp(&b.1));
            assert_eq!(run.len(), pieces, "{kind}");
            let (card_top, card_bottom) = (whole[0].1, whole[0].1 + whole[0].3);
            assert!(
                (run[0].1 - card_top).abs() < 0.01,
                "{kind} starts with the card"
            );
            for pair in run.windows(2) {
                let edge = pair[0].1 + pair[0].3;
                assert!(
                    (edge - pair[1].1).abs() < 0.01,
                    "{kind} pieces touch: {edge} vs {}",
                    pair[1].1
                );
            }
            let last = run.last().expect("a piece");
            assert!(
                (last.1 + last.3 - card_bottom).abs() < 0.5,
                "{kind} ends with the card"
            );
            assert!(
                run.iter()
                    .all(|piece| piece.2 == whole[0].2 || piece.2 == whole[1].2)
            );
            assert!(
                run.iter().all(|piece| piece.4 == 0.0),
                "{kind} pieces are square at the cuts"
            );
        }
    });
}

/// A request for `fixture`'s block with the given view, through `cache`.
fn request(
    cache: &mut BlockLayoutCache<BlockLayout>,
    heights: &mut LazyHeights,
    (build, fixture): (&crate::canvas::build::BuildContext<'_>, &Fixture),
    viewing: &Viewing,
    reveal: &[Range<BufferOffset>],
) -> Arc<BlockLayout> {
    let source = LazySource {
        build,
        text: &fixture.rope,
        map: &fixture.map,
        index: 0,
        origin: BufferOffset::ZERO,
        at_document_end: true,
        gap: crate::canvas::block_gap(build.theme, build.mode, &fixture.syntax, 0),
        reveal,
    };
    layout_cached(
        cache,
        heights,
        Request {
            source,
            key: fixture.key(),
            viewing,
            is_current: &|_| true,
            eager: &|| eager(build, fixture),
        },
    )
    .0
}

#[gpui::test]
fn a_whole_layout_is_never_a_windowed_one(cx: &mut TestAppContext) {
    // Few bytes, many leaves: windowed on demand here, whole through the cache.
    let fixture = Fixture::new(&uniform(300));
    with_context(cx, &fixture, |build, fixture| {
        let seeded = windowed(build, fixture, &mut LazyHeights::default(), 0.0..300.0).layout;
        assert!(seeded.windowed);
        let mut cache = BlockLayoutCache::new();
        cache.begin_frame();
        cache.get_or_insert_with(fixture.key(), || seeded);
        // The heights that went with the cached layout are gone.
        let layout = request(
            &mut cache,
            &mut LazyHeights::default(),
            (build, fixture),
            &Viewing::Around(Focus::End),
            &[],
        );
        assert!(!layout.windowed);
        assert_eq!(shaped(&layout).len(), layout.leaves.len());
    });
}

#[gpui::test]
fn caret_motion_shapes_the_groups_around_it_and_leaves_the_painted_layout_alone(
    cx: &mut TestAppContext,
) {
    let fixture = Fixture::new(&uniform(6_000));
    let caret = BufferOffset::new(uniform(3_000).len());
    with_context(cx, &fixture, |build, fixture| {
        let (mut cache, mut heights) = (BlockLayoutCache::new(), LazyHeights::default());
        let view = 0.0..700.0;
        cache.begin_frame();
        heights.begin_frame();
        let painted = request(
            &mut cache,
            &mut heights,
            (build, fixture),
            &Viewing::Window(view.clone()),
            &[],
        );
        // A step near the top is served by the painted layout.
        let near = request(
            &mut cache,
            &mut heights,
            (build, fixture),
            &Viewing::Around(Focus::Start),
            &[],
        );
        assert!(Arc::ptr_eq(&painted, &near));
        // Far below, the caret's own groups are shaped for this step alone.
        let far = request(
            &mut cache,
            &mut heights,
            (build, fixture),
            &Viewing::Around(Focus::At(caret)),
            &[caret..caret],
        );
        assert!(!Arc::ptr_eq(&painted, &far) && far.windowed);
        let rows = shaped(&far);
        assert!(
            !rows.is_empty() && rows.len() <= 3 * GROUP_LEAVES,
            "{} of {} leaves shaped",
            rows.len(),
            far.leaves.len()
        );
        let own = far
            .leaf_for(crate::canvas::BlockOffset::relative(
                BufferOffset::ZERO,
                caret,
            ))
            .expect("the caret's leaf");
        assert!(!own.rows.is_empty());
        // The painted layout and what is remembered of it did not change.
        assert_eq!(cache.len(), 1);
        assert!(heights.covers(0, &fixture.key(), &view, &[]));
        let again = request(
            &mut cache,
            &mut heights,
            (build, fixture),
            &Viewing::Window(view),
            &[],
        );
        assert!(Arc::ptr_eq(&painted, &again));
    });
}
