//! Hidden sidebar panels do no derived work, and stale searches stop and
//! re-debounce instead of rescanning at once (#122, #131).

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy's allow-*-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext, px, size};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_ui::sidebar::search::DEBOUNCE;
use pica_ui::sidebar::{SearchRow, SidebarPanel};
use pica_ui::{Theme, WorkbenchView, WorkspaceModel};
use pica_workspace::DocumentId;

const ALPHA: &str = "# Alpha\n\nHello 世界 world\n\n## Beta\n";
const NOTES: &str = "# 笔记 🙂\n\n搜索词 here and 搜索词 again\n";

struct Fixture {
    _dir: tempfile::TempDir,
    view: Entity<WorkbenchView>,
}

fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("a.md"), ALPHA).expect("a");
    std::fs::write(dir.path().join("笔记 b.md"), NOTES).expect("b");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        let manager = pica_ui::SettingsManager::ensure(cx);
        manager.update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("git", true);
            settings.plugins.set_enabled("agent_review", true);
            settings.plugins.set_enabled("workspace_tools", true);
            settings.plugins.set_enabled("markdown_checks", true);
            settings.files.auto_save = pica_settings::AutoSaveMode::Off;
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
    (Fixture { _dir: dir, view }, visual)
}

fn model(fx: &Fixture, cx: &mut VisualTestContext) -> Entity<WorkspaceModel> {
    fx.view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model")
}

fn open(fx: &Fixture, cx: &mut VisualTestContext, name: &str) -> DocumentId {
    let files = fx
        .view
        .read_with(cx, |view, _| view.files().cloned())
        .expect("files");
    let index = files
        .read_with(cx, |files, _| {
            files.rows().iter().position(|row| row.entry.name == name)
        })
        .expect("row");
    files.update(cx, |files, cx| files.click_row(index, cx));
    cx.run_until_parked();
    fx.view
        .read_with(cx, |view, _| view.active_document())
        .expect("active document")
}

/// Commits an insertion without letting the executor run afterwards.
fn edit(fx: &Fixture, cx: &mut VisualTestContext, doc: DocumentId, at: usize, text: &str) {
    let at = BufferOffset::new(at);
    model(fx, cx).update(cx, |model, cx| {
        model.update_document(doc, cx, |document| {
            let transaction = Transaction::new(vec![TextEdit::replace(at..at, text)]);
            document
                .commit(None, &transaction, None, Timestamp::from_millis(1))
                .expect("commit");
        });
    });
}

fn show(fx: &Fixture, cx: &mut VisualTestContext, panel: SidebarPanel) {
    fx.view
        .update_in(cx, |view, window, cx| view.show_panel(panel, window, cx));
    cx.run_until_parked();
}

#[gpui::test]
fn a_hidden_outline_skips_rebuilds_and_catches_up_once_when_shown(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "a.md");
    let outline = fx
        .view
        .read_with(cx, |view, _| view.outline().cloned())
        .expect("outline");
    let before = outline.read_with(cx, |outline, _| outline.rebuilds());

    for step in 0..5 {
        edit(&fx, cx, doc, ALPHA.len(), &format!("\n### Edit {step}\n"));
        cx.run_until_parked();
    }
    assert_eq!(
        outline.read_with(cx, |outline, _| outline.rebuilds()),
        before,
        "a hidden outline must not rebuild"
    );

    show(&fx, cx, SidebarPanel::Outline);
    assert_eq!(
        outline.read_with(cx, |outline, _| outline.rebuilds()),
        before + 1,
        "showing it catches up exactly once"
    );
    let titles: Vec<String> = outline.read_with(cx, |outline, _| {
        outline.rows().iter().map(|row| row.title.clone()).collect()
    });
    assert_eq!(titles.len(), 7, "{titles:?}");

    edit(&fx, cx, doc, ALPHA.len(), "\n#### Live\n");
    cx.run_until_parked();
    assert_eq!(
        outline.read_with(cx, |outline, _| outline.rebuilds()),
        before + 2,
        "a visible outline follows edits"
    );
}

