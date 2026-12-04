//! Typeset formulas in the editor window: the render runs on the background
//! executor, so a block is first laid out with a placeholder and again with
//! the image once the task is done.

#![allow(
    clippy::expect_used,
    reason = "clippy's allow-expect-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use gpui::{
    AppContext, Context, Entity, IntoElement, Modifiers, MouseButton, ParentElement, Render,
    Styled, TestAppContext, VisualTestContext, Window, point, px, size,
};
use pica_buffer::{BufferOffset, SelectionSet, TextEdit, Timestamp, Transaction};
use pica_editor::{ProjectionPolicy, ScrollAnchor};
use pica_ui::math::render::{RenderOptions, render};
use pica_ui::{DirtyFlags, EditorView, Theme, WorkspaceModel};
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
}

fn fixture<'a>(cx: &'a mut TestAppContext, text: &str) -> (Fixture, &'a mut VisualTestContext) {
    fixture_with_hold(cx, text, false)
}

fn fixture_with_hold<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
    hold: bool,
) -> (Fixture, &'a mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("doc.md"), text).expect("write sample");
    let mut session =
        WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
    let path = session.resolve("doc.md").expect("resolve");
    let doc = session.open_document(&path).expect("open");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("math_preview", true);
            manager.save(settings, cx).expect("enable test plugin");
        });
    });
    let model = cx.new(|_| WorkspaceModel::new(session));
    let mut view = None;
    let (_, visual) = cx.add_window_view(|window, cx| {
        let opened = EditorView::open(&model, doc, window, cx).expect("view");
        opened.update(cx, |view, _| view.hold_async_for_test(hold));
        view = Some(opened.clone());
        Root(opened)
    });
    visual.simulate_resize(size(px(800.0), px(600.0)));
    let view = view.expect("view was created");
    (
        Fixture {
            _dir: dir,
            model,
            doc,
            view,
        },
        visual,
    )
}

/// The measured height of the top-level block starting at `offset`.
fn block_height(fx: &Fixture, cx: &mut VisualTestContext, offset: usize) -> f32 {
    let pane = fx.view.read_with(cx, |view, _| view.pane_id());
    fx.model.read_with(cx, |model, _| {
        let heights = model
            .document(fx.doc)
            .and_then(|d| d.pane(pane))
            .map(|pane| pane.heights().clone())
            .expect("pane");
        let index = heights
            .block_at_offset(BufferOffset::new(offset))
            .expect("block");
        heights.get(index).expect("height").height.get()
    })
}

fn caret_at(fx: &Fixture, cx: &mut VisualTestContext, offset: usize) {
    fx.view.update(cx, |view, cx| {
        view.set_selections(SelectionSet::caret(BufferOffset::new(offset)), cx);
    });
}

fn bounds_x(fx: &Fixture, cx: &mut VisualTestContext, offset: usize) -> Option<f32> {
    fx.view.read_with(cx, |view, _| {
        view.caret_bounds(BufferOffset::new(offset))
            .map(|bounds| f32::from(bounds.origin.x))
    })
}

/// The exact advance reserved by the shared placeholder path, including the
/// token padding, its sub-placeholder rounding and grapheme letter spacing.
fn expected_inline_gap(cx: &VisualTestContext, theme: &Theme, image_width: f32) -> f32 {
    let system = cx.text_system();
    let face = gpui::font(theme.body_font.clone());
    let unit = system
        .advance(system.resolve_font(&face), px(theme.base_font_size), '.')
        .map_or(theme.base_font_size * 0.3, |advance| {
            f32::from(advance.width)
        });
    let padded = image_width + 2.0 * theme.math_inline_padding_x;
    let count = (padded / unit.max(0.5)).ceil().clamp(1.0, 512.0);
    count * (unit + theme.letter_spacing)
}

fn inline_image(source: &str, theme: &Theme) -> pica_ui::math::render::RenderedMath {
    render(
        source,
        &RenderOptions {
            display: false,
            font_size: theme.base_font_size,
            color: [0, 0, 0, 255],
            scale: 1.0,
        },
    )
    .expect("render inline math")
}

const BLOCK: &str = "$$\n\\frac{a}{b}\n$$\n\nafter the formula\n\n";

