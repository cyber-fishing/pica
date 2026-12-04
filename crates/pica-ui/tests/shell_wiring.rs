//! The editor inside the workbench: keys, events, reveal, links and changes
//! made on disk behind the application's back.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "clippy's allow-*-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use std::collections::HashMap;

use gpui::{Entity, OperatingSystem, TestAppContext, VisualTestContext, px, size};
use pica_buffer::{BufferOffset, SelectionSet, TextSource};
use pica_ui::sidebar::SidebarPanel;
use pica_ui::sidebar::search::DEBOUNCE;
use pica_ui::{EditorEvent, EditorView, Theme, WorkbenchView, WorkspaceModel};
use pica_workspace::DocumentId;

/// Navigation keystrokes differ between macOS and the other platforms (#37).
const DOC_END: &str = if cfg!(target_os = "macos") {
    "cmd-down"
} else {
    "ctrl-end"
};

const WINDOW_HEIGHT: f32 = 700.0;

struct Fixture {
    dir: tempfile::TempDir,
    view: Entity<WorkbenchView>,
}

/// A document long enough that its end is far below the first screen.
fn long_note() -> String {
    let mut text = String::from("# Top\n\n");
    for i in 0..120 {
        text.push_str(&format!("paragraph number {i}\n\n"));
    }
    text.push_str("## Deep Section\n\nneedle in a 搜索 haystack\n");
    text
}

fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::create_dir_all(dir.path().join("notes")).expect("dir");
    std::fs::write(
        dir.path().join("a.md"),
        "# Alpha\n\nHello 世界\n\n## Beta\n",
    )
    .expect("a");
    std::fs::write(dir.path().join("long.md"), long_note()).expect("long");
    std::fs::write(dir.path().join("notes/二.md"), "# 二级 标题\n\nbody\n").expect("二");
    std::fs::write(dir.path().join("secret.txt"), "no").expect("txt");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("workspace_tools", true);
            settings.plugins.set_enabled("agent_review", true);
            manager.save(settings, cx).expect("enable test plugins");
        });
        pica_ui::keymap::install(cx);
    });
    let (view, visual) = cx.add_window_view(WorkbenchView::new);
    visual.simulate_resize(size(px(1000.0), px(WINDOW_HEIGHT)));
    let root = dir.path().to_path_buf();
    view.update_in(visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
    });
    visual.run_until_parked();
    (Fixture { dir, view }, visual)
}

/// Shows a sidebar panel; hidden panels defer their derived work.
fn show(fx: &Fixture, cx: &mut VisualTestContext, panel: SidebarPanel) {
    fx.view
        .update_in(cx, |view, window, cx| view.show_panel(panel, window, cx));
    cx.run_until_parked();
}

fn open(fx: &Fixture, cx: &mut VisualTestContext, name: &str) -> DocumentId {
    fx.view
        .update_in(cx, |view, window, cx| {
            view.open_file_named(name, window, cx)
        })
        .expect("open");
    cx.run_until_parked();
    active(fx, cx)
}

fn active(fx: &Fixture, cx: &mut VisualTestContext) -> DocumentId {
    fx.view
        .read_with(cx, |view, _| view.active_document())
        .expect("active document")
}

fn editor(fx: &Fixture, cx: &mut VisualTestContext) -> Entity<EditorView> {
    fx.view
        .read_with(cx, |view, _| view.active_editor().cloned())
        .expect("active editor")
}

fn model(fx: &Fixture, cx: &mut VisualTestContext) -> Entity<WorkspaceModel> {
    fx.view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model")
}

fn text(fx: &Fixture, cx: &mut VisualTestContext, doc: DocumentId) -> String {
    model(fx, cx).read_with(cx, |model, _| {
        let document = model.document(doc).expect("document");
        document
            .text()
            .slice(BufferOffset::ZERO..document.text().end())
            .into_owned()
    })
}

