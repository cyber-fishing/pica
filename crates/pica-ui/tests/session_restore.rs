//! Restoring a workspace's panes, tabs, carets, scroll and PDF positions
//! after it is closed and opened again.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "integration tests use explicit fixtures and failures"
)]

use std::path::PathBuf;

use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use pica_buffer::{BufferOffset, SelectionSet};
use pica_settings::{PdfZoom, session_path};
use pica_ui::editor::ViewPosition;
use pica_ui::{Theme, WorkbenchView};
use pica_workspace::WorkspacePath;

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

/// A workspace folder and the (test-only) directory its sessions go to; the
/// real user data directory is never read or written.
struct Workspace {
    folder: tempfile::TempDir,
    data: tempfile::TempDir,
}

impl Workspace {
    fn new() -> Self {
        let folder = tempfile::tempdir().expect("folder");
        std::fs::create_dir(folder.path().join("笔记 本")).expect("dir");
        std::fs::write(folder.path().join("a.md"), "# Alpha\n\nHello 世界🙂 more\n").expect("a");
        std::fs::write(folder.path().join("笔记 本/日记 🙂.md"), "日记 🙂 text\n").expect("note");
        std::fs::write(folder.path().join("deck.pdf"), pdf(5)).expect("pdf");
        let long: String = (0..200)
            .map(|n| format!("Paragraph {n} 中文\n\n"))
            .collect();
        std::fs::write(folder.path().join("long.md"), long).expect("long");
        Self {
            folder,
            data: tempfile::tempdir().expect("data"),
        }
    }

    fn root(&self) -> PathBuf {
        self.folder.path().canonicalize().expect("canonical")
    }

    fn session_file(&self) -> PathBuf {
        session_path(self.data.path(), &self.root())
    }
}

/// A fresh window with session restore pointed at the workspace's data dir,
/// with the workspace opened (which restores).
fn launch<'a>(
    workspace: &Workspace,
    cx: &'a mut TestAppContext,
) -> (Entity<WorkbenchView>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("pdf_reader", true);
            settings.plugins.set_enabled("media_preview", true);
            manager
                .save(settings, cx)
                .expect("enable resource previews");
        });
        pica_ui::keymap::install(cx);
    });
    let (view, visual) = cx.add_window_view(WorkbenchView::new);
    visual.simulate_resize(size(px(1200.0), px(700.0)));
    let (root, data) = (workspace.root(), workspace.data.path().to_path_buf());
    view.update_in(visual, |view, window, cx| {
        view.enable_session_restore(data);
        view.open_folder(&root, window, cx).expect("open folder");
    });
    visual.run_until_parked();
    (view, visual)
}

fn open(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext, name: &str) {
    view.update_in(cx, |view, window, cx| view.open_named(name, window, cx))
        .expect("open");
    cx.run_until_parked();
}

fn save(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| view.save_session(cx));
}

fn names(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext, pane: usize) -> Vec<String> {
    view.read_with(cx, |view, cx| {
        let model = view.model().expect("model").read(cx);
        view.pane_tabs(pane)
            .expect("pane")
            .iter()
            .map(|doc| {
                model
                    .session()
                    .document_path(*doc)
                    .expect("path")
                    .to_string()
            })
            .collect()
    })
}

fn position(
    view: &Entity<WorkbenchView>,
    cx: &mut VisualTestContext,
    pane: usize,
    name: &str,
) -> ViewPosition {
    let editor = view.read_with(cx, |view, cx| {
        let doc = view
            .model()
            .expect("model")
            .read(cx)
            .session()
            .open_documents()
            .find_map(|(doc, path)| (path.as_str() == name).then_some(doc))
            .expect("document");
        view.editor_in_pane(pane, doc).cloned().expect("editor")
    });
    editor.read_with(cx, |editor, cx| editor.view_position(cx))
}

fn restore_position(
    view: &Entity<WorkbenchView>,
    cx: &mut VisualTestContext,
    pane: usize,
    name: &str,
    wanted: &ViewPosition,
) {
    let editor = view.read_with(cx, |view, cx| {
        let doc = view
            .model()
            .expect("model")
            .read(cx)
            .session()
            .open_documents()
            .find_map(|(doc, path)| (path.as_str() == name).then_some(doc))
            .expect("document");
        view.editor_in_pane(pane, doc).cloned().expect("editor")
    });
    editor.update(cx, |editor, cx| editor.restore_view_position(wanted, cx));
    cx.run_until_parked();
}

fn pdf_path(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext) -> WorkspacePath {
    view.read_with(cx, |view, cx| {
        view.active_pdf()
            .expect("active pdf")
            .read(cx)
            .path()
            .clone()
    })
}

