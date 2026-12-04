//! Windowed layout against the eager layout of the same block.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use gpui::{Context, IntoElement, Render, TestAppContext, Window, div};
use pica_buffer::{BufferOffset, Revision, Rope};
use pica_editor::{ProjectionPolicy, ViewportProjection, present_block};
use pica_markdown::{DialectFlags, SyntaxTree};

use super::build::{BuildContext, layout_block};
use super::cache::LayoutKey;
use super::layout::BlockLayout;
use super::lazy::{LazyHeights, LazySource, layout_windowed};
use super::lazy_plan::GROUP_LEAVES;
use super::style::Mode;
use crate::fence::{FenceContext, FenceStore};
use crate::highlight::HighlightStore;
use crate::math::{MathContext, MathStore};
use crate::media::{MediaContext, MediaStore, PlayerStore, backend_of};
use crate::theme::Theme;

mod edits;

const ITEMS: usize = 900;
const WIDTH: f32 = 420.0;

struct Blank;

impl Render for Blank {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// A list of CJK, emoji and combining-mark items, some wrapping and some
/// nested, with the given line ending.
fn list(eol: &str) -> String {
    let mut text = String::new();
    for index in 0..ITEMS {
        text.push_str(&format!(
            "- 项目{index} 🙂 e\u{301} **粗体** [链接](a b.md){eol}"
        ));
        if index % 9 == 0 {
            text.push_str(&format!(
                "  - 嵌套 👩🏽\u{200d}💻 {}{eol}",
                "很长的一行文字".repeat(12)
            ));
        }
    }
    text
}

struct Fixture {
    rope: Rope,
    syntax: SyntaxTree,
    map: ViewportProjection,
}

impl Fixture {
    fn new(text: &str) -> Self {
        let rope = Rope::from(text);
        let syntax = SyntaxTree::parse(&rope.reader(), DialectFlags::pica());
        let map = ViewportProjection::new(&rope, &syntax, ProjectionPolicy::LiveWysiwyg, &[], None);
        Self { rope, syntax, map }
    }

