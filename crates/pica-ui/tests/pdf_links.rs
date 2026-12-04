//! Clickable links inside a PDF, through the real workbench: internal
//! destinations scroll (and join the back history), external addresses open
//! only through the editor's scheme allowlist, and a drag from a link selects
//! text instead of following it.

#![allow(
    clippy::expect_used,
    reason = "integration tests use explicit fixtures and failures"
)]

use gpui::{
    AppContext as _, Entity, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, TestAppContext, VisualTestContext, point, px, size,
};
use pica_ui::{PdfView, Theme, WorkbenchView};

const LINK: &str = "/Type /Annot /Subtype /Link";
const TEXT: &str = "BT /F1 12 Tf 20 170 Td (alpha beta) Tj ET";

/// Three pages, the second a 200 x 300 portrait among 300 x 200 landscapes. Page one carries, from the top: a link over its
/// text, an internal link to page two (150 points below its top), a web link
/// and a `javascript:` link.
fn pdf() -> Vec<u8> {
    let annotations = format!(
        "[<< {LINK} /Rect [15 160 250 185] /A << /S /URI /URI (https://example.com/text) >> >> \
         << {LINK} /Rect [10 100 100 140] /Dest [6 0 R /XYZ 0 150 null] >> \
         << {LINK} /Rect [10 40 100 70] /A << /S /URI /URI (https://example.com/页面) >> >> \
         << {LINK} /Rect [150 40 250 70] /A << /S /URI /URI (javascript:alert\\(1\\)) >> >>]"
    );
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [4 0 R 6 0 R 8 0 R] /Count 3 >>".to_owned(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_owned(),
    ];
    for index in 0..3 {
        let annots = if index == 0 {
            format!("/Annots {annotations}")
        } else {
            String::new()
        };
        let media = if index == 1 {
            "[0 0 200 300]"
        } else {
            "[0 0 300 200]"
        };
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox {media} {annots} \
             /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
            5 + index * 2
        ));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{TEXT}\nendstream",
            TEXT.len()
        ));
    }
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    bytes
}

struct Fixture {
    _dir: tempfile::TempDir,
    workbench: Entity<WorkbenchView>,
    pdf: Entity<PdfView>,
}

fn open(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("链接 🙂.pdf"), pdf()).expect("PDF");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("pdf_reader", true);
            manager.save(settings, cx).expect("enable PDF reader");
        });
        pica_ui::keymap::install(cx);
    });
    let slot: std::rc::Rc<std::cell::RefCell<Option<Entity<WorkbenchView>>>> =
        std::rc::Rc::default();
    let out = std::rc::Rc::clone(&slot);
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        pica_ui::components::window_root(view, window, cx)
    });
    let workbench = slot.borrow_mut().take().expect("workbench built");
    visual.simulate_resize(size(px(1200.0), px(700.0)));
    let root = dir.path().to_path_buf();
    workbench.update_in(visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
    });
    visual.run_until_parked();
    workbench
        .update_in(visual, |view, window, cx| {
            view.open_named("链接 🙂.pdf", window, cx)
        })
        .expect("open PDF");
    workbench.update_in(visual, |view, window, cx| view.focus_pane(0, window, cx));
    visual.run_until_parked();
    visual.run_until_parked();
    let pdf = workbench
        .read_with(visual, |view, _| view.active_pdf().cloned())
        .expect("active PDF");
    (
        Fixture {
            _dir: dir,
            workbench,
            pdf,
        },
        visual,
    )
}

fn at(fx: &Fixture, cx: &mut VisualTestContext, p: (f32, f32)) -> Point<Pixels> {
    let (x, y) = fx
        .pdf
        .read_with(cx, |pdf, _| pdf.window_point_of(0, p))
        .expect("page point");
    point(px(x), px(y))
}

fn hover(fx: &Fixture, cx: &mut VisualTestContext, spot: (f32, f32)) {
    let to = at(fx, cx, spot);
    cx.simulate_event(MouseMoveEvent {
        position: to,
        pressed_button: None,
        modifiers: Modifiers::none(),
    });
    cx.run_until_parked();
}

