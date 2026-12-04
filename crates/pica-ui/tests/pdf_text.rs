//! PDF text selection, copy and search through the real workbench.

#![allow(
    clippy::expect_used,
    reason = "integration tests use explicit fixtures and failures"
)]

use gpui::{
    AppContext as _, Entity, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    TestAppContext, VisualTestContext, point, px, size,
};
use pica_ui::{PdfView, Theme, WorkbenchView};

const PAGES: [&str; 3] = [
    "BT /F1 12 Tf 20 170 Td (alpha beta) Tj 0 -30 Td (gamma) Tj ET",
    "BT /F1 12 Tf 20 170 Td (Beta again) Tj ET",
    "BT /F1 12 Tf 20 170 Td (nothing) Tj 0 -30 Td (BETA last) Tj ET",
];

fn pdf() -> Vec<u8> {
    let kids = (0..PAGES.len())
        .map(|index| format!("{} 0 R", 4 + index * 2))
        .collect::<Vec<_>>()
        .join(" ");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", PAGES.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_owned(),
    ];
    for (index, content) in PAGES.iter().enumerate() {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] \
             /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
            5 + index * 2
        ));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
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

fn open(cx: &mut TestAppContext) -> (tempfile::TempDir, &mut VisualTestContext, Entity<PdfView>) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("文档 🙂.pdf"), pdf()).expect("PDF");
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
    view.update_in(visual, |view, window, cx| {
        view.open_named("文档 🙂.pdf", window, cx)
    })
    .expect("open PDF");
    view.update_in(visual, |view, window, cx| view.focus_pane(0, window, cx));
    visual.run_until_parked();
    visual.run_until_parked();
    let pdf = view
        .read_with(visual, |view, _| view.active_pdf().cloned())
        .expect("active PDF");
    (dir, visual, pdf)
}

fn at(
    pdf: &Entity<PdfView>,
    cx: &mut VisualTestContext,
    page: usize,
    p: (f32, f32),
) -> gpui::Point<gpui::Pixels> {
    let (x, y) = pdf
        .read_with(cx, |pdf, _| pdf.window_point_of(page, p))
        .expect("page point");
    point(px(x), px(y))
}

fn drag(
    cx: &mut VisualTestContext,
    from: gpui::Point<gpui::Pixels>,
    to: gpui::Point<gpui::Pixels>,
    clicks: usize,
) {
    cx.simulate_event(MouseDownEvent {
        position: from,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: clicks,
        first_mouse: false,
    });
    cx.simulate_event(MouseMoveEvent {
        position: to,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::none(),
    });
    cx.simulate_event(MouseUpEvent {
        position: to,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: clicks,
    });
    cx.run_until_parked();
}

#[gpui::test]
fn dragging_selects_text_and_double_click_selects_a_word(cx: &mut TestAppContext) {
    let (_dir, cx, pdf) = open(cx);
    // Text sits at y ~ 30 of the page; sweep from before the line to past it.
    let from = at(&pdf, cx, 0, (10.0, 24.0));
    let to = at(&pdf, cx, 0, (290.0, 24.0));
    drag(cx, from, to, 1);
    assert_eq!(
        pdf.read_with(cx, |pdf, _| pdf.selected_text()).as_deref(),
        Some("alpha beta")
    );
    let word = at(&pdf, cx, 0, (22.0, 24.0));
    drag(cx, word, word, 2);
    assert_eq!(
        pdf.read_with(cx, |pdf, _| pdf.selected_text()).as_deref(),
        Some("alpha")
    );
    drag(cx, word, word, 3);
    assert_eq!(
        pdf.read_with(cx, |pdf, _| pdf.selected_text()).as_deref(),
        Some("alpha beta")
    );
    // A plain click on a page without selection leaves nothing selected.
    let blank = at(&pdf, cx, 0, (250.0, 180.0));
    drag(cx, blank, blank, 1);
    assert_eq!(pdf.read_with(cx, |pdf, _| pdf.selected_text()), None);
}

#[gpui::test]
fn copy_writes_the_selection_to_the_clipboard(cx: &mut TestAppContext) {
    let (_dir, cx, pdf) = open(cx);
    let from = at(&pdf, cx, 0, (10.0, 24.0));
    let to = at(&pdf, cx, 0, (290.0, 54.0));
    drag(cx, from, to, 1);
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    });
    cx.run_until_parked();
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("alpha beta\ngamma"));
}

#[gpui::test]
fn find_counts_steps_and_wraps_across_pages(cx: &mut TestAppContext) {
    let (_dir, cx, pdf) = open(cx);
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    });
    cx.run_until_parked();
    let field = pdf
        .read_with(cx, |pdf, _| pdf.find_field().cloned())
        .expect("find bar opened");
    cx.update(|window, cx| field.update(cx, |field, cx| field.set_text("beta", window, cx)));
    settle_search(cx);
    assert!(!pdf.read_with(cx, |pdf, _| pdf.is_searching()));
    assert_eq!(
        pdf.read_with(cx, |pdf, _| pdf.find_counts()),
        Some((Some(1), 3))
    );
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        pdf.read_with(cx, |pdf, _| pdf.find_counts()),
        Some((Some(2), 3))
    );
    assert_eq!(pdf.read_with(cx, |pdf, _| pdf.current_page()), Some(2));
    cx.simulate_keystrokes("shift-enter shift-enter");
    cx.run_until_parked();
    assert_eq!(
        pdf.read_with(cx, |pdf, _| pdf.find_counts()),
        Some((Some(3), 3))
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(pdf.read_with(cx, |pdf, _| pdf.find_counts()), None);
}