fn notice(fx: &Fixture, cx: &mut VisualTestContext) -> Option<String> {
    let status = fx
        .view
        .read_with(cx, |view, _| view.status().cloned())
        .expect("status");
    status.read_with(cx, |status, _| status.notice().map(str::to_owned))
}

fn head(fx: &Fixture, cx: &mut VisualTestContext) -> usize {
    let editor = editor(fx, cx);
    editor.read_with(cx, |editor, cx| editor.selections(cx).primary().head.get())
}

/// Whether the caret of the active editor is painted inside the window.
fn caret_on_screen(fx: &Fixture, cx: &mut VisualTestContext) -> bool {
    let editor = editor(fx, cx);
    let head = editor.read_with(cx, |editor, cx| editor.selections(cx).primary().head);
    editor
        .read_with(cx, |editor, _| editor.caret_bounds(head))
        .is_some_and(|bounds| bounds.top() >= px(0.0) && bounds.bottom() <= px(WINDOW_HEIGHT))
}

fn activate_window(cx: &mut VisualTestContext) {
    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
}

fn emit_link(fx: &Fixture, cx: &mut VisualTestContext, destination: &str) {
    let destination = destination.to_owned();
    editor(fx, cx).update(cx, |_, cx| {
        cx.emit(EditorEvent::LinkActivated { destination });
    });
    cx.run_until_parked();
}

#[gpui::test]
fn typing_in_the_editor_changes_the_document_and_the_status_bar(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "a.md");
    cx.simulate_keystrokes(DOC_END);
    cx.simulate_input("世x");
    assert!(text(&fx, cx, doc).ends_with(
        "## Beta
世x"
    ));
    let status = fx
        .view
        .read_with(cx, |view, _| view.status().cloned())
        .expect("status");
    let position = status
        .read_with(cx, |status, cx| status.position(cx))
        .expect("position");
    assert_eq!((position.line, position.column), (6, 3));
    assert!(model(&fx, cx).read_with(cx, |m, _| m.document(doc).is_some_and(|d| d.is_dirty())));
    assert_eq!(
        cx.window_title().as_deref(),
        Some("• a.md — ".to_owned() + &folder_name(&fx) + " — Pica").as_deref()
    );
    cx.simulate_keystrokes("secondary-z");
    assert_eq!(text(&fx, cx, doc), "# Alpha\n\nHello 世界\n\n## Beta\n");
}

fn folder_name(fx: &Fixture) -> String {
    fx.dir
        .path()
        .canonicalize()
        .expect("canonical")
        .file_name()
        .expect("name")
        .to_string_lossy()
        .into_owned()
}

#[gpui::test]
fn cmd_s_saves_what_was_typed(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "a.md");
    cx.simulate_input("new ");
    cx.simulate_keystrokes("secondary-s");
    cx.run_until_parked();
    assert!(!model(&fx, cx).read_with(cx, |m, _| m.document(doc).is_some_and(|d| d.is_dirty())));
    let disk = std::fs::read_to_string(fx.dir.path().join("a.md")).expect("read");
    assert!(disk.starts_with("new # Alpha"), "{disk}");
    assert_eq!(
        cx.window_title().as_deref(),
        Some("a.md — ".to_owned() + &folder_name(&fx) + " — Pica").as_deref()
    );
}

#[gpui::test]
fn an_outline_click_scrolls_the_heading_into_view(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    show(&fx, cx, SidebarPanel::Outline);
    open(&fx, cx, "long.md");
    let outline = fx
        .view
        .read_with(cx, |view, _| view.outline().cloned())
        .expect("outline");
    assert!(!caret_on_screen(&fx, cx) || head(&fx, cx) == 0);
    outline.update(cx, |outline, cx| outline.click_row(1, cx));
    cx.run_until_parked();
    let source = long_note();
    assert_eq!(head(&fx, cx), source.find("Deep Section").expect("heading"));
    assert!(caret_on_screen(&fx, cx));
    let stats = editor(&fx, cx).read_with(cx, |editor, _| editor.stats());
    assert!(stats.scroll_top > 500.0, "{stats:?}");
}

