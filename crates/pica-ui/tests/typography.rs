//! Typography settings through real GPUI shaping and editor geometry.

#![allow(
    clippy::expect_used,
    reason = "integration test crates do not inherit the lib test allowances"
)]

use gpui::{
    AppContext, Bounds, Context, Entity, EntityInputHandler, IntoElement, ParentElement, Render,
    Styled, TestAppContext, VisualTestContext, Window, point, px, size,
};
use pica_buffer::{BufferOffset, SelectionSet};
use pica_editor::{ProjectionPolicy, ScrollAnchor};
use pica_settings::TypographySettings;
use pica_ui::math::render::{RenderOptions, render};
use pica_ui::{DirtyFlags, EditorView, SettingsManager, Theme, WorkspaceModel};
use pica_workspace::{DocumentId, WorkspaceConfig, WorkspaceSession};

struct Root(Entity<EditorView>);

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::div().size_full().child(self.0.clone())
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    model: Entity<WorkspaceModel>,
    doc: DocumentId,
    view: Entity<EditorView>,
    manager: Entity<SettingsManager>,
}

fn fixture<'a>(cx: &'a mut TestAppContext, markdown: &str) -> (Fixture, &'a mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("doc.md"), markdown).expect("write sample");
    let pixels = image::ImageBuffer::from_pixel(40, 20, image::Rgba([20, 80, 200, 255]));
    image::DynamicImage::ImageRgba8(pixels)
        .save(dir.path().join("plot.png"))
        .expect("PNG");
    let mut session =
        WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
    let path = session.resolve("doc.md").expect("resolve");
    let doc = session.open_document(&path).expect("open");
    let manager = cx.update(|cx| {
        pica_ui::keymap::install(cx);
        pica_ui::components::init(cx);
        let manager = SettingsManager::ensure(cx);
        manager.update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("math_preview", true);
            manager.save(settings, cx).expect("enable formula preview");
        });
        manager
    });
    let model = cx.new(|_| WorkspaceModel::new(session));
    let mut view = None;
    let (_, visual) = cx.add_window_view(|window, cx| {
        let opened = EditorView::open(&model, doc, window, cx).expect("view");
        view = Some(opened.clone());
        Root(opened)
    });
    visual.simulate_resize(size(px(800.0), px(1000.0)));
    let view = view.expect("view was created");
    (
        Fixture {
            _dir: dir,
            model,
            doc,
            view,
            manager,
        },
        visual,
    )
}

fn apply(fx: &Fixture, cx: &mut VisualTestContext, typography: TypographySettings) {
    fx.manager.update(cx, |manager, cx| {
        let mut next = manager.settings().clone();
        next.typography = typography;
        manager.save(next, cx).expect("valid settings");
    });
    cx.run_until_parked();
}

fn caret(fx: &Fixture, cx: &mut VisualTestContext, offset: usize) -> (f32, f32, f32) {
    caret_in(&fx.view, cx, offset)
}

fn caret_in(
    view: &Entity<EditorView>,
    cx: &mut VisualTestContext,
    offset: usize,
) -> (f32, f32, f32) {
    view.read_with(cx, |view, _| {
        view.caret_bounds(BufferOffset::new(offset))
            .map(|bounds| {
                (
                    f32::from(bounds.origin.x),
                    f32::from(bounds.origin.y),
                    f32::from(bounds.size.height),
                )
            })
            .expect("visible caret")
    })
}

fn block_height(fx: &Fixture, cx: &mut VisualTestContext, offset: usize) -> f32 {
    let pane = fx.view.read_with(cx, |view, _| view.pane_id());
    fx.model.read_with(cx, |model, _| {
        let heights = model
            .document(fx.doc)
            .and_then(|document| document.pane(pane))
            .map(|pane| pane.heights().clone())
            .expect("pane");
        let index = heights
            .block_at_offset(BufferOffset::new(offset))
            .expect("block");
        heights.get(index).expect("height").height.get()
    })
}

