//! Workbench tests on gpui's test platform: opening a folder, tabs, outline,
//! search, find and replace, saving and closing.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "clippy's allow-*-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use gpui::{AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext, px, size};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use pica_buffer::{BufferOffset, TextEdit, TextSource, Timestamp, Transaction};
use pica_editor::{FindOptions, ProjectionPolicy};
use pica_markdown::{CodeActionKind, DiagnosticCode, DiagnosticSeverity};
use pica_ui::keymap::{Save, ToggleTheme};
use pica_ui::math::{MathKey, Slot};
use pica_ui::sidebar::search::DEBOUNCE;
use pica_ui::sidebar::{CreateKind, QuickFixError, SearchRow, SidebarPanel};
use pica_ui::{NoticeDraft, NoticeKind, NoticeSeverity, Theme, ThemeChoice, WorkbenchView};
use pica_workspace::DocumentId;

/// Navigation keystrokes differ between macOS and the other platforms (#37).
const DOC_END: &str = if cfg!(target_os = "macos") {
    "cmd-down"
} else {
    "ctrl-end"
};

struct Fixture {
    dir: tempfile::TempDir,
    view: Entity<WorkbenchView>,
}

const ALPHA: &str = "# Alpha\n\nHello 世界 world\n\n## Beta\n";
const NOTES_B: &str = "# 笔记\n\n搜索词 here and 搜索词 again\n";
const FOO: &str = "foo bar foo baz foo\n";

fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    fixture_with_lint_config(cx, None)
}

fn fixture_with_lint_config<'a>(
    cx: &'a mut TestAppContext,
    lint_config: Option<&str>,
) -> (Fixture, &'a mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::create_dir_all(dir.path().join("notes")).expect("dir");
    std::fs::write(dir.path().join("a.md"), ALPHA).expect("a");
    std::fs::write(dir.path().join("notes/b.md"), NOTES_B).expect("b");
    std::fs::write(dir.path().join("c.md"), FOO).expect("c");
    if let Some(config) = lint_config {
        std::fs::write(dir.path().join(".pica-lint.toml"), config).expect("lint config");
    }
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        // These tests ask about unsaved tabs; autosave has its own tests.
        let manager = pica_ui::SettingsManager::ensure(cx);
        manager.update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("workspace_tools", true);
            settings.plugins.set_enabled("agent_review", true);
            settings.plugins.set_enabled("note_media", true);
            settings.plugins.set_enabled("git", true);
            settings.plugins.set_enabled("markdown_checks", true);
            settings.plugins.set_enabled("math_preview", true);
            settings.files.auto_save = pica_settings::AutoSaveMode::Off;
            // These scenarios exercise retained tabs. Default previews have
            // their own pointer/keyboard tests in files_dnd.
            settings.files.open_gesture = pica_settings::FileOpenGesture::SingleClick;
            manager.save(settings, cx).expect("valid settings");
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
    visual.simulate_resize(size(px(1000.0), px(700.0)));
    let root = dir.path().to_path_buf();
    view.update_in(visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
    });
    visual.run_until_parked();
    (Fixture { dir, view }, visual)
}

fn names(fx: &Fixture, cx: &mut VisualTestContext) -> Vec<String> {
    let files = fx
        .view
        .read_with(cx, |v, _| v.files().cloned())
        .expect("files");
    files.read_with(cx, |f, _| {
        f.rows().iter().map(|r| r.entry.name.clone()).collect()
    })
}

fn click_file(fx: &Fixture, cx: &mut VisualTestContext, name: &str) {
    let files = fx
        .view
        .read_with(cx, |v, _| v.files().cloned())
        .expect("files");
    let index = files
        .read_with(cx, |f, _| {
            f.rows().iter().position(|r| r.entry.name == name)
        })
        .expect("row");
    files.update(cx, |f, cx| f.click_row(index, cx));
    cx.run_until_parked();
}

fn open_doc(fx: &Fixture, cx: &mut VisualTestContext, name: &str) -> DocumentId {
    click_file(fx, cx, name);
    fx.view
        .read_with(cx, |v, _| v.active_document())
        .expect("active document")
}

fn model(fx: &Fixture, cx: &mut VisualTestContext) -> Entity<pica_ui::WorkspaceModel> {
    fx.view
        .read_with(cx, |v, _| v.model().cloned())
        .expect("model")
}

fn text(fx: &Fixture, cx: &mut VisualTestContext, doc: DocumentId) -> String {
    model(fx, cx)
        .read_with(cx, |m, _| {
            m.document(doc).map(|d| {
                d.text()
                    .slice(d.text().end().min(BufferOffset::ZERO)..d.text().end())
                    .into_owned()
            })
        })
        .expect("document")
}

fn insert(fx: &Fixture, cx: &mut VisualTestContext, doc: DocumentId, at: usize, s: &str) {
    let pane = fx
        .view
        .read_with(cx, |v, cx| v.editor(doc).map(|e| e.read(cx).pane_id()))
        .expect("editor");
    let at = BufferOffset::new(at);
    model(fx, cx).update(cx, |m, cx| {
        m.update_document(doc, cx, |d| {
            let tx = Transaction::new(vec![TextEdit::replace(at..at, s)]);
            d.commit(Some(pane), &tx, None, Timestamp::from_millis(1))
                .expect("commit");
        });
    });
    cx.run_until_parked();
}

/// Shows a sidebar panel; hidden panels defer their derived work.
fn show(fx: &Fixture, cx: &mut VisualTestContext, panel: SidebarPanel) {
    fx.view
        .update_in(cx, |view, window, cx| view.show_panel(panel, window, cx));
    cx.run_until_parked();
}

fn dirty(fx: &Fixture, cx: &mut VisualTestContext, doc: DocumentId) -> bool {
    model(fx, cx).read_with(cx, |m, _| m.document(doc).is_some_and(|d| d.is_dirty()))
}

fn save_document(fx: &Fixture, cx: &mut VisualTestContext, doc: DocumentId) -> bool {
    fx.view
        .update_in(cx, |view, window, cx| view.save(doc, window, cx))
}

fn make_writable(path: &std::path::Path) {
    let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        permissions.set_mode(permissions.mode() | 0o200);
    }
    #[cfg(not(unix))]
    permissions.set_readonly(false);
    std::fs::set_permissions(path, permissions).expect("make target writable");
}

fn status(fx: &Fixture, cx: &mut VisualTestContext) -> Entity<pica_ui::StatusBar> {
    fx.view
        .read_with(cx, |view, _| view.status().cloned())
        .expect("status")
}

fn render_frame(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.render_frame(cx));
    cx.run_until_parked();
}

fn focus_by_keyboard(cx: &mut VisualTestContext, selector: &str) {
    focus_using(cx, selector, "tab");
}

fn focus_previous_by_keyboard(cx: &mut VisualTestContext, selector: &str) {
    focus_using(cx, selector, "shift-tab");
}

fn focus_using(cx: &mut VisualTestContext, selector: &str, key: &str) {
    let selector = selector.to_owned();
    let mut reachable = false;
    for _ in 0..160 {
        if cx.update(|window, _| window.find(selector.clone()).focused()) == Some(true) {
            reachable = true;
            break;
        }
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
    }
    let focused = cx.update(|window, _| {
        window
            .elements()
            .iter()
            .find(|element| element.focused() == Some(true))
            .and_then(|element| element.label().map(str::to_owned))
    });
    assert!(
        reachable,
        "{selector} was not keyboard reachable with {key}; focused label: {focused:?}"
    );
}

fn press_enter(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.press("enter", cx));
    cx.run_until_parked();
    render_frame(cx);
}

#[gpui::test]
fn browsing_previews_a_note_and_returns_to_the_scrolled_location(cx: &mut TestAppContext) {
    use gpui::{Modifiers, ScrollDelta, ScrollEvent, TouchPhase, point};

    let (fx, cx) = fixture(cx);
    let folder = fx.dir.path().join("notes/00-project/00-rounds");
    std::fs::create_dir_all(&folder).expect("nested folder");
    for index in 0..65 {
        std::fs::write(folder.join(format!("{index:02}-note.md")), "# Reading").expect("note");
    }
    fx.view.update_in(cx, |_, _, cx| {
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.files.open_gesture = pica_settings::FileOpenGesture::Preview;
            manager.save(settings, cx).expect("preview settings");
        });
    });
    focus_by_keyboard(cx, "browse-workspace-root");
    press_enter(cx);

    for _ in 0..3 {
        render_frame(cx);
        cx.update(|window, cx| window.click(("folder-entry", 0usize), cx));
        cx.run_until_parked();
    }
    render_frame(cx);
    cx.update(|window, cx| {
        window.click(pica_ui::components::SegmentedControl::option_id(1), cx);
    });
    render_frame(cx);
    let first_row = cx
        .debug_bounds("folder-entry-0")
        .expect("first list row")
        .center();
    cx.simulate_event(ScrollEvent {
        position: first_row,
        delta: ScrollDelta::Pixels(point(px(0.0), px(-900.0))),
        touch_phase: TouchPhase::Moved,
        ..ScrollEvent::default()
    });
    render_frame(cx);
    let row = cx
        .debug_bounds("folder-entry-30")
        .expect("row after scrolling");
    cx.simulate_click(row.center(), Modifiers::none());
    render_frame(cx);
    assert_eq!(
        fx.view
            .read_with(cx, |view, cx| view.pane_tab_paths_for_test(0, cx)),
        ["notes/00-project/00-rounds/30-note.md"]
    );

    cx.update(|window, cx| window.click(("document-return", 0usize), cx));
    render_frame(cx);
    let returned = cx
        .debug_bounds("folder-entry-30")
        .expect("row remains visible");
    assert!((returned.origin.y - row.origin.y).abs() <= px(1.0));

    let next = cx.debug_bounds("folder-entry-31").expect("next row");
    cx.simulate_click(next.center(), Modifiers::none());
    render_frame(cx);
    let (doc, editor) = fx.view.read_with(cx, |view, _| {
        (
            view.active_document().expect("preview is active"),
            view.active_editor().expect("preview editor").clone(),
        )
    });
    assert_eq!(
        fx.view
            .read_with(cx, |view, cx| view.pane_tab_paths_for_test(0, cx)),
        ["notes/00-project/00-rounds/31-note.md"],
        "the next file reuses the temporary tab"
    );
    let focus = editor.read_with(cx, |editor, _| editor.focus().clone());
    assert!(cx.update(|window, _| focus.is_focused(window)));
    cx.simulate_input("x");
    assert!(dirty(&fx, cx, doc));

    // The overflow contains all earlier directories, even inside a narrow split.
    cx.simulate_resize(size(px(760.0), px(550.0)));
    fx.view
        .update_in(cx, |view, window, cx| view.split_right(window, cx));
    render_frame(cx);
    let more = cx.update(|window, _| {
        window
            .within(("pane-file-location", 0usize))
            .find("workspace-location-more")
            .bounds()
            .center()
    });
    cx.simulate_click(more, Modifiers::none());
    render_frame(cx);
    let ancestor =
        cx.update(|window, _| window.find_by_label("notes/00-project").bounds().center());
    cx.simulate_click(ancestor, Modifiers::none());
    render_frame(cx);
    assert!(cx.debug_bounds("folder-browser").is_some());
    let files = fx
        .view
        .read_with(cx, |view, _| view.files().expect("files").clone());
    assert_eq!(
        files.read_with(cx, |files, _| files
            .selected_path()
            .map(ToString::to_string)),
        Some("notes/00-project".to_owned())
    );
    assert!(dirty(&fx, cx, doc));
}

