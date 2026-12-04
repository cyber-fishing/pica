//! Hiding documents from the website through the Files panel (#231): the
//! toggle writes `.pica-site.toml` and nothing else, front matter and hidden
//! folders are explained instead, and rows carry the "not published" mark.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "clippy's allow-*-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext, px, size};
use pica_ui::action_registry::SITE_TOGGLE_VISIBILITY_ID;
use pica_ui::{FilesPanel, Theme, WorkbenchView};
use pica_workspace::{EntryKind, WorkspacePath};

use pica_ui::ToggleSiteVisibility;

const LIST: &str = ".pica-site.toml";

struct Fixture {
    dir: tempfile::TempDir,
    view: Entity<WorkbenchView>,
}

fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::create_dir_all(dir.path().join("私人 文件夹")).expect("dirs");
    std::fs::write(dir.path().join("报告 🙂.md"), "# r\n").expect("r");
    std::fs::write(dir.path().join("草稿.md"), "---\npublish: false\n---\nx\n").expect("draft");
    std::fs::write(dir.path().join("私人 文件夹/秘密.md"), "# s\n").expect("s");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("site_publishing", true);
            manager.save(settings, cx).expect("enable site publishing");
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

fn files(fx: &Fixture, cx: &mut VisualTestContext) -> Entity<FilesPanel> {
    fx.view
        .read_with(cx, |view, _| view.files().cloned())
        .expect("files")
}

fn path(files: &Entity<FilesPanel>, cx: &mut VisualTestContext, name: &str) -> WorkspacePath {
    files.read_with(cx, |files, _| {
        files
            .rows()
            .iter()
            .find(|row| row.entry.path.as_str() == name)
            .map(|row| row.entry.path.clone())
            .expect("visible row")
    })
}

fn toggle(
    files: &Entity<FilesPanel>,
    cx: &mut VisualTestContext,
    path: &WorkspacePath,
    kind: EntryKind,
) {
    files.update_in(cx, |files, window, cx| {
        files.toggle_site_visibility(path, kind, window, cx);
    });
    cx.run_until_parked();
}

fn hidden(
    files: &Entity<FilesPanel>,
    cx: &mut VisualTestContext,
    path: &WorkspacePath,
    kind: EntryKind,
) -> bool {
    files.update_in(cx, |files, _, cx| files.hidden_on_website(path, kind, cx))
}

#[gpui::test]
fn the_toggle_writes_only_the_list_and_flips_the_mark(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    let page = path(&files, cx, "报告 🙂.md");
    assert!(!hidden(&files, cx, &page, EntryKind::Markdown));

    toggle(&files, cx, &page, EntryKind::Markdown);
    assert!(hidden(&files, cx, &page, EntryKind::Markdown));
    let list = std::fs::read_to_string(fx.dir.path().join(LIST)).expect("list");
    assert_eq!(list, "hidden = [\n  \"报告 🙂.md\",\n]\n");
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("报告 🙂.md")).expect("page"),
        "# r\n",
        "the document is untouched"
    );

    toggle(&files, cx, &page, EntryKind::Markdown);
    assert!(!hidden(&files, cx, &page, EntryKind::Markdown));
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join(LIST)).expect("list"),
        "hidden = [\n]\n"
    );
}

#[gpui::test]
fn a_folder_hides_what_is_inside_and_a_child_cannot_be_shown_alone(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    let folder = path(&files, cx, "私人 文件夹");
    toggle(&files, cx, &folder, EntryKind::Directory);
    let list = std::fs::read_to_string(fx.dir.path().join(LIST)).expect("list");
    assert_eq!(list, "hidden = [\n  \"私人 文件夹/\",\n]\n");

    let at = files.read_with(cx, |files, _| {
        files
            .rows()
            .iter()
            .position(|row| row.entry.path == folder)
            .expect("row")
    });
    files.update(cx, |files, cx| files.click_row(at, cx));
    let child = path(&files, cx, "私人 文件夹/秘密.md");
    assert!(hidden(&files, cx, &child, EntryKind::Markdown));
    toggle(&files, cx, &child, EntryKind::Markdown);
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join(LIST)).expect("list"),
        list,
        "showing one child alone does nothing; a toast explains"
    );
}