fn has_unsaved_work(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext) -> bool {
    view.read_with(cx, |view, cx| {
        let model = view.model().expect("model").read(cx);
        model
            .session()
            .open_documents()
            .any(|(doc, _)| model.document(doc).is_some_and(|d| d.is_dirty()))
    })
}

fn at(offset: usize, scroll: usize) -> ViewPosition {
    ViewPosition {
        anchor: BufferOffset::new(offset),
        head: BufferOffset::new(offset),
        scroll_offset: BufferOffset::new(scroll),
        scroll_y: -4.0,
    }
}

#[gpui::test]
fn two_panes_with_tabs_carets_and_a_pdf_come_back(cx: &mut TestAppContext) {
    let workspace = Workspace::new();
    let (view, visual) = launch(&workspace, cx);
    open(&view, visual, "a.md");
    open(&view, visual, "笔记 本/日记 🙂.md");
    view.update_in(visual, |view, window, cx| view.split_right(window, cx));
    visual.run_until_parked();
    open(&view, visual, "long.md");
    open(&view, visual, "deck.pdf");
    // Byte 25 of a.md is right after the emoji.
    restore_position(&view, visual, 0, "a.md", &at(25, 0));
    let pdf = view.read_with(visual, |view, _| view.active_pdf().cloned().expect("pdf"));
    pdf.update(visual, |pdf, cx| {
        pdf.restore_view_position(
            &pica_settings::PdfPosition {
                page: 4,
                zoom: PdfZoom::Scale(1.5),
            },
            cx,
        );
    });
    visual.run_until_parked();
    view.update_in(visual, |view, window, cx| view.focus_pane(1, window, cx));
    save(&view, visual);
    visual.update(|window, _| window.remove_window());
    drop(view);

    let (view, visual) = launch(&workspace, cx);
    assert_eq!(view.read_with(visual, |view, _| view.pane_count()), 2);
    assert_eq!(
        names(&view, visual, 0),
        ["a.md", "笔记 本/日记 🙂.md"].map(String::from)
    );
    assert_eq!(
        names(&view, visual, 1),
        ["笔记 本/日记 🙂.md", "long.md"].map(String::from)
    );
    assert_eq!(
        view.read_with(visual, |view, _| view.active_pane_index()),
        Some(1)
    );
    assert_eq!(pdf_path(&view, visual).as_str(), "deck.pdf");
    let pdf = view.read_with(visual, |view, _| view.active_pdf().cloned().expect("pdf"));
    let restored = pdf.read_with(visual, |pdf, _| pdf.view_position());
    assert_eq!(restored.page, 4);
    assert_eq!(restored.zoom, PdfZoom::Scale(1.5));
    let caret = position(&view, visual, 0, "a.md");
    assert_eq!(caret.head.get(), 25);
    assert_eq!(caret.anchor, caret.head);
    assert!(!has_unsaved_work(&view, visual));
}

#[gpui::test]
fn scroll_and_selection_are_restored_per_document(cx: &mut TestAppContext) {
    let workspace = Workspace::new();
    let (view, visual) = launch(&workspace, cx);
    open(&view, visual, "long.md");
    restore_position(&view, visual, 0, "long.md", &at(1000, 1000));
    let saved = position(&view, visual, 0, "long.md");
    assert!(saved.scroll_offset.get() > 0);
    save(&view, visual);
    visual.update(|window, _| window.remove_window());
    drop(view);

    let (view, visual) = launch(&workspace, cx);
    assert_eq!(position(&view, visual, 0, "long.md"), saved);
}

#[gpui::test]
fn missing_and_shortened_files_are_handled_quietly(cx: &mut TestAppContext) {
    let workspace = Workspace::new();
    let (view, visual) = launch(&workspace, cx);
    open(&view, visual, "笔记 本/日记 🙂.md");
    open(&view, visual, "long.md");
    open(&view, visual, "a.md");
    restore_position(&view, visual, 0, "long.md", &at(3000, 3000));
    save(&view, visual);
    visual.update(|window, _| window.remove_window());
    drop(view);

    std::fs::remove_file(workspace.folder.path().join("笔记 本/日记 🙂.md")).expect("remove");
    std::fs::write(workspace.folder.path().join("long.md"), "短 🙂").expect("shorten");

    let (view, visual) = launch(&workspace, cx);
    assert_eq!(
        names(&view, visual, 0),
        ["long.md", "a.md"].map(String::from)
    );
    let clamped = position(&view, visual, 0, "long.md");
    let length = "短 🙂".len();
    assert!(clamped.head.get() <= length);
    assert!("短 🙂".is_char_boundary(clamped.head.get()));
    assert!(clamped.scroll_offset.get() <= length);
    assert!(!has_unsaved_work(&view, visual));
    let selections: SelectionSet = view.read_with(visual, |view, cx| {
        view.active_editor()
            .expect("editor")
            .read(cx)
            .selections(cx)
    });
    assert_eq!(selections.selections().len(), 1);
}