#[gpui::test]
fn the_files_eye_is_display_only_and_hiding_does_not_close_an_open_document(
    cx: &mut TestAppContext,
) {
    let (fx, cx) = fixture(cx);
    std::fs::write(fx.dir.path().join(".gitignore"), "ignored/\r\n").expect("gitignore");
    std::fs::create_dir(fx.dir.path().join("ignored")).expect("ignored dir");
    let original = "# 私有 🙂\r\n\r\n仅文件树显示\r\n";
    std::fs::write(fx.dir.path().join("ignored/笔记 🙂.md"), original).expect("ignored note");
    fx.view
        .read_with(cx, |v, _| v.files().cloned())
        .expect("files")
        .update(cx, |files, cx| files.refresh(cx));
    cx.run_until_parked();
    assert_eq!(names(&fx, cx), ["notes", "a.md", "c.md"]);
    assert_eq!(
        cx.update(|window, _| window
            .find("files-toggle-gitignored")
            .label()
            .map(str::to_owned))
            .as_deref(),
        Some("Show Git-Ignored Files (Files Tree Only)")
    );

    cx.update(|window, cx| window.click("files-toggle-gitignored", cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert_eq!(names(&fx, cx), ["ignored", "notes", "a.md", "c.md"]);
    assert_eq!(
        cx.update(|window, _| window
            .find("files-toggle-gitignored")
            .label()
            .map(str::to_owned))
            .as_deref(),
        Some("Hide Git-Ignored Files (Files Tree Only)")
    );
    let query = pica_workspace::SearchQuery {
        pattern: "仅文件树显示".to_owned(),
        options: FindOptions::default(),
        limit: 10,
    };
    let listed = model(&fx, cx).read_with(cx, |model, _| {
        let session = model.session();
        let path = session.resolve("ignored/笔记 🙂.md").expect("ignored path");
        (
            session.search(&query).expect("search").hits.len(),
            session.file_lister().list(),
            session.is_listed(&path).expect("document gate"),
        )
    });
    assert_eq!(listed.0, 0, "showing ignored files must not expand search");
    assert!(
        !listed
            .1
            .iter()
            .any(|path| path.as_str().starts_with("ignored/"))
    );
    assert!(
        !listed.2,
        "showing ignored files must not expand the MCP gate"
    );

    click_file(&fx, cx, "ignored");
    let doc = open_doc(&fx, cx, "笔记 🙂.md");
    assert_eq!(text(&fx, cx, doc), original);
    let files = fx
        .view
        .read_with(cx, |view, _| view.files().cloned())
        .expect("files");
    let focus = files.read_with(cx, |files, cx| files.focus_handle(cx));
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.run_until_parked();
    focus_by_keyboard(cx, "files-toggle-gitignored");
    press_enter(cx);
    assert_eq!(names(&fx, cx), ["notes", "a.md", "c.md"]);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(doc)
    );
    assert_eq!(text(&fx, cx, doc), original);
}

#[gpui::test]
fn opening_a_folder_lists_its_files(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    assert_eq!(names(&fx, cx), ["notes", "a.md", "c.md"]);
    assert!(fx.view.read_with(cx, |v, _| v.tabs().is_empty()));
    assert_eq!(
        fx.view.read_with(cx, |v, _| v.panel()),
        Some(SidebarPanel::Files)
    );
}

#[gpui::test]
fn the_tree_disclosure_expands_and_collapses_without_leaving_the_editor(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open_doc(&fx, cx, "c.md");
    for (label, expanded) in [("Expand notes", true), ("Collapse notes", false)] {
        settle_ui(cx);
        let point = cx.update(|window, _| {
            window
                .within("files-tree")
                .find_by_label(label)
                .bounds()
                .center()
        });
        cx.simulate_click(point, gpui::Modifiers::default());
        settle_ui(cx);
        assert_eq!(names(&fx, cx).iter().any(|name| name == "b.md"), expanded);
        assert_eq!(
            fx.view.read_with(cx, |view, _| view.active_document()),
            Some(doc)
        );
    }
}

#[gpui::test]
fn clicking_a_file_opens_one_tab_and_one_editor(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open_doc(&fx, cx, "a.md");
    assert_eq!(fx.view.read_with(cx, |v, _| v.tabs().to_vec()), [doc]);
    assert!(fx.view.read_with(cx, |v, _| v.active_editor().is_some()));
    let again = open_doc(&fx, cx, "a.md");
    assert_eq!(again, doc);
    assert_eq!(fx.view.read_with(cx, |v, _| v.tabs().len()), 1);
    let other = open_doc(&fx, cx, "c.md");
    assert_ne!(other, doc);
    assert_eq!(fx.view.read_with(cx, |v, _| v.tabs().len()), 2);
    assert_eq!(
        fx.view.read_with(cx, |v, _| v.active_document()),
        Some(other)
    );
}

#[gpui::test]
fn browsing_folders_and_returning_to_a_note_preserves_the_unsaved_editor(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let original = open_doc(&fx, cx, "c.md");
    insert(&fx, cx, original, 0, "draft ");
    click_file(&fx, cx, "notes");
    assert!(
        fx.view
            .read_with(cx, |view, _| view.active_editor().is_none())
    );
    cx.simulate_keystrokes("3 enter");
    cx.run_until_parked();
    let nested = fx
        .view
        .read_with(cx, |view, _| view.active_document())
        .unwrap();
    assert_eq!(text(&fx, cx, nested), NOTES_B);
    fx.view
        .update_in(cx, |view, window, cx| view.close_active_tab(window, cx));
    cx.run_until_parked();
    assert!(
        fx.view
            .read_with(cx, |view, _| view.active_editor().is_none())
    );
    cx.simulate_keystrokes("backspace");
    cx.run_until_parked();
    cx.simulate_keystrokes("end enter");
    cx.run_until_parked();
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(original)
    );
    assert_eq!(text(&fx, cx, original), format!("draft {FOO}"));
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("c.md")).unwrap(),
        FOO
    );
}

#[gpui::test]
fn closing_the_active_tab_activates_its_neighbour(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let a = open_doc(&fx, cx, "a.md");
    let c = open_doc(&fx, cx, "c.md");
    fx.view
        .update_in(cx, |v, window, cx| v.close_active_tab(window, cx));
    cx.run_until_parked();
    assert_eq!(fx.view.read_with(cx, |v, _| v.active_document()), Some(a));
    assert!(model(&fx, cx).read_with(cx, |m, _| m.document(c).is_none()));
    fx.view
        .update_in(cx, |v, window, cx| v.close_active_tab(window, cx));
    cx.run_until_parked();
    assert_eq!(fx.view.read_with(cx, |v, _| v.active_document()), None);
}

#[gpui::test]
fn the_outline_lists_headings_and_follows_edits(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    show(&fx, cx, SidebarPanel::Outline);
    let doc = open_doc(&fx, cx, "a.md");
    let outline = fx
        .view
        .read_with(cx, |v, _| v.outline().cloned())
        .expect("outline");
    let titles = |cx: &mut VisualTestContext| -> Vec<String> {
        outline.read_with(cx, |o, _| {
            o.rows().iter().map(|r| r.title.clone()).collect()
        })
    };
    assert_eq!(titles(cx), ["Alpha", "Beta"]);
    insert(&fx, cx, doc, ALPHA.len(), "\n### Gamma\n");
    assert_eq!(titles(cx), ["Alpha", "Beta", "Gamma"]);

    outline.update(cx, |o, cx| o.click_row(1, cx));
    cx.run_until_parked();
    let head = fx
        .view
        .read_with(cx, |v, cx| {
            v.active_editor()
                .map(|e| e.read(cx).selections(cx).primary().head)
        })
        .expect("editor");
    assert_eq!(head.get(), ALPHA.find("Beta").expect("Beta"));
}

#[gpui::test]
fn outline_math_is_async_stable_and_source_targets_survive_restyling(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let source = "# 欧拉 $e^{i\\pi}$ 与 **公式** $x^2$ 😀\n\n## Failed $\\frac{$\n";
    std::fs::write(fx.dir.path().join("a.md"), source).expect("outline source");
    open_doc(&fx, cx, "a.md");
    fx.view.update_in(cx, |view, window, cx| {
        view.show_panel(SidebarPanel::Outline, window, cx);
    });
    cx.run_until_parked();
    let outline = fx
        .view
        .read_with(cx, |view, _| view.outline().cloned())
        .expect("outline");
    let scale = cx.update(|window, _| window.scale_factor());
    let theme = Theme::light();
    let key = |source: &str, theme: &Theme| {
        MathKey::new(source, false, theme.shell.ui_font_size, theme.text, scale)
    };
    let slot = |source: &str, theme: &Theme, cx: &mut VisualTestContext| {
        let key = key(source, theme);
        outline.read_with(cx, |outline, _| {
            outline.math().expect("formula plugin").lookup(&key)
        })
    };
    assert!(matches!(slot("e^{i\\pi}", &theme, cx), Slot::Ready(_)));
    assert!(matches!(slot("x^2", &theme, cx), Slot::Ready(_)));
    assert!(matches!(slot("\\frac{", &theme, cx), Slot::Failed(_)));

    outline.update(cx, |outline, cx| outline.click_row(0, cx));
    cx.run_until_parked();
    let head = fx.view.read_with(cx, |view, cx| {
        view.active_editor()
            .map(|editor| editor.read(cx).selections(cx).primary().head)
    });
    assert_eq!(head, Some(BufferOffset::new(2)));

    // A new color and sidebar font size produce new keys and fresh renders;
    // the uniform row model and original source target do not change.
    let mut dark = Theme::dark();
    dark.shell.ui_font_size = theme.shell.ui_font_size + 2.0;
    cx.update(|_, cx| {
        dark.clone().install(cx);
        cx.refresh_windows();
    });
    cx.run_until_parked();
    assert!(matches!(slot("e^{i\\pi}", &dark, cx), Slot::Ready(_)));
    assert!(matches!(slot("x^2", &dark, cx), Slot::Ready(_)));
    assert!(matches!(slot("\\frac{", &dark, cx), Slot::Failed(_)));

    cx.simulate_resize(size(px(220.0), px(500.0)));
    cx.run_until_parked();
    let row = outline.read_with(cx, |outline, _| outline.rows()[0].clone());
    assert_eq!(row.title, "欧拉 e^{i\\pi} 与 公式 x^2 😀");
    assert_eq!(row.target, BufferOffset::new(2));
}

#[gpui::test]
fn problems_follow_edits_and_reveal_the_exact_source_range(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let mut source = (0..100)
        .map(|line| format!("Paragraph {line} 中文 🙂\r\n\r\n"))
        .collect::<String>();
    source.push_str("```rust\r\nfn main() {}\r\n");
    std::fs::write(fx.dir.path().join("a.md"), &source).expect("problem source");
    let doc = open_doc(&fx, cx, "a.md");
    let problems = fx
        .view
        .read_with(cx, |v, _| v.problems().cloned())
        .expect("problems");
    fx.view.update_in(cx, |v, window, cx| {
        v.show_panel(SidebarPanel::Problems, window, cx)
    });

    let row = problems.read_with(cx, |p, _| p.rows()[0].clone());
    assert_eq!(row.diagnostic.code, DiagnosticCode::Vmd001);
    assert_eq!(problems.read_with(cx, |p, _| p.rows().len()), 1);
    assert_eq!(
        problems.read_with(cx, |p, _| p.revision()),
        Some(row.revision)
    );
    problems.update(cx, |p, cx| p.toggle_row(0, cx));
    assert!(problems.read_with(cx, |p, _| p.is_expanded(0)));
    problems.update(cx, |p, cx| p.click_row(0, cx));
    cx.run_until_parked();

    let selected = fx
        .view
        .read_with(cx, |v, cx| {
            v.active_editor()
                .map(|editor| editor.read(cx).selections(cx).primary().range())
        })
        .expect("editor");
    assert_eq!(selected, row.diagnostic.span);
    let scroll_top = fx.view.read_with(cx, |v, cx| {
        v.active_editor()
            .map(|editor| editor.read(cx).stats().scroll_top)
            .unwrap_or_default()
    });
    assert!(scroll_top > 500.0, "diagnostic was revealed: {scroll_top}");

    insert(&fx, cx, doc, 0, "New 中文 🙂\r\n\r\n");
    show(&fx, cx, SidebarPanel::Problems);
    let refreshed = problems.read_with(cx, |p, _| p.rows()[0].clone());
    assert_ne!(refreshed.revision, row.revision);
    assert_ne!(refreshed.diagnostic.span, row.diagnostic.span);

    let clean = open_doc(&fx, cx, "c.md");
    show(&fx, cx, SidebarPanel::Problems);
    assert!(problems.read_with(cx, |p, _| p.rows().is_empty()));
    fx.view
        .update_in(cx, |v, window, cx| v.activate(doc, window, cx));
    show(&fx, cx, SidebarPanel::Problems);
    assert_eq!(problems.read_with(cx, |p, _| p.rows().len()), 1);
    fx.view
        .update_in(cx, |v, window, cx| v.activate(clean, window, cx));
    show(&fx, cx, SidebarPanel::Problems);
    assert!(problems.read_with(cx, |p, _| p.rows().is_empty()));
}

#[gpui::test]
fn disabling_checks_closes_problems_and_blocks_old_fixes(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let source = "heading\n\n```rust\nlet x = 1;\n";
    std::fs::write(fx.dir.path().join("a.md"), source).expect("problem source");
    let doc = open_doc(&fx, cx, "a.md");
    show(&fx, cx, SidebarPanel::Problems);
    let problems = fx
        .view
        .read_with(cx, |view, _| view.problems().cloned())
        .expect("problems");
    assert!(!problems.read_with(cx, |panel, _| panel.rows().is_empty()));

    cx.update(|_, cx| {
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("markdown_checks", false);
            manager.save(settings, cx).expect("disable checks");
        });
    });
    settle_ui(cx);
    assert!(!fx.view.read_with(cx, |view, _| view.problems_open()));
    assert!(cx.update(|window, _| window.try_find("status-problems").is_none()));
    problems.update(cx, |panel, cx| {
        assert!(panel.rows().is_empty());
        assert!(panel.apply_quickfix(0, 0, cx).is_err());
        panel.scan_workspace(cx);
        assert!(!panel.is_scanning());
    });
    assert_eq!(
        fx.view.read_with(cx, |view, cx| {
            view.model()
                .expect("workspace")
                .read(cx)
                .document(doc)
                .expect("note")
                .text()
                .to_string()
        }),
        source
    );
}

#[gpui::test]
fn a_problem_quickfix_is_atomic_and_one_undo_restores_the_diagnostic(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let source = "# 标题 🙂\r\n\r\n```rust\r\nfn main() {}\r\n\r\nafter\r\n";
    std::fs::write(fx.dir.path().join("a.md"), source).expect("problem source");
    let doc = open_doc(&fx, cx, "a.md");
    let editor = fx
        .view
        .read_with(cx, |v, _| v.active_editor().cloned())
        .expect("editor");
    editor.update(cx, |editor, cx| {
        editor.set_projection(ProjectionPolicy::RawSource, cx)
    });
    cx.run_until_parked();
    assert!(
        editor.read_with(cx, |editor, _| editor.stats().diagnostic_underlines) > 0,
        "the visible diagnostic has no source underline"
    );
    show(&fx, cx, SidebarPanel::Problems);
    let problems = fx
        .view
        .read_with(cx, |v, _| v.problems().cloned())
        .expect("problems");
    let row = problems.read_with(cx, |p, _| p.rows()[0].clone());
    let kinds = row
        .diagnostic
        .fixes
        .iter()
        .map(|action| action.kind)
        .collect::<Vec<_>>();
    assert!(kinds.contains(&CodeActionKind::CloseFenceAtBreak));
    assert!(kinds.contains(&CodeActionKind::CloseFenceAtEnd));
    assert!(kinds.contains(&CodeActionKind::DisableOpeningFence));

    let revision = problems
        .update(cx, |p, cx| p.apply_quickfix(0, 0, cx))
        .expect("QuickFix");
    assert_ne!(revision, row.revision);
    fx.view
        .update_in(cx, |v, window, cx| v.activate(doc, window, cx));
    assert!(problems.read_with(cx, |p, _| p.rows().is_empty()));
    cx.run_until_parked();
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.stats().diagnostic_underlines),
        0,
        "the fixed diagnostic is still painted"
    );
    assert_eq!(
        text(&fx, cx, doc),
        "# 标题 🙂\r\n\r\n```rust\r\nfn main() {}\r\n```\r\n\r\nafter\r\n"
    );
    assert!(dirty(&fx, cx, doc));

    cx.simulate_keystrokes("secondary-z");
    cx.run_until_parked();
    assert_eq!(text(&fx, cx, doc), source);
    show(&fx, cx, SidebarPanel::Problems);
    assert_eq!(problems.read_with(cx, |p, _| p.rows().len()), 1);
    assert_eq!(
        problems.read_with(cx, |p, _| p.rows()[0].diagnostic.code),
        DiagnosticCode::Vmd001
    );
    assert!(
        editor.read_with(cx, |editor, _| editor.stats().diagnostic_underlines) > 0,
        "undo did not restore the source underline"
    );

    let unchanged = text(&fx, cx, doc);
    let error = problems
        .update(cx, |p, cx| p.apply_quickfix(0, usize::MAX, cx))
        .expect_err("unknown action");
    assert_eq!(error, QuickFixError::ActionUnavailable);
    assert_eq!(text(&fx, cx, doc), unchanged);
    assert!(problems.read_with(cx, |p, _| p.error().is_some()));
}

