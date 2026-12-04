//! PDF zoom and navigation: keys, wheel, pinch, anchoring, two-axis scrolling
//! and scrollbar dragging, driven through the real workbench.

#![allow(
    clippy::expect_used,
    reason = "integration tests use explicit fixtures and failures"
)]

use gpui::{
    AppContext as _, Entity, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PinchEvent, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px, size,
};
use gpui_kit::test::TestWindowExt as _;
use pica_ui::{PdfView, Theme, WorkbenchView};

struct Fixture {
    _dir: tempfile::TempDir,
    view: Entity<WorkbenchView>,
}

fn pdf(page_count: usize) -> Vec<u8> {
    let kids = (0..page_count)
        .map(|index| format!("{} 0 R", 3 + index * 2))
        .collect::<Vec<_>>()
        .join(" ");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {page_count} >>"),
    ];
    for index in 0..page_count {
        let content_id = 4 + index * 2;
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 400] /Contents {content_id} 0 R >>"
        ));
        let content = format!("0.{} 0.2 0.8 rg 0 0 200 400 re f\n", (index % 9) + 1);
        objects.push(format!(
            "<< /Length {} >>\nstream\n{content}endstream",
            content.len()
        ));
    }
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![0];
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    bytes.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets.iter().skip(1) {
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

fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("deck.pdf"), pdf(3)).expect("root PDF");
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
    let view = slot.borrow_mut().take().expect("workbench built");
    visual.simulate_resize(size(px(1200.0), px(700.0)));
    let root = dir.path().to_path_buf();
    view.update_in(visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
    });
    visual.run_until_parked();
    (Fixture { _dir: dir, view }, visual)
}

fn open(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext, Entity<PdfView>) {
    let (fx, cx) = fixture(cx);
    fx.view
        .update_in(cx, |view, window, cx| {
            view.open_named("deck.pdf", window, cx)
        })
        .expect("open PDF");
    fx.view
        .update_in(cx, |view, window, cx| view.focus_pane(0, window, cx));
    cx.run_until_parked();
    let pdf = fx
        .view
        .read_with(cx, |view, _| view.active_pdf().cloned())
        .expect("active PDF");
    (fx, cx, pdf)
}

fn percent(pdf: &Entity<PdfView>, cx: &mut VisualTestContext) -> u32 {
    pdf.read_with(cx, |pdf, _| pdf.zoom_percent().expect("loaded"))
}

fn scroll(cx: &mut VisualTestContext, at: (f32, f32), delta: (f32, f32), modifiers: Modifiers) {
    cx.simulate_event(ScrollEvent {
        position: point(px(at.0), px(at.1)),
        delta: ScrollDelta::Pixels(point(px(delta.0), px(delta.1))),
        modifiers,
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::default(),
    });
    cx.run_until_parked();
}

#[gpui::test]
fn zoom_keys_step_and_primary_zero_returns_to_fit_width(cx: &mut TestAppContext) {
    let (_fx, cx, pdf) = open(cx);
    let fit = percent(&pdf, cx);
    cx.simulate_keystrokes("secondary-=");
    let bigger = percent(&pdf, cx);
    assert!(bigger.abs_diff((f64::from(fit) * 1.25).round() as u32) <= 1);
    cx.simulate_keystrokes("secondary-+");
    assert!(percent(&pdf, cx) > bigger);
    cx.simulate_keystrokes("secondary--");
    cx.simulate_keystrokes("secondary--");
    assert!(percent(&pdf, cx) < bigger);
    cx.simulate_keystrokes("secondary-0");
    assert_eq!(percent(&pdf, cx), fit);
    for _ in 0..30 {
        cx.simulate_keystrokes("secondary-=");
    }
    assert_eq!(percent(&pdf, cx), 800);
    for _ in 0..40 {
        cx.simulate_keystrokes("secondary--");
    }
    assert_eq!(percent(&pdf, cx), 25);
}

