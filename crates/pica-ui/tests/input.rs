//! Keyboard, IME, clipboard and pointer-editing tests on gpui's test platform
//! (fixed-pitch text stand-in: positions are plausible, not pixel-exact).

#![allow(
    clippy::expect_used,
    reason = "clippy's allow-expect-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AppContext, ClipboardItem, Context, Entity, EntityInputHandler, ExternalPaths, FileDropEvent,
    Image, ImageFormat, IntoElement, Modifiers, MouseButton, ParentElement, Render, Styled,
    TestAppContext, VisualContext, VisualTestContext, Window, point, px, size,
};
use pica_buffer::{BufferOffset, Selection};
use pica_editor::ProjectionPolicy;
use pica_ui::{EditorEvent, EditorView, Theme, WorkspaceModel};
use pica_workspace::{DocumentId, WorkspaceConfig, WorkspaceSession};

/// Navigation keystrokes differ between macOS and the other platforms (#37).
const DOC_START: &str = if cfg!(target_os = "macos") {
    "cmd-up"
} else {
    "ctrl-home"
};
const DOC_END: &str = if cfg!(target_os = "macos") {
    "cmd-down"
} else {
    "ctrl-end"
};
const LINE_START: &str = if cfg!(target_os = "macos") {
    "cmd-left"
} else {
    "home"
};
const LINE_END: &str = if cfg!(target_os = "macos") {
    "cmd-right"
} else {
    "end"
};
const WORD_RIGHT: &str = if cfg!(target_os = "macos") {
    "alt-right"
} else {
    "ctrl-right"
};
const WORD_LEFT: &str = if cfg!(target_os = "macos") {
    "alt-left"
} else {
    "ctrl-left"
};
const SELECT_WORD_RIGHT: &str = if cfg!(target_os = "macos") {
    "alt-shift-right"
} else {
    "ctrl-shift-right"
};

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

fn open_session(text: &str) -> (tempfile::TempDir, WorkspaceSession, DocumentId) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("doc.md"), text).expect("write sample");
    let mut session =
        WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
    let path = session.resolve("doc.md").expect("resolve");
    let doc = session.open_document(&path).expect("open");
    (dir, session, doc)
}

fn fixture<'a>(cx: &'a mut TestAppContext, text: &str) -> (Fixture, &'a mut VisualTestContext) {
    let (dir, session, doc) = open_session(text);
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("note_media", true);
            manager.save(settings, cx).expect("enable note media");
        });
        pica_ui::keymap::install(cx);
    });
    let model = cx.new(|_| WorkspaceModel::new(session));
    let mut view = None;
    let (_, visual) = cx.add_window_view(|window, cx| {
        let opened = EditorView::open(&model, doc, window, cx).expect("view");
        view = Some(opened.clone());
        Root(opened)
    });
    visual.simulate_resize(size(px(800.0), px(600.0)));
    let view = view.expect("view was created");
    visual.focus(&view);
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

fn text(fx: &Fixture, cx: &mut VisualTestContext) -> String {
    fx.model.read_with(cx, |model, _| {
        model.document(fx.doc).expect("document").text().to_string()
    })
}

fn selection(fx: &Fixture, cx: &mut VisualTestContext) -> Selection {
    fx.view
        .read_with(cx, |view, cx| view.selections(cx).primary())
}

fn set_selection(fx: &Fixture, cx: &mut VisualTestContext, anchor: usize, head: usize) {
    let set = pica_buffer::SelectionSet::single(Selection::new(
        BufferOffset::new(anchor),
        BufferOffset::new(head),
    ));
    fx.view.update(cx, |view, cx| view.set_selections(set, cx));
}

fn off(value: usize) -> BufferOffset {
    BufferOffset::new(value)
}

fn html_clipboard(plain: &str, html: &str) -> ClipboardItem {
    ClipboardItem::new_string_with_metadata(
        plain.to_owned(),
        serde_json::json!({ "dev.pica.clipboard.html": html }).to_string(),
    )
}

fn clipboard_html(cx: &VisualTestContext) -> Option<String> {
    cx.read_from_clipboard()
        .and_then(|item| item.metadata().cloned())
        .and_then(|metadata| serde_json::from_str::<serde_json::Value>(&metadata).ok())
        .and_then(|metadata| {
            metadata
                .get("dev.pica.clipboard.html")
                .and_then(serde_json::Value::as_str)
                .map(ToOwned::to_owned)
        })
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let pixels = image::ImageBuffer::from_pixel(width, height, image::Rgba([20, 80, 200, 255]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(pixels)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .expect("PNG");
    bytes.into_inner()
}

fn events(fx: &Fixture, cx: &mut VisualTestContext) -> Rc<RefCell<Vec<EditorEvent>>> {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&events);
    cx.update(|_, cx| {
        cx.subscribe(&fx.view, move |_, event: &EditorEvent, _| {
            sink.borrow_mut().push(event.clone());
        })
        .detach();
    });
    events
}

#[gpui::test]
fn typing_ascii_cjk_and_emoji(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "");
    cx.simulate_input("ab");
    cx.simulate_input("你好");
    cx.simulate_input("😀");
    assert_eq!(text(&fx, cx), "ab你好😀");
    assert_eq!(selection(&fx, cx).head, off("ab你好😀".len()));
}