#[gpui::test]
fn batch_lint_fixes_are_explicit_and_one_undo_restores_every_byte(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let source = "中文😀 \r\n\r\n \r\n\r\n- one\r\n* two\r\n";
    let fixed = "中文😀\r\n\r\n- one\r\n- two\r\n";
    std::fs::write(fx.dir.path().join("a.md"), source).expect("lint source");
    let doc = open_doc(&fx, cx, "a.md");
    let status = fx
        .view
        .read_with(cx, |v, _| v.status().cloned())
        .expect("status");
    let status_count = status.update(cx, |s, cx| s.diagnostic_count(cx));
    show(&fx, cx, SidebarPanel::Problems);
    let problems = fx
        .view
        .read_with(cx, |v, _| v.problems().cloned())
        .expect("problems");
    for code in [
        DiagnosticCode::Vml001,
        DiagnosticCode::Vml002,
        DiagnosticCode::Vml003,
    ] {
        assert!(
            problems.read_with(cx, |p, _| p
                .rows()
                .iter()
                .any(|row| row.diagnostic.code == code)),
            "missing {code:?}"
        );
    }
    let count = problems.read_with(cx, |p, _| p.rows().len());
    assert_eq!(status_count, Some(count));

    problems
        .update(cx, |p, cx| p.apply_lint_fixes(cx))
        .expect("batch lint fix");
    fx.view
        .update_in(cx, |v, window, cx| v.activate(doc, window, cx));
    cx.run_until_parked();
    assert_eq!(text(&fx, cx, doc), fixed);
    assert!(problems.read_with(cx, |p, _| p.rows().is_empty()));
    assert_eq!(status.update(cx, |s, cx| s.diagnostic_count(cx)), Some(0));
    assert!(dirty(&fx, cx, doc));
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("a.md")).expect("unsaved file"),
        source,
        "an explicit fix does not save or rewrite other bytes"
    );

    cx.simulate_keystrokes("secondary-z");
    cx.run_until_parked();
    assert_eq!(text(&fx, cx, doc), source);
    show(&fx, cx, SidebarPanel::Problems);
    assert_eq!(problems.read_with(cx, |p, _| p.rows().len()), count);
}

#[gpui::test]
fn embedded_and_resource_diagnostics_arrive_off_thread_at_the_same_revision(
    cx: &mut TestAppContext,
) {
    let (fx, cx) = fixture(cx);
    std::fs::write(
        fx.dir.path().join("a.md"),
        "Euler: $\\frac{1}$ 中文🙂\n\n![missing](assets/不存在🙂.png)\n",
    )
    .unwrap();
    open_doc(&fx, cx, "a.md");
    cx.run_until_parked();
    let problems = fx
        .view
        .read_with(cx, |v, _| v.problems().cloned())
        .expect("problems");
    problems.update(cx, |panel, cx| panel.recompute(cx));
    cx.run_until_parked();
    let rows = problems.read_with(cx, |panel, _| panel.rows().to_vec());
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(
        rows.iter()
            .any(|row| row.diagnostic.code == DiagnosticCode::Vmd201)
    );
    assert!(
        rows.iter()
            .any(|row| row.diagnostic.code == DiagnosticCode::Vmd203)
    );
    assert!(
        rows.iter().all(|row| {
            Some(row.revision) == problems.read_with(cx, |panel, _| panel.revision())
        })
    );
    let editor = fx
        .view
        .read_with(cx, |view, _| view.active_editor().cloned())
        .expect("editor");
    editor.update(cx, |editor, cx| {
        editor.set_projection(ProjectionPolicy::RawSource, cx)
    });
    cx.run_until_parked();
    let painted = editor.read_with(cx, |editor, _| editor.stats().diagnostic_underlines);
    assert!(painted > 0, "background diagnostics were not painted");
}

#[gpui::test]
fn shared_lint_configuration_controls_problems_status_and_single_quickfix(cx: &mut TestAppContext) {
    let (fx, cx) = fixture_with_lint_config(
        cx,
        Some(
            "version = 1\n[rules]\ntrailing_whitespace = \"error\"\nmixed_list_markers = \"off\"\n[options]\nmax_consecutive_blank_lines = 3\n",
        ),
    );
    std::fs::write(
        fx.dir.path().join("a.md"),
        "中文😀 \r\n\r\n\r\n\r\n- one\r\n* two\r\n",
    )
    .expect("configured lint source");
    let doc = open_doc(&fx, cx, "a.md");
    let live_underlines = fx.view.read_with(cx, |view, cx| {
        view.active_editor()
            .map(|editor| editor.read(cx).stats().diagnostic_underlines)
    });
    assert!(
        live_underlines.is_some_and(|count| count > 0),
        "the visible Live lint has no wavy underline"
    );
    let status = fx
        .view
        .read_with(cx, |v, _| v.status().cloned())
        .expect("status");
    assert_eq!(status.update(cx, |s, cx| s.diagnostic_count(cx)), Some(1));
    show(&fx, cx, SidebarPanel::Problems);
    let problems = fx
        .view
        .read_with(cx, |v, _| v.problems().cloned())
        .expect("problems");
    assert_eq!(problems.read_with(cx, |p, _| p.rows().len()), 1);
    let row = problems.read_with(cx, |p, _| p.rows()[0].clone());
    assert_eq!(row.diagnostic.code, DiagnosticCode::Vml001);
    assert_eq!(row.diagnostic.severity, DiagnosticSeverity::Error);
    problems
        .update(cx, |p, cx| p.apply_quickfix(0, 0, cx))
        .expect("configured lint QuickFix");
    fx.view
        .update_in(cx, |v, window, cx| v.activate(doc, window, cx));
    cx.run_until_parked();
    assert!(problems.read_with(cx, |p, _| p.rows().is_empty()));
    assert_eq!(status.update(cx, |s, cx| s.diagnostic_count(cx)), Some(0));
}

#[gpui::test]
fn workspace_diagnostics_stay_idle_until_the_problems_page_is_visible(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    std::fs::write(fx.dir.path().join("unopened.md"), "从未打开🙂 \r\n").expect("disk note");
    let doc = open_doc(&fx, cx, "a.md");
    let panel = fx
        .view
        .read_with(cx, |view, _| view.problems().cloned())
        .expect("panel");
    assert!(!fx.view.read_with(cx, |view, _| view.problems_open()));
    assert!(panel.read_with(cx, |panel, _| panel.workspace_report().is_none()));
    for _ in 0..2 {
        let end = text(&fx, cx, doc).len();
        insert(&fx, cx, doc, end, "text\n");
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(300));
        settle_ui(cx);
        assert!(!fx.view.read_with(cx, |view, _| view.problems_open()));
        assert!(
            panel.read_with(cx, |panel, _| !panel.is_scanning()),
            "hidden work scheduled"
        );
        assert!(
            panel.read_with(cx, |panel, _| panel.workspace_report().is_none()),
            "hidden workspace read"
        );
    }

    show(&fx, cx, SidebarPanel::Problems);
    assert!(panel.read_with(cx, |panel, _| {
        panel.workspace_report().is_some_and(|report| {
            report
                .files
                .iter()
                .any(|file| file.path.as_str() == "unopened.md")
        })
    }));
}

#[gpui::test]
fn workspace_problems_page_scans_filters_reveals_and_fixes_open_and_disk_files(
    cx: &mut TestAppContext,
) {
    let (fx, cx) = fixture(cx);
    std::fs::write(fx.dir.path().join("a.md"), "old\n").expect("open base");
    let disk_source = "磁盘🙂 \r\n";
    std::fs::write(fx.dir.path().join("notes/b.md"), disk_source).expect("disk source");
    std::fs::write(fx.dir.path().join("c.md"), "未打开🙂 \r\n").expect("unopened source");
    let open = open_doc(&fx, cx, "a.md");
    insert(&fx, cx, open, 4, "中文🙂 \n\n```rust\nfn main() {}\n");

    // The status item opens a real main-area page. Its badge covers both the
    // dirty open buffer and a file that has never been opened.
    cx.update(|window, cx| window.click("status-problems", cx));
    settle_ui(cx);
    assert!(fx.view.read_with(cx, |view, _| view.problems_open()));
    let problems = fx
        .view
        .read_with(cx, |view, _| view.problems().cloned())
        .expect("problems");
    let report = problems
        .read_with(cx, |panel, _| panel.workspace_report().cloned())
        .expect("completed scan");
    assert!(report.is_complete(), "{report:?}");
    assert!(!problems.read_with(cx, |panel, _| panel.is_scanning()));
    let badge = format!(
        "Workspace Problems · {} in the workspace scan",
        report.problem_count()
    );
    assert_eq!(
        cx.update(|window, _| window.find("status-problems").label().map(str::to_owned)),
        Some(badge),
    );
    let open_file = report
        .files
        .iter()
        .position(|file| file.document == Some(open))
        .expect("open file report");
    let disk_file = report
        .files
        .iter()
        .position(|file| file.path.as_str() == "notes/b.md")
        .expect("disk file report");
    assert_eq!(report.files[open_file].path.as_str(), "a.md");
    assert!(report.files[disk_file].document.is_none());
    assert!(
        report.files[open_file]
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == DiagnosticCode::Vmd001),
        "the scan used disk instead of the unsaved in-memory fence"
    );
    assert_eq!(
        problems.update(cx, |panel, cx| panel.badge_count(cx)),
        report.problem_count()
    );

    let open_error = report.files[open_file]
        .diagnostics
        .iter()
        .position(|diagnostic| diagnostic.code == DiagnosticCode::Vmd001)
        .expect("open fence error");
    let disk_warning = report.files[disk_file]
        .diagnostics
        .iter()
        .position(|diagnostic| diagnostic.code == DiagnosticCode::Vml001)
        .expect("disk lint warning");
    let error_id = format!("problem-jump-{open_file}-{open_error}");
    let warning_id = format!("problem-jump-{disk_file}-{disk_warning}");
    assert!(cx.update(|window, _| window.try_find(error_id.clone()).is_some()));
    assert!(cx.update(|window, _| window.try_find(warning_id.clone()).is_some()));
    cx.update(|window, cx| window.click("problems-filter-errors", cx));
    settle_ui(cx);
    assert!(cx.update(|window, _| window.try_find(error_id.clone()).is_some()));
    assert!(cx.update(|window, _| window.try_find(warning_id.clone()).is_none()));
    cx.update(|window, cx| window.click("problems-filter-all", cx));
    settle_ui(cx);
    assert!(cx.update(|window, _| window.try_find(warning_id.clone()).is_some()));

    let expected_range = report.files[disk_file].diagnostics.as_slice()[disk_warning]
        .span
        .clone();
    cx.update(|window, cx| window.click(warning_id.clone(), cx));
    settle_ui(cx);
    let revealed = fx.view.read_with(cx, |view, cx| {
        let document = view.active_document()?;
        let editor = view.active_editor()?;
        Some((
            view.model()?
                .read(cx)
                .session()
                .document_path(document)?
                .as_str()
                .to_owned(),
            editor.read(cx).selections(cx).primary().range(),
        ))
    });
    assert_eq!(
        revealed,
        Some(("notes/b.md".to_owned(), expected_range)),
        "a workspace row opens its file and exact byte range"
    );

    show(&fx, cx, SidebarPanel::Problems);
    cx.update(|window, cx| window.click("workspace-fix-all", cx));
    settle_ui(cx);
    let notice = problems
        .read_with(cx, |panel, _| panel.last_fix_notice().cloned())
        .expect("fix notice");
    assert_eq!((notice.changed, notice.failed), (3, 0), "{notice:?}");
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("c.md")).expect("fixed unopened disk"),
        "未打开🙂\r\n"
    );
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("notes/b.md")).expect("revealed open disk"),
        disk_source,
        "a file opened by Reveal is now an unsaved shared buffer too"
    );
    assert!(dirty(&fx, cx, open), "open fixes stay explicit and unsaved");
    let fixed_open = text(&fx, cx, open);
    assert!(!fixed_open.contains("中文🙂 \n"), "{fixed_open:?}");
    assert!(fixed_open.contains("fn main() {}\n```"), "{fixed_open:?}");
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("a.md")).expect("open disk"),
        "old\n",
        "fixing an open document does not silently save it"
    );
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    settle_ui(cx);
    let after = problems
        .read_with(cx, |panel, _| panel.workspace_report().cloned())
        .expect("rescan");
    assert_eq!(after.problem_count(), 0, "{after:?}");
}