#[gpui::test]
fn fit_page_shows_a_whole_page_and_fit_width_follows_resizes(cx: &mut TestAppContext) {
    let (_fx, cx, pdf) = open(cx);
    let fit_width = percent(&pdf, cx);
    cx.simulate_keystrokes("secondary-9");
    let fit_page = percent(&pdf, cx);
    assert!(fit_page < fit_width, "{fit_page} < {fit_width}");
    let page_height = pdf.read_with(cx, |pdf, _| pdf.layout().pages[0].height);
    assert!(page_height < 700.0, "the whole page fits: {page_height}");
    cx.simulate_keystrokes("secondary-0");
    cx.simulate_resize(size(px(900.0), px(700.0)));
    cx.run_until_parked();
    assert!(
        percent(&pdf, cx) < fit_width,
        "fit width follows a narrower window"
    );
    cx.simulate_keystrokes("secondary-=");
    let manual = percent(&pdf, cx);
    cx.simulate_resize(size(px(1200.0), px(700.0)));
    cx.run_until_parked();
    assert_eq!(percent(&pdf, cx), manual, "explicit zoom ignores resizes");
}

#[gpui::test]
fn primary_wheel_and_pinch_zoom_about_the_pointer(cx: &mut TestAppContext) {
    let (_fx, cx, pdf) = open(cx);
    let fit = percent(&pdf, cx);
    let cmd = cx.update(|_, cx| Modifiers::secondary_key(cx));
    scroll(cx, (600.0, 300.0), (0.0, 40.0), cmd);
    let zoomed = percent(&pdf, cx);
    assert!(zoomed > fit);
    scroll(cx, (600.0, 300.0), (0.0, -40.0), cmd);
    assert!(percent(&pdf, cx) < zoomed);

    let before = percent(&pdf, cx);
    cx.simulate_event(PinchEvent {
        position: point(px(600.0), px(300.0)),
        delta: 0.5,
        modifiers: Modifiers::none(),
        phase: gpui::TouchPhase::Moved,
    });
    cx.run_until_parked();
    assert!(percent(&pdf, cx).abs_diff((f64::from(before) * 1.5).round() as u32) <= 1);
}

#[gpui::test]
fn zooming_keeps_the_document_point_under_the_pointer(cx: &mut TestAppContext) {
    let (_fx, cx, pdf) = open(cx);
    pdf.update(cx, |pdf, cx| pdf.show_page(2, cx));
    cx.run_until_parked();
    let (_, origin_y) = pdf.read_with(cx, |pdf, _| pdf.scrollbar_thumbs().0.expect("scrollable"));
    let anchor_y = origin_y;
    let scroll_before = pdf.read_with(cx, |pdf, _| pdf.scroll_top());
    let page_before = pdf.read_with(cx, |pdf, _| pdf.current_page());
    let primary = cx.update(|_, cx| Modifiers::secondary_key(cx));
    scroll(cx, (600.0, anchor_y), (0.0, 20.0), primary);
    let scroll_after = pdf.read_with(cx, |pdf, _| pdf.scroll_top());
    assert!(
        scroll_after > scroll_before,
        "content below the pointer grew"
    );
    assert_eq!(pdf.read_with(cx, |pdf, _| pdf.current_page()), page_before);
}

#[gpui::test]
fn zoomed_pages_scroll_sideways_and_stay_clamped(cx: &mut TestAppContext) {
    let (_fx, cx, pdf) = open(cx);
    assert_eq!(pdf.read_with(cx, |pdf, _| pdf.scrollbar_thumbs().1), None);
    scroll(cx, (600.0, 300.0), (-50.0, 0.0), Modifiers::none());
    assert_eq!(
        pdf.read_with(cx, |pdf, _| pdf.scroll_x()),
        0.0,
        "fits: no sideways scroll"
    );
    for _ in 0..4 {
        cx.simulate_keystrokes("secondary-=");
    }
    assert!(
        pdf.read_with(cx, |pdf, _| pdf.scrollbar_thumbs().1)
            .is_some()
    );
    let start = pdf.read_with(cx, |pdf, _| pdf.scroll_x());
    scroll(cx, (600.0, 300.0), (-60.0, 0.0), Modifiers::none());
    let moved = pdf.read_with(cx, |pdf, _| pdf.scroll_x());
    assert!(moved > start, "trackpad horizontal delta scrolls sideways");
    scroll(cx, (600.0, 300.0), (0.0, -30.0), Modifiers::shift());
    assert!(
        pdf.read_with(cx, |pdf, _| pdf.scroll_x()) > moved,
        "shift+wheel is horizontal"
    );
    scroll(cx, (600.0, 300.0), (-1e7, 0.0), Modifiers::none());
    let max = pdf.read_with(cx, |pdf, _| pdf.scroll_x());
    scroll(cx, (600.0, 300.0), (-100.0, 0.0), Modifiers::none());
    assert_eq!(pdf.read_with(cx, |pdf, _| pdf.scroll_x()), max);
    scroll(cx, (600.0, 300.0), (1e7, 0.0), Modifiers::none());
    assert_eq!(pdf.read_with(cx, |pdf, _| pdf.scroll_x()), 0.0);
}