#[gpui::test]
fn an_ime_session_is_one_undo_step_and_never_auto_pairs(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "");
    cx.simulate_input("x");
    fx.view.update_in(cx, |view, window, cx| {
        view.replace_and_mark_text_in_range(None, "(", None, window, cx);
    });
    assert_eq!(text(&fx, cx), "x(", "no closing bracket mid-composition");
    fx.view.update_in(cx, |view, window, cx| {
        view.replace_and_mark_text_in_range(None, "n", Some(1..1), window, cx);
        view.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
    });
    assert_eq!(text(&fx, cx), "xni");
    let marked = fx
        .view
        .update_in(cx, |view, window, cx| view.marked_text_range(window, cx));
    assert_eq!(marked, Some(1..3));
    // Structural keys belong to the composition.
    cx.simulate_keystrokes("enter");
    assert_eq!(text(&fx, cx), "xni");
    fx.view.update_in(cx, |view, window, cx| {
        view.replace_text_in_range(None, "你", window, cx);
    });
    assert_eq!(text(&fx, cx), "x你");
    let marked = fx
        .view
        .update_in(cx, |view, window, cx| view.marked_text_range(window, cx));
    assert_eq!(marked, None);
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(text(&fx, cx), "x", "the whole composition was one step");
    cx.simulate_keystrokes("secondary-shift-z");
    assert_eq!(text(&fx, cx), "x你");
}

#[gpui::test]
fn utf16_ranges_handle_surrogates_and_crlf(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "a😀b\r\nc");
    let slice = |cx: &mut VisualTestContext, range: Range<usize>| {
        let mut adjusted = None;
        let got = fx.view.update_in(cx, |view, window, cx| {
            view.text_for_range(range, &mut adjusted, window, cx)
        });
        (got, adjusted)
    };
    assert_eq!(slice(cx, 1..3), (Some("😀".to_owned()), Some(1..3)));
    assert_eq!(slice(cx, 4..6), (Some("\r\n".to_owned()), Some(4..6)));
    // Between the halves of a surrogate pair the range snaps to the character.
    assert_eq!(slice(cx, 2..3), (Some("😀".to_owned()), Some(1..3)));
    set_selection(&fx, cx, "a".len(), "a😀".len());
    let selected = fx.view.update_in(cx, |view, window, cx| {
        view.selected_text_range(false, window, cx)
    });
    let selected = selected.expect("selection");
    assert_eq!(selected.range, 1..3);
    assert!(!selected.reversed);
    set_selection(&fx, cx, "a😀".len(), "a".len());
    let reversed = fx.view.update_in(cx, |view, window, cx| {
        view.selected_text_range(false, window, cx)
    });
    assert!(reversed.expect("selection").reversed);
    // Replacing by UTF-16 range edits the right bytes.
    fx.view.update_in(cx, |view, window, cx| {
        view.replace_text_in_range(Some(1..3), "-", window, cx);
    });
    assert_eq!(text(&fx, cx), "a-b\r\nc");
}

#[gpui::test]
fn horizontal_motion_and_selection_keys(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "hello big world\nsecond line\n");
    cx.simulate_keystrokes("right right");
    assert_eq!(selection(&fx, cx).head, off(2));
    cx.simulate_keystrokes("left");
    assert_eq!(selection(&fx, cx).head, off(1));
    cx.simulate_keystrokes(WORD_RIGHT);
    assert_eq!(selection(&fx, cx).head, off(5));
    cx.simulate_keystrokes(WORD_RIGHT);
    assert_eq!(selection(&fx, cx).head, off(9));
    cx.simulate_keystrokes(WORD_LEFT);
    assert_eq!(selection(&fx, cx).head, off(6));
    cx.simulate_keystrokes(LINE_END);
    assert_eq!(selection(&fx, cx).head, off(15));
    cx.simulate_keystrokes(LINE_START);
    assert_eq!(selection(&fx, cx).head, off(0));
    cx.simulate_keystrokes(DOC_END);
    assert_eq!(
        selection(&fx, cx).head,
        off("hello big world\nsecond line\n".len())
    );
    cx.simulate_keystrokes(DOC_START);
    assert_eq!(selection(&fx, cx).head, off(0));

    cx.simulate_keystrokes("shift-right shift-right shift-right");
    assert_eq!(selection(&fx, cx), Selection::new(off(0), off(3)));
    cx.simulate_keystrokes("shift-left");
    assert_eq!(selection(&fx, cx), Selection::new(off(0), off(2)));
    cx.simulate_keystrokes(SELECT_WORD_RIGHT);
    assert_eq!(selection(&fx, cx), Selection::new(off(0), off(5)));
    cx.simulate_keystrokes("right");
    assert_eq!(
        selection(&fx, cx),
        Selection::caret(off(5)),
        "collapses to the end"
    );
    cx.simulate_keystrokes("secondary-a");
    let all = selection(&fx, cx);
    assert_eq!(
        (all.start(), all.end()),
        (off(0), off("hello big world\nsecond line\n".len()))
    );
}