#[gpui::test]
fn workspace_problem_buttons_apply_one_quickfix_and_one_file_without_hidden_sessions(
    cx: &mut TestAppContext,
) {
    let (fx, cx) = fixture(cx);
    std::fs::write(fx.dir.path().join("c.md"), "单项🙂 \r\n").expect("QuickFix source");
    std::fs::write(fx.dir.path().join("notes/b.md"), "单文件🙂 \r\n").expect("file source");
    show(&fx, cx, SidebarPanel::Problems);
    let problems = fx
        .view
        .read_with(cx, |view, _| view.problems().cloned())
        .expect("problems");
    let report = problems
        .read_with(cx, |panel, _| panel.workspace_report().cloned())
        .expect("scan");
    let file = report
        .files
        .iter()
        .position(|file| file.path.as_str() == "c.md")
        .expect("disk-only QuickFix file");
    let diagnostic = report.files[file]
        .diagnostics
        .iter()
        .position(|diagnostic| diagnostic.code == DiagnosticCode::Vml001)
        .unwrap_or_else(|| panic!("missing trailing-space diagnostic: {report:?}"));
    cx.update(|window, cx| window.click(format!("problem-expand-{file}-{diagnostic}"), cx));
    settle_ui(cx);
    assert!(problems.read_with(cx, |panel, _| panel.is_workspace_expanded(file, diagnostic)));
    cx.update(|window, cx| window.click(format!("workspace-quickfix-{file}-{diagnostic}-0"), cx));
    settle_ui(cx);
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("c.md")).expect("QuickFixed disk"),
        "单项🙂\r\n"
    );
    let quickfixed = fx
        .view
        .read_with(cx, |view, _| view.active_document())
        .expect("QuickFix reveals its disk-only file");
    assert!(!dirty(&fx, cx, quickfixed));
    assert_eq!(text(&fx, cx, quickfixed), "单项🙂\r\n");

    show(&fx, cx, SidebarPanel::Problems);
    let report = problems
        .read_with(cx, |panel, _| panel.workspace_report().cloned())
        .expect("fresh scan");
    let file = report
        .files
        .iter()
        .position(|file| file.path.as_str() == "notes/b.md")
        .expect("single-file fix target");
    assert!(report.files[file].document.is_none());
    cx.update(|window, cx| window.click(format!("workspace-fix-file-{file}"), cx));
    settle_ui(cx);
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("notes/b.md")).expect("fixed file"),
        "单文件🙂\r\n"
    );
    let notice = problems
        .read_with(cx, |panel, _| panel.last_fix_notice().cloned())
        .expect("single-file result");
    assert_eq!((notice.changed, notice.failed), (1, 0));
    let model = model(&fx, cx);
    model.read_with(cx, |model, _| {
        let path = model.session().resolve("notes/b.md").expect("resolve");
        assert!(
            model.session().find_open(&path).is_none(),
            "a disk-only file fix leaves no hidden temporary session"
        );
    });
}

#[gpui::test]
fn workspace_problems_reports_skipped_files_and_rejects_stale_fixes(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    std::fs::write(fx.dir.path().join("a.md"), "old\n").expect("open base");
    std::fs::write(fx.dir.path().join("bad.md"), [0xff, 0xfe, 0x00]).expect("invalid UTF-8");
    let open = open_doc(&fx, cx, "a.md");
    insert(&fx, cx, open, 4, "待修复🙂 \n");
    show(&fx, cx, SidebarPanel::Problems);
    let problems = fx
        .view
        .read_with(cx, |view, _| view.problems().cloned())
        .expect("problems");
    let before = problems
        .read_with(cx, |panel, _| panel.workspace_report().cloned())
        .expect("scan");
    assert_eq!(
        before
            .skipped
            .iter()
            .map(|path| path.as_str())
            .collect::<Vec<_>>(),
        vec!["bad.md"]
    );
    assert!(!before.is_complete());

    problems.update(cx, |panel, cx| {
        panel.scan_workspace(cx);
        panel.cancel_workspace_scan(cx);
    });
    settle_ui(cx);
    assert!(!problems.read_with(cx, |panel, _| panel.is_scanning()));
    assert_eq!(
        problems.read_with(cx, |panel, _| {
            panel.workspace_report().map(|report| report.skipped.len())
        }),
        Some(1),
        "cancelling a replacement scan does not erase the last honest report"
    );

    let end = text(&fx, cx, open).len();
    insert(&fx, cx, open, end, "新的编辑🙂");
    let report = problems.update(cx, |panel, cx| panel.apply_workspace_fixes(cx));
    assert_eq!(report.changed_files(), 0);
    assert_eq!(report.failed_files(), 1);
    assert!(matches!(
        report.files[0].result,
        Err(pica_workspace::WorkspaceFixError::SourceChanged)
    ));
    assert!(
        text(&fx, cx, open).contains("新的编辑🙂"),
        "a stale report never overwrites a later edit"
    );
}

#[gpui::test]
fn a_search_finds_a_cjk_term_and_opens_the_hit(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let search = fx
        .view
        .read_with(cx, |v, _| v.search().cloned())
        .expect("search");
    fx.view.update_in(cx, |v, window, cx| {
        v.show_panel(SidebarPanel::Search, window, cx)
    });
    let field = search.read_with(cx, |s, _| s.field().clone());
    cx.update(|window, cx| field.update(cx, |f, cx| f.set_text("搜索词".to_owned(), window, cx)));
    // Nothing runs before the debounce has elapsed.
    cx.run_until_parked();
    assert!(search.read_with(cx, |s, _| s.rows().is_empty()));
    cx.executor().advance_clock(DEBOUNCE);
    cx.run_until_parked();
    let rows = search.read_with(cx, |s, _| s.rows().to_vec());
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(matches!(&rows[0], SearchRow::File { count: 2, .. }));
    assert_eq!(
        search.read_with(cx, |s, _| s.summary().to_owned()),
        "2 results in 1 files"
    );

    let SearchRow::Hit { range, .. } = rows[2].clone() else {
        panic!("a hit row");
    };
    search.update(cx, |s, cx| s.click_row(2, cx));
    cx.run_until_parked();
    let doc = fx
        .view
        .read_with(cx, |v, _| v.active_document())
        .expect("opened");
    let selected = fx
        .view
        .read_with(cx, |v, cx| {
            v.active_editor()
                .map(|e| e.read(cx).selections(cx).primary().range())
        })
        .expect("editor");
    assert_eq!(selected, range);
    let name = model(&fx, cx).read_with(cx, |m, _| {
        m.session()
            .document_path(doc)
            .map(|p| p.as_str().to_owned())
    });
    assert_eq!(name.as_deref(), Some("notes/b.md"));
    let picked = model(&fx, cx).read_with(cx, |m, _| {
        m.document(doc)
            .map(|d| d.text().slice(selected.clone()).into_owned())
    });
    assert_eq!(picked.as_deref(), Some("搜索词"));
    render_frame(cx);
    cx.update(|window, cx| window.click(("document-return", 0usize), cx));
    cx.run_until_parked();
    assert_eq!(
        field.read_with(cx, |field, cx| field.value(cx).to_owned()),
        "搜索词"
    );
    assert_eq!(search.read_with(cx, |search, _| search.rows().len()), 3);
    assert!(cx.update(|window, cx| field.read(cx).focus_handle(cx).is_focused(window)));
}

#[gpui::test]
fn workspace_search_option_icons_expose_names_and_toggle_state(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    fx.view.update_in(cx, |view, window, cx| {
        view.show_panel(SidebarPanel::Search, window, cx)
    });
    cx.update(|window, cx| window.render_frame(cx));
    cx.run_until_parked();
    let search = fx
        .view
        .read_with(cx, |view, _| view.search().cloned())
        .expect("search");
    for (id, label) in [
        ("search-regex", "Use Regular Expression"),
        ("search-case", "Match Case"),
        ("search-word", "Match Whole Word"),
    ] {
        let actual = cx.update(|window, _| window.find(id).label().map(str::to_owned));
        assert_eq!(actual.as_deref(), Some(label), "{id}");
        cx.update(|window, cx| window.click(id, cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.render_frame(cx));
    }
    let options = search.read_with(cx, |search, _| search.options());
    assert!(options.regex && options.case_sensitive && options.whole_word);

    cx.update(|window, cx| window.click("search-regex", cx));
    cx.run_until_parked();
    assert!(!search.read_with(cx, |search, _| search.options().regex));
}

#[gpui::test]
fn an_invalid_regex_is_reported_not_run(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    fx.view.update_in(cx, |v, window, cx| {
        v.show_panel(SidebarPanel::Search, window, cx)
    });
    let search = fx
        .view
        .read_with(cx, |v, _| v.search().cloned())
        .expect("search");
    search.update(cx, |s, cx| {
        s.set_options(
            FindOptions {
                regex: true,
                ..FindOptions::default()
            },
            cx,
        );
    });
    let field = search.read_with(cx, |s, _| s.field().clone());
    cx.update(|window, cx| field.update(cx, |f, cx| f.set_text("(", window, cx)));
    search.update(cx, |s, cx| s.run(cx));
    cx.run_until_parked();
    assert!(search.read_with(cx, |s, _| s.rows().is_empty()));
    let summary = search.read_with(cx, |s, _| s.summary().to_owned());
    assert!(summary.contains("invalid"), "{summary}");
}

#[gpui::test]
fn an_older_background_search_cannot_replace_the_latest_query(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    fx.view.update_in(cx, |v, window, cx| {
        v.show_panel(SidebarPanel::Search, window, cx)
    });
    let search = fx
        .view
        .read_with(cx, |v, _| v.search().cloned())
        .expect("search");
    let field = search.read_with(cx, |s, _| s.field().clone());
    cx.update(|window, cx| field.update(cx, |f, cx| f.set_text("不存在", window, cx)));
    search.update(cx, |s, cx| s.run(cx));
    // Queue the newer search before the test executor runs either background
    // job. Completion order must not decide which result is shown.
    let field = search.read_with(cx, |s, _| s.field().clone());
    cx.update(|window, cx| field.update(cx, |f, cx| f.set_text("搜索词", window, cx)));
    search.update(cx, |s, cx| s.run(cx));
    cx.run_until_parked();
    assert_eq!(search.read_with(cx, |s, _| s.rows().len()), 3);
    assert_eq!(
        search.read_with(cx, |s, _| s.summary().to_owned()),
        "2 results in 1 files"
    );
}

#[gpui::test]
fn native_events_reload_the_live_editor_and_tree_without_reactivation(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open_doc(&fx, cx, "a.md");
    let editor = fx
        .view
        .read_with(cx, |view, _| view.active_editor().cloned())
        .expect("editor");
    editor.update(cx, |editor, cx| {
        editor.set_selections(
            pica_buffer::SelectionSet::caret(BufferOffset::new(ALPHA.len())),
            cx,
        );
    });
    let revision = model(&fx, cx).read_with(cx, |model, _| model.document(doc).unwrap().revision());
    let external = "# 外部🙂\r\n\r\n新正文\r\n";
    std::fs::write(fx.dir.path().join("a.md"), external).expect("external edit");
    std::fs::write(fx.dir.path().join("外部.md"), "created\n").expect("external create");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        fx.view.update_in(cx, |view, window, cx| {
            view.poll_file_events(window, cx);
        });
        if text(&fx, cx, doc) == external && names(&fx, cx).contains(&"外部.md".to_owned()) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "native events did not refresh the editor and file tree"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(doc)
    );
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.active_editor().cloned()),
        Some(editor.clone()),
        "the existing editor and pane were not replaced"
    );
    assert!(!dirty(&fx, cx, doc));
    assert_ne!(
        model(&fx, cx).read_with(cx, |model, _| model.document(doc).unwrap().revision()),
        revision
    );
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.selections(cx).primary().head),
        BufferOffset::new(external.len())
    );
    assert!(!fx.view.read_with(cx, |view, _| view.has_disk_conflict(doc)));
}

#[gpui::test]
fn dirty_disk_conflicts_require_a_decision_for_each_external_version(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open_doc(&fx, cx, "a.md");
    let original_len = text(&fx, cx, doc).len();
    insert(&fx, cx, doc, original_len, "未保存🙂\n");
    let file = fx.dir.path().join("a.md");
    std::fs::write(&file, "external one\r\n中文🙂\r\n").expect("first external write");
    fx.view.update_in(cx, |view, window, cx| {
        view.refresh_from_disk(window, cx);
    });
    assert!(fx.view.read_with(cx, |view, _| view.has_disk_conflict(doc)));
    assert!(text(&fx, cx, doc).contains("未保存🙂"));
    assert_eq!(
        std::fs::read_to_string(&file).expect("external file"),
        "external one\r\n中文🙂\r\n"
    );

    fx.view.update(cx, |view, cx| view.keep_editing(doc, cx));
    assert!(!fx.view.read_with(cx, |view, _| view.has_disk_conflict(doc)));
    fx.view.update_in(cx, |view, window, cx| {
        view.refresh_from_disk(window, cx);
    });
    assert!(!fx.view.read_with(cx, |view, _| view.has_disk_conflict(doc)));
    assert!(dirty(&fx, cx, doc));

    std::fs::write(&file, "external two is longer\r\n第二版🚀\r\n").expect("second external write");
    fx.view.update_in(cx, |view, window, cx| {
        view.refresh_from_disk(window, cx);
    });
    assert!(fx.view.read_with(cx, |view, _| view.has_disk_conflict(doc)));
    let fresh = fx
        .view
        .update_in(cx, |view, window, cx| {
            view.load_disk_version(doc, window, cx)
        })
        .expect("load external version");
    assert_eq!(fresh, doc);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(fresh)
    );
    assert!(!dirty(&fx, cx, fresh));
    assert_eq!(
        text(&fx, cx, fresh),
        "external two is longer\r\n第二版🚀\r\n"
    );
    assert!(!fx.view.read_with(cx, |view, _| view.has_disk_conflict(doc)));
}

#[gpui::test]
fn workbench_save_as_keeps_the_original_and_the_document_identity(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open_doc(&fx, cx, "a.md");
    insert(&fx, cx, doc, 0, "草稿🙂\n\n");
    let destination = fx.dir.path().join("copy/另存🚀.md");
    fx.view
        .update(cx, |view, cx| view.save_as_path(doc, &destination, cx))
        .expect("Save As");
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("a.md")).expect("original"),
        ALPHA
    );
    assert_eq!(
        std::fs::read_to_string(&destination).expect("destination"),
        format!("草稿🙂\n\n{ALPHA}")
    );
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(doc)
    );
    assert!(!dirty(&fx, cx, doc));
    assert_eq!(
        model(&fx, cx).read_with(cx, |model, _| {
            model
                .session()
                .document_path(doc)
                .map(|path| path.as_str().to_owned())
        }),
        Some("copy/另存🚀.md".to_owned())
    );
}