#[gpui::test]
fn a_search_hit_is_scrolled_into_view(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    fx.view.update_in(cx, |view, window, cx| {
        view.show_panel(SidebarPanel::Search, window, cx)
    });
    let search = fx
        .view
        .read_with(cx, |view, _| view.search().cloned())
        .expect("search");
    let field = search.read_with(cx, |search, _| search.field().clone());
    cx.update(|window, cx| {
        field.update(cx, |field, cx| {
            field.set_text("needle".to_owned(), window, cx)
        })
    });
    cx.executor().advance_clock(DEBOUNCE);
    cx.run_until_parked();
    search.update(cx, |search, cx| search.click_row(1, cx));
    cx.run_until_parked();
    assert!(text_of_active(&fx, cx).contains("needle"));
    assert!(caret_on_screen(&fx, cx));
    let stats = editor(&fx, cx).read_with(cx, |editor, _| editor.stats());
    assert!(stats.scroll_top > 500.0, "{stats:?}");
}

fn text_of_active(fx: &Fixture, cx: &mut VisualTestContext) -> String {
    let doc = active(fx, cx);
    text(fx, cx, doc)
}

#[gpui::test]
fn find_next_and_replace_scroll_to_the_match(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "long.md");
    fx.view
        .update_in(cx, |view, window, cx| view.show_find(window, cx));
    let find = fx
        .view
        .read_with(cx, |view, _| view.find_bar().cloned())
        .expect("find bar");
    let (query, replacement) = find.read_with(cx, |find, _| {
        (find.query_field().clone(), find.replacement_field().clone())
    });
    cx.update(|window, cx| {
        query.update(cx, |field, cx| {
            field.set_text("needle".to_owned(), window, cx)
        })
    });
    cx.run_until_parked();
    cx.executor().advance_clock(pica_ui::findbar::DEBOUNCE);
    cx.run_until_parked();
    assert!(caret_on_screen(&fx, cx));
    // Back to the top, then `next` brings the match into view again.
    editor(&fx, cx).update(cx, |editor, cx| {
        editor.set_selections(SelectionSet::caret(BufferOffset::ZERO), cx);
        editor.reveal(BufferOffset::ZERO, cx);
    });
    cx.run_until_parked();
    assert_eq!(head(&fx, cx), 0);
    find.update(cx, |find, cx| find.next(cx));
    cx.run_until_parked();
    assert!(caret_on_screen(&fx, cx));
    // Replace moves on to the next match; with one match it stays visible.
    cx.update(|window, cx| {
        replacement.update(cx, |field, cx| field.set_text("pin".to_owned(), window, cx))
    });
    find.update(cx, |find, cx| find.replace(cx));
    cx.run_until_parked();
    assert!(text_of_active(&fx, cx).contains("pin in a"));
}

#[gpui::test]
fn safe_urls_go_to_the_platform_and_unsafe_ones_are_refused(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "a.md");
    emit_link(&fx, cx, "https://example.com");
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com"));
    assert_eq!(notice(&fx, cx), None);
    for bad in ["javascript:alert(1)", "file:///etc/passwd"] {
        emit_link(&fx, cx, bad);
        let shown = notice(&fx, cx).expect("a refusal notice");
        assert!(shown.contains(bad), "{shown}");
    }
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com"));
}