    fn key(&self) -> LayoutKey {
        LayoutKey {
            green: Arc::clone(self.syntax.top_level_block(0).unwrap().green()),
            width_bits: WIDTH.to_bits(),
            theme_epoch: 1,
            fold_state: 0,
            reference_epoch: 0,
            document_path: Arc::from("doc.md"),
        }
    }
}

/// Runs `body` with a build context over `fixture`.
fn with_context<R>(
    cx: &mut TestAppContext,
    fixture: &Fixture,
    body: impl FnOnce(&BuildContext<'_>, &Fixture) -> R,
) -> R {
    with_context_at_width(cx, fixture, WIDTH, body)
}

fn with_context_at_width<R>(
    cx: &mut TestAppContext,
    fixture: &Fixture,
    width: f32,
    body: impl FnOnce(&BuildContext<'_>, &Fixture) -> R,
) -> R {
    cx.update(|cx| Theme::light().install(cx));
    let (_, visual) = cx.add_window_view(|_, _| Blank);
    visual.update(|window, cx| {
        let theme = Theme::current(cx);
        let (math, fences, media) = (
            MathStore::new(),
            FenceStore::new(vec![&crate::mermaid::RENDERER]),
            MediaStore::new(),
        );
        let players = PlayerStore::new(backend_of(cx));
        let highlighting = HighlightStore::new();
        let build = BuildContext {
            metadata_enabled: false,
            theme: &theme,
            text_system: window.text_system(),
            width,
            mode: Mode::Live,
            math: MathContext {
                store: Some(&math),
                reveal: &[],
                scale: 1.0,
            },
            media: MediaContext {
                playback_enabled: false,
                store: &media,
                players: &players,
                reveal: &[],
                root: std::path::Path::new("."),
                document: "doc.md",
            },
            fences: Some(FenceContext {
                store: &fences,
                reveal: &[],
                scale: 1.0,
            }),
            highlighting: Some(&highlighting),
            revision: Revision::new(1),
            syntax: &fixture.syntax,
        };
        body(&build, fixture)
    })
}

fn eager(build: &BuildContext<'_>, fixture: &Fixture) -> BlockLayout {
    eager_block(build, fixture, 0)
}

fn eager_block(build: &BuildContext<'_>, fixture: &Fixture, index: usize) -> BlockLayout {
    let block = present_block(&fixture.rope, &fixture.syntax, &fixture.map, index).unwrap();
    layout_block(
        build,
        &fixture.rope,
        block.range.start,
        &block,
        index + 1 == fixture.syntax.top_level_count(),
        None,
        super::block_gap(build.theme, build.mode, &fixture.syntax, index),
    )
}

fn windowed(
    build: &BuildContext<'_>,
    fixture: &Fixture,
    heights: &mut LazyHeights,
    view: std::ops::Range<f32>,
) -> super::lazy::Windowed {
    let source = LazySource {
        build,
        text: &fixture.rope,
        map: &fixture.map,
        index: 0,
        origin: BufferOffset::ZERO,
        at_document_end: true,
        gap: super::block_gap(build.theme, build.mode, &fixture.syntax, 0),
        reveal: &[],
    };
    layout_windowed(&source, heights, fixture.key(), &view).expect("a block of many leaves")
}

fn shaped(layout: &BlockLayout) -> Vec<usize> {
    (0..layout.leaves.len())
        .filter(|index| !layout.leaves[*index].rows.is_empty())
        .collect()
}

/// Asserts that `lazy` paints and hit-tests like `eager` at `index`, once the
/// vertical shift between them (`dy`) is taken out.
fn assert_same_leaf(lazy: &BlockLayout, eager: &BlockLayout, index: usize, dy: f32) {
    let (a, b) = (&lazy.leaves[index], &eager.leaves[index]);
    let near = |x: f32, y: f32, what: &str| {
        assert!(
            (x - y).abs() < 1e-5 * y.abs() + 0.01,
            "leaf {index} {what}: {x} vs {y}"
        );
    };
    assert_eq!(a.range, b.range, "leaf {index} range");
    assert_eq!(a.map, b.map, "leaf {index} text map");
    near(a.top - dy, b.top, "top");
    near(a.height, b.height, "height");
    near(a.text_top - dy, b.text_top, "text top");
    assert_eq!(a.rows.len(), b.rows.len(), "leaf {index} rows");
    for (row, other) in a.rows.iter().zip(&b.rows) {
        near(row.top, other.top, "row top");
        near(row.height, other.height, "row height");
        assert_eq!(row.line_starts, other.line_starts, "leaf {index} wrapping");
    }
    assert_eq!(a.decorations.len(), b.decorations.len(), "decorations");
    let selection = a.range.clone();
    let (rects_a, rects_b) = (a.selection_rects(&selection), b.selection_rects(&selection));
    assert_eq!(rects_a.len(), rects_b.len(), "selection rects");
    for (x, y) in rects_a.iter().zip(&rects_b) {
        near(x.y - dy, y.y, "selection y");
        near(x.x, y.x, "selection x");
        near(x.w, y.w, "selection w");
    }
    for offset in [a.range.start, a.range.end] {
        let (caret_a, caret_b) = (a.caret_rect(offset, 1.0), b.caret_rect(offset, 1.0));
        assert_eq!(caret_a.is_some(), caret_b.is_some(), "caret at {offset:?}");
        if let (Some(x), Some(y)) = (caret_a, caret_b) {
            near(x.y - dy, y.y, "caret y");
            near(x.x, y.x, "caret x");
        }
    }
    // A quarter into the first line: never on the edge between two lines.
    let y = b.text_top + b.rows.first().map_or(0.0, |row| row.line_height) / 4.0;
    assert_eq!(
        a.offset_at(30.0, y + dy),
        b.offset_at(30.0, y),
        "hit test leaf {index} of {} rows {} {:?}",
        lazy.leaves.len(),
        a.rows.len(),
        (a.top, b.top, a.height, b.height)
    );
}

#[gpui::test]
fn folded_thematic_breaks_produce_a_horizontal_rule_leaf(cx: &mut TestAppContext) {
    for (block, source) in [(1, "\n---\n"), (0, "***\n"), (0, "* * *\r\n"), (0, "_ _ _")] {
        let fixture = Fixture::new(source);
        with_context(cx, &fixture, |build, fixture| {
            let layout = eager_block(build, fixture, block);
            let leaf = layout
                .leaves
                .iter()
                .find(|leaf| leaf.rule)
                .unwrap_or_else(|| panic!("no horizontal rule for {source:?}"));
            assert!(leaf.height > 0.0, "the rule must remain hittable");
        });
    }
}

#[gpui::test]
fn live_headings_have_tighter_wrapping_and_share_the_margin_with_explicit_blanks(
    cx: &mut TestAppContext,
) {
    use pica_markdown::SyntaxKind;

    let fixture = Fixture::new(
        "# Field notes 走访记录\n## 春季访谈方法与观察 Working in the neighbourhood `field notes`\nA summary.\n\n## 访谈安排 Schedule\n- First visit\n\n## 归纳 Findings\n",
    );
    for width in [456.0, 900.0] {
        with_context_at_width(cx, &fixture, width, |build, fixture| {
            let blocks: Vec<_> = (0..fixture.syntax.top_level_count())
                .map(|index| eager_block(build, fixture, index))
                .collect();
            let [first, wrapped, body, blank, next, list, _last] = blocks.as_slice() else {
                panic!("unexpected top-level layout: {} blocks", blocks.len());
            };
            assert_eq!(
                fixture.syntax.top_level_kind(3),
                Some(SyntaxKind::BlankLines)
            );
            let heading = &wrapped.leaves[0];
            let line = &heading.rows[0];
            assert!(
                width != 456.0 || line.line_starts.len() > 1,
                "mixed heading must wrap at the width of a 520px pane"
            );
            let near = |a: f32, b: f32| assert!((a - b).abs() < 0.02, "{a} vs {b}");
            near(
                line.line_height,
                build.theme.heading_size(2) * build.theme.heading_line_height_ratio,
            );
            near(
                first.height - first.leaves[0].height,
                build.theme.heading_space_before,
            );
            near(
                wrapped.height - heading.height,
                build.theme.heading_space_after,
            );
            let body_line = build.theme.base_font_size * build.theme.line_height_ratio;
            near(
                body.height - body.leaves[0].height + blank.height,
                build
                    .theme
                    .heading_space_before
                    .max(body_line + build.theme.block_spacing),
            );
            near(
                next.height - next.leaves[0].height,
                build.theme.heading_space_after,
            );
            assert!(blank.leaves[0].height > 0.0, "blank lines own a caret row");
            assert!(list.leaves.len() > 1, "the list owns its trailing blank");
            near(
                list.height - list.leaves[0].height,
                build.theme.heading_space_before.max(body_line),
            );

            // The same geometry places the caret and candidate window and
            // converts a click on a wrapped heading row back to a source byte.
            for line_start in &line.line_starts {
                let offset = heading.map.to_block(*line_start, pica_buffer::Bias::Right);
                let caret = heading.caret_rect(offset, 1.0).expect("visible caret");
                near(caret.h, line.line_height);
                assert_eq!(
                    heading.offset_at(caret.x + 0.25, caret.y + caret.h / 2.0),
                    offset,
                );
            }
        });
    }
}

#[gpui::test]
fn windowed_quote_headings_use_the_same_geometry_across_groups(cx: &mut TestAppContext) {
    let text = (0..240)
        .map(|i| format!("> ## 第 {i} 次调查与社区观察 A mixed-language heading\n> Summary and body text.\n>\n"))
        .collect::<String>();
    let fixture = Fixture::new(&text);
    with_context(cx, &fixture, |build, fixture| {
        let whole = eager(build, fixture);
        let visible = windowed(build, fixture, &mut LazyHeights::default(), 0.0..1e9);
        assert_eq!(whole.leaves.len(), visible.layout.leaves.len());
        for index in (0..whole.leaves.len()).step_by(GROUP_LEAVES - 1) {
            assert_same_leaf(&visible.layout, &whole, index, 0.0);
        }
        assert!((whole.height - visible.layout.height).abs() < 0.1);
    });
}

#[gpui::test]
fn viewing_everything_equals_the_eager_layout(cx: &mut TestAppContext) {
    for eol in ["\n", "\r\n"] {
        let fixture = Fixture::new(&list(eol));
        with_context(cx, &fixture, |build, fixture| {
            let eager = eager(build, fixture);
            let all = windowed(build, fixture, &mut LazyHeights::default(), -1.0..1e9);
            assert_eq!(all.layout.leaves.len(), eager.leaves.len());
            assert!(
                (all.layout.height - eager.height).abs() < 1e-5 * eager.height,
                "{} vs {}",
                all.layout.height,
                eager.height
            );
            assert_eq!(all.layout.range, eager.range);
            assert_eq!(all.drift, 0.0, "a first layout has nothing to compensate");
            for index in 0..eager.leaves.len() {
                assert_same_leaf(&all.layout, &eager, index, 0.0);
            }
        });
    }
}

#[gpui::test]
fn a_window_shapes_only_its_groups_and_each_leaf_matches_the_eager_one(cx: &mut TestAppContext) {
    let fixture = Fixture::new(&list("\r\n"));
    with_context(cx, &fixture, |build, fixture| {
        let eager = eager(build, fixture);
        let mut heights = LazyHeights::default();
        let middle = eager.height / 2.0;
        let lazy = windowed(build, fixture, &mut heights, middle..middle + 600.0);
        let leaves = lazy.layout.leaves.len();
        let shaped = shaped(&lazy.layout);
        assert!(
            !shaped.is_empty() && shaped.len() <= 4 * GROUP_LEAVES,
            "{} of {leaves} leaves shaped",
            shaped.len()
        );
        assert!(shaped.len() < leaves / 2);
        // Within a group the shift to the eager layout is constant.
        let group_start = |index: usize| index / GROUP_LEAVES * GROUP_LEAVES;
        for index in shaped {
            let first = group_start(index);
            let dy = lazy.layout.leaves[first].top - eager.leaves[first].top;
            assert_same_leaf(&lazy.layout, &eager, index, dy);
        }
        // Every leaf, shaped or not, owns its own range.
        for (a, b) in lazy.layout.leaves.iter().zip(&eager.leaves) {
            assert_eq!(a.range, b.range);
        }
    });
}

#[gpui::test]
fn measuring_groups_above_the_view_reports_the_drift_that_keeps_the_view_still(
    cx: &mut TestAppContext,
) {
    let fixture = Fixture::new(&list("\n"));
    with_context(cx, &fixture, |build, fixture| {
        let mut heights = LazyHeights::default();
        let estimate = windowed(build, fixture, &mut heights, 0.0..400.0);
        let height = estimate.layout.height;
        // Jump deep into the block, then come back up to the middle.
        let deep = windowed(
            build,
            fixture,
            &mut heights,
            height * 0.9..height * 0.9 + 400.0,
        );
        let probe = (deep.layout.leaves.len() / 2) / GROUP_LEAVES * GROUP_LEAVES;
        let before = deep.layout.leaves[probe].top;
        // A little inside the group, so no edge falls on a group boundary.
        let view_top = before + 5.0;
        let back = windowed(build, fixture, &mut heights, view_top..view_top + 400.0);
        let after = back.layout.leaves[probe].top;
        assert!(
            (after - before - back.drift).abs() < 0.01,
            "the leaf at the view top moved by {} but drift is {}",
            after - before,
            back.drift
        );
        assert!(
            back.drift.abs() > 0.5,
            "the estimate was off, so something moved"
        );
        // Looking at the same place again changes nothing.
        let again = windowed(
            build,
            fixture,
            &mut heights,
            view_top + after - before..view_top + after - before + 400.0,
        );
        assert!(again.drift.abs() < 0.01, "settled, drift {}", again.drift);
        assert!((again.layout.height - back.layout.height).abs() < 0.01);
    });
}

/// Cost of laying out one 50 000-item list: whole (what every block cost
/// before #130) against the first window and a window one group further down.
/// Run with `--release -- --ignored --nocapture`.
#[gpui::test]
#[ignore = "explicit release-mode layout cost report"]
fn huge_block_layout_cost(cx: &mut TestAppContext) {
    let text: String = (0..50_000)
        .map(|index| format!("- 项目{index} 🙂 **粗体** [链接](a b.md) 很长的一行文字\n"))
        .collect();
    let fixture = Fixture::new(&text);
    with_context(cx, &fixture, |build, fixture| {
        let started = std::time::Instant::now();
        let whole = eager(build, fixture);
        let eager_time = started.elapsed();
        let mut heights = LazyHeights::default();
        let started = std::time::Instant::now();
        let first = windowed(build, fixture, &mut heights, 0.0..700.0);
        let first_time = started.elapsed();
        let started = std::time::Instant::now();
        let next = windowed(build, fixture, &mut heights, 2_000.0..2_700.0);
        let next_time = started.elapsed();
        println!(
            "50k-item list: whole {eager_time:?} ({} leaves shaped); first window {first_time:?} ({}); next window {next_time:?} ({})",
            shaped(&whole).len(),
            shaped(&first.layout).len(),
            shaped(&next.layout).len(),
        );
    });
}

#[gpui::test]
fn an_edited_block_keeps_the_extents_measured_before_the_edit(cx: &mut TestAppContext) {
    let before = Fixture::new(&list("\n"));
    let after = Fixture::new(&list("\n").replacen("项目0 ", "项目0 改", 1));
    assert_ne!(before.key().green.as_ref(), after.key().green.as_ref());
    let mut heights = LazyHeights::default();
    let view = 12_000.0..12_700.0;
    // The first layouts home in as measured groups move the view's groups.
    let measured = with_context(cx, &before, |build, fixture| {
        let mut layout = windowed(build, fixture, &mut heights, view.clone()).layout;
        for _ in 0..4 {
            layout = windowed(build, fixture, &mut heights, view.clone()).layout;
        }
        layout
    });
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

#[gpui::test]
fn empty_live_rows_keep_their_carets_in_the_clickable_line(cx: &mut TestAppContext) {
    use pica_buffer::{Bias, TextSource as _};
    use pica_editor::LeafKind;

    for (source, line, blank) in [
        ("1. First\n2. \n3. Next\n", "2. \n", false),
        ("- First\n- \n- Next\n", "- \n", false),
        ("- First\n  1. Nested\n  2. \n  3. Next\n", "  2. \n", false),
        ("1. First\n2. ", "2. ", false),
        ("> First\n>\n> Next\n", ">\n", false),
        ("> [!NOTE]\n>\n> Next\n", ">\n", false),
        ("[^n]: \n\nNext\n", "[^n]: \n", false),
        ("First\n\nNext\n", "\n", true),
        ("First\n\n", "\n", true),
        ("- First\n\n  Next\n", "\n", true),
    ] {
        let fixture = Fixture::new(source);
        with_context(cx, &fixture, |build, fixture| {
            let (index, leaf_index) = (0..fixture.syntax.top_level_count())
                .find_map(|index| {
                    let block = present_block(&fixture.rope, &fixture.syntax, &fixture.map, index)?;
                    block
                        .leaves
                        .iter()
                        .position(|leaf| fixture.rope.slice(leaf.range.clone()) == line)
                        .map(|leaf_index| (index, leaf_index))
                })
                .unwrap_or_else(|| panic!("missing {line:?} in {source:?}"));
            let block = present_block(&fixture.rope, &fixture.syntax, &fixture.map, index).unwrap();
            let kind = if blank {
                LeafKind::Blank
            } else {
                LeafKind::ContainerLine
            };
            assert_eq!(block.leaves[leaf_index].kind, kind, "{source:?}");
            let layout = eager_block(build, fixture, index);
            let leaf = &layout.leaves[leaf_index];
            let row = &leaf.rows[0];
            let expected = build.theme.base_font_size * build.theme.line_height_ratio;
            assert!((row.height - expected).abs() < 0.02, "{source:?}");
            assert!((row.line_height - expected).abs() < 0.02, "{source:?}");
            let offset = leaf.map.to_block(row.range.start, Bias::Right);
            let caret = leaf.caret_rect(offset, 1.0).unwrap();
            assert!((caret.h - expected).abs() < 0.02, "{source:?}");
            assert!(caret.y >= leaf.top - 0.02, "{source:?}");
            assert!(
                caret.y + caret.h <= leaf.top + leaf.height + 0.02,
                "{source:?}"
            );
            assert_eq!(
                layout.leaf_at_y(caret.y + caret.h - 0.25).unwrap().range,
                leaf.range,
                "{source:?}",
            );
        });
    }
}

#[gpui::test]
fn an_empty_list_marker_does_not_count_toward_heading_margin(cx: &mut TestAppContext) {
    use pica_editor::LeafKind;

    let fixture = Fixture::new("- First\n- \n\n## Next\n");
    with_context(cx, &fixture, |build, fixture| {
        let block = present_block(&fixture.rope, &fixture.syntax, &fixture.map, 0).unwrap();
        let marker = block
            .leaves
            .iter()
            .position(|leaf| matches!(leaf.kind, LeafKind::ContainerLine))
            .expect("empty list item");
        let layout = eager(build, fixture);
        let leaf = &layout.leaves[marker];
        let heading_gap = layout.height - leaf.top - leaf.height;
        let line = build.theme.base_font_size * build.theme.line_height_ratio;
        assert!((heading_gap - build.theme.heading_space_before.max(line)).abs() < 0.02);
    });
}

#[gpui::test]
fn live_empty_tasks_draw_a_checkbox_at_full_line_height(cx: &mut TestAppContext) {
    use pica_editor::{Container, ListMarker};

    use crate::canvas::decor::Decoration;

    let fixture = Fixture::new("- [ ]\n- [x] \n- Next\n");
    with_context(cx, &fixture, |build, fixture| {
        let block = present_block(&fixture.rope, &fixture.syntax, &fixture.map, 0).unwrap();
        let layout = eager(build, fixture);
        let expected_height = build.theme.base_font_size * build.theme.line_height_ratio;
        for (index, checked) in [false, true].into_iter().enumerate() {
            let presentation = &block.leaves[index];
            let rendered = &layout.leaves[index];
            assert!(matches!(
                presentation.containers.as_slice(),
                [Container::ListItem {
                    marker: ListMarker::Task { checked: actual, .. },
                    first: true,
                }] if *actual == checked
            ));
            assert!(rendered.decorations.iter().any(|decoration| {
                if checked {
                    matches!(decoration, Decoration::Label { .. })
                } else {
                    matches!(decoration, Decoration::Outline { .. })
                }
            }));
            assert!((rendered.rows[0].height - expected_height).abs() < 0.02);
        }
    });
}