#[gpui::test]
fn a_background_search_rechecks_edited_open_document_revisions(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    click_file(&fx, cx, "notes");
    let document = open_doc(&fx, cx, "b.md");
    fx.view.update_in(cx, |v, window, cx| {
        v.show_panel(SidebarPanel::Search, window, cx)
    });
    let search = fx
        .view
        .read_with(cx, |v, _| v.search().cloned())
        .expect("search");
    let field = search.read_with(cx, |s, _| s.field().clone());
    cx.update(|window, cx| field.update(cx, |f, cx| f.set_text("搜索词", window, cx)));
    search.update(cx, |s, cx| s.run(cx));
    // The captured background result is now stale before it can publish.
    insert(&fx, cx, document, 0, "🙂 ");
    assert!(
        search.read_with(cx, |s, _| s.rows().is_empty()),
        "a stale result is dropped and the rescan waits for a fresh debounce"
    );
    cx.executor().advance_clock(DEBOUNCE);
    cx.run_until_parked();
    let rows = search.read_with(cx, |s, _| s.rows().to_vec());
    assert_eq!(rows.len(), 3, "{rows:?}");
    let SearchRow::Hit { range, .. } = &rows[2] else {
        panic!("hit row");
    };
    let selected = model(&fx, cx).read_with(cx, |model, _| {
        model
            .document(document)
            .map(|document| document.text().slice(range.clone()).into_owned())
    });
    assert_eq!(selected.as_deref(), Some("搜索词"));
}

fn find_setup(fx: &Fixture, cx: &mut VisualTestContext) -> (DocumentId, Entity<pica_ui::FindBar>) {
    let doc = open_doc(fx, cx, "c.md");
    fx.view
        .update_in(cx, |v, window, cx| v.show_find(window, cx));
    assert!(fx.view.read_with(cx, |v, _| v.find_visible()));
    let bar = fx
        .view
        .read_with(cx, |v, _| v.find_bar().cloned())
        .expect("bar");
    (doc, bar)
}

fn selection_of(fx: &Fixture, cx: &mut VisualTestContext) -> std::ops::Range<usize> {
    let range = fx
        .view
        .read_with(cx, |v, cx| {
            v.active_editor()
                .map(|e| e.read(cx).selections(cx).primary().range())
        })
        .expect("editor");
    range.start.get()..range.end.get()
}

#[gpui::test]
fn find_next_and_previous_move_the_selection(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let (_, bar) = find_setup(&fx, cx);
    let query = bar.read_with(cx, |b, _| b.query_field().clone());
    cx.update(|window, cx| query.update(cx, |f, cx| f.set_text("foo".to_owned(), window, cx)));
    cx.run_until_parked();
    cx.executor().advance_clock(pica_ui::findbar::DEBOUNCE);
    cx.run_until_parked();
    assert_eq!(selection_of(&fx, cx), 0..3);
    assert_eq!(bar.read_with(cx, |b, cx| b.counts(cx)), (3, Some(1)));
    bar.update(cx, |b, cx| b.next(cx));
    assert_eq!(selection_of(&fx, cx), 8..11);
    bar.update(cx, |b, cx| b.next(cx));
    assert_eq!(selection_of(&fx, cx), 16..19);
    bar.update(cx, |b, cx| b.next(cx));
    assert_eq!(selection_of(&fx, cx), 0..3, "wraps around");
    bar.update(cx, |b, cx| b.previous(cx));
    assert_eq!(selection_of(&fx, cx), 16..19);
    bar.update(cx, |b, cx| b.previous(cx));
    assert_eq!(selection_of(&fx, cx), 8..11);
    assert_eq!(bar.read_with(cx, |b, cx| b.counts(cx)), (3, Some(2)));
}

#[gpui::test]
fn replace_all_is_one_undo_step_and_replace_takes_one_match(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let (doc, bar) = find_setup(&fx, cx);
    let query = bar.read_with(cx, |b, _| b.query_field().clone());
    let replacement = bar.read_with(cx, |b, _| b.replacement_field().clone());
    cx.update(|window, cx| query.update(cx, |f, cx| f.set_text("foo".to_owned(), window, cx)));
    cx.update(|window, cx| {
        replacement.update(cx, |f, cx| f.set_text("quux".to_owned(), window, cx))
    });
    cx.run_until_parked();
    cx.executor().advance_clock(pica_ui::findbar::DEBOUNCE);
    cx.run_until_parked();

    bar.update(cx, |b, cx| b.replace(cx));
    assert_eq!(text(&fx, cx, doc), "quux bar foo baz foo\n");
    cx.run_until_parked();

    bar.update(cx, |b, cx| b.replace_all(cx));
    cx.run_until_parked();
    assert_eq!(text(&fx, cx, doc), "quux bar quux baz quux\n");
    assert_eq!(bar.read_with(cx, |b, cx| b.counts(cx)).0, 0);

    let pane = fx
        .view
        .read_with(cx, |v, cx| v.editor(doc).map(|e| e.read(cx).pane_id()))
        .expect("pane");
    model(&fx, cx).update(cx, |m, cx| {
        m.update_document(doc, cx, |d| d.undo(Some(pane)).expect("undo"));
    });
    assert_eq!(
        text(&fx, cx, doc),
        "quux bar foo baz foo\n",
        "one undo reverts all"
    );
}

#[gpui::test]
fn runtime_theme_actions_rebuild_complex_frames_without_moving_the_viewport(
    cx: &mut TestAppContext,
) {
    let (fx, cx) = fixture(cx);
    show(&fx, cx, SidebarPanel::Problems);
    cx.update(|_, cx| ThemeChoice::Light.install(cx));
    let mut source = (0..60)
        .map(|line| format!("Paragraph {line} 中文 🙂\n\n"))
        .collect::<String>();
    source.push_str(
        "> [!NOTE]\n> 中文 🙂\n\n| Name | Value |\n| --- | --- |\n| 数学 | 42 |\n\n$$\n\\alpha + \\beta\n$$\n\n```rust\nunclosed\n",
    );
    std::fs::write(fx.dir.path().join("a.md"), &source).expect("complex source");
    let doc = open_doc(&fx, cx, "a.md");
    let problems = fx
        .view
        .read_with(cx, |v, _| v.problems().cloned())
        .expect("problems");
    assert_eq!(problems.update(cx, |p, cx| p.badge_count(cx)), 1);
    cx.simulate_keystrokes(DOC_END);
    cx.run_until_parked();
    let initial = fx.view.read_with(cx, |v, cx| {
        v.active_editor()
            .map(|editor| editor.read(cx).stats())
            .unwrap_or_default()
    });
    assert!(initial.scroll_top > 500.0, "{initial:?}");
    let anchor = |cx: &mut VisualTestContext| {
        let pane = fx
            .view
            .read_with(cx, |v, cx| {
                v.active_editor().map(|editor| editor.read(cx).pane_id())
            })
            .expect("editor");
        model(&fx, cx).read_with(cx, |model, _| {
            model
                .document(doc)
                .and_then(|document| document.pane(pane))
                .map(|pane| pane.scroll_anchor())
                .expect("scroll anchor")
        })
    };
    let initial_anchor = anchor(cx);

    for expected in [
        ThemeChoice::Dark,
        ThemeChoice::Light,
        ThemeChoice::Dark,
        ThemeChoice::Light,
    ] {
        let old_epoch = cx.update(|_, cx| Theme::current(cx).epoch);
        cx.dispatch_action(ToggleTheme);
        cx.run_until_parked();
        let (actual, text_color, epoch) = cx.update(|_, cx| {
            let theme = Theme::current(cx);
            (ThemeChoice::current(cx), theme.text, theme.epoch)
        });
        assert_eq!(actual, expected);
        assert_eq!(text_color, expected.theme().text);
        assert!(epoch > old_epoch);
        let stats = fx.view.read_with(cx, |v, cx| {
            v.active_editor()
                .map(|editor| editor.read(cx).stats())
                .unwrap_or_default()
        });
        assert!(!stats.reused, "stale frame after {expected:?}: {stats:?}");
        assert!(
            stats.layouts > 0,
            "stale layouts after {expected:?}: {stats:?}"
        );
        assert_eq!(
            anchor(cx),
            initial_anchor,
            "viewport content moved after {expected:?}: {stats:?}"
        );
        assert_eq!(problems.update(cx, |p, cx| p.badge_count(cx)), 1);
        assert_eq!(text(&fx, cx, doc), source);
    }
}

#[gpui::test]
fn a_font_metric_theme_change_updates_measured_heights(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open_doc(&fx, cx, "a.md");
    let height = |cx: &mut VisualTestContext| {
        let pane = fx
            .view
            .read_with(cx, |v, cx| {
                v.active_editor().map(|editor| editor.read(cx).pane_id())
            })
            .expect("editor");
        model(&fx, cx).read_with(cx, |model, _| {
            model
                .document(doc)
                .and_then(|document| document.pane(pane))
                .and_then(|pane| pane.heights().get(0))
                .map(|block| block.height.get())
                .expect("measured heading")
        })
    };
    let before = height(cx);
    cx.update(|_, cx| {
        let mut theme = Theme::current(cx);
        theme.base_font_size += 4.0;
        theme.install(cx);
        cx.refresh_windows();
    });
    cx.run_until_parked();
    let after = height(cx);
    assert!(after > before, "stale height: {before} -> {after}");
    let stats = fx.view.read_with(cx, |v, cx| {
        v.active_editor()
            .map(|editor| editor.read(cx).stats())
            .unwrap_or_default()
    });
    assert!(!stats.reused && stats.layouts > 0, "{stats:?}");
}

#[gpui::test]
fn saving_writes_the_file_and_clears_the_dirty_marker(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open_doc(&fx, cx, "c.md");
    insert(&fx, cx, doc, 0, "new ");
    assert!(dirty(&fx, cx, doc));
    cx.dispatch_action(Save);
    cx.run_until_parked();
    assert!(!dirty(&fx, cx, doc));
    let disk = std::fs::read_to_string(fx.dir.path().join("c.md")).expect("read");
    assert_eq!(disk, "new foo bar foo baz foo\n");
    let status = fx
        .view
        .read_with(cx, |v, _| v.status().cloned())
        .expect("status");
    assert!(status.read_with(cx, |s, _| s.notice().is_none()));
}

#[gpui::test]
fn saving_after_an_external_change_shows_a_notice_and_keeps_both(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open_doc(&fx, cx, "c.md");
    insert(&fx, cx, doc, 0, "mine ");
    let external = "changed elsewhere, quite differently\n";
    std::fs::write(fx.dir.path().join("c.md"), external).expect("external write");
    cx.dispatch_action(Save);
    cx.run_until_parked();
    let status = fx
        .view
        .read_with(cx, |v, _| v.status().cloned())
        .expect("status");
    let notice = status
        .read_with(cx, |s, _| s.notice().map(str::to_owned))
        .expect("notice");
    assert!(notice.contains("changed on disk"), "{notice}");
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("c.md")).expect("read"),
        external
    );
    assert!(dirty(&fx, cx, doc));
    assert!(text(&fx, cx, doc).starts_with("mine "));
}