fn paragraphs(count: usize) -> String {
    (0..count)
        .map(|i| format!("Paragraph {i} of filler text.\n\n"))
        .collect()
}

fn replace(fx: &Fixture, cx: &mut VisualTestContext, at: usize, len: usize, with: &str) {
    let at = BufferOffset::new(at);
    fx.model.update(cx, |model, cx| {
        model.update_document(fx.doc, cx, |document| {
            let edit = TextEdit::replace(at..at + len, with);
            document.commit(
                None,
                &Transaction::new(vec![edit]),
                None,
                Timestamp::from_millis(1),
            )
        });
    });
}

#[gpui::test]
fn disabling_formula_preview_keeps_formula_source_editable(cx: &mut TestAppContext) {
    let (fx, cx) = fixture_with_hold(cx, BLOCK, true);
    cx.run_until_parked();
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.take_pending_math_for_test())
            .len(),
        1
    );
    cx.update(|_, cx| {
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("math_preview", false);
            manager.save(settings, cx).expect("disable formulas");
        });
    });
    cx.run_until_parked();
    assert!(
        bounds_x(&fx, cx, 4).is_some(),
        "Live text has a caret position"
    );
    assert!(
        fx.view
            .read_with(cx, |view, _| view.take_pending_math_for_test())
            .is_empty()
    );
    assert_eq!(
        fx.model.read_with(cx, |model, _| model
            .document(fx.doc)
            .expect("note")
            .text()
            .to_string()),
        BLOCK
    );
}

#[gpui::test]
fn a_block_formula_is_a_placeholder_first_and_the_image_when_the_task_is_done(
    cx: &mut TestAppContext,
) {
    let (fx, cx) = fixture(cx, &format!("para\n\n{BLOCK}"));
    let math_at = "para\n\n".len();
    cx.run_until_parked();
    // A new formula is laid out at once, and rendered in the background.
    replace(&fx, cx, math_at + "$$\n\\frac{".len(), 1, "c");
    let placeholder = block_height(&fx, cx, math_at);
    let theme = Theme::light();
    let one_line = theme.base_font_size * theme.line_height_ratio + 2.0 * theme.surface_padding;
    assert!(
        (placeholder - one_line - theme.block_spacing).abs() < 1.0,
        "a one-line placeholder: {placeholder}"
    );

    cx.run_until_parked();
    let typeset = block_height(&fx, cx, math_at);
    let size = theme.base_font_size * theme.math_block_scale;
    let image = render(
        "\\frac{c}{b}",
        &RenderOptions {
            display: true,
            font_size: size,
            color: [0, 0, 0, 255],
            scale: 1.0,
        },
    )
    .expect("render");
    let expected = image.height + 2.0 * theme.math_block_padding + theme.block_spacing;
    assert!((typeset - expected).abs() < 2.0, "{typeset} vs {expected}");
    assert!((typeset - placeholder).abs() > 3.0, "the height changed");
    // No caret rectangle: the source is not shown.
    assert_eq!(bounds_x(&fx, cx, math_at + 3), None);
}

#[gpui::test]
fn a_finished_formula_does_not_move_the_blocks_below_the_scroll_anchor(cx: &mut TestAppContext) {
    let pre = paragraphs(10);
    let text = format!("{pre}{BLOCK}{}", paragraphs(60));
    let (fx, cx) = fixture(cx, &text);
    let pane = fx.view.read_with(cx, |view, _| view.pane_id());
    let after = pre.len() + BLOCK.find("after").expect("marker");
    let below = pre.len() + BLOCK.len() + "Paragraph 0".len();
    // Anchor the paragraph after the formula 100 px below the viewport top,
    // so the formula is visible above it.
    fx.model.update(cx, |model, _| {
        model.update_pane(fx.doc, pane, |state| {
            state.set_scroll_anchor(ScrollAnchor {
                offset: BufferOffset::new(after),
                viewport_offset_y: pica_editor::Pixels::new(100.0),
            });
        });
    });
    fx.view
        .update(cx, |view, cx| view.invalidate(DirtyFlags::SCROLL, cx));
    let anchor = |fx: &Fixture, cx: &mut VisualTestContext| {
        fx.model.read_with(cx, |model, _| {
            model
                .document(fx.doc)
                .and_then(|d| d.pane(pane))
                .map(|pane| pane.scroll_anchor())
        })
    };
    cx.run_until_parked();
    // A new formula above the anchor: laid out as a placeholder at once.
    replace(&fx, cx, pre.len() + "$$\n\\frac{".len(), 1, "c");
    let placeholder = block_height(&fx, cx, pre.len());
    let before = (anchor(&fx, cx), bounds_x_y(&fx, cx, below));
    cx.run_until_parked();
    let after = (anchor(&fx, cx), bounds_x_y(&fx, cx, below));
    assert!(
        (block_height(&fx, cx, pre.len()) - placeholder).abs() > 3.0,
        "the formula block changed height"
    );
    assert_eq!(before.0, after.0, "the anchor stays");
    assert!(before.1.is_some());
    assert_eq!(before.1, after.1, "the paragraph below does not jump");
}