#[gpui::test]
fn front_matter_hides_a_document_and_the_list_cannot_show_it(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    let draft = path(&files, cx, "草稿.md");
    assert!(hidden(&files, cx, &draft, EntryKind::Markdown));
    toggle(&files, cx, &draft, EntryKind::Markdown);
    assert!(
        !fx.dir.path().join(LIST).exists(),
        "a front matter flag is explained, not overridden"
    );
    assert!(hidden(&files, cx, &draft, EntryKind::Markdown));
}

#[gpui::test]
fn a_corrupt_list_is_never_overwritten_by_the_toggle(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    std::fs::write(fx.dir.path().join(LIST), "hidden = [").expect("corrupt");
    let files = files(&fx, cx);
    let page = path(&files, cx, "报告 🙂.md");
    toggle(&files, cx, &page, EntryKind::Markdown);
    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join(LIST)).expect("list"),
        "hidden = ["
    );
    assert!(files.read_with(cx, |files, _| files.error().is_some()));
}

#[gpui::test]
fn a_corrupt_list_is_shown_as_an_error_not_as_everything_published(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    assert!(files.read_with(cx, |files, _| files.site_config_error().is_none()));
    std::fs::write(fx.dir.path().join(LIST), "hidden = [").expect("corrupt");
    files.update(cx, |files, cx| files.refresh(cx));
    assert!(files.read_with(cx, |files, _| files.site_config_error().is_some()));
    std::fs::write(fx.dir.path().join(LIST), "hidden = []\n").expect("fixed");
    files.update(cx, |files, cx| files.refresh(cx));
    assert!(files.read_with(cx, |files, _| files.site_config_error().is_none()));
}

#[gpui::test]
fn unclear_front_matter_marks_a_document_as_not_published(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    std::fs::write(
        fx.dir.path().join("不清.md"),
        "---\npublish: maybe\n---\nx\n",
    )
    .expect("page");
    let files = files(&fx, cx);
    files.update(cx, |files, cx| files.refresh(cx));
    let page = path(&files, cx, "不清.md");
    assert!(hidden(&files, cx, &page, EntryKind::Markdown));
}

#[gpui::test]
fn the_command_hides_and_shows_the_active_document_without_editing_it(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    fx.view
        .update_in(cx, |view, window, cx| {
            view.open_file_named("报告 🙂.md", window, cx)
        })
        .expect("open");
    cx.run_until_parked();
    let dirty = |fx: &Fixture, cx: &mut VisualTestContext| {
        fx.view.read_with(cx, |view, cx| {
            let id = view.active_document().expect("document");
            view.model()
                .expect("model")
                .read(cx)
                .document(id)
                .expect("doc")
                .is_dirty()
        })
    };
    for expected in ["hidden = [\n  \"报告 🙂.md\",\n]\n", "hidden = [\n]\n"] {
        cx.update(|window, cx| window.dispatch_action(Box::new(ToggleSiteVisibility), cx));
        cx.run_until_parked();
        let list = std::fs::read_to_string(fx.dir.path().join(LIST)).expect("list");
        assert_eq!(list, expected);
        assert!(
            !dirty(&fx, cx),
            "the document and its undo history are untouched"
        );
    }
}

#[test]
fn the_command_is_in_the_registry_for_markdown_documents() {
    let descriptor = pica_ui::action_registry::registry()
        .descriptor(SITE_TOGGLE_VISIBILITY_ID)
        .expect("registered");
    assert_eq!(descriptor.id(), SITE_TOGGLE_VISIBILITY_ID);
}