#[gpui::test]
fn tracking_moves_carets_ime_and_hit_testing_together_for_utf8(cx: &mut TestAppContext) {
    let text = "A界👨\u{200d}👩\u{200d}👧B\n";
    let boundaries = [
        0,
        "A".len(),
        "A界".len(),
        "A界👨\u{200d}👩\u{200d}👧".len(),
        "A界👨\u{200d}👩\u{200d}👧B".len(),
    ];
    let (fx, cx) = fixture(cx, text);
    let before: Vec<_> = boundaries
        .iter()
        .map(|offset| caret(&fx, cx, *offset))
        .collect();
    apply(
        &fx,
        cx,
        TypographySettings {
            letter_spacing: 2.0,
            ..TypographySettings::default()
        },
    );
    let after: Vec<_> = boundaries
        .iter()
        .map(|offset| caret(&fx, cx, *offset))
        .collect();

    for (index, (old, new)) in before.iter().zip(&after).enumerate() {
        let old_advance = old.0 - before[0].0;
        let new_advance = new.0 - after[0].0;
        let tracked_boundaries = index.min(boundaries.len() - 2);
        assert!(
            (new_advance - old_advance - tracked_boundaries as f32 * 2.0).abs() < 0.01,
            "grapheme {index}: {old_advance} -> {new_advance}"
        );
        assert_eq!(new.2, 16.0 * 1.6, "IME/caret line height");
    }

    let ime = fx.view.update_in(cx, |view, window, cx| {
        // "A" and "界" are one UTF-16 unit each; this is the family emoji's
        // first byte, proving the OS-facing path uses the same tracked caret.
        view.bounds_for_range(2..2, Bounds::default(), window, cx)
    });
    let ime = ime.expect("IME bounds");
    assert!((f32::from(ime.origin.x) - after[2].0).abs() < 0.01);
    assert!((f32::from(ime.origin.y) - after[2].1).abs() < 0.01);
    assert!((f32::from(ime.size.height) - after[2].2).abs() < 0.01);

    for (index, pair) in after.windows(2).enumerate() {
        let (left, right) = (pair[0], pair[1]);
        assert_eq!(left.1, right.1, "test row stays unwrapped");
        if index + 2 == after.len() {
            // GPUI selects the line end to the right of the last glyph's start.
            // Probe the last boundary from its left, and the end at its right.
            let before_last = fx.view.read_with(cx, |view, cx| {
                view.offset_at_point(point(px(left.0 - 0.1), px(left.1 + left.2 / 2.0)), cx)
            });
            assert_eq!(before_last, Some(BufferOffset::new(boundaries[index])));
            continue;
        }
        for (fraction, expected) in [(0.2, boundaries[index]), (0.8, boundaries[index + 1])] {
            let x = left.0 + (right.0 - left.0) * fraction;
            let y = left.1 + left.2 / 2.0;
            let hit = fx
                .view
                .read_with(cx, |view, cx| view.offset_at_point(point(px(x), px(y)), cx));
            assert_eq!(
                hit,
                Some(BufferOffset::new(expected)),
                "pair {index}, fraction {fraction}, left {left:?}, right {right:?}"
            );
        }
    }
}

#[gpui::test]
fn tracking_recomputes_long_line_wrapping(cx: &mut TestAppContext) {
    let text = format!("{}\n", "one two three four five ".repeat(8));
    let end = text.len() - 1;
    let (fx, cx) = fixture(cx, &text);
    let before = caret(&fx, cx, end);
    apply(
        &fx,
        cx,
        TypographySettings {
            letter_spacing: 4.0,
            ..TypographySettings::default()
        },
    );
    let after = caret(&fx, cx, end);
    assert!(
        after.1 > before.1 + before.2,
        "tracking must produce additional visual lines: {before:?} -> {after:?}"
    );
    let hit = fx.view.read_with(cx, |view, cx| {
        view.offset_at_point(point(px(after.0), px(after.1 + after.2 / 2.0)), cx)
    });
    assert_eq!(hit, Some(BufferOffset::new(end)));
}