#[gpui::test]
fn document_save_failures_survive_unrelated_success_and_stale_cleanup(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let first_name = "很长的保存失败路径-第一篇-中文🙂.md";
    let second_name = "很长的保存失败路径-第二篇-中文🚀.md";
    for name in [first_name, second_name] {
        std::fs::write(fx.dir.path().join(name), format!("# {name}\r\n正文\r\n"))
            .expect("failure fixture");
    }
    let files = fx
        .view
        .read_with(cx, |view, _| view.files().cloned())
        .expect("files");
    files.update(cx, |files, cx| files.refresh(cx));
    cx.run_until_parked();
    let first = open_doc(&fx, cx, first_name);
    let second = open_doc(&fx, cx, second_name);
    let third = open_doc(&fx, cx, "c.md");
    insert(&fx, cx, first, 0, "未保存一🙂 ");
    insert(&fx, cx, second, 0, "未保存二🚀 ");
    insert(&fx, cx, third, 0, "成功保存 ");

    // write_atomic explicitly rejects read-only targets, so this is a real
    // permission failure even when the tests run as root.
    for name in [first_name, second_name] {
        let path = fx.dir.path().join(name);
        let mut permissions = std::fs::metadata(&path).expect("metadata").permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(path, permissions).expect("make target read-only");
    }
    assert!(!save_document(&fx, cx, first));
    assert!(!save_document(&fx, cx, second));
    let status = status(&fx, cx);
    let original = status.read_with(cx, |status, _| {
        status
            .notices()
            .iter()
            .map(|notice| {
                (
                    notice.document().copied(),
                    notice.kind(),
                    notice.generation(),
                    notice.path().map(str::to_owned),
                )
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(original.len(), 2, "{original:?}");
    assert_eq!(original[0].0, Some(first));
    assert_eq!(original[0].1, NoticeKind::Save);
    assert_eq!(original[0].3.as_deref(), Some(first_name));
    assert_eq!(original[1].0, Some(second));
    assert_eq!(original[1].3.as_deref(), Some(second_name));
    assert!(dirty(&fx, cx, first));
    assert!(dirty(&fx, cx, second));

    // Repeating the identical failure neither duplicates it nor makes it the
    // latest entry. A successful write of a third document changes nothing.
    assert!(!save_document(&fx, cx, first));
    assert_eq!(status.read_with(cx, |status, _| status.notices().len()), 2);
    assert_eq!(
        status.read_with(cx, |status, _| {
            status.notices().last().map(|notice| notice.generation())
        }),
        Some(original[1].2),
        "de-duplication does not change arrival order"
    );
    assert!(save_document(&fx, cx, third));
    assert!(!dirty(&fx, cx, third));
    let after_third = status.read_with(cx, |status, _| {
        status
            .notices()
            .iter()
            .map(|notice| {
                (
                    notice.document().copied(),
                    notice.kind(),
                    notice.generation(),
                    notice.path().map(str::to_owned),
                )
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(
        after_third, original,
        "the other two failures are untouched"
    );

    let stale = original[0].2;
    let current = status.update(cx, |status, cx| {
        status.show_document_notice(
            NoticeDraft::document(
                first,
                NoticeKind::Save,
                NoticeSeverity::Error,
                first_name.to_owned(),
                "保存失败：模拟磁盘已满 🙂".to_owned(),
                "simulated disk full: no space left on device".to_owned(),
            ),
            cx,
        )
    });
    assert_ne!(current, stale);
    status.update(cx, |status, cx| {
        status.clear_document_notice(first, NoticeKind::Save, stale, cx);
    });
    assert_eq!(
        status.read_with(cx, |status, _| status
            .notice_generation(first, NoticeKind::Save)),
        current,
        "a stale completion cannot clear the newer failure"
    );
    status.update(cx, |status, cx| {
        status.show_document_notice(
            NoticeDraft::document(
                first,
                NoticeKind::Conflict,
                NoticeSeverity::Warning,
                first_name.to_owned(),
                "磁盘冲突".to_owned(),
                "another writer changed the file".to_owned(),
            ),
            cx,
        );
    });
    assert_eq!(status.read_with(cx, |status, _| status.notices().len()), 3);
    let first_path = fx.dir.path().join(first_name);
    make_writable(&first_path);
    assert!(save_document(&fx, cx, first));
    assert_eq!(
        status.read_with(cx, |status, _| status
            .notice_generation(first, NoticeKind::Save)),
        0
    );
    assert_eq!(
        status.read_with(cx, |status, _| status
            .notice_generation(first, NoticeKind::Conflict)),
        0
    );
    assert_eq!(status.read_with(cx, |status, _| status.notices().len()), 1);
    assert_eq!(
        status.read_with(cx, |status, _| status
            .notice_generation(second, NoticeKind::Save)),
        original[1].2,
        "saving the first document clears only its own matching generations"
    );

    let path = fx.dir.path().join(second_name);
    make_writable(&path);
}

#[gpui::test]
fn notice_center_supports_complete_details_and_keyboard_actions(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let first = open_doc(&fx, cx, "a.md");
    let second = open_doc(&fx, cx, "c.md");
    let first_path = "目录🚀/非常长的中文路径/第一篇未保存笔记🙂.md";
    let first_summary = "保存失败：模拟磁盘已满 🙂";
    let first_detail = "simulated disk full: no space left on device\n第二行完整错误详情🚀";
    let status = status(&fx, cx);
    let first_generation = status.update(cx, |status, cx| {
        status.show_document_notice(
            NoticeDraft::document(
                first,
                NoticeKind::Save,
                NoticeSeverity::Error,
                first_path.to_owned(),
                first_summary.to_owned(),
                first_detail.to_owned(),
            ),
            cx,
        )
    });
    let second_generation = status.update(cx, |status, cx| {
        status.show_document_notice(
            NoticeDraft::document(
                second,
                NoticeKind::Save,
                NoticeSeverity::Error,
                "c.md".to_owned(),
                "Permission denied".to_owned(),
                "The document remains dirty and no bytes were replaced.".to_owned(),
            ),
            cx,
        )
    });
    render_frame(cx);

    cx.simulate_keystrokes("secondary-shift-n");
    render_frame(cx);
    assert_eq!(
        cx.update(|window, _| window.find("notice-center-close").focused()),
        Some(true)
    );
    assert!(status.read_with(cx, |status, _| status.notice_center_open()));
    cx.update(|window, _| {
        assert_eq!(
            window
                .find(format!("notice-summary-{first_generation}"))
                .label(),
            Some(first_summary)
        );
        assert_eq!(
            window
                .find(format!("notice-path-{first_generation}"))
                .label(),
            Some(first_path)
        );
        assert_eq!(
            window
                .find(format!("notice-detail-{first_generation}"))
                .label(),
            Some(first_detail)
        );
    });

    focus_by_keyboard(cx, &format!("notice-copy-{first_generation}"));
    press_enter(cx);
    let copied = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("copied notice");
    assert_eq!(
        copied,
        format!("{first_summary}\n{first_path}\n{first_detail}")
    );

    focus_previous_by_keyboard(cx, &format!("notice-open-{first_generation}"));
    press_enter(cx);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(first)
    );
    assert!(!status.read_with(cx, |status, _| status.notice_center_open()));
    assert_eq!(status.read_with(cx, |status, _| status.notices().len()), 2);

    cx.simulate_keystrokes("secondary-shift-n");
    render_frame(cx);
    assert_eq!(
        cx.update(|window, _| window.find("notice-center-close").focused()),
        Some(true)
    );
    focus_by_keyboard(cx, &format!("notice-dismiss-{first_generation}"));
    press_enter(cx);
    assert_eq!(status.read_with(cx, |status, _| status.notices().len()), 1);
    assert_eq!(
        status.read_with(cx, |status, _| status.notices()[0].document().copied()),
        Some(second)
    );
    assert!(status.read_with(cx, |status, _| status.notice_center_open()));
    focus_by_keyboard(cx, "notice-center-close");
    press_enter(cx);
    assert!(!status.read_with(cx, |status, _| status.notice_center_open()));
    assert_eq!(status.read_with(cx, |status, _| status.notices().len()), 1);

    // Dismissing the final entry closes the empty center and returns focus to
    // the editor instead of leaving a removed native button focused.
    cx.simulate_keystrokes("secondary-shift-n");
    render_frame(cx);
    focus_by_keyboard(cx, &format!("notice-dismiss-{second_generation}"));
    press_enter(cx);
    assert!(status.read_with(cx, |status, _| status.notices().is_empty()));
    assert!(!status.read_with(cx, |status, _| status.notice_center_open()));
    assert!(cx.update(|window, cx| {
        fx.view
            .read(cx)
            .active_editor()
            .is_some_and(|editor| editor.read(cx).focus().is_focused(window))
    }));
}

#[gpui::test]
fn closing_a_dirty_tab_asks_first(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open_doc(&fx, cx, "c.md");
    insert(&fx, cx, doc, 0, "x");
    fx.view
        .update_in(cx, |v, window, cx| v.close_tab(doc, window, cx));
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(fx.view.read_with(cx, |v, _| v.tabs().len()), 1);

    fx.view
        .update_in(cx, |v, window, cx| v.close_tab(doc, window, cx));
    cx.simulate_prompt_answer("Save");
    cx.run_until_parked();
    assert!(fx.view.read_with(cx, |v, _| v.tabs().is_empty()));
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("c.md")).expect("read"),
        "x".to_owned() + FOO
    );
}

#[gpui::test]
fn discarding_a_dirty_tab_leaves_the_disk_alone(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open_doc(&fx, cx, "c.md");
    insert(&fx, cx, doc, 0, "x");
    fx.view
        .update_in(cx, |v, window, cx| v.close_tab(doc, window, cx));
    cx.simulate_prompt_answer("Don't Save");
    cx.run_until_parked();
    assert!(fx.view.read_with(cx, |v, _| v.tabs().is_empty()));
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("c.md")).expect("read"),
        FOO
    );
}

#[gpui::test]
fn the_status_bar_shows_caret_position_diagnostics_and_toggles_the_projection(
    cx: &mut TestAppContext,
) {
    let (fx, cx) = fixture(cx);
    click_file(&fx, cx, "notes");
    click_file(&fx, cx, "b.md");
    let status = fx
        .view
        .read_with(cx, |v, _| v.status().cloned())
        .expect("status");
    let editor = fx
        .view
        .read_with(cx, |v, _| v.active_editor().cloned())
        .expect("editor");
    // "# 笔记\n\n搜索词 here": put the caret after "搜索词 h".
    let offset = NOTES_B.find("here").expect("here") + 1;
    editor.update(cx, |e, cx| {
        e.set_selections(
            pica_buffer::SelectionSet::caret(BufferOffset::new(offset)),
            cx,
        );
    });
    cx.run_until_parked();
    let position = status
        .read_with(cx, |s, cx| s.position(cx))
        .expect("position");
    assert_eq!((position.line, position.column), (3, 6));
    assert_eq!(status.update(cx, |s, cx| s.diagnostic_count(cx)), Some(0));

    assert_eq!(
        editor.read_with(cx, |e, cx| e.projection(cx)),
        ProjectionPolicy::LiveWysiwyg
    );
    status.update(cx, |s, cx| s.toggle_projection(cx));
    assert_eq!(
        editor.read_with(cx, |e, cx| e.projection(cx)),
        ProjectionPolicy::RawSource
    );
}

#[gpui::test]
fn the_workbench_starts_empty_and_refuses_files_without_a_folder(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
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
    assert!(view.read_with(visual, |v, _| v.model().is_none()));
    let result = view.update_in(visual, |v, window, cx| {
        v.open_file_named("a.md", window, cx)
    });
    assert!(result.is_err());
}

#[gpui::test]
fn the_search_field_takes_typed_and_composed_text(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    fx.view.update_in(cx, |v, window, cx| {
        v.show_panel(SidebarPanel::Search, window, cx)
    });
    cx.run_until_parked();
    let search = fx
        .view
        .read_with(cx, |v, _| v.search().cloned())
        .expect("search");
    let field = search.read_with(cx, |s, _| s.field().clone());
    cx.simulate_input("搜索");
    cx.simulate_input("词");
    assert_eq!(
        field.read_with(cx, |f, cx| f.value(cx).to_string()),
        "搜索词"
    );
    cx.executor().advance_clock(DEBOUNCE);
    cx.run_until_parked();
    assert_eq!(search.read_with(cx, |s, _| s.rows().len()), 3);
}

fn files_panel(fx: &Fixture, cx: &mut VisualTestContext) -> Entity<pica_ui::FilesPanel> {
    fx.view
        .read_with(cx, |view, _| view.files().cloned())
        .expect("files")
}

fn set_entry_name(files: &Entity<pica_ui::FilesPanel>, cx: &mut VisualTestContext, name: &str) {
    let field = files.read_with(cx, |files, _| {
        files.name_field().expect("active name dialog").clone()
    });
    cx.update(|window, cx| {
        field.update(cx, |field, cx| field.set_text(name.to_owned(), window, cx))
    });
    cx.run_until_parked();
}

/// The inline error the create dialog shows under its field (#33).
fn entry_error(files: &Entity<pica_ui::FilesPanel>, cx: &mut VisualTestContext) -> Option<String> {
    files.read_with(cx, |files, cx| {
        files
            .name_field()
            .and_then(|field| field.read(cx).error().map(ToString::to_string))
    })
}

fn settle_ui(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
}

fn has_dialog(cx: &mut VisualTestContext) -> bool {
    cx.update(pica_ui::components::has_dialog)
}

fn focus_files(files: &Entity<pica_ui::FilesPanel>, cx: &mut VisualTestContext) {
    let focus = files.read_with(cx, |files, cx| files.focus_handle(cx));
    cx.update(|window, cx| window.focus(&focus, cx));
}

fn files_focused(files: &Entity<pica_ui::FilesPanel>, cx: &mut VisualTestContext) -> bool {
    let focus = files.read_with(cx, |files, cx| files.focus_handle(cx));
    cx.update(|window, _| focus.is_focused(window))
}

fn confirm_disabled(cx: &mut VisualTestContext) -> Option<bool> {
    cx.update(|window, _| window.find(pica_ui::components::CONFIRM_BUTTON).disabled())
}

fn menu_labels(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|window, _| {
        if window.try_find("popup-menu").is_none() {
            return Vec::new();
        }
        window
            .within("popup-menu")
            .find_all_by_role(gpui::Role::MenuItem)
            .iter()
            .filter_map(|item| item.label().map(str::to_owned))
            .collect()
    })
}

fn creating(
    files: &Entity<pica_ui::FilesPanel>,
    cx: &mut VisualTestContext,
) -> Option<(CreateKind, Option<String>)> {
    files.read_with(cx, |files, _| {
        files
            .creating()
            .map(|(kind, directory)| (kind, directory.map(ToString::to_string)))
    })
}

#[gpui::test]
fn creating_a_root_markdown_file_opens_it_immediately(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files_panel(&fx, cx);
    files.update_in(cx, |files, window, cx| {
        files.start_create(CreateKind::MarkdownFile, None, window, cx);
    });
    set_entry_name(&files, cx, "  中文 note 🙂  ");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    assert!(fx.dir.path().join("中文 note 🙂.md").is_file());
    assert!(files.read_with(cx, |files, _| files.creating().is_none()));
    assert!(files.read_with(cx, |files, _| files.error().is_none()));
    let doc = fx
        .view
        .read_with(cx, |view, _| view.active_document())
        .expect("new file opened");
    let path = model(&fx, cx).read_with(cx, |model, _| {
        model.session().document_path(doc).map(ToString::to_string)
    });
    assert_eq!(path.as_deref(), Some("中文 note 🙂.md"));
    assert!(names(&fx, cx).contains(&"中文 note 🙂.md".to_owned()));
    assert_eq!(
        files.read_with(cx, |files, _| files
            .selected_path()
            .map(ToString::to_string)),
        Some("中文 note 🙂.md".to_owned())
    );
    let editor_focus = fx.view.read_with(cx, |view, cx| {
        view.active_editor()
            .map(|editor| editor.read(cx).focus_handle(cx))
    });
    assert!(cx.update(|window, _| { editor_focus.is_some_and(|focus| focus.is_focused(window)) }));
}

#[gpui::test]
fn context_creation_supports_nested_folders_and_files(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    click_file(&fx, cx, "notes");
    let files = files_panel(&fx, cx);
    files.update(cx, |files, cx| files.open_context_menu(0, cx));
    assert_eq!(
        files.read_with(cx, |files, _| {
            files
                .context_directory()
                .map(|dir| dir.map(ToString::to_string))
        }),
        Some(Some("notes".to_owned()))
    );
    files.update_in(cx, |files, window, cx| {
        files.create_from_context(CreateKind::Directory, window, cx);
    });
    set_entry_name(&files, cx, "子 folder");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    assert!(fx.dir.path().join("notes/子 folder").is_dir());
    let new_dir = model(&fx, cx).read_with(cx, |model, _| {
        model.session().resolve("notes/子 folder").expect("new dir")
    });
    assert!(files.read_with(cx, |files, _| files.is_expanded(&new_dir)));
    assert!(names(&fx, cx).contains(&"子 folder".to_owned()));

    let index = files.read_with(cx, |files, _| {
        files
            .rows()
            .iter()
            .position(|row| row.entry.path == new_dir)
            .expect("new directory row")
    });
    files.update(cx, |files, cx| files.open_context_menu(index, cx));
    files.update_in(cx, |files, window, cx| {
        files.create_from_context(CreateKind::MarkdownFile, window, cx);
    });
    set_entry_name(&files, cx, "nested.markdown");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(
        fx.dir
            .path()
            .join("notes/子 folder/nested.markdown")
            .is_file()
    );
    let active = fx.view.read_with(cx, |view, cx| {
        view.active_document().and_then(|doc| {
            view.model()?
                .read(cx)
                .session()
                .document_path(doc)
                .map(ToString::to_string)
        })
    });
    assert_eq!(active.as_deref(), Some("notes/子 folder/nested.markdown"));
}

#[gpui::test]
fn create_validation_and_cancel_leave_the_tree_untouched(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    let before = names(&fx, cx);
    let files = files_panel(&fx, cx);
    focus_files(&files, cx);
    files.update_in(cx, |files, window, cx| {
        files.start_create(CreateKind::MarkdownFile, None, window, cx);
    });
    settle_ui(cx);
    assert!(has_dialog(cx));
    assert_eq!(confirm_disabled(cx), Some(true), "an empty name is invalid");

    for invalid in ["", " ", "..", "../escape", "a.md"] {
        set_entry_name(&files, cx, invalid);
        assert!(entry_error(&files, cx).is_some(), "{invalid:?}");
        assert_eq!(confirm_disabled(cx), Some(true), "{invalid:?}");
        cx.simulate_keystrokes("enter");
        settle_ui(cx);
        assert!(entry_error(&files, cx).is_some(), "{invalid:?}");
        assert!(has_dialog(cx), "{invalid:?}");
        assert!(creating(&files, cx).is_some(), "{invalid:?}");
        assert_eq!(names(&fx, cx), before);
        assert!(fx.view.read_with(cx, |view, _| view.tabs().is_empty()));
    }
    assert!(
        !fx.dir
            .path()
            .parent()
            .expect("parent")
            .join("escape.md")
            .exists()
    );

    set_entry_name(&files, cx, "available");
    assert_eq!(entry_error(&files, cx), None);
    assert_eq!(confirm_disabled(cx), None);
    cx.update(|window, cx| window.press("escape", cx));
    settle_ui(cx);
    assert!(!has_dialog(cx));
    assert!(creating(&files, cx).is_none());
    assert!(files.read_with(cx, |files, _| files.error().is_none()));
    assert!(files_focused(&files, cx));
    assert!(!fx.dir.path().join("available.md").exists());
}

#[gpui::test]
fn a_create_disk_error_preserves_input_rows_and_expansion(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    click_file(&fx, cx, "notes");
    let before = names(&fx, cx);
    let files = files_panel(&fx, cx);
    let notes = model(&fx, cx).read_with(cx, |model, _| {
        model.session().resolve("notes").expect("notes")
    });
    files.update_in(cx, |files, window, cx| {
        files.start_create(CreateKind::Directory, Some(notes), window, cx);
    });
    set_entry_name(&files, cx, "blocked");
    std::fs::remove_dir_all(fx.dir.path().join("notes")).expect("remove directory");
    std::fs::write(fx.dir.path().join("notes"), "not a directory").expect("replace with file");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    let error = entry_error(&files, cx).expect("readable create error in the dialog");
    assert!(error.contains("Cannot create"), "{error}");
    assert!(has_dialog(cx));
    assert!(files.read_with(cx, |files, _| files.error().is_none()));
    assert_eq!(
        files.read_with(cx, |files, cx| {
            files
                .name_field()
                .expect("create dialog")
                .read(cx)
                .value(cx)
                .to_string()
        }),
        "blocked"
    );
    assert!(creating(&files, cx).is_some());
    assert_eq!(names(&fx, cx), before);

    cx.update(|window, cx| window.press("escape", cx));
    settle_ui(cx);
    assert!(!has_dialog(cx));
    assert!(creating(&files, cx).is_none());
}

#[gpui::test]
fn rename_still_submits_after_a_create_dialog(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files_panel(&fx, cx);
    files.update_in(cx, |files, window, cx| {
        files.start_create(CreateKind::Directory, None, window, cx);
    });
    set_entry_name(&files, cx, "before");
    cx.simulate_keystrokes("enter");
    settle_ui(cx);
    assert!(fx.dir.path().join("before").is_dir());

    let from = model(&fx, cx).read_with(cx, |model, _| {
        model
            .session()
            .resolve("before")
            .expect("created directory")
    });
    files.update_in(cx, |files, window, cx| files.start_rename(from, window, cx));
    set_entry_name(&files, cx, "after");
    cx.simulate_keystrokes("enter");
    settle_ui(cx);

    assert!(!fx.dir.path().join("before").exists());
    assert!(fx.dir.path().join("after").is_dir());
    assert!(files.read_with(cx, |files, _| files.renaming().is_none()));
}

#[gpui::test]
fn clicking_the_dialog_backdrop_discards_the_name_and_restores_focus(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    let before = names(&fx, cx);
    let files = files_panel(&fx, cx);
    focus_files(&files, cx);
    files.update_in(cx, |files, window, cx| {
        files.start_create(CreateKind::Directory, None, window, cx);
    });
    settle_ui(cx);
    set_entry_name(&files, cx, "discarded");

    cx.simulate_click(
        gpui::point(px(900.0), px(650.0)),
        gpui::Modifiers::default(),
    );
    settle_ui(cx);

    assert!(!has_dialog(cx));
    assert!(creating(&files, cx).is_none());
    assert_eq!(names(&fx, cx), before);
    assert!(!fx.dir.path().join("discarded").exists());
    assert!(files_focused(&files, cx));
}

#[gpui::test]
fn right_clicking_blank_tree_space_creates_at_the_root(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    let files = files_panel(&fx, cx);
    focus_files(&files, cx);
    cx.update(|window, cx| window.right_click("files-tree", cx));
    settle_ui(cx);
    assert_eq!(menu_labels(cx), ["Markdown file", "Folder",]);

    let create = cx.update(|window, _| window.find_by_label("Markdown file").bounds().center());
    cx.simulate_click(create, gpui::Modifiers::default());
    settle_ui(cx);
    assert_eq!(creating(&files, cx), Some((CreateKind::MarkdownFile, None)));
    set_entry_name(&files, cx, "根 🙂");
    cx.simulate_keystrokes("enter");
    settle_ui(cx);
    assert!(fx.dir.path().join("根 🙂.md").is_file());
}

#[gpui::test]
fn floating_menus_do_not_move_rows_and_dismiss_without_stale_state(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    let files = files_panel(&fx, cx);
    focus_files(&files, cx);
    let before = cx.update(|window, _| window.find(("file-row", 0usize)).bounds());

    cx.update(|window, cx| window.right_click(("file-row", 0usize), cx));
    settle_ui(cx);
    assert_eq!(
        cx.update(|window, _| window.find(("file-row", 0usize)).bounds()),
        before
    );
    assert_eq!(
        menu_labels(cx),
        [
            "Markdown file",
            "Folder",
            "Rename (F2)",
            "Move to Folder…",
            "Copy Relative Path",
            "Show in File Manager",
            "Move to Trash",
        ]
    );
    assert!(
        !files.read_with(cx, |files, _| files.context_directory().is_some()),
        "the menu actions capture their target instead of retaining panel state"
    );
    cx.update(|window, cx| window.press("escape", cx));
    settle_ui(cx);
    assert!(menu_labels(cx).is_empty());
    assert_eq!(
        cx.update(|window, _| window.find(("file-row", 0usize)).bounds()),
        before
    );
    assert!(files_focused(&files, cx));

    cx.update(|window, cx| window.right_click(("file-row", 0usize), cx));
    settle_ui(cx);
    assert!(!menu_labels(cx).is_empty());
    cx.simulate_click(
        gpui::point(px(900.0), px(650.0)),
        gpui::Modifiers::default(),
    );
    settle_ui(cx);
    assert!(menu_labels(cx).is_empty());
    assert_eq!(
        cx.update(|window, _| window.find(("file-row", 0usize)).bounds()),
        before
    );
}

#[gpui::test]
fn creating_reveals_a_previously_offscreen_entry(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    for index in 0..80 {
        std::fs::write(
            fx.dir.path().join(format!(" filler {index:02}.md")),
            "filler",
        )
        .expect("filler");
    }
    let files = files_panel(&fx, cx);
    files.update(cx, |files, cx| files.refresh(cx));
    files.update_in(cx, |files, window, cx| {
        files.start_create(CreateKind::MarkdownFile, None, window, cx);
    });
    set_entry_name(&files, cx, "zz new");
    cx.simulate_keystrokes("enter");
    settle_ui(cx);
    settle_ui(cx);

    let index = files.read_with(cx, |files, _| {
        files
            .rows()
            .iter()
            .position(|row| row.entry.name == "zz new.md")
            .expect("created row")
    });
    let (tree, row) = cx.update(|window, _| {
        (
            window.find("files-tree").bounds(),
            window.find(("file-row", index)).bounds(),
        )
    });
    assert!(row.origin.y >= tree.origin.y, "{row:?} is above {tree:?}");
    assert!(
        row.origin.y + row.size.height <= tree.origin.y + tree.size.height,
        "{row:?} is below {tree:?}"
    );
}

#[gpui::test]
fn an_unchanged_rename_closes_without_an_error(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open_doc(&fx, cx, "a.md");
    cx.simulate_keystrokes("f2");
    settle_ui(cx);
    let files = files_panel(&fx, cx);
    assert!(has_dialog(cx));
    assert_eq!(entry_error(&files, cx), None);

    cx.simulate_keystrokes("enter");
    settle_ui(cx);
    assert!(!has_dialog(cx));
    assert!(files.read_with(cx, |files, _| files.renaming().is_none()));
    assert_eq!(entry_error(&files, cx), None);
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("a.md")).expect("unchanged"),
        ALPHA
    );
}