#[gpui::test]
fn hidden_problems_and_review_wait_but_the_badge_stays_right(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "a.md");
    let problems = fx
        .view
        .read_with(cx, |view, _| view.problems().cloned())
        .expect("problems");
    let before = problems.read_with(cx, |problems, _| problems.rebuilds());

    edit(&fx, cx, doc, ALPHA.len(), "\n```rust\nfn main() {}\n");
    cx.run_until_parked();
    assert_eq!(
        problems.read_with(cx, |problems, _| problems.rebuilds()),
        before
    );
    let badge = problems.update(cx, |problems, cx| problems.badge_count(cx));
    assert!(badge >= 1, "the unclosed fence still counts: {badge}");

    show(&fx, cx, SidebarPanel::Problems);
    assert_eq!(
        problems.read_with(cx, |problems, _| problems.rows().len()),
        badge
    );
    assert_eq!(
        problems.read_with(cx, |problems, _| problems.rebuilds()),
        before + 1
    );
}

#[gpui::test]
fn collapsing_the_sidebar_hides_the_visible_panel(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "a.md");
    show(&fx, cx, SidebarPanel::Outline);
    let outline = fx
        .view
        .read_with(cx, |view, _| view.outline().cloned())
        .expect("outline");
    let before = outline.read_with(cx, |outline, _| outline.rebuilds());
    fx.view
        .update_in(cx, |view, window, cx| view.toggle_sidebar(window, cx));
    cx.run_until_parked();
    edit(&fx, cx, doc, ALPHA.len(), "\n### Hidden\n");
    cx.run_until_parked();
    assert_eq!(
        outline.read_with(cx, |outline, _| outline.rebuilds()),
        before
    );
    fx.view
        .update_in(cx, |view, window, cx| view.toggle_sidebar(window, cx));
    cx.run_until_parked();
    assert_eq!(
        outline.read_with(cx, |outline, _| outline.rebuilds()),
        before + 1
    );
}

fn search_for(fx: &Fixture, cx: &mut VisualTestContext, pattern: &str) {
    show(fx, cx, SidebarPanel::Search);
    let search = fx
        .view
        .read_with(cx, |view, _| view.search().cloned())
        .expect("search");
    let field = search.read_with(cx, |search, _| search.field().clone());
    cx.update(|window, cx| {
        field.update(cx, |field, cx| {
            field.set_text(pattern.to_owned(), window, cx)
        });
    });
}

#[gpui::test]
fn typing_cancels_the_running_scan_and_only_the_latest_query_publishes(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let search = {
        search_for(&fx, cx, "Hello");
        fx.view
            .read_with(cx, |view, _| view.search().cloned())
            .expect("search")
    };
    search.update(cx, |search, cx| search.run(cx));
    assert!(search.read_with(cx, |search, _| search.is_scanning()));

    search_for(&fx, cx, "搜索词");
    assert!(
        !search.read_with(cx, |search, _| search.is_scanning()),
        "the older scan is told to stop as soon as the query changes"
    );
    cx.run_until_parked();
    cx.executor().advance_clock(DEBOUNCE);
    cx.run_until_parked();
    let rows = search.read_with(cx, |search, _| search.rows().to_vec());
    assert_eq!(rows.len(), 3, "{rows:?}");
    let SearchRow::Hit { preview, .. } = &rows[1] else {
        panic!("a hit row");
    };
    assert_eq!(&preview.text[preview.highlight.clone()], "搜索词");
}

#[gpui::test]
fn a_stale_open_revision_waits_for_a_fresh_debounce(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "a.md");
    search_for(&fx, cx, "Hello");
    let search = fx
        .view
        .read_with(cx, |view, _| view.search().cloned())
        .expect("search");
    search.update(cx, |search, cx| search.run(cx));
    // The open document changes while the scan is in flight.
    edit(&fx, cx, doc, 0, "Hello first\n");
    cx.run_until_parked();
    assert!(
        search.read_with(cx, |search, _| search.rows().is_empty()),
        "the stale result is not published and no tight rescan ran"
    );
    cx.executor().advance_clock(DEBOUNCE);
    cx.run_until_parked();
    let hits = search.read_with(cx, |search, _| {
        search
            .rows()
            .iter()
            .filter(|row| matches!(row, SearchRow::Hit { .. }))
            .count()
    });
    assert_eq!(hits, 2);
}