#[gpui::test]
fn vertical_motion_keeps_the_goal_column_across_wraps_and_blocks(cx: &mut TestAppContext) {
    let long = "abcdefghij ".repeat(80);
    let source = format!("{long}\n\nxy\n\nlast paragraph here\n");
    let (fx, cx) = fixture(cx, &source);
    set_selection(&fx, cx, 5, 5);
    cx.simulate_keystrokes("down");
    let second = selection(&fx, cx).head;
    assert!(
        second > off(5) && second < off(long.len()),
        "second visual line: {second:?}"
    );
    cx.simulate_keystrokes("up");
    assert_eq!(
        selection(&fx, cx).head,
        off(5),
        "goal column returns to the start line"
    );

    // Across blocks: from the end of the long paragraph's column into "xy".
    let xy = source.find("xy").expect("xy");
    let last = source.find("last").expect("last");
    set_selection(&fx, cx, last + 4, last + 4);
    cx.simulate_keystrokes("up");
    let blank = selection(&fx, cx).head;
    assert!(blank < off(last), "{blank:?}");
    cx.simulate_keystrokes("up");
    let short = selection(&fx, cx).head;
    assert_eq!(short, off(xy + 2), "clamped to the end of the short line");
    cx.simulate_keystrokes("down down");
    assert_eq!(
        selection(&fx, cx).head,
        off(last + 4),
        "the goal column came back"
    );

    // Up on the first line and down on the last go to the document ends.
    set_selection(&fx, cx, 3, 3);
    cx.simulate_keystrokes("shift-up");
    assert_eq!(selection(&fx, cx), Selection::new(off(3), off(0)));
    set_selection(&fx, cx, last, last);
    cx.simulate_keystrokes("down down");
    assert_eq!(selection(&fx, cx).head, off(source.len()));
}

#[gpui::test]
fn page_keys_move_by_a_screen(cx: &mut TestAppContext) {
    let source: String = (0..200).map(|i| format!("line {i}\n\n")).collect();
    let (fx, cx) = fixture(cx, &source);
    cx.simulate_keystrokes("pagedown");
    let down = selection(&fx, cx).head;
    assert!(down > off(50), "{down:?}");
    cx.simulate_keystrokes("pageup");
    assert_eq!(selection(&fx, cx).head, off(0));
}

#[gpui::test]
fn backspace_removes_whole_clusters(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "a👨\u{200d}👩\u{200d}👧");
    cx.simulate_keystrokes(&format!("{DOC_END} backspace"));
    assert_eq!(text(&fx, cx), "a");
    let (fx, cx) = fixture(cx, "ae\u{301}");
    cx.simulate_keystrokes(&format!("{DOC_END} backspace"));
    assert_eq!(text(&fx, cx), "a");
    cx.simulate_keystrokes("home delete");
    assert_eq!(text(&fx, cx), "");
}

#[gpui::test]
fn enter_and_tab_work_in_lists(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "- item");
    cx.simulate_keystrokes(&format!("{DOC_END} enter"));
    assert_eq!(text(&fx, cx), "- item\n- ");
    cx.simulate_input("b");
    cx.simulate_keystrokes("tab");
    assert_eq!(text(&fx, cx), "- item\n  - b");
    cx.simulate_keystrokes("shift-tab");
    assert_eq!(text(&fx, cx), "- item\n- b");
}

#[gpui::test]
fn tab_outside_a_list_types_a_tab(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "para");
    cx.simulate_keystrokes("tab");
    assert_eq!(text(&fx, cx), "\tpara");
}

#[gpui::test]
fn tab_preserves_list_children_when_indent_would_turn_one_into_text(cx: &mut TestAppContext) {
    let source = "\r\n-\n [\n\neste\n  - y\n\n   - e\r\n    - e\n";
    let (fx, cx) = fixture(cx, source);
    set_selection(&fx, cx, 2, source.len() - 1);
    let before = selection(&fx, cx);
    cx.simulate_keystrokes("tab");
    assert_eq!(text(&fx, cx), source);
    assert_eq!(selection(&fx, cx), before);
}

#[gpui::test]
fn format_shortcuts_round_trip(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "a word b\n");
    set_selection(&fx, cx, 2, 6);
    cx.simulate_keystrokes("secondary-b");
    assert_eq!(text(&fx, cx), "a **word** b\n");
    cx.simulate_keystrokes("secondary-b");
    assert_eq!(text(&fx, cx), "a word b\n");
    cx.simulate_keystrokes("secondary-alt-2");
    assert_eq!(text(&fx, cx), "## a word b\n");
    cx.simulate_keystrokes("secondary-alt-0");
    assert_eq!(text(&fx, cx), "a word b\n");
}

#[gpui::test]
fn undo_and_redo(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "");
    cx.simulate_input("abc");
    assert_eq!(text(&fx, cx), "abc");
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(text(&fx, cx), "");
    assert_eq!(selection(&fx, cx).head, off(0));
    cx.simulate_keystrokes("secondary-shift-z");
    assert_eq!(text(&fx, cx), "abc");
}