fn bounds_x_y(fx: &Fixture, cx: &mut VisualTestContext, offset: usize) -> Option<(f32, f32)> {
    fx.view.read_with(cx, |view, _| {
        view.caret_bounds(BufferOffset::new(offset))
            .map(|b| (f32::from(b.origin.x), f32::from(b.origin.y)))
    })
}

#[gpui::test]
fn a_caret_inside_a_block_formula_shows_its_source_and_a_preview(cx: &mut TestAppContext) {
    let pre = "intro\n\n".len();
    let (fx, cx) = fixture(cx, &format!("intro\n\n{BLOCK}tail\n"));
    cx.run_until_parked();
    let typeset = block_height(&fx, cx, pre);
    assert_eq!(bounds_x(&fx, cx, pre + 4), None);

    caret_at(&fx, cx, pre + 6);
    cx.run_until_parked();
    assert!(
        bounds_x(&fx, cx, pre + 4).is_some(),
        "the source is laid out"
    );
    let revealed = block_height(&fx, cx, pre);
    let theme = Theme::light();
    let source_only = 3.0 * theme.base_font_size * theme.line_height_ratio
        + 2.0 * theme.surface_padding
        + theme.block_spacing;
    assert!(
        revealed > source_only + 10.0,
        "source plus preview: {revealed} (source {source_only}, typeset {typeset})"
    );

    // Leaving the block typesets it again.
    caret_at(&fx, cx, 2);
    cx.run_until_parked();
    assert_eq!(bounds_x(&fx, cx, pre + 4), None);
    assert!((block_height(&fx, cx, pre) - typeset).abs() < 0.5);
}

#[gpui::test]
fn a_caret_at_the_start_of_the_next_line_does_not_reveal_the_formula(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, &format!("{BLOCK}tail\n"));
    cx.run_until_parked();
    caret_at(&fx, cx, "$$\n\\frac{a}{b}\n$$\n".len());
    cx.run_until_parked();
    assert_eq!(bounds_x(&fx, cx, 4), None, "still typeset");
}

#[gpui::test]
fn clicking_a_typeset_formula_puts_the_caret_in_the_block(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, &format!("{BLOCK}tail\n"));
    cx.run_until_parked();
    caret_at(&fx, cx, BLOCK.len() + 2);
    cx.run_until_parked();
    let theme = Theme::light();
    let click = point(px(400.0), px(theme.page_padding_y + 20.0));
    cx.simulate_mouse_down(click, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(click, MouseButton::Left, Modifiers::default());
    let head = fx
        .view
        .read_with(cx, |view, cx| view.selections(cx).primary().head);
    assert!(head < BufferOffset::new(BLOCK.find("after").unwrap_or(0)));
    cx.run_until_parked();
    assert!(bounds_x(&fx, cx, 4).is_some(), "the source is shown");
}

#[gpui::test]
fn a_broken_formula_shows_its_source(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "$$\n\\frac{\n$$\n\ntail\n");
    cx.run_until_parked();
    assert!(
        bounds_x(&fx, cx, 4).is_some(),
        "the source stays where the formula could not be typeset"
    );
    let theme = Theme::light();
    let source = 3.0 * theme.base_font_size * theme.line_height_ratio
        + 2.0 * theme.surface_padding
        + theme.block_spacing;
    assert!((block_height(&fx, cx, 0) - source).abs() < 1.0);
}