#[gpui::test]
fn typography_combinations_relayout_blocks_tables_math_images_and_source(cx: &mut TestAppContext) {
    let document = "# 标题 😀\n\n1. one\n2. 二\n\n| A | B |\n|---|---|\n| 界 | 😀 |\n\n$$\n\\frac{a}{b}\n$$\n\n![plot](plot.png)\n\nafter\n";
    let (fx, cx) = fixture(cx, document);
    cx.run_until_parked();
    let list_at = document.find("1. one").expect("list");
    let table_at = document.find("| A |").expect("table");
    let math_at = document.find("$$").expect("math");
    let image_at = document.find("![plot]").expect("image");
    let after_at = document.find("after").expect("after");
    let combinations = [
        TypographySettings {
            font_size: 24.0,
            line_height: 1.9,
            paragraph_spacing: 14.0,
            leaf_spacing: 8.0,
            letter_spacing: 1.5,
        },
        TypographySettings {
            font_size: 12.0,
            line_height: 1.2,
            paragraph_spacing: 0.0,
            leaf_spacing: 0.0,
            letter_spacing: 0.0,
        },
        TypographySettings {
            font_size: 20.0,
            line_height: 2.0,
            paragraph_spacing: 20.0,
            leaf_spacing: 4.0,
            letter_spacing: 3.0,
        },
    ];
    let mut normalized_advance: Option<f32> = None;
    let mut live_advance = 0.0_f32;

    for typography in combinations {
        apply(&fx, cx, typography);
        let theme = cx.update(|_, cx| Theme::current(cx));
        let line = theme.base_font_size * theme.line_height_ratio;
        let heading = caret(&fx, cx, 1);
        assert!((heading.2 - theme.heading_size(1) * theme.heading_line_height_ratio).abs() < 0.01);

        let list = block_height(&fx, cx, list_at);
        // The blank line separating the list from the table belongs to the list
        // block and occupies a normal editing line.
        let expected_list = 3.0 * line + theme.leaf_spacing + theme.block_spacing;
        assert!(
            (list - expected_list).abs() < 0.5,
            "{list} vs {expected_list}"
        );

        let table = block_height(&fx, cx, table_at);
        let expected_table = 2.0 * (line + 2.0 * theme.table_cell_padding_y) + theme.block_spacing;
        assert!(
            (table - expected_table).abs() < 0.5,
            "{table} vs {expected_table}"
        );

        let math = block_height(&fx, cx, math_at);
        let image = render(
            "\\frac{a}{b}",
            &RenderOptions {
                display: true,
                font_size: theme.base_font_size * theme.math_block_scale,
                color: [0, 0, 0, 255],
                scale: 1.0,
            },
        )
        .expect("render resized formula");
        let expected_math = image.height + 2.0 * theme.math_block_padding + theme.block_spacing;
        assert!(
            (math - expected_math).abs() < 1.0,
            "{math} vs {expected_math}"
        );

        let image = block_height(&fx, cx, image_at);
        assert!((image - 20.0 - theme.block_spacing).abs() < 0.5);

        let after = caret(&fx, cx, after_at);
        let after_one = caret(&fx, cx, after_at + 1);
        live_advance = after_one.0 - after.0;
        let normalized = (live_advance - theme.letter_spacing) / theme.base_font_size;
        if let Some(expected) = normalized_advance {
            assert!(
                (normalized - expected).abs() < 0.001,
                "font scaling and tracking diverged: {normalized} vs {expected}"
            );
        } else {
            normalized_advance = Some(normalized);
        }
    }

    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::RawSource, cx)
    });
    cx.run_until_parked();
    let theme = cx.update(|_, cx| Theme::current(cx));
    let source = caret(&fx, cx, after_at);
    let source_one = caret(&fx, cx, after_at + 1);
    assert!((source.2 - theme.base_font_size * theme.line_height_ratio).abs() < 0.01);
    assert!(
        (source_one.0 - source.0 - live_advance).abs() < 0.01,
        "Source uses the same tracked glyph advances"
    );
}

#[gpui::test]
fn inline_math_renders_again_at_each_body_font_size(cx: &mut TestAppContext) {
    let text = "before $x^2$ after\n";
    let start = text.find("$x^2$").expect("inline formula");
    let end = start + "$x^2$".len();
    let (fx, cx) = fixture(cx, text);
    cx.run_until_parked();
    let width = |cx: &mut VisualTestContext| {
        let left = caret(&fx, cx, start);
        let right = caret(&fx, cx, end);
        assert!((left.1 - right.1).abs() < 0.01, "formula stays on one row");
        right.0 - left.0
    };
    let original = width(cx);
    assert!(original > 0.0);

    apply(
        &fx,
        cx,
        TypographySettings {
            font_size: 24.0,
            letter_spacing: 0.0,
            ..TypographySettings::default()
        },
    );
    let larger = width(cx);
    assert!(larger > original, "{original} -> {larger}");

    apply(
        &fx,
        cx,
        TypographySettings {
            font_size: 12.0,
            letter_spacing: 0.0,
            ..TypographySettings::default()
        },
    );
    let smaller = width(cx);
    assert!(smaller < original, "{original} -> {smaller}");
}