#[gpui::test]
fn copy_cut_and_paste_round_trip_cjk(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "你好，世界 😀");
    cx.simulate_keystrokes("secondary-a secondary-c");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("你好，世界 😀")
    );
    cx.simulate_keystrokes("secondary-x");
    assert_eq!(text(&fx, cx), "");
    cx.simulate_keystrokes("secondary-v");
    assert_eq!(text(&fx, cx), "你好，世界 😀");
    cx.write_to_clipboard(ClipboardItem::new_string("再见".to_owned()));
    cx.simulate_keystrokes("secondary-v");
    assert_eq!(text(&fx, cx), "你好，世界 😀再见");
}

#[gpui::test]
fn copy_writes_exact_markdown_and_semantic_html(cx: &mut TestAppContext) {
    let source =
        "你好 😀\n\n| 左 | 右 |\n| :- | -: |\n| **粗体** | [链接](https://example.com) |\n";
    let (_fx, cx) = fixture(cx, source);
    cx.simulate_keystrokes("secondary-a secondary-c");
    let item = cx.read_from_clipboard().expect("clipboard");
    assert_eq!(item.text().as_deref(), Some(source));
    let html = clipboard_html(cx).expect("HTML representation");
    assert!(html.contains("你好 😀"), "{html}");
    assert!(html.contains("<table>"), "{html}");
    assert!(html.contains("<strong>粗体</strong>"), "{html}");
    assert!(html.contains("href=\"https://example.com\""), "{html}");
    assert!(html.contains("align=\"left\""), "{html}");
    assert!(html.contains("align=\"right\""), "{html}");
}

#[gpui::test]
fn html_paste_preserves_table_semantics_and_is_one_undo_step(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "");
    let html = r#"<h2>标题 😀</h2><p><strong>粗体</strong> 与 <em>强调</em></p><table><thead><tr><th align="left">名称</th><th align="right">数量</th></tr></thead><tbody><tr><td>苹果</td><td>2</td></tr></tbody></table>"#;
    cx.write_to_clipboard(html_clipboard("literal fallback", html));
    cx.simulate_keystrokes("secondary-v");
    let expected =
        "## 标题 😀\n\n**粗体** 与 *强调*\n\n| 名称 | 数量 |\n| :--- | ---: |\n| 苹果 | 2 |";
    assert_eq!(text(&fx, cx), expected);
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(text(&fx, cx), "");
    cx.simulate_keystrokes("secondary-shift-z");
    assert_eq!(text(&fx, cx), expected);
}

#[gpui::test]
fn html_paste_uses_plain_text_in_raw_source_and_code(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "");
    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::RawSource, cx)
    });
    cx.write_to_clipboard(html_clipboard("plain **literal**", "<strong>rich</strong>"));
    cx.simulate_keystrokes("secondary-v");
    assert_eq!(text(&fx, cx), "plain **literal**");

    let (fx, cx) = fixture(cx, "```\n\n```");
    set_selection(&fx, cx, 4, 4);
    cx.write_to_clipboard(html_clipboard(
        "plain <b>literal</b>",
        "<strong>rich</strong>",
    ));
    cx.simulate_keystrokes("secondary-v");
    assert_eq!(text(&fx, cx), "```\nplain <b>literal</b>\n```");
}

#[gpui::test]
fn clipboard_image_is_imported_previewed_and_one_undo_step(cx: &mut TestAppContext) {
    let original = "\n\nafter\n";
    let (fx, cx) = fixture(cx, original);
    let bytes = png(40, 20);
    cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
        ImageFormat::Png,
        bytes.clone(),
    )));
    cx.simulate_keystrokes("secondary-v");
    cx.run_until_parked();
    let inserted = text(&fx, cx);
    assert!(inserted.starts_with("![](assets/pica-"), "{inserted}");
    assert!(inserted.ends_with(".png)\n\nafter\n"), "{inserted}");
    let destination = inserted
        .strip_prefix("![](")
        .and_then(|text| text.split(')').next())
        .expect("image destination");
    let stored = fx._dir.path().join(destination);
    assert_eq!(std::fs::read(&stored).expect("stored image"), bytes);
    assert_eq!(
        std::fs::read_dir(fx._dir.path().join("assets"))
            .expect("asset directory")
            .count(),
        1
    );

    // Moving outside the image reveals its asynchronous Live replacement.
    set_selection(&fx, cx, inserted.len(), inserted.len());
    cx.run_until_parked();
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.caret_bounds(off(3))),
        None,
        "the imported image is rendered, not left as Markdown"
    );

    cx.simulate_keystrokes("secondary-z");
    assert_eq!(
        text(&fx, cx),
        original,
        "one Undo removes only the reference"
    );
    assert!(stored.exists(), "Undo does not delete an imported resource");
    cx.simulate_keystrokes("secondary-shift-z");
    assert_eq!(text(&fx, cx), inserted);
}