#[gpui::test]
fn source_mode_never_typesets(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, BLOCK);
    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::RawSource, cx);
    });
    cx.run_until_parked();
    assert!(bounds_x(&fx, cx, 4).is_some());
}

#[gpui::test]
fn a_caret_blink_still_costs_no_layout_with_formulas_on_screen(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, &format!("{BLOCK}and $x^2$ inline\n"));
    cx.run_until_parked();
    fx.view
        .update(cx, |view, cx| view.invalidate(DirtyFlags::CARET, cx));
    let stats = fx.view.read_with(cx, |view, _| view.stats());
    assert!(stats.reused, "{stats:?}");
    assert_eq!(stats.layouts, 0);
}

#[gpui::test]
fn an_inline_formula_placeholder_never_wraps_internally(cx: &mut TestAppContext) {
    let text = "中文前缀 $3\\times5=15$ 后缀\n";
    let (fx, cx) = fixture(cx, text);
    cx.simulate_resize(size(px(180.0), px(300.0)));
    cx.run_until_parked();
    let start = text.find("$3").expect("formula");
    let end = start + "$3\\times5=15$".len();
    let (Some(from), Some(to)) = (bounds_x_y(&fx, cx, start), bounds_x_y(&fx, cx, end)) else {
        panic!("both formula boundaries are laid out");
    };
    assert_eq!(from.1, to.1, "the atomic box stays on one visual line");
}

#[gpui::test]
fn an_inline_formula_reserves_image_padding_and_one_bounded_rounding(cx: &mut TestAppContext) {
    let text = "Euler $e^{i\\pi}$ end\n";
    let (fx, cx) = fixture(cx, text);
    let (start, end) = (6, 6 + "$e^{i\\pi}$".len());
    cx.run_until_parked();
    let (Some(from), Some(to)) = (bounds_x(&fx, cx, start), bounds_x(&fx, cx, end)) else {
        panic!("both ends are on screen");
    };
    let theme = Theme::light();
    let image = render(
        "e^{i\\pi}",
        &RenderOptions {
            display: false,
            font_size: theme.base_font_size,
            color: [0, 0, 0, 255],
            scale: 1.0,
        },
    )
    .expect("render");
    let gap = to - from;
    let expected = expected_inline_gap(cx, &theme, image.width);
    assert!(
        (gap - expected).abs() < 0.01,
        "{gap} reserved; expected exactly {expected} = {}px image + 2 * {}px padding + bounded rounding",
        image.width,
        theme.math_inline_padding_x
    );
    assert!(gap >= image.width + 2.0 * theme.math_inline_padding_x);

    // Touching the formula shows its source: now the gap is its text.
    caret_at(&fx, cx, start + 2);
    cx.run_until_parked();
    let (Some(from), Some(to)) = (bounds_x(&fx, cx, start), bounds_x(&fx, cx, end)) else {
        panic!("both ends are on screen");
    };
    assert!(
        (to - from - gap).abs() > 1.0,
        "source is laid out: {}",
        to - from
    );
}

#[gpui::test]
fn inline_math_works_in_callout_titles_and_bodies(cx: &mut TestAppContext) {
    let formula = "$\\frac{a}{b}$";
    let text = format!("> [!WaRnInG]- 标题 {formula} 😀\r\n> 正文 {formula}\r\n");
    let title = text.find(formula).expect("title formula");
    let body = text.rfind(formula).expect("body formula");
    let (fx, cx) = fixture(cx, &text);
    cx.run_until_parked();
    let theme = Theme::light();
    let image = render(
        "\\frac{a}{b}",
        &RenderOptions {
            display: false,
            font_size: theme.base_font_size,
            color: [0, 0, 0, 255],
            scale: 1.0,
        },
    )
    .expect("render");
    let gap_at = |fx: &Fixture, cx: &mut VisualTestContext, start: usize| {
        let (Some(from), Some(to)) = (
            bounds_x(fx, cx, start),
            bounds_x(fx, cx, start + formula.len()),
        ) else {
            panic!("formula boundaries are laid out")
        };
        to - from
    };
    for start in [title, body] {
        let gap = gap_at(&fx, cx, start);
        let expected = expected_inline_gap(cx, &theme, image.width);
        assert!(
            (gap - expected).abs() < 0.01,
            "typeset formula at {start}: {gap} vs exact placeholder advance {expected}"
        );
    }

    // Focusing the title formula reveals the original source; because it is
    // in the header, the mixed-case callout marker is revealed as well.
    caret_at(&fx, cx, title + 2);
    cx.run_until_parked();
    let title_source = gap_at(&fx, cx, title);
    assert!(title_source > image.width + 12.0, "{title_source}");
    let body_typeset = gap_at(&fx, cx, body);
    let body_expected = expected_inline_gap(cx, &theme, image.width);
    assert!((body_typeset - body_expected).abs() < 0.01);

    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::RawSource, cx);
    });
    cx.run_until_parked();
    for start in [title, body] {
        let source = gap_at(&fx, cx, start);
        assert!((source - title_source).abs() < 0.01, "{source}");
    }
}