#[gpui::test]
fn typography_changes_keep_each_pane_selection_and_scroll_anchor_stable(cx: &mut TestAppContext) {
    let text: String = (0..100)
        .map(|index| format!("Paragraph {index} with 中文 and 😀.\n\n"))
        .collect();
    let first_at = text.find("Paragraph 30 ").expect("first anchor");
    let second_at = text.find("Paragraph 40 ").expect("second anchor");
    let (fx, cx) = fixture(cx, &text);
    let model = fx.model.clone();
    let doc = fx.doc;
    let mut second_view = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let opened = EditorView::open(&model, doc, window, cx).expect("second view");
        second_view = Some(opened.clone());
        Root(opened)
    });
    let second = second_view.expect("second view was created");
    cx.simulate_resize(size(px(800.0), px(500.0)));

    let first_pane = fx.view.read_with(cx, |view, _| view.pane_id());
    let second_pane = second.read_with(cx, |view, _| view.pane_id());
    fx.model.update(cx, |model, _| {
        model.update_pane(fx.doc, first_pane, |pane| {
            pane.set_scroll_anchor(ScrollAnchor {
                offset: BufferOffset::new(first_at),
                viewport_offset_y: pica_editor::Pixels::new(80.0),
            });
        });
        model.update_pane(fx.doc, second_pane, |pane| {
            pane.set_scroll_anchor(ScrollAnchor {
                offset: BufferOffset::new(second_at),
                viewport_offset_y: pica_editor::Pixels::new(120.0),
            });
        });
    });
    let first_selection = SelectionSet::caret(BufferOffset::new(first_at + 4));
    let second_selection = SelectionSet::caret(BufferOffset::new(second_at + 7));
    fx.view.update(cx, |view, cx| {
        view.set_selections(first_selection.clone(), cx);
        view.invalidate(DirtyFlags::SCROLL, cx);
    });
    second.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::RawSource, cx);
        view.set_selections(second_selection.clone(), cx);
        view.invalidate(DirtyFlags::SCROLL, cx);
    });
    cx.run_until_parked();

    let state = |model: &Entity<WorkspaceModel>, cx: &mut VisualTestContext, pane| {
        model.read_with(cx, |model, _| {
            let pane = model
                .document(doc)
                .and_then(|document| document.pane(pane))
                .expect("attached pane");
            (pane.selections().clone(), pane.scroll_anchor())
        })
    };
    let before_first = state(&fx.model, cx, first_pane);
    let before_second = state(&fx.model, cx, second_pane);
    let before_first_caret = caret(&fx, cx, first_at);
    let before_second_caret = caret_in(&second, cx, second_at);

    apply(
        &fx,
        cx,
        TypographySettings {
            font_size: 24.0,
            line_height: 1.9,
            paragraph_spacing: 14.0,
            leaf_spacing: 8.0,
            letter_spacing: 1.5,
        },
    );

    assert_eq!(state(&fx.model, cx, first_pane), before_first);
    assert_eq!(state(&fx.model, cx, second_pane), before_second);
    let after_first_caret = caret(&fx, cx, first_at);
    let after_second_caret = caret_in(&second, cx, second_at);
    assert!(
        (after_first_caret.1 - before_first_caret.1).abs() < 0.01,
        "first viewport jumped: {before_first_caret:?} -> {after_first_caret:?}"
    );
    assert!(
        (after_second_caret.1 - before_second_caret.1).abs() < 0.01,
        "second viewport jumped: {before_second_caret:?} -> {after_second_caret:?}"
    );
    assert_eq!(
        fx.view.read_with(cx, |view, cx| view.selections(cx)),
        first_selection
    );
    assert_eq!(
        second.read_with(cx, |view, cx| view.selections(cx)),
        second_selection
    );
}