#[gpui::test]
fn dropped_image_files_are_imported_as_one_undo_step(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "");
    let sources = tempfile::tempdir().expect("sources");
    let first = sources.path().join("first.png");
    let second = sources.path().join("second.png");
    std::fs::write(&first, png(40, 20)).expect("first PNG");
    std::fs::write(&second, png(41, 20)).expect("second PNG");
    let paths = ExternalPaths([first, second].into_iter().collect());
    cx.simulate_event(FileDropEvent::Entered {
        position: point(px(60.0), px(32.0)),
        paths,
    });
    cx.simulate_event(FileDropEvent::Submit {
        position: point(px(60.0), px(32.0)),
    });
    let inserted = text(&fx, cx);
    assert_eq!(
        inserted.matches("![](assets/pica-").count(),
        2,
        "{inserted}"
    );
    assert!(inserted.contains(".png)\n\n![](assets/pica-"), "{inserted}");
    assert_eq!(
        std::fs::read_dir(fx._dir.path().join("assets"))
            .expect("assets")
            .count(),
        2
    );
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(text(&fx, cx), "", "both dropped images form one edit");
}

#[gpui::test]
fn editor_drop_links_workspace_files_and_imports_images_in_one_undo_step(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "");
    let folder = fx._dir.path().join("笔记 b");
    std::fs::create_dir(&folder).expect("folder");
    let inside = folder.join("报告 (1).pdf");
    std::fs::write(&inside, b"pdf").expect("inside");
    let sources = tempfile::tempdir().expect("sources");
    let image = sources.path().join("first.png");
    std::fs::write(&image, png(40, 20)).expect("PNG");
    let outside = sources.path().join("外部 🙂.txt");
    std::fs::write(&outside, b"x").expect("outside");
    let position = point(px(60.0), px(32.0));
    cx.simulate_event(FileDropEvent::Entered {
        position,
        paths: ExternalPaths([inside, image, outside].into_iter().collect()),
    });
    cx.simulate_event(FileDropEvent::Submit { position });
    let inserted = text(&fx, cx);
    assert!(
        inserted.starts_with("[报告 (1).pdf](笔记%20b/报告%20%281%29.pdf)\n\n![](assets/pica-"),
        "{inserted}"
    );
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(text(&fx, cx), "", "links and images form one edit");
}

#[gpui::test]
fn insert_media_shortcut_uses_the_native_file_picker(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "");
    let sources = tempfile::tempdir().expect("sources");
    let source = sources.path().join("picked.png");
    std::fs::write(&source, png(12, 8)).expect("source PNG");
    cx.simulate_keystrokes("secondary-shift-i");
    cx.simulate_path_prompt_response(move |options| {
        assert!(options.files);
        assert!(!options.directories);
        assert!(options.multiple);
        Some(vec![source])
    });
    cx.run_until_parked();
    let inserted = text(&fx, cx);
    assert!(inserted.starts_with("![](assets/pica-"), "{inserted}");
    assert!(inserted.ends_with(".png)"), "{inserted}");
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(text(&fx, cx), "");
}

#[gpui::test]
fn format_document_shortcut_is_one_undo_step_and_inert_during_composition(cx: &mut TestAppContext) {
    let source = "# 标题  \n\n\n\n-   项目 🙂 \n";
    let (fx, cx) = fixture(cx, source);
    cx.update(|_, cx| {
        let manager = pica_ui::SettingsManager::ensure(cx);
        manager.update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("formatter", true);
            manager.save(settings, cx).expect("enable the formatter");
        });
    });
    cx.simulate_keystrokes("shift-alt-f");
    assert_eq!(text(&fx, cx), "# 标题\n\n- 项目 🙂\n");
    cx.simulate_keystrokes("shift-alt-f");
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(text(&fx, cx), source, "one Undo restores the document");

    let (fx, cx) = fixture(cx, "");
    fx.view.update_in(cx, |view, window, cx| {
        view.replace_and_mark_text_in_range(None, "ni  \n\n\n", None, window, cx);
    });
    cx.simulate_keystrokes("shift-alt-f");
    assert_eq!(text(&fx, cx), "ni  \n\n\n");
}

#[gpui::test]
fn insert_media_shortcut_is_inert_during_ime_composition(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "");
    fx.view.update_in(cx, |view, window, cx| {
        view.replace_and_mark_text_in_range(None, "ni", None, window, cx);
    });
    cx.simulate_keystrokes("secondary-shift-i");
    assert!(!cx.did_prompt_for_paths());
    assert_eq!(
        fx.view
            .update_in(cx, |view, window, cx| view.marked_text_range(window, cx)),
        Some(0..2)
    );
    assert_eq!(text(&fx, cx), "ni");
}

#[gpui::test]
fn invalid_clipboard_image_reports_an_error_without_editing(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "unchanged");
    let events = events(&fx, cx);
    cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
        ImageFormat::Png,
        b"<svg onload=alert(1)>".to_vec(),
    )));
    cx.simulate_keystrokes("secondary-v");
    cx.run_until_parked();
    assert_eq!(text(&fx, cx), "unchanged");
    assert!(events.borrow().iter().any(|event| matches!(
        event,
        EditorEvent::OperationFailed { message } if message.contains("unsupported image")
    )));
}