#[gpui::test]
fn inline_math_padding_covers_cjk_tables_runs_and_letter_spacing(cx: &mut TestAppContext) {
    let text = concat!(
        "满足$q'=(2\\times q+a)\\bmod 5$，停在状态$0$即接受。🙂\n\n",
        "| 公式 | 连续 |\n",
        "| --- | --- |\n",
        "| 前$x$后 | $y$$z$！ |\n"
    );
    let (fx, cx) = fixture(cx, text);
    let mut theme = Theme::light();
    theme.base_font_size = 20.0;
    theme.letter_spacing = 1.5;
    theme.math_inline_padding_x = 4.0;
    cx.update(|_, cx| theme.clone().install(cx));
    fx.view
        .update(cx, |view, cx| view.invalidate(DirtyFlags::THEME, cx));
    cx.run_until_parked();

    for (formula, source) in [
        ("$q'=(2\\times q+a)\\bmod 5$", "q'=(2\\times q+a)\\bmod 5"),
        ("$0$", "0"),
        ("$x$", "x"),
        ("$y$", "y"),
        ("$z$", "z"),
    ] {
        let start = text.find(formula).expect("formula in fixture");
        let end = start + formula.len();
        let (Some(from), Some(to)) = (bounds_x_y(&fx, cx, start), bounds_x_y(&fx, cx, end)) else {
            panic!("formula boundaries are laid out: {formula}")
        };
        assert_eq!(from.1, to.1, "atomic formula stays on one row: {formula}");
        let image = inline_image(source, &theme);
        let gap = to.0 - from.0;
        let expected = expected_inline_gap(cx, &theme, image.width);
        assert!(
            (gap - expected).abs() < 0.01,
            "{formula}: {gap} reserved, expected {expected}"
        );
        assert!(gap >= image.width + 2.0 * theme.math_inline_padding_x);
    }
}

/// A formula whose render finishes while Raw Source is shown must not be
/// restored as a placeholder when Live comes back (#56).
#[gpui::test]
fn a_formula_finishing_in_source_mode_is_not_restored_as_a_placeholder(cx: &mut TestAppContext) {
    let (fx, cx) = fixture_with_hold(cx, &format!("para\n\n{BLOCK}"), true);
    let math_at = "para\n\n".len();
    cx.run_until_parked();
    let pending = fx
        .view
        .read_with(cx, |view, _| view.take_pending_math_for_test());
    assert_eq!(pending.len(), 1, "one render was queued");
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.waiting_layouts_for_test()),
        (1, 0),
        "the Live layout is waiting"
    );
    let placeholder = block_height(&fx, cx, math_at);

    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::RawSource, cx)
    });
    cx.run_until_parked();
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.waiting_layouts_for_test()),
        (0, 1),
        "the pending Live layout is in the inactive cache"
    );

    let key = pending.into_iter().next().expect("key");
    fx.view.update(cx, |view, cx| {
        let outcome = pica_ui::math::render_key(&key);
        view.complete_math_for_test(key, outcome, cx);
    });
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.waiting_layouts_for_test()),
        (0, 0),
        "the finished render dropped the inactive placeholder"
    );

    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::LiveWysiwyg, cx)
    });
    cx.run_until_parked();
    let typeset = block_height(&fx, cx, math_at);
    assert!(
        (typeset - placeholder).abs() > 3.0,
        "the typeset formula is laid out: {typeset} vs placeholder {placeholder}"
    );
}