fn drag(cx: &mut VisualTestContext, from: (f32, f32), to: (f32, f32)) {
    let at = |p: (f32, f32)| point(px(p.0), px(p.1));
    cx.simulate_event(MouseDownEvent {
        position: at(from),
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(MouseMoveEvent {
        position: at(to),
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::none(),
    });
    cx.simulate_event(MouseUpEvent {
        position: at(to),
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 1,
    });
    cx.run_until_parked();
}

#[gpui::test]
fn the_vertical_scrollbar_thumb_drags_the_document(cx: &mut TestAppContext) {
    let (_fx, cx, pdf) = open(cx);
    let (x, y) = pdf
        .read_with(cx, |pdf, _| pdf.scrollbar_thumbs().0)
        .expect("vertical bar");
    drag(cx, (x, y), (x, y + 40.0));
    let scrolled = pdf.read_with(cx, |pdf, _| pdf.scroll_top());
    assert!(scrolled > 0.0);
    let (_, moved_y) = pdf
        .read_with(cx, |pdf, _| pdf.scrollbar_thumbs().0)
        .expect("vertical bar");
    assert!(
        (moved_y - (y + 40.0)).abs() < 1.0,
        "thumb follows the pointer"
    );
    // Dragging far beyond the pane end clamps to the last scroll offset.
    let (x, y) = pdf
        .read_with(cx, |pdf, _| pdf.scrollbar_thumbs().0)
        .expect("vertical bar");
    drag(cx, (x, y), (x, y + 5000.0));
    let end = pdf.read_with(cx, |pdf, _| pdf.layout().content_height);
    assert!(pdf.read_with(cx, |pdf, _| pdf.scroll_top()) < end);
    assert_eq!(pdf.read_with(cx, |pdf, _| pdf.current_page()), Some(3));
    // After release, further moves do nothing.
    let settled = pdf.read_with(cx, |pdf, _| pdf.scroll_top());
    cx.simulate_event(MouseMoveEvent {
        position: point(px(x), px(y)),
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::none(),
    });
    cx.run_until_parked();
    assert_eq!(pdf.read_with(cx, |pdf, _| pdf.scroll_top()), settled);
}

#[gpui::test]
fn the_horizontal_scrollbar_thumb_drags_sideways(cx: &mut TestAppContext) {
    let (_fx, cx, pdf) = open(cx);
    for _ in 0..4 {
        cx.simulate_keystrokes("secondary-=");
    }
    let (x, y) = pdf
        .read_with(cx, |pdf, _| pdf.scrollbar_thumbs().1)
        .expect("horizontal bar");
    drag(cx, (x, y), (x + 60.0, y));
    assert!(pdf.read_with(cx, |pdf, _| pdf.scroll_x()) > 0.0);
}

#[gpui::test]
fn a_dialog_over_the_scrollbar_does_not_start_a_drag(cx: &mut TestAppContext) {
    let (_fx, cx, pdf) = open(cx);
    let before = pdf.read_with(cx, |pdf, _| pdf.scroll_top());
    cx.update(|window, cx| window.click("status-page", cx));
    cx.run_until_parked();
    assert!(
        cx.update(pica_ui::components::has_dialog),
        "page prompt is open"
    );
    let (x, y) = pdf
        .read_with(cx, |pdf, _| pdf.scrollbar_thumbs().0)
        .expect("vertical bar");
    // Below the thumb is a track click, which would jump the document.
    drag(cx, (x, y + 200.0), (x, y + 260.0));
    assert_eq!(pdf.read_with(cx, |pdf, _| pdf.scroll_top()), before);
}