#[gpui::test]
fn an_import_finishing_after_edits_lands_at_the_followed_caret(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "你好🙂\r\n\r\nend");
    let events = events(&fx, cx);
    cx.simulate_keystrokes("right right");
    let track = fx
        .view
        .update(cx, |view, cx| view.track_selection_for_test(cx))
        .expect("tracked");
    cx.simulate_input("前");
    assert_eq!(text(&fx, cx), "你好前🙂\r\n\r\nend");
    fx.view.update(cx, |view, cx| {
        view.complete_import_for_test("![](assets/a.png)", track, cx);
    });
    let result = text(&fx, cx);
    let embed = result.find("![](assets/a.png)").expect("embed inserted");
    assert!(embed >= "你好前".len(), "after the typed text: {result:?}");
    assert!(
        result.contains("🙂") && result.contains("end"),
        "{result:?}"
    );
    assert!(
        !events
            .borrow()
            .iter()
            .any(|event| matches!(event, EditorEvent::OperationFailed { .. })),
        "{:?}",
        events.borrow()
    );
    // One Undo step removes only the embed.
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(text(&fx, cx), "你好前🙂\r\n\r\nend");
}

#[gpui::test]
fn an_import_whose_document_was_replaced_is_refused_with_a_message(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "before");
    let events = events(&fx, cx);
    let track = fx
        .view
        .update(cx, |view, cx| view.track_selection_for_test(cx))
        .expect("tracked");
    fx.model.update(cx, |model, cx| {
        model.update_document(fx.doc, cx, |document| {
            document
                .replace_from_disk(
                    pica_buffer::Rope::from("other"),
                    pica_buffer::BufferMetadata::default(),
                )
                .expect("reload");
        });
    });
    fx.view.update(cx, |view, cx| {
        view.complete_import_for_test("![](assets/a.png)", track, cx);
    });
    assert_eq!(text(&fx, cx), "other");
    assert!(events.borrow().iter().any(|event| matches!(
        event,
        EditorEvent::OperationFailed { message } if message.contains("replaced")
    )));
}