#[gpui::test]
fn relative_links_open_tabs_and_fragments_move_the_caret(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let a = open(&fx, cx, "a.md");
    // A bare fragment moves within the current document.
    emit_link(&fx, cx, "#beta");
    assert_eq!(head(&fx, cx), "# Alpha\n\nHello 世界\n\n## ".len());
    assert_eq!(notice(&fx, cx), None);
    emit_link(&fx, cx, "#missing");
    assert!(notice(&fx, cx).expect("notice").contains("#missing"));
    // A CJK, percent-encoded path with a fragment opens a tab at the heading.
    emit_link(
        &fx,
        cx,
        "notes/%E4%BA%8C.md#%E4%BA%8C%E7%BA%A7-%E6%A0%87%E9%A2%98",
    );
    let tabs = fx.view.read_with(cx, |view, _| view.tabs().to_vec());
    assert_eq!(tabs.len(), 2);
    assert_ne!(active(&fx, cx), a);
    assert_eq!(head(&fx, cx), "# ".len());
    // Relative to the new document's folder, `..` goes back up.
    emit_link(&fx, cx, "../a.md");
    assert_eq!(active(&fx, cx), a);
    // Refusals name the destination and open nothing.
    for bad in ["../outside.md", "missing.md", "/etc/passwd"] {
        emit_link(&fx, cx, bad);
        let shown = notice(&fx, cx).expect("a refusal notice");
        assert!(shown.contains(bad), "{shown}");
        assert_eq!(fx.view.read_with(cx, |view, _| view.tabs().len()), 2);
    }
    // A listed non-Markdown link now takes the same asynchronous resource
    // route as the tree and Quick Open, then stays a raw source document.
    emit_link(&fx, cx, "secret.txt");
    let secret = active(&fx, cx);
    assert_eq!(
        model(&fx, cx)
            .read_with(cx, |model, _| {
                model
                    .session()
                    .document_path(secret)
                    .map(|path| path.as_str().to_owned())
            })
            .as_deref(),
        Some("secret.txt")
    );
    assert_eq!(
        editor(&fx, cx).read_with(cx, |editor, cx| editor.projection(cx)),
        pica_editor::ProjectionPolicy::RawSource
    );
    assert_eq!(fx.view.read_with(cx, |view, _| view.tabs().len()), 3);
    assert_eq!(cx.opened_url(), None);
}

#[gpui::test]
fn an_external_edit_reloads_a_clean_document_when_the_window_is_activated(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    show(&fx, cx, SidebarPanel::Outline);
    let a = open(&fx, cx, "a.md");
    let long = open(&fx, cx, "long.md");
    fx.view
        .update_in(cx, |view, window, cx| view.activate(a, window, cx));
    std::fs::write(fx.dir.path().join("a.md"), "# Changed outside\n").expect("external");
    activate_window(cx);
    let now = active(&fx, cx);
    assert_eq!(now, a, "a transactional reload keeps the document id");
    assert_eq!(text(&fx, cx, now), "# Changed outside\n");
    let tabs = fx.view.read_with(cx, |view, _| view.tabs().to_vec());
    assert_eq!(tabs, [now, long], "the tab keeps its place");
    assert!(
        notice(&fx, cx)
            .expect("notice")
            .contains("reloaded from disk")
    );
    let outline = fx
        .view
        .read_with(cx, |view, _| view.outline().cloned())
        .expect("outline");
    let titles: Vec<String> = outline.read_with(cx, |o, _| {
        o.rows().iter().map(|r| r.title.clone()).collect()
    });
    assert_eq!(titles, ["Changed outside"]);
    // Typing still works in the reloaded editor.
    cx.simulate_input("!");
    assert!(text(&fx, cx, now).starts_with('!'));
}

#[gpui::test]
fn an_external_edit_never_replaces_unsaved_work(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let a = open(&fx, cx, "a.md");
    cx.simulate_input("mine ");
    std::fs::write(fx.dir.path().join("a.md"), "# Theirs\n").expect("external");
    activate_window(cx);
    assert_eq!(active(&fx, cx), a);
    assert!(text(&fx, cx, a).starts_with("mine # Alpha"));
    assert!(notice(&fx, cx).expect("notice").contains("changed on disk"));
    cx.simulate_keystrokes("secondary-s");
    cx.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("a.md")).expect("read"),
        "# Theirs\n"
    );
    assert!(text(&fx, cx, a).starts_with("mine "));
}

#[gpui::test]
fn the_files_panel_refreshes_when_the_window_is_activated(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    std::fs::write(fx.dir.path().join("fresh.md"), "# new\n").expect("new file");
    activate_window(cx);
    let files = fx
        .view
        .read_with(cx, |view, _| view.files().cloned())
        .expect("files");
    let names: Vec<String> = files.read_with(cx, |f, _| {
        f.rows().iter().map(|r| r.entry.name.clone()).collect()
    });
    assert!(names.contains(&"fresh.md".to_owned()), "{names:?}");
}