fn press(fx: &Fixture, cx: &mut VisualTestContext, from: (f32, f32), to: (f32, f32)) {
    let (from, to) = (at(fx, cx, from), at(fx, cx, to));
    cx.simulate_event(MouseDownEvent {
        position: from,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    if to != from {
        cx.simulate_event(MouseMoveEvent {
            position: to,
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::none(),
        });
    }
    cx.simulate_event(MouseUpEvent {
        position: to,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 1,
    });
    cx.run_until_parked();
}

fn click(fx: &Fixture, cx: &mut VisualTestContext, spot: (f32, f32)) {
    press(fx, cx, spot, spot);
}

// Page-space spots: the text link, the internal link, the web link, the
// `javascript:` link and blank paper.
const TEXT_LINK: (f32, f32) = (22.0, 24.0);
const INTERNAL: (f32, f32) = (50.0, 80.0);
const WEB: (f32, f32) = (50.0, 145.0);
const SCRIPT: (f32, f32) = (200.0, 145.0);
const BLANK: (f32, f32) = (280.0, 190.0);

#[gpui::test]
fn an_internal_link_scrolls_to_its_destination_and_back_returns(cx: &mut TestAppContext) {
    let (fx, cx) = open(cx);
    click(&fx, cx, INTERNAL);
    let (page, scroll, top, scale) = fx.pdf.read_with(cx, |pdf, _| {
        let layout = pdf.layout();
        (
            pdf.current_page(),
            pdf.scroll_top(),
            layout.page_top(1).expect("page two"),
            // Page two is 200 points wide, unlike the first page.
            layout.pages[1].width / 200.0,
        )
    });
    assert_eq!(page, Some(2));
    // The destination is 150 points below the top of page two.
    assert!(
        (scroll - (top + 150.0 * scale)).abs() < 1.0,
        "{scroll} vs {top}"
    );
    fx.workbench
        .update_in(cx, |view, window, cx| view.go_back(window, cx));
    cx.run_until_parked();
    assert_eq!(fx.pdf.read_with(cx, |pdf, _| pdf.current_page()), Some(1));
}

#[gpui::test]
fn the_pointer_is_a_hand_over_a_link_even_over_its_text(cx: &mut TestAppContext) {
    let (fx, cx) = open(cx);
    for spot in [INTERNAL, WEB, TEXT_LINK] {
        hover(&fx, cx, spot);
        assert!(
            fx.pdf.read_with(cx, |pdf, _| pdf.is_over_link()),
            "{spot:?}"
        );
    }
    hover(&fx, cx, BLANK);
    assert!(!fx.pdf.read_with(cx, |pdf, _| pdf.is_over_link()));
}

#[gpui::test]
fn a_web_link_opens_and_an_unsafe_one_does_not(cx: &mut TestAppContext) {
    let (fx, cx) = open(cx);
    click(&fx, cx, SCRIPT);
    assert_eq!(cx.opened_url(), None);
    click(&fx, cx, BLANK);
    assert_eq!(cx.opened_url(), None);
    click(&fx, cx, WEB);
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/页面"));
    assert_eq!(fx.pdf.read_with(cx, |pdf, _| pdf.current_page()), Some(1));
}

#[gpui::test]
fn dragging_from_a_link_selects_text_instead_of_following_it(cx: &mut TestAppContext) {
    let (fx, cx) = open(cx);
    press(&fx, cx, TEXT_LINK, (290.0, 24.0));
    assert_eq!(cx.opened_url(), None);
    let selected = fx.pdf.read_with(cx, |pdf, _| pdf.selected_text());
    assert!(selected.is_some_and(|text| text.ends_with("beta")));
    click(&fx, cx, TEXT_LINK);
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/text"));
}

#[gpui::test]
fn a_reload_after_a_link_jump_returns_to_the_top_of_the_page(cx: &mut TestAppContext) {
    let (fx, cx) = open(cx);
    click(&fx, cx, INTERNAL);
    let path = fx._dir.path().join("链接 🙂.pdf");
    let mut bytes = std::fs::read(&path).expect("read PDF");
    bytes.extend_from_slice(b"\n% touched\n");
    std::fs::write(&path, bytes).expect("rewrite PDF");
    fx.pdf.update(cx, |pdf, cx| pdf.refresh(cx));
    cx.run_until_parked();
    cx.run_until_parked();
    let (scroll, top) = fx.pdf.read_with(cx, |pdf, _| {
        (
            pdf.scroll_top(),
            pdf.layout().page_top(1).expect("page two"),
        )
    });
    assert!((scroll - top).abs() < 1.0, "{scroll} vs {top}");
}

#[gpui::test]
fn a_press_that_jitters_a_few_pixels_still_follows_the_link(cx: &mut TestAppContext) {
    let (fx, cx) = open(cx);
    // Straddles the middle of the first letter, so a plain drag would
    // select it.
    press(&fx, cx, (23.0, 24.0), (23.6, 24.0));
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/text"));
    assert_eq!(fx.pdf.read_with(cx, |pdf, _| pdf.selected_text()), None);
}

#[gpui::test]
fn scrolling_while_pressed_cancels_the_click(cx: &mut TestAppContext) {
    let (fx, cx) = open(cx);
    let spot = at(&fx, cx, WEB);
    cx.simulate_event(MouseDownEvent {
        position: spot,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(gpui::ScrollEvent {
        position: spot,
        delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-40.0))),
        modifiers: Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::default(),
    });
    cx.simulate_event(MouseUpEvent {
        position: spot,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 1,
    });
    cx.run_until_parked();
    assert_eq!(cx.opened_url(), None);
}