#[gpui::test]
fn a_newer_session_file_is_left_untouched_and_ignored(cx: &mut TestAppContext) {
    let workspace = Workspace::new();
    let file = workspace.session_file();
    std::fs::create_dir_all(file.parent().expect("parent")).expect("dir");
    let newer = "version = 99\nfuture = \"keep\"\n";
    std::fs::write(&file, newer).expect("write");
    let (view, visual) = launch(&workspace, cx);
    assert!(view.read_with(visual, |view, _| view.tabs().is_empty()));
    open(&view, visual, "a.md");
    save(&view, visual);
    assert_eq!(std::fs::read_to_string(&file).expect("read"), newer);
}

#[gpui::test]
fn without_a_session_directory_nothing_is_written(cx: &mut TestAppContext) {
    let workspace = Workspace::new();
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::keymap::install(cx);
    });
    let (view, visual) = cx.add_window_view(WorkbenchView::new);
    let root = workspace.root();
    view.update_in(visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open");
    });
    open(&view, visual, "a.md");
    save(&view, visual);
    assert!(
        std::fs::read_dir(workspace.data.path())
            .expect("dir")
            .next()
            .is_none()
    );
}

fn tab(path: &str) -> pica_settings::TabSession {
    pica_settings::TabSession {
        path: path.to_owned(),
        view: pica_settings::ViewPosition::Text(pica_settings::TextPosition {
            anchor: 0,
            head: 0,
            scroll_offset: 0,
            scroll_y: 0.0,
            markdown_view: None,
        }),
    }
}

fn write_session(workspace: &Workspace, tabs: Vec<pica_settings::TabSession>, active: usize) {
    let pane = pica_settings::PaneSession {
        tabs,
        active: Some(active),
    };
    pica_settings::SessionState::new(vec![pane], 0)
        .save(&workspace.session_file())
        .expect("write session");
}

#[gpui::test]
fn tab_changes_are_saved_after_the_debounce_without_an_explicit_save(cx: &mut TestAppContext) {
    let workspace = Workspace::new();
    let (view, visual) = launch(&workspace, cx);
    open(&view, visual, "a.md");
    assert!(!workspace.session_file().exists());
    visual
        .executor()
        .advance_clock(std::time::Duration::from_secs(2));
    visual.run_until_parked();
    let saved = pica_settings::SessionState::load(&workspace.session_file());
    assert_eq!(saved.panes.len(), 1);
    assert_eq!(saved.panes[0].tabs[0].path, "a.md");
}

#[gpui::test]
fn the_session_is_saved_before_another_workspace_replaces_it(cx: &mut TestAppContext) {
    let first = Workspace::new();
    let (view, visual) = launch(&first, cx);
    open(&view, visual, "long.md");
    let second = Workspace::new();
    let root = second.root();
    view.update_in(visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("switch");
    });
    visual.run_until_parked();
    let saved = pica_settings::SessionState::load(&first.session_file());
    assert_eq!(saved.panes[0].tabs[0].path, "long.md");
}

#[gpui::test]
fn a_tampered_session_cannot_open_files_outside_the_workspace(cx: &mut TestAppContext) {
    let workspace = Workspace::new();
    let outside = workspace.data.path().join("outside.md");
    std::fs::write(&outside, "secret").expect("outside");
    let data_name = workspace
        .data
        .path()
        .file_name()
        .expect("name")
        .to_string_lossy();
    write_session(
        &workspace,
        vec![
            tab(&format!("../{data_name}/outside.md")),
            tab(&outside.to_string_lossy()),
            tab("../x.md"),
            tab(""),
        ],
        0,
    );
    let (view, visual) = launch(&workspace, cx);
    assert!(view.read_with(visual, |view, _| view.tabs().is_empty()));
    assert_eq!(view.read_with(visual, |view, _| view.pane_count()), 1);
}