#[test]
fn no_chord_is_claimed_twice() {
    for platform in [
        pica_ui::keymap::ShortcutPlatform::Mac,
        pica_ui::keymap::ShortcutPlatform::Other,
    ] {
        let os = match platform {
            pica_ui::keymap::ShortcutPlatform::Mac => OperatingSystem::Mac,
            pica_ui::keymap::ShortcutPlatform::Other => OperatingSystem::Linux,
        };
        let claimed: Vec<(String, bool, bool, bool)> = pica_ui::keymap::all_bindings_for(platform)
            .iter()
            .map(|binding| {
                let chord: Vec<String> = binding
                    .keystrokes()
                    .iter()
                    .map(|keystroke| keystroke.inner().unparse(os))
                    .collect();
                (
                    chord.join(" "),
                    binding.predicate().is_none(),
                    format!("{:?}", binding.predicate()).contains("PicaPdf"),
                    format!("{:?}", binding.predicate()).contains("PicaQuickOpen")
                        || format!("{:?}", binding.predicate()).contains("PicaCommandPalette"),
                )
            })
            .collect();
        // Only the zoom chords and the tab chord for the last tab (fit page in
        // a PDF) may be rebound in the PDF key context, and each palette owns
        // its selection chords inside its own disjoint context; the deeper
        // context wins (see `shell_menus.rs`).
        let primary = if platform == pica_ui::keymap::ShortcutPlatform::Mac {
            "cmd"
        } else {
            "ctrl"
        };
        let zoom_chords: Vec<String> = ["=", "+", "-", "0", "9"]
            .iter()
            .map(|key| format!("{primary}-{key}"))
            .collect();
        let competing: Vec<&(String, bool, bool, bool)> = claimed
            .iter()
            .filter(|(chord, _, pdf, palette)| !(*pdf && zoom_chords.contains(chord)) && !*palette)
            .collect();
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for (chord, _, _, _) in &competing {
            *counts.entry(chord).or_default() += 1;
        }
        let clashes: Vec<&str> = competing
            .iter()
            .filter(|(chord, global, _, _)| {
                *global && counts.get(chord.as_str()).copied().unwrap_or(0) > 1
            })
            .map(|(chord, _, _, _)| chord.as_str())
            .collect();
        assert!(
            clashes.is_empty(),
            "workbench chords also bound elsewhere on {platform:?}: {clashes:?}"
        );
    }
}

#[gpui::test]
fn the_find_bar_answers_typed_keys_through_the_library_input(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let mut note = String::from("# 搜索\n\n");
    for _ in 0..3 {
        note.push_str("周记 🙂 line\n\n");
    }
    std::fs::write(fx.dir.path().join("find.md"), note).expect("note");
    open(&fx, cx, "find.md");
    cx.simulate_keystrokes("secondary-f");
    cx.run_until_parked();
    assert!(fx.view.read_with(cx, |view, _| view.find_visible()));
    let find = fx
        .view
        .read_with(cx, |view, _| view.find_bar().cloned())
        .expect("find bar");
    // Typed into the focused field: each match of `周记 🙂` is found.
    cx.simulate_input("周记 🙂");
    cx.run_until_parked();
    cx.executor().advance_clock(pica_ui::findbar::DEBOUNCE);
    cx.run_until_parked();
    assert_eq!(find.read_with(cx, |find, cx| find.counts(cx)), (3, Some(1)));
    cx.simulate_keystrokes("enter");
    assert_eq!(find.read_with(cx, |find, cx| find.counts(cx)), (3, Some(2)));
    cx.simulate_keystrokes("shift-enter shift-enter");
    assert_eq!(find.read_with(cx, |find, cx| find.counts(cx)), (3, Some(3)));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!fx.view.read_with(cx, |view, _| view.find_visible()));
}