fn settle_search(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(400));
    cx.run_until_parked();
    cx.run_until_parked();
}

fn zoom_out(cx: &mut VisualTestContext, times: usize) {
    for _ in 0..times {
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd--"
        } else {
            "ctrl--"
        });
    }
    cx.run_until_parked();
    cx.run_until_parked();
}

#[gpui::test]
fn select_all_takes_the_text_of_the_current_page(cx: &mut TestAppContext) {
    let (_dir, cx, pdf) = open(cx);
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    });
    cx.run_until_parked();
    assert_eq!(
        pdf.read_with(cx, |pdf, _| pdf.selected_text()).as_deref(),
        Some("alpha beta\ngamma")
    );
}

#[gpui::test]
fn a_selection_spanning_pages_copies_through_the_ui(cx: &mut TestAppContext) {
    let (_dir, cx, pdf) = open(cx);
    zoom_out(cx, 4);
    let from = at(&pdf, cx, 0, (10.0, 24.0));
    let to = at(&pdf, cx, 1, (290.0, 24.0));
    drag(cx, from, to, 1);
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    });
    cx.run_until_parked();
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("alpha beta\ngamma\nBeta again"));
}

#[gpui::test]
fn highlights_follow_the_zoom(cx: &mut TestAppContext) {
    let (_dir, cx, pdf) = open(cx);
    let (from, to) = (
        at(&pdf, cx, 0, (10.0, 24.0)),
        at(&pdf, cx, 0, (290.0, 24.0)),
    );
    drag(cx, from, to, 1);
    let wide = |cx: &mut VisualTestContext| {
        let rects = pdf.read_with(cx, |pdf, _| pdf.highlight_rects(0));
        assert_eq!(rects.len(), 1, "one line is highlighted");
        rects[0].2
    };
    let before = wide(cx);
    let zoom_before = pdf
        .read_with(cx, |pdf, _| pdf.zoom_percent())
        .expect("zoom");
    zoom_out(cx, 2);
    let zoom_after = pdf
        .read_with(cx, |pdf, _| pdf.zoom_percent())
        .expect("zoom");
    assert!(zoom_after < zoom_before);
    let ratio = wide(cx) / before;
    let expected = zoom_after as f32 / zoom_before as f32;
    assert!((ratio - expected).abs() < 0.02, "{ratio} vs {expected}");
    assert_eq!(
        pdf.read_with(cx, |pdf, _| pdf.selected_text()).as_deref(),
        Some("alpha beta")
    );
}

#[gpui::test]
fn escape_closes_find_and_returns_focus_to_the_pages(cx: &mut TestAppContext) {
    let (_dir, cx, pdf) = open(cx);
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    });
    cx.run_until_parked();
    assert!(!cx.update(|window, cx| pdf.read(cx).focus().is_focused(window)));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.update(|window, cx| pdf.read(cx).focus().is_focused(window)));
}

#[gpui::test]
fn the_search_starts_at_the_current_page_and_keeps_document_order(cx: &mut TestAppContext) {
    let (_dir, cx, pdf) = open(cx);
    pdf.update(cx, |pdf, cx| pdf.show_page(3, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    });
    cx.run_until_parked();
    let field = pdf
        .read_with(cx, |pdf, _| pdf.find_field().cloned())
        .expect("find bar");
    cx.update(|window, cx| field.update(cx, |field, cx| field.set_text("beta", window, cx)));
    settle_search(cx);
    // The first match shown is the one on page 3 (the third in the document)
    // even though pages 1 and 2 were read afterwards.
    assert_eq!(
        pdf.read_with(cx, |pdf, _| pdf.find_counts()),
        Some((Some(3), 3))
    );
    assert_eq!(pdf.read_with(cx, |pdf, _| pdf.current_page()), Some(3));
}

#[gpui::test]
fn dragging_past_the_bottom_edge_scrolls(cx: &mut TestAppContext) {
    let (_dir, cx, pdf) = open(cx);
    let from = at(&pdf, cx, 0, (10.0, 24.0));
    cx.simulate_event(MouseDownEvent {
        position: from,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    let below = point(from.x, px(5000.0));
    for _ in 0..3 {
        cx.simulate_event(MouseMoveEvent {
            position: below,
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::none(),
        });
    }
    cx.simulate_event(MouseUpEvent {
        position: below,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 1,
    });
    cx.run_until_parked();
    assert!(pdf.read_with(cx, |pdf, _| pdf.scroll_top()) > 0.0);
}