#[gpui::test]
fn gitignore_visibility_is_saved_without_tabs_and_scoped_to_the_workspace(cx: &mut TestAppContext) {
    let workspace = Workspace::new();
    std::fs::write(workspace.folder.path().join(".gitignore"), "ignored/\r\n").expect("ignore");
    std::fs::create_dir(workspace.folder.path().join("ignored")).expect("ignored dir");
    std::fs::write(
        workspace.folder.path().join("ignored/笔记 🙂.md"),
        "笔记\r\n",
    )
    .expect("ignored note");
    let (view, visual) = launch(&workspace, cx);
    let files = view
        .read_with(visual, |view, _| view.files().cloned())
        .expect("files");
    files.update(visual, |files, cx| files.toggle_gitignore_visibility(cx));
    assert!(files.read_with(visual, |files, _| files.show_gitignored()));
    visual
        .executor()
        .advance_clock(std::time::Duration::from_secs(2));
    visual.run_until_parked();
    let saved = pica_settings::SessionState::load(&workspace.session_file());
    assert!(saved.show_gitignored);
    assert!(saved.panes.is_empty());
    visual.update(|window, _| window.remove_window());
    drop(view);

    // No restored tabs: the Files preference must still be applied before the
    // empty-pane early return.
    let (view, visual) = launch(&workspace, cx);
    let files = view
        .read_with(visual, |view, _| view.files().cloned())
        .expect("files");
    assert!(files.read_with(visual, |files, _| files.show_gitignored()));
    assert!(files.read_with(visual, |files, _| {
        files.rows().iter().any(|row| row.entry.name == "ignored")
    }));
    assert!(view.read_with(visual, |view, _| view.tabs().is_empty()));

    let other = Workspace::new();
    let other_root = other.root();
    view.update_in(visual, |view, window, cx| {
        view.open_folder(&other_root, window, cx)
            .expect("other workspace");
    });
    visual.run_until_parked();
    let other_files = view
        .read_with(visual, |view, _| view.files().cloned())
        .expect("other files");
    assert!(!other_files.read_with(visual, |files, _| files.show_gitignored()));
    save(&view, visual);
    assert!(!pica_settings::SessionState::load(&other.session_file()).show_gitignored);
    assert!(pica_settings::SessionState::load(&workspace.session_file()).show_gitignored);
}

#[gpui::test]
fn a_huge_session_reopens_only_the_cap_around_the_active_tab(cx: &mut TestAppContext) {
    let workspace = Workspace::new();
    let files: Vec<String> = (0..40).map(|n| format!("n{n:02}.md")).collect();
    for name in &files {
        std::fs::write(workspace.folder.path().join(name), "x\n").expect("note");
    }
    write_session(&workspace, files.iter().map(|n| tab(n)).collect(), 35);
    let (view, visual) = launch(&workspace, cx);
    let open_names = names(&view, visual, 0);
    assert_eq!(open_names.len(), 30);
    assert!(open_names.contains(&"n35.md".to_owned()));
    let active = view.read_with(visual, |view, cx| {
        let doc = view.active_document().expect("active");
        view.model()
            .expect("model")
            .read(cx)
            .session()
            .document_path(doc)
            .map(ToString::to_string)
    });
    assert_eq!(active.as_deref(), Some("n35.md"));
}

#[gpui::test]
fn new_markdown_uses_the_saved_default_while_splits_and_sessions_keep_the_tab_mode(
    cx: &mut TestAppContext,
) {
    use pica_editor::ProjectionPolicy::{LiveWysiwyg, RawSource};
    let workspace = Workspace::new();
    cx.update(|cx| {
        let store = pica_settings::SettingsStore::load(workspace.data.path().join("settings.toml"));
        pica_ui::settings::SettingsManager::install(store, cx);
    });
    let (view, visual) = launch(&workspace, cx);
    let active_mode = |view: &Entity<WorkbenchView>, visual: &mut VisualTestContext| {
        view.read_with(visual, |view, cx| {
            view.active_editor()
                .expect("editor")
                .read(cx)
                .projection(cx)
        })
    };
    open(&view, visual, "a.md");
    assert_eq!(active_mode(&view, visual), LiveWysiwyg);
    visual.update(|_, cx| {
        let settings = pica_ui::settings::SettingsManager::global(cx).expect("settings");
        settings.update(cx, |manager, cx| {
            let mut next = manager.settings().clone();
            next.editor.default_markdown_view = pica_settings::MarkdownViewMode::Source;
            manager.save(next, cx).expect("save preference");
        });
    });
    assert_eq!(active_mode(&view, visual), LiveWysiwyg);
    view.update_in(visual, |view, window, cx| view.split_right(window, cx));
    assert_eq!(active_mode(&view, visual), LiveWysiwyg);
    open(&view, visual, "long.md");
    assert_eq!(active_mode(&view, visual), RawSource);
    view.update(visual, |view, cx| view.toggle_projection(cx));
    assert_eq!(active_mode(&view, visual), LiveWysiwyg);
    save(&view, visual);
    visual.update(|window, _| window.remove_window());
    let (view, visual) = launch(&workspace, cx);
    assert_eq!(active_mode(&view, visual), LiveWysiwyg);
}