#[gpui::test]
fn clicking_a_task_checkbox_toggles_it(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "- [ ] task\n");
    // The gutter of the first line: column margin 32, block padding 24.
    cx.simulate_mouse_down(
        point(px(45.0), px(32.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        point(px(45.0), px(32.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
    assert_eq!(text(&fx, cx), "- [x] task\n");
    cx.simulate_mouse_down(
        point(px(45.0), px(32.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        point(px(45.0), px(32.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
    assert_eq!(text(&fx, cx), "- [ ] task\n");
}

#[gpui::test]
fn cmd_click_on_a_link_emits_an_event_and_keeps_the_caret(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "[site](https://example.com/a\\_b) tail\n");
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&events);
    cx.update(|_, cx| {
        cx.subscribe(&fx.view, move |_, event: &EditorEvent, _| {
            sink.borrow_mut().push(event.clone());
        })
        .detach();
    });
    let before = selection(&fx, cx);
    let primary = cx.update(|_, cx| Modifiers::secondary_key(cx));
    cx.simulate_mouse_down(point(px(38.0), px(32.0)), MouseButton::Left, primary);
    cx.simulate_mouse_up(point(px(38.0), px(32.0)), MouseButton::Left, primary);
    let events = events.borrow();
    assert!(
        events.contains(&EditorEvent::LinkActivated {
            destination: "https://example.com/a_b".to_owned()
        }),
        "{events:?}"
    );
    assert_eq!(selection(&fx, cx), before);
}

#[gpui::test]
fn the_scrollbar_is_hidden_when_the_document_fits(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "A short document.\n");
    assert!(fx.view.read_with(cx, |view, _| view.scrollbar()).is_none());
}

#[gpui::test]
fn the_scrollbar_thumb_follows_viewport_resizing(cx: &mut TestAppContext) {
    let source: String = (0..40).map(|i| format!("paragraph {i}\n\n")).collect();
    let (fx, cx) = fixture(cx, &source);
    let initial = fx
        .view
        .read_with(cx, |view, _| view.scrollbar())
        .expect("scrollbar at the initial height");

    cx.simulate_resize(size(px(800.0), px(300.0)));
    cx.run_until_parked();
    let shorter = fx
        .view
        .read_with(cx, |view, _| view.scrollbar())
        .expect("scrollbar in the shorter viewport");
    assert!(shorter.thumb.size.height < initial.thumb.size.height);
    assert!(shorter.track.size.height < initial.track.size.height);

    cx.simulate_resize(size(px(800.0), px(600.0)));
    cx.run_until_parked();
    let restored = fx
        .view
        .read_with(cx, |view, _| view.scrollbar())
        .expect("scrollbar after restoring the height");
    assert!((f32::from(restored.thumb.size.height - initial.thumb.size.height)).abs() < 0.01);
}

#[gpui::test]
fn scrollbar_clicks_and_drags_navigate_without_changing_the_selection(cx: &mut TestAppContext) {
    let source: String = (0..300).map(|i| format!("paragraph {i}\n\n")).collect();
    let (fx, cx) = fixture(cx, &source);
    let initial = selection(&fx, cx);
    let scrollbar = fx
        .view
        .read_with(cx, |view, _| view.scrollbar())
        .expect("a long document has a scrollbar");
    assert_eq!(scrollbar.thumb.origin.y, scrollbar.track.origin.y);
    assert!(scrollbar.thumb.size.height >= px(24.0));
    assert!(scrollbar.thumb.size.height < scrollbar.track.size.height);

    let x = scrollbar.track.origin.x + px(6.0);
    cx.simulate_mouse_down(
        point(x, scrollbar.track.origin.y + px(300.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        point(x, scrollbar.track.origin.y + px(300.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.run_until_parked();
    let clicked = fx.view.read_with(cx, |view, _| view.stats().scroll_top);
    assert!(clicked > 1_000.0, "track click scroll_top={clicked}");
    assert_eq!(selection(&fx, cx), initial);

    let before_drag = fx
        .view
        .read_with(cx, |view, _| view.scrollbar())
        .expect("scrollbar after track click");
    assert!(before_drag.thumb.origin.y > before_drag.track.origin.y);
    let grab = point(x, before_drag.thumb.origin.y + px(5.0));
    let beyond_bottom = point(x - px(100.0), before_drag.track.bottom() + px(100.0));
    cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(beyond_bottom, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    let at_bottom = fx
        .view
        .read_with(cx, |view, _| (view.stats().scroll_top, view.scrollbar()));
    let bottom_scroll = at_bottom.0;
    let bottom = at_bottom.1.expect("scrollbar at the bottom");
    assert!(
        (f32::from(bottom.thumb.bottom() - bottom.track.bottom())).abs() < 0.01,
        "thumb={:?}, track={:?}",
        bottom.thumb,
        bottom.track
    );
    assert!(bottom_scroll > clicked);
    assert_eq!(selection(&fx, cx), initial);

    cx.simulate_mouse_up(beyond_bottom, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        point(x, bottom.track.origin.y + px(100.0)),
        None::<MouseButton>,
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.stats().scroll_top),
        bottom_scroll,
        "moving after release must not keep dragging"
    );

    cx.simulate_click(
        point(x, bottom.track.origin.y + px(1.0)),
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.stats().scroll_top),
        0.0
    );
    assert_eq!(selection(&fx, cx), initial);
}

#[gpui::test]
fn reveal_keeps_the_caret_in_view_after_typing_at_the_end(cx: &mut TestAppContext) {
    let source: String = (0..300).map(|i| format!("paragraph {i}\n\n")).collect();
    let (fx, cx) = fixture(cx, &source);
    cx.simulate_keystrokes(DOC_END);
    cx.simulate_input("z");
    let stats = fx.view.read_with(cx, |view, _| view.stats());
    assert!(stats.scroll_top > 1000.0, "{stats:?}");
    let head = selection(&fx, cx).head;
    let bounds = fx
        .view
        .read_with(cx, |view, _| view.caret_bounds(head))
        .expect("the caret block is on screen");
    assert!(
        bounds.top() >= px(0.0) && bounds.bottom() <= px(600.0),
        "{bounds:?}"
    );
    // Moving back to the top scrolls back.
    cx.simulate_keystrokes(DOC_START);
    let stats = fx.view.read_with(cx, |view, _| view.stats());
    assert_eq!(stats.scroll_top, 0.0, "{stats:?}");
}

#[gpui::test]
fn dragging_past_the_bottom_edge_autoscrolls(cx: &mut TestAppContext) {
    let source: String = (0..300).map(|i| format!("paragraph {i}\n\n")).collect();
    let (fx, cx) = fixture(cx, &source);
    cx.simulate_mouse_down(
        point(px(100.0), px(100.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_move(
        point(px(100.0), px(700.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
    for _ in 0..10 {
        cx.executor().advance_clock(Duration::from_millis(40));
        cx.run_until_parked();
    }
    let stats = fx.view.read_with(cx, |view, _| view.stats());
    assert!(stats.scroll_top > 100.0, "{stats:?}");
    let selected = selection(&fx, cx);
    assert!(selected.end() > off(100), "{selected:?}");
    cx.simulate_mouse_up(
        point(px(100.0), px(700.0)),
        MouseButton::Left,
        Modifiers::default(),
    );
}

#[gpui::test]
fn two_views_of_one_document_stay_consistent(cx: &mut TestAppContext) {
    let (_dir, session, doc) = open_session("one\n\ntwo\n");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::keymap::install(cx);
    });
    let model = cx.new(|_| WorkspaceModel::new(session));
    let open = |cx: &mut TestAppContext| {
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let opened = EditorView::open(&model, doc, window, cx).expect("view");
            view = Some(opened.clone());
            Root(opened)
        });
        let visual = VisualTestContext::from_window(window.into(), cx);
        visual.simulate_resize(size(px(800.0), px(600.0)));
        (view.expect("view"), visual)
    };
    let (a, mut cx_a) = open(cx);
    let (b, mut cx_b) = open(cx);
    cx_b.focus(&b);
    cx_b.simulate_keystrokes(DOC_END);
    let tail = b.read_with(&cx_b, |view, cx| view.selections(cx).primary().head);
    assert_eq!(tail, off("one\n\ntwo\n".len()));
    cx_b.run_until_parked();
    let before = b.read_with(&cx_b, |view, _| {
        view.caret_bounds(off("one".len()))
            .expect("original line")
            .origin
            .x
    });

    cx_a.focus(&a);
    cx_a.simulate_input("X");
    let seen = model.read_with(&cx_a, |model, _| {
        model.document(doc).expect("document").text().to_string()
    });
    assert_eq!(seen, "Xone\n\ntwo\n");
    cx_b.run_until_parked();
    // B's caret moved with the text, and B laid the changed block out again.
    let moved = b.read_with(&cx_b, |view, cx| view.selections(cx).primary().head);
    assert_eq!(moved, off("Xone\n\ntwo\n".len()));
    let after = b.read_with(&cx_b, |view, _| {
        view.caret_bounds(off("Xone".len()))
            .expect("edited line")
            .origin
            .x
    });
    assert!(
        after > before,
        "the edited line in the other view must grow"
    );
    let a_caret = a.read_with(&cx_a, |view, cx| view.selections(cx).primary().head);
    assert_eq!(a_caret, off(1));
}

/// While an IME composition is active every delimiter its marked range
/// touches stays visible, even when the IME's selected subrange is only the
/// caret at the end of the composition (pinyin IMEs do this). Before the
/// marked range joined the reveal set, `**` folded mid-composition and the
/// text jumped left (#58).
#[gpui::test]
fn a_composition_keeps_its_delimiters_unfolded(cx: &mut TestAppContext) {
    for crlf in [false, true] {
        let original = if crlf {
            "**粗**\r\n\r\n后面 🙂\r\n"
        } else {
            "**粗**\n\n后面 🙂\n"
        };
        let (fx, cx) = fixture(cx, original);
        cx.run_until_parked();
        // Caret in the other paragraph: the strong delimiters fold away.
        set_selection(&fx, cx, original.len(), original.len());
        let folded = spot(&fx, cx, 2);
        assert!(folded.0 < 40.0, "{crlf}: `粗` starts at the text edge");

        // Caret right after the closing `**`: its syntax is revealed.
        set_selection(&fx, cx, 7, 7);
        let revealed = spot(&fx, cx, 2);
        assert!(revealed.0 > folded.0, "{crlf}: the delimiters are visible");

        // Compose after the closing `**`; the IME puts its selection at the
        // end of the marked text, not over the strong node.
        fx.view.update_in(cx, |view, window, cx| {
            view.replace_and_mark_text_in_range(None, "zhong", Some(5..5), window, cx);
        });
        // UTF-16: `粗` is one unit, so the bytes 7..12 are the units 5..10.
        let marked = fx
            .view
            .update_in(cx, |view, window, cx| view.marked_text_range(window, cx));
        assert_eq!(marked, Some(5..10));
        let marked = fx.view.read_with(cx, |view, cx| view.marked_range(cx));
        assert_eq!(marked, Some(off(7)..off(12)));
        assert_eq!(selection(&fx, cx).head, off(12));
        let composing = spot(&fx, cx, 2);
        assert_eq!(
            composing.0, revealed.0,
            "{crlf}: the delimiters stay unfolded during the composition"
        );

        // The composition grows and shrinks: still unfolded.
        fx.view.update_in(cx, |view, window, cx| {
            view.replace_and_mark_text_in_range(None, "zh", Some(2..2), window, cx);
        });
        assert_eq!(spot(&fx, cx, 2).0, revealed.0, "{crlf}: shrinking");

        // Committing ends the composition; the caret is past `**` again.
        fx.view.update_in(cx, |view, window, cx| {
            view.replace_text_in_range(None, "中", window, cx);
        });
        assert!(text(&fx, cx).starts_with("**粗**中"));
        // After the commit the caret sits at the end of 中, one grapheme
        // away from the closing `**`: the reveal set no longer touches it.
        assert_eq!(spot(&fx, cx, 2).0, folded.0, "{crlf}: committed");

        // A caret elsewhere folds them again.
        let end = text(&fx, cx).len();
        set_selection(&fx, cx, end, end);
        assert_eq!(spot(&fx, cx, 2).0, folded.0, "{crlf}: folded again");
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }
}

/// Left edge and vertical middle of the caret at `offset`.
fn spot(fx: &Fixture, cx: &mut VisualTestContext, offset: usize) -> (f32, f32) {
    fx.view.read_with(cx, |view, _| {
        let bounds = view
            .caret_bounds(BufferOffset::new(offset))
            .expect("visible");
        (
            f32::from(bounds.origin.x),
            f32::from(bounds.origin.y) + f32::from(bounds.size.height) / 2.0,
        )
    })
}