#[gpui::test]
fn rename_selects_only_the_markdown_stem_but_the_whole_directory_name(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    std::fs::write(fx.dir.path().join("笔记🙂.md"), "# 笔记").expect("Unicode file");
    let files = files_panel(&fx, cx);
    files.update(cx, |files, cx| files.refresh(cx));
    let from = model(&fx, cx).read_with(cx, |model, _| {
        model.session().resolve("笔记🙂.md").expect("Unicode path")
    });
    files.update_in(cx, |files, window, cx| files.start_rename(from, window, cx));
    let field = files.read_with(cx, |files, _| {
        files.name_field().expect("rename dialog").clone()
    });
    assert_eq!(
        field.read_with(cx, |field, cx| field.selection(cx)),
        0.."笔记🙂".len()
    );
    cx.simulate_keystrokes("escape");
    settle_ui(cx);

    let notes = model(&fx, cx).read_with(cx, |model, _| {
        model.session().resolve("notes").expect("directory")
    });
    files.update_in(cx, |files, window, cx| {
        files.start_rename(notes, window, cx)
    });
    let field = files.read_with(cx, |files, _| {
        files.name_field().expect("directory rename dialog").clone()
    });
    assert_eq!(
        field.read_with(cx, |field, cx| field.selection(cx)),
        0.."notes".len()
    );
}

#[gpui::test]
fn f2_opens_a_visible_focused_dialog_while_outline_is_showing(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open_doc(&fx, cx, "a.md");
    fx.view.update_in(cx, |view, window, cx| {
        view.show_panel(SidebarPanel::Outline, window, cx)
    });
    settle_ui(cx);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.panel()),
        Some(SidebarPanel::Outline)
    );

    cx.simulate_keystrokes("f2");
    settle_ui(cx);
    let files = files_panel(&fx, cx);
    assert!(has_dialog(cx));
    assert_eq!(
        files.read_with(cx, |files, _| files.renaming().map(ToString::to_string)),
        Some("a.md".to_owned())
    );
    let field = files.read_with(cx, |files, _| {
        files
            .name_field()
            .expect("window-level rename dialog")
            .clone()
    });
    assert!(cx.update(|window, cx| field.read(cx).focus_handle(cx).is_focused(window)));
    cx.simulate_input("新");
    assert_eq!(
        field.read_with(cx, |field, cx| field.value(cx).to_string()),
        "新.md"
    );

    cx.simulate_keystrokes("escape");
    settle_ui(cx);
    assert!(!has_dialog(cx));
    assert!(fx.dir.path().join("a.md").is_file());
    assert!(!fx.dir.path().join("新.md").exists());
}

#[gpui::test]
fn removing_a_markdown_extension_warns_and_requires_a_second_confirmation(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files_panel(&fx, cx);
    let from = model(&fx, cx).read_with(cx, |model, _| {
        model.session().resolve("a.md").expect("source")
    });
    files.update_in(cx, |files, window, cx| files.start_rename(from, window, cx));
    set_entry_name(&files, cx, "plain.txt");
    assert!(files.read_with(cx, |files, cx| files.rename_warning(cx).is_some()));
    assert_eq!(entry_error(&files, cx), None);
    assert_eq!(confirm_disabled(cx), None);

    cx.simulate_keystrokes("enter");
    settle_ui(cx);
    assert!(has_dialog(cx));
    assert!(fx.dir.path().join("a.md").is_file());
    assert!(!fx.dir.path().join("plain.txt").exists());
    assert_eq!(
        entry_error(&files, cx),
        None,
        "the warning is not a validation error"
    );

    cx.simulate_keystrokes("enter");
    settle_ui(cx);
    assert!(!has_dialog(cx));
    assert!(!fx.dir.path().join("a.md").exists());
    assert!(fx.dir.path().join("plain.txt").is_file());
}

#[gpui::test]
fn ascii_case_only_rename_does_not_trigger_the_extension_warning(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files_panel(&fx, cx);
    let from = model(&fx, cx).read_with(cx, |model, _| {
        model.session().resolve("a.md").expect("source")
    });
    files.update_in(cx, |files, window, cx| files.start_rename(from, window, cx));
    set_entry_name(&files, cx, "A.MD");
    assert_eq!(
        files.read_with(cx, |files, cx| files.rename_warning(cx)),
        None
    );
    cx.simulate_keystrokes("enter");
    settle_ui(cx);

    assert!(!has_dialog(cx));
    assert!(fx.dir.path().join("A.MD").is_file());
    assert!(!fx.dir.path().join("a.md").exists() || cfg!(not(target_os = "linux")));
}

#[gpui::test]
fn f2_renames_a_dirty_markdown_file_without_reopening_it(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    show(&fx, cx, SidebarPanel::Outline);
    std::fs::write(fx.dir.path().join("c.md"), "before [a](a.md#alpha) after\n")
        .expect("referencing document");
    let doc = open_doc(&fx, cx, "a.md");
    insert(&fx, cx, doc, 0, "new ");
    assert!(dirty(&fx, cx, doc));

    cx.simulate_keystrokes("f2");
    let files = files_panel(&fx, cx);
    assert_eq!(
        files.read_with(cx, |files, _| files.renaming().map(ToString::to_string)),
        Some("a.md".to_owned())
    );
    let field = files.read_with(cx, |files, _| {
        files.name_field().expect("active name dialog").clone()
    });
    assert_eq!(
        field.read_with(cx, |field, cx| field.value(cx).to_string()),
        "a.md"
    );
    set_entry_name(&files, cx, "新 name.markdown");
    assert!(files.read_with(cx, |files, cx| files.rename_warning(cx).is_some()));
    cx.simulate_keystrokes("enter");
    settle_ui(cx);
    assert!(
        has_dialog(cx),
        "the extension change needs a second confirmation"
    );
    assert!(fx.dir.path().join("a.md").is_file());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    assert!(!fx.dir.path().join("a.md").exists());
    assert!(fx.dir.path().join("新 name.markdown").is_file());
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("c.md")).expect("updated backlink"),
        "before [a](新%20name.markdown#alpha) after\n"
    );
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(doc)
    );
    assert!(dirty(&fx, cx, doc));
    assert!(text(&fx, cx, doc).starts_with("new # Alpha"));
    let path = model(&fx, cx).read_with(cx, |model, _| {
        model.session().document_path(doc).map(ToString::to_string)
    });
    assert_eq!(path.as_deref(), Some("新 name.markdown"));
    assert!(names(&fx, cx).contains(&"新 name.markdown".to_owned()));
    assert!(fx.view.read_with(cx, |view, _| view.tabs().contains(&doc)));

    let outline = fx
        .view
        .read_with(cx, |view, _| view.outline().cloned())
        .expect("outline");
    let end = text(&fx, cx, doc).len();
    insert(&fx, cx, doc, end, "\n### 改名后\n");
    assert!(
        outline
            .read_with(cx, |outline, _| outline
                .rows()
                .iter()
                .map(|row| row.title.clone())
                .collect::<Vec<_>>())
            .contains(&"改名后".to_owned()),
        "Outline follows the same dirty DocumentSession after the rename"
    );
    settle_ui(cx);
    let title = cx.window_title().expect("window title");
    assert!(title.contains("新 name.markdown"), "{title}");
    cx.update(|window, _| {
        assert!(!window.find_all_by_label("新 name.markdown").is_empty());
        let details = window.find("status-path");
        assert!(
            details
                .label()
                .is_some_and(|name| name.contains("新 name.markdown"))
        );
    });

    cx.simulate_keystrokes("secondary-s");
    cx.run_until_parked();
    assert!(!dirty(&fx, cx, doc));
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("新 name.markdown")).expect("saved"),
        text(&fx, cx, doc)
    );
}

#[gpui::test]
fn renaming_a_directory_preserves_open_documents_and_expansion(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    click_file(&fx, cx, "notes");
    let doc = open_doc(&fx, cx, "b.md");
    insert(&fx, cx, doc, 0, "dirty ");
    let files = files_panel(&fx, cx);
    files.update(cx, |files, cx| files.open_context_menu(0, cx));
    files.update_in(cx, |files, window, cx| {
        files.rename_from_context(window, cx)
    });
    assert_eq!(
        files.read_with(cx, |files, cx| files
            .name_field()
            .expect("rename dialog")
            .read(cx)
            .value(cx)
            .to_string()),
        "notes"
    );
    set_entry_name(&files, cx, "文件 夹");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    let renamed = model(&fx, cx).read_with(cx, |model, _| {
        model.session().resolve("文件 夹").expect("renamed")
    });
    assert!(files.read_with(cx, |files, _| files.is_expanded(&renamed)));
    assert!(names(&fx, cx).contains(&"b.md".to_owned()));
    assert_eq!(
        model(&fx, cx)
            .read_with(cx, |model, _| {
                model.session().document_path(doc).map(ToString::to_string)
            })
            .as_deref(),
        Some("文件 夹/b.md")
    );
    assert!(dirty(&fx, cx, doc));
    assert!(text(&fx, cx, doc).starts_with("dirty # 笔记"));

    files.update_in(cx, |files, window, cx| {
        files.start_rename(renamed, window, cx);
    });
    set_entry_name(&files, cx, "discarded");
    cx.simulate_keystrokes("escape");
    settle_ui(cx);
    assert!(fx.dir.path().join("文件 夹/b.md").is_file());
    assert!(!fx.dir.path().join("discarded").exists());
    assert!(files.read_with(cx, |files, _| files.renaming().is_none()));
}

#[gpui::test]
fn rename_conflicts_and_invalid_names_are_recoverable(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open_doc(&fx, cx, "a.md");
    cx.simulate_keystrokes("f2");
    let files = files_panel(&fx, cx);
    for invalid in ["c.md", "../escape", ""] {
        set_entry_name(&files, cx, invalid);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(entry_error(&files, cx).is_some(), "{invalid:?}");
        assert!(fx.dir.path().join("a.md").is_file());
    }
    cx.simulate_keystrokes("escape");
    settle_ui(cx);
    assert_eq!(
        model(&fx, cx)
            .read_with(cx, |model, _| {
                model.session().document_path(doc).map(ToString::to_string)
            })
            .as_deref(),
        Some("a.md")
    );

    std::fs::write(fx.dir.path().join("raw.txt"), "plain").expect("plain file");
    files.update(cx, |files, cx| files.refresh(cx));
    let raw = files.read_with(cx, |files, _| {
        files
            .rows()
            .iter()
            .position(|row| row.entry.name == "raw.txt")
            .expect("raw row")
    });
    files.update(cx, |files, cx| files.open_context_menu(raw, cx));
    files.update_in(cx, |files, window, cx| {
        files.rename_from_context(window, cx)
    });
    set_entry_name(&files, cx, "文本 file.txt");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("文本 file.txt")).expect("renamed plain file"),
        "plain"
    );
    assert!(!fx.dir.path().join("raw.txt").exists());
}

#[gpui::test]
fn the_context_menu_copies_the_exact_workspace_relative_path(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    let files = files_panel(&fx, cx);
    focus_files(&files, cx);
    cx.update(|window, cx| window.right_click(("file-row", 0usize), cx));
    settle_ui(cx);
    let copy = cx.update(|window, _| window.find_by_label("Copy Relative Path").bounds().center());
    cx.simulate_click(copy, gpui::Modifiers::default());
    settle_ui(cx);

    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("notes")
    );
    assert!(menu_labels(cx).is_empty());
}

#[gpui::test]
fn cancelling_delete_leaves_the_entry_untouched(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    let files = files_panel(&fx, cx);
    let path = model(&fx, cx).read_with(cx, |model, _| {
        model.session().resolve("c.md").expect("delete target")
    });
    files.update_in(cx, |files, window, cx| files.start_delete(path, window, cx));
    settle_ui(cx);
    assert!(has_dialog(cx));

    cx.simulate_keystrokes("escape");
    settle_ui(cx);
    assert!(!has_dialog(cx));
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("c.md")).expect("kept"),
        FOO
    );
    assert!(files.read_with(cx, |files, _| files.error().is_none()));
}

#[cfg(all(unix, not(target_os = "macos")))]
#[gpui::test]
fn confirmed_delete_uses_the_trash_and_a_trash_failure_preserves_the_entry(
    cx: &mut TestAppContext,
) {
    let (fx, cx) = fixture(cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    let files = files_panel(&fx, cx);
    let data_home = tempfile::tempdir().expect("isolated trash home");
    let path = model(&fx, cx).read_with(cx, |model, _| {
        model.session().resolve("c.md").expect("delete target")
    });
    files.update_in(cx, |files, window, cx| files.start_delete(path, window, cx));
    settle_ui(cx);
    temp_env::with_var("XDG_DATA_HOME", Some(data_home.path()), || {
        cx.update(|window, cx| window.click(pica_ui::components::CONFIRM_BUTTON, cx));
        settle_ui(cx);
    });
    assert!(!has_dialog(cx));
    assert!(!fx.dir.path().join("c.md").exists());
    assert_eq!(
        std::fs::read_to_string(data_home.path().join("Trash/files/c.md")).expect("trashed"),
        FOO
    );
    assert!(!names(&fx, cx).contains(&"c.md".to_owned()));

    let blocked = tempfile::NamedTempFile::new().expect("blocked trash home");
    let path = model(&fx, cx).read_with(cx, |model, _| {
        model
            .session()
            .resolve("a.md")
            .expect("second delete target")
    });
    files.update_in(cx, |files, window, cx| files.start_delete(path, window, cx));
    settle_ui(cx);
    temp_env::with_var("XDG_DATA_HOME", Some(blocked.path()), || {
        cx.update(|window, cx| window.click(pica_ui::components::CONFIRM_BUTTON, cx));
        settle_ui(cx);
    });
    assert!(!has_dialog(cx));
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("a.md")).expect("preserved"),
        ALPHA
    );
    let error = files.read_with(cx, |files, _| files.error().map(ToString::to_string));
    assert!(
        error
            .as_deref()
            .is_some_and(|error| error.contains("Cannot delete")),
        "{error:?}"
    );
}

#[gpui::test]
fn the_workspace_menu_moves_a_selected_note_into_an_existing_folder(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    let outside = tempfile::tempdir().expect("outside workspace");
    let internal = fx.dir.path().join(".git");
    std::fs::create_dir(&internal).expect("internal directory");
    let folder = fx.dir.path().join("notes/项目 🙂");
    std::fs::create_dir_all(&folder).expect("destination");
    let original = fx.dir.path().join("a.md");
    fx.view.update_in(cx, |view, window, cx| {
        view.open_file_named("a.md", window, cx)
            .expect("select note");
    });
    settle_ui(cx);
    let choose = |cx: &mut VisualTestContext, path: Option<std::path::PathBuf>| {
        cx.update(|window, cx| window.click("files-workspace-menu", cx));
        settle_ui(cx);
        cx.update(|window, _| window.find_by_label("Move Selected to Folder…"));
        cx.simulate_keystrokes("up enter");
        settle_ui(cx);
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|options| {
            assert!(options.directories && !options.files && !options.multiple);
            path.map(|path| vec![path])
        });
        settle_ui(cx);
    };
    choose(cx, None::<std::path::PathBuf>);
    choose(cx, Some(outside.path().to_path_buf()));
    choose(cx, Some(internal.clone()));
    choose(cx, Some(fx.dir.path().to_path_buf()));
    assert!(original.exists());
    assert!(!outside.path().join("a.md").exists());
    assert!(!internal.join("a.md").exists());
    choose(cx, Some(folder.clone()));
    assert!(!original.exists());
    assert_eq!(std::fs::read_to_string(folder.join("a.md")).unwrap(), ALPHA);
    let files = files_panel(&fx, cx);
    files.read_with(cx, |files, _| {
        assert_eq!(
            files
                .selected_path()
                .map(pica_workspace::WorkspacePath::as_str),
            Some("notes/项目 🙂/a.md")
        );
    });
}

#[gpui::test]
fn returning_from_several_previews_keeps_the_writing_position(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let writing = open_doc(&fx, cx, "a.md");
    let editor = fx
        .view
        .read_with(cx, |view, _| view.active_editor().cloned().expect("editor"));
    cx.simulate_keystrokes(DOC_END);
    let (selections, scroll) = editor.read_with(cx, |editor, cx| {
        (editor.selections(cx), editor.scroll_anchor(cx))
    });
    fx.view.update_in(cx, |_, _, cx| {
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.files.open_gesture = pica_settings::FileOpenGesture::Preview;
            manager.save(settings, cx).expect("preview settings");
        });
    });
    let tree = fx
        .view
        .read_with(cx, |view, _| view.files().cloned().expect("file tree"));
    for file in ["c.md", "d.md"] {
        std::fs::write(fx.dir.path().join(file), "# Quick read\n").expect("preview note");
    }
    tree.update(cx, |tree, cx| tree.refresh(cx));
    for file in ["c.md", "d.md"] {
        let row = tree.read_with(cx, |tree, _| {
            tree.rows()
                .iter()
                .position(|row| row.entry.name == file)
                .expect("preview row")
        });
        tree.update(cx, |tree, cx| tree.click_row(row, cx));
        cx.run_until_parked();
    }
    render_frame(cx);
    assert_eq!(
        fx.view
            .read_with(cx, |view, cx| view.pane_tab_paths_for_test(0, cx)),
        ["a.md", "d.md"]
    );
    cx.update(|window, cx| window.click(("document-return", 0usize), cx));
    render_frame(cx);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(writing)
    );
    editor.read_with(cx, |editor, cx| {
        assert_eq!(editor.selections(cx), selections);
        assert_eq!(editor.scroll_anchor(cx), scroll);
    });
}

#[gpui::test]
fn retry_from_the_document_location_writes_only_that_document(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let first = open_doc(&fx, cx, "a.md");
    let second = open_doc(&fx, cx, "c.md");
    let path = fx.dir.path().join("a.md");
    insert(&fx, cx, first, 0, "Retained change\n");
    insert(&fx, cx, second, 0, "Unsaved second note\n");
    let mut permissions = std::fs::metadata(&path)
        .expect("note metadata")
        .permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&path, permissions).expect("make note read-only");
    assert!(!save_document(&fx, cx, first));
    assert!(dirty(&fx, cx, first));
    open_doc(&fx, cx, "a.md");
    render_frame(cx);
    assert!(cx.update(|window, _| window.try_find(("document-save-action", 0usize)).is_some()));
    make_writable(&path);
    cx.update(|window, cx| window.click(("document-save-action", 0usize), cx));
    render_frame(cx);
    assert!(
        std::fs::read_to_string(&path)
            .expect("saved note")
            .starts_with("Retained change")
    );
    assert!(!dirty(&fx, cx, first));
    assert!(dirty(&fx, cx, second));
    assert!(cx.update(|window, _| window.try_find(("document-save-action", 0usize)).is_none()));
}
