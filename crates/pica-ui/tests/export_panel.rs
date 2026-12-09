//! The export panel driven through the workbench with a fake export
//! environment: no test here starts a process or needs Pandoc or Typst.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "clippy's allow-*-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gpui::{
    AppContext as _, ElementId, Entity, Modifiers, TestAppContext, VisualTestContext, px, size,
};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use pica_buffer::{Revision, TextEdit, Timestamp, Transaction};
use pica_export::{
    ExportEnvironment, ExportError, ExportFormat, ExportRequest, ReadyRuntime, RuntimeStatus,
};
use pica_ui::components::{CONFIRM_BUTTON, close_dialog, has_dialog, toast_count};
use pica_ui::export::{Blocker, Check, ExportPanel, Failure, Run, Unavailable};
use pica_ui::keymap::ExportDocument;
use pica_ui::{SettingsManager, Theme, WorkbenchView};

const PRIMARY: &str = if cfg!(target_os = "macos") {
    "cmd"
} else {
    "ctrl"
};

#[derive(Clone, Copy)]
enum Machine {
    Missing,
    Corrupt,
    Incompatible,
    Ready,
}

/// A runtime that does not exist: it answers as told and "converts" by
/// writing the JSON AST it was given to the output.
struct FakeEnvironment {
    machine: Mutex<Machine>,
    failure: Mutex<Option<ExportError>>,
    runs: Mutex<Vec<PathBuf>>,
    /// How many times Retry asked for a fresh verification.
    rechecks: Mutex<usize>,
}

impl FakeEnvironment {
    fn new(machine: Machine) -> Arc<Self> {
        Arc::new(Self {
            machine: Mutex::new(machine),
            failure: Mutex::new(None),
            runs: Mutex::new(Vec::new()),
            rechecks: Mutex::new(0),
        })
    }

    fn set(&self, machine: Machine) {
        *self.machine.lock().unwrap() = machine;
    }

    fn runs(&self) -> usize {
        self.runs.lock().unwrap().len()
    }

    fn rechecks(&self) -> usize {
        *self.rechecks.lock().unwrap()
    }

    fn current(&self) -> RuntimeStatus {
        match *self.machine.lock().unwrap() {
            Machine::Missing => RuntimeStatus::Missing {
                what: "bin/pandoc".to_owned(),
            },
            Machine::Corrupt => RuntimeStatus::Corrupt {
                what: "fonts/Noto.otf does not match its digest".to_owned(),
            },
            Machine::Incompatible => RuntimeStatus::Incompatible {
                what: "pandoc 3.1.9 (this Pica needs 3.14)".to_owned(),
            },
            Machine::Ready => RuntimeStatus::Ready(ReadyRuntime::for_tests("/opt/export-runtime")),
        }
    }
}

impl ExportEnvironment for FakeEnvironment {
    fn status(&self) -> RuntimeStatus {
        self.current()
    }

    fn recheck(&self) -> RuntimeStatus {
        *self.rechecks.lock().unwrap() += 1;
        self.current()
    }

    fn run(&self, _: &ReadyRuntime, request: &ExportRequest<'_>) -> Result<(), ExportError> {
        if let Some(error) = self.failure.lock().unwrap().take() {
            return Err(error);
        }
        self.runs.lock().unwrap().push(request.output.to_path_buf());
        std::fs::write(request.output, request.document.to_json()).expect("fake output");
        Ok(())
    }
}

/// The UI locale is process-global and one test switches it to Chinese, so
/// every fixture holds this lock for the whole test.
static LOCALE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Fixture {
    _locale: std::sync::MutexGuard<'static, ()>,
    /// The canonical workspace root (the workspace resolves symlinks).
    root: PathBuf,
    _dir: tempfile::TempDir,
    view: Entity<WorkbenchView>,
    environment: Arc<FakeEnvironment>,
}

const NOTE: &str = "笔记 📝.md";
const SECOND: &str = "第二 篇.md";

fn fixture(cx: &mut TestAppContext, machine: Machine) -> (Fixture, &mut VisualTestContext) {
    let locale = LOCALE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join(NOTE), "# 标题\n\n正文\n").expect("note");
    std::fs::write(dir.path().join(SECOND), "# 第二\n").expect("second note");
    std::fs::write(dir.path().join("reference.pdf"), "%PDF-1.4\n%%EOF\n").expect("pdf");
    std::fs::write(dir.path().join("plain.txt"), "not Markdown").expect("text");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("agent_review", true);
            settings.plugins.set_enabled("git", true);
            settings.plugins.set_enabled("document_export", true);
            settings.plugins.set_enabled("site_publishing", true);
            settings.plugins.set_enabled("pdf_reader", true);
            settings.plugins.set_enabled("media_preview", true);
            manager.save(settings, cx).expect("enable document export");
        });
        pica_ui::keymap::install(cx);
        pica_ui::shell::install_app_actions(cx);
    });
    let fake = FakeEnvironment::new(machine);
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
    let root = dir.path().canonicalize().expect("canonical root");
    let root_copy = root.clone();
    let environment = fake.clone();
    view.update_in(visual, |view, window, cx| {
        view.set_export_environment(environment);
        view.open_folder(&root, window, cx).expect("open folder");
    });
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();
    (
        Fixture {
            _locale: locale,
            root: root_copy,
            _dir: dir,
            view,
            environment: fake,
        },
        visual,
    )
}

fn settle(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    cx.run_until_parked();
}

fn open_note(fx: &Fixture, cx: &mut VisualTestContext) {
    fx.view
        .update_in(cx, |view, window, cx| {
            view.open_file_named(NOTE, window, cx)
        })
        .expect("open note");
    settle(cx);
}

fn open_panel(fx: &Fixture, cx: &mut VisualTestContext) -> Entity<ExportPanel> {
    cx.dispatch_action(ExportDocument);
    settle(cx);
    fx.view
        .read_with(cx, |view, _| view.export_panel().cloned())
        .expect("the export panel is open")
}

fn panel_open(fx: &Fixture, cx: &mut VisualTestContext) -> bool {
    fx.view
        .read_with(cx, |view, _| view.export_panel().is_some())
}

fn set_plugin_enabled(fx: &Fixture, cx: &mut VisualTestContext, id: &str, enabled: bool) {
    let manager = fx
        .view
        .read_with(cx, |view, _| view.settings_manager().clone());
    manager.update(cx, |manager, cx| {
        let mut settings = manager.settings().clone();
        settings.plugins.set_enabled(id, enabled);
        manager.save(settings, cx).expect("save plugin preference");
    });
}

fn start(panel: &Entity<ExportPanel>, cx: &mut VisualTestContext) {
    panel.update_in(cx, |panel, window, cx| panel.start_export(window, cx));
}

fn edit(fx: &Fixture, text: &str, stamp: u64, cx: &mut VisualTestContext) -> Revision {
    let (model, doc) = fx.view.read_with(cx, |view, _| {
        (
            view.model().cloned().expect("model"),
            view.active_document().expect("active document"),
        )
    });
    model.update(cx, |model, cx| {
        model
            .update_document(doc, cx, |document| {
                document
                    .commit(
                        None,
                        &Transaction::new(vec![TextEdit::insert(document.text().end(), text)]),
                        None,
                        Timestamp::from_millis(stamp),
                    )
                    .expect("commit");
                document.revision()
            })
            .expect("edit")
    })
}

fn default_output(fx: &Fixture) -> PathBuf {
    fx.root.join("笔记 📝.html")
}

fn run_of(panel: &Entity<ExportPanel>, cx: &mut VisualTestContext) -> Run {
    panel.read_with(cx, |panel, _| panel.run().clone())
}

fn blocker(panel: &Entity<ExportPanel>, cx: &mut VisualTestContext) -> Option<Blocker> {
    panel.read_with(cx, |panel, _| panel.blocker())
}

fn output(panel: &Entity<ExportPanel>, cx: &mut VisualTestContext) -> PathBuf {
    panel.read_with(cx, |panel, _| panel.output().to_path_buf())
}

fn menu_labels(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|window, _| {
        window
            .find_all_by_role(gpui::Role::MenuItem)
            .iter()
            .filter_map(|item| item.label().map(str::to_owned))
            .collect()
    })
}

fn click_menu_item(label: &str, cx: &mut VisualTestContext) {
    let point = cx.update(|window, _| window.find_by_label(label).bounds().center());
    cx.simulate_click(point, Modifiers::default());
    settle(cx);
}

fn file_row(fx: &Fixture, cx: &mut VisualTestContext, name: &str) -> usize {
    let files = fx
        .view
        .read_with(cx, |view, _| view.files().cloned())
        .expect("files panel");
    files.read_with(cx, |files, _| {
        files
            .rows()
            .iter()
            .position(|row| row.entry.name == name)
            .expect("file row is listed")
    })
}

fn export_from_file_tree(fx: &Fixture, cx: &mut VisualTestContext, name: &str) {
    let index = file_row(fx, cx, name);
    cx.update(|window, cx| window.right_click(("file-row", index), cx));
    settle(cx);
    click_menu_item("Export…", cx);
}

fn tab_id(pane: usize, index: usize) -> (ElementId, String) {
    (ElementId::from(("tab", pane)), index.to_string())
}

#[gpui::test]
fn the_visible_export_button_has_a_full_toolbar_target_and_chinese_name(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    cx.update(|_, cx| {
        pica_ui::i18n::set_locale("zh-CN", cx);
    });
    settle(cx);
    let target = cx.update(|window, _| {
        let target = window.find(("export-document", 0usize));
        assert_eq!(target.bounds().size, size(px(32.0), px(32.0)));
        assert_eq!(target.role(), Some(gpui::Role::Button));
        assert_eq!(target.label(), Some("导出当前文档"));
        assert_eq!(target.description(), Some("导出当前文档"));
        target.bounds()
    });
    cx.update(|_, cx| {
        pica_ui::i18n::set_locale("en", cx);
    });
    settle(cx);
    assert_eq!(
        cx.update(|window, _| {
            window
                .find(("export-document", 0usize))
                .label()
                .map(str::to_owned)
        }),
        Some("Export current document".to_owned())
    );

    // The glyph is smaller than this target; its top-left edge must still work.
    cx.simulate_click(
        target.origin + gpui::point(px(1.0), px(1.0)),
        Modifiers::default(),
    );
    settle(cx);
    let panel = fx
        .view
        .read_with(cx, |view, _| view.export_panel().cloned())
        .expect("the visible button opens the export panel");
    assert_eq!(output(&panel, cx), default_output(&fx));
}

#[gpui::test]
fn the_visible_button_in_an_inactive_split_exports_that_panes_document(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    fx.view
        .update_in(cx, |view, window, cx| view.split_right(window, cx));
    fx.view
        .update_in(cx, |view, window, cx| {
            view.open_file_named(SECOND, window, cx)
        })
        .expect("open second in the active right pane");
    settle(cx);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_pane_index()),
        Some(1)
    );

    cx.update(|window, cx| window.click(("export-document", 0usize), cx));
    settle(cx);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_pane_index()),
        Some(0)
    );
    let panel = fx
        .view
        .read_with(cx, |view, _| view.export_panel().cloned())
        .expect("the inactive pane's visible button opens export");
    assert_eq!(output(&panel, cx), default_output(&fx));
}

#[gpui::test]
fn the_keyboard_shortcut_opens_export_without_pointer_input(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    cx.simulate_keystrokes("secondary-shift-e");
    settle(cx);
    let panel = fx
        .view
        .read_with(cx, |view, _| view.export_panel().cloned())
        .expect("Cmd/Ctrl+Shift+E opens export from the editor");
    assert_eq!(output(&panel, cx), default_output(&fx));
}

#[gpui::test]
fn the_pane_overflow_exports_its_current_document(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    cx.update(|window, cx| window.click(("tab-overflow", 0usize), cx));
    settle(cx);
    let labels = menu_labels(cx);
    assert!(labels.iter().any(|label| label == "Export…"));
    assert!(labels.iter().any(|label| label == NOTE));
    click_menu_item("Export…", cx);
    let panel = fx
        .view
        .read_with(cx, |view, _| view.export_panel().cloned())
        .expect("overflow export opens the panel");
    assert_eq!(output(&panel, cx), default_output(&fx));
}

#[gpui::test]
fn a_tab_context_export_targets_the_clicked_tab_in_an_inactive_pane(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    fx.view
        .update_in(cx, |view, window, cx| {
            view.open_file_named(SECOND, window, cx)
        })
        .expect("open second");
    fx.view
        .update_in(cx, |view, window, cx| view.split_right(window, cx));
    settle(cx);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_pane_index()),
        Some(1)
    );

    // Pane 0 has NOTE at index 0 and SECOND active at index 1. Pane 1 is the
    // active pane. The entry must bind NOTE, not either active-tab fallback.
    cx.update(|window, cx| window.right_click(tab_id(0, 0), cx));
    settle(cx);
    assert!(menu_labels(cx).iter().any(|label| label == "Export…"));
    click_menu_item("Export…", cx);

    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_pane_index()),
        Some(0)
    );
    assert_eq!(
        fx.view.read_with(cx, |view, cx| {
            let doc = view.active_document().expect("active document");
            view.model()
                .expect("model")
                .read(cx)
                .session()
                .document_path(doc)
                .expect("path")
                .to_string()
        }),
        NOTE
    );
    let panel = fx
        .view
        .read_with(cx, |view, _| view.export_panel().cloned())
        .expect("tab export opens the panel");
    assert_eq!(output(&panel, cx), default_output(&fx));
}

#[gpui::test]
fn command_palette_export_re_resolves_and_freezes_only_at_background_start(
    cx: &mut TestAppContext,
) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    cx.simulate_keystrokes(&format!("{PRIMARY}-shift-p"));
    settle(cx);
    cx.simulate_input("Export");
    let captured = edit(&fx, "命令面板打开后的未保存修订\n", 31, cx);
    assert!(
        fx.view
            .read_with(cx, |view, _| view.command_palette().is_some()),
        "headless edits do not close or retarget the open palette"
    );
    cx.simulate_keystrokes("enter");
    settle(cx);
    let panel = fx
        .view
        .read_with(cx, |view, _| view.export_panel().cloned())
        .expect("palette export opens the panel");
    start(&panel, cx);
    edit(&fx, "开始导出后的另一笔编辑\n", 32, cx);
    settle(cx);
    let Run::Succeeded(report) = run_of(&panel, cx) else {
        panic!("palette export should succeed");
    };
    assert_eq!(report.revision, captured);
    let exported = std::fs::read_to_string(default_output(&fx)).expect("export output");
    assert!(exported.contains("命令面板打开后的未保存修订"));
    assert!(!exported.contains("开始导出后的另一笔编辑"));
}

#[gpui::test]
fn file_tree_export_reuses_open_buffers_and_opens_the_exact_unopened_file(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let captured = edit(&fx, "文件树入口的未保存修订\n", 11, cx);

    // NOTE is already open and dirty. The entry must export its in-memory
    // revision, rather than introducing a disk-only exporter.
    export_from_file_tree(&fx, cx, NOTE);
    let panel = fx
        .view
        .read_with(cx, |view, _| view.export_panel().cloned())
        .expect("file export opens the panel");
    assert_eq!(output(&panel, cx), default_output(&fx));
    start(&panel, cx);
    settle(cx);
    let Run::Succeeded(report) = run_of(&panel, cx) else {
        panic!("the file-tree export should succeed");
    };
    assert_eq!(report.revision, captured);
    assert!(
        std::fs::read_to_string(default_output(&fx))
            .expect("export output")
            .contains("文件树入口的未保存修订")
    );

    // SECOND has never been opened. Its context entry opens it through the
    // workspace and retargets the same panel to that exact document.
    export_from_file_tree(&fx, cx, SECOND);
    assert_eq!(
        fx.view.read_with(cx, |view, cx| {
            let doc = view.active_document().expect("active document");
            view.model()
                .expect("model")
                .read(cx)
                .session()
                .document_path(doc)
                .expect("path")
                .to_string()
        }),
        SECOND
    );
    assert_eq!(output(&panel, cx), fx.root.join("第二 篇.html"));
}

#[gpui::test]
fn non_markdown_file_tree_entries_have_no_export_item(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    let index = file_row(&fx, cx, "plain.txt");
    cx.update(|window, cx| window.right_click(("file-row", index), cx));
    settle(cx);
    let labels = menu_labels(cx);
    assert!(!labels.is_empty());
    assert!(!labels.iter().any(|label| label == "Export…"));
}

#[gpui::test]
fn pdf_and_settings_hide_the_direct_entry_but_overflow_explains_the_target(
    cx: &mut TestAppContext,
) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    fx.view
        .update_in(cx, |view, window, cx| {
            view.open_named("reference.pdf", window, cx)
        })
        .expect("open PDF");
    settle(cx);
    assert!(cx.update(|window, _| window.try_find(("export-document", 0usize)).is_none()));
    cx.update(|window, cx| window.right_click(tab_id(0, 1), cx));
    settle(cx);
    assert!(!menu_labels(cx).iter().any(|label| label == "Export…"));
    cx.update(|window, cx| window.press("escape", cx));
    settle(cx);

    cx.update(|window, cx| window.click(("tab-overflow", 0usize), cx));
    settle(cx);
    click_menu_item("Export…", cx);
    let panel = fx
        .view
        .read_with(cx, |view, _| view.export_panel().cloned())
        .expect("the overflow can explain a PDF target");
    assert_eq!(blocker(&panel, cx), Some(Blocker::Target(Unavailable::Pdf)));

    fx.view
        .update_in(cx, |view, window, cx| view.open_settings(window, cx));
    settle(cx);
    assert!(cx.update(|window, _| window.try_find(("export-document", 0usize)).is_none()));
    cx.update(|window, cx| window.right_click(tab_id(0, 2), cx));
    settle(cx);
    assert!(!menu_labels(cx).iter().any(|label| label == "Export…"));
    cx.update(|window, cx| window.press("escape", cx));
    settle(cx);
    cx.update(|window, cx| window.click(("tab-overflow", 0usize), cx));
    settle(cx);
    click_menu_item("Export…", cx);
    assert_eq!(
        blocker(&panel, cx),
        Some(Blocker::Target(Unavailable::Settings))
    );
}

#[gpui::test]
fn the_menu_action_opens_the_panel_even_without_a_document(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    let panel = open_panel(&fx, cx);
    assert_eq!(
        blocker(&panel, cx),
        Some(Blocker::Target(Unavailable::NoDocument))
    );

    open_note(&fx, cx);

    assert_eq!(blocker(&panel, cx), None);
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.output().to_path_buf()),
        default_output(&fx)
    );
}

#[gpui::test]
fn settings_cannot_be_exported_and_say_why(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let panel = open_panel(&fx, cx);
    assert_eq!(blocker(&panel, cx), None);

    fx.view
        .update_in(cx, |view, window, cx| view.open_settings(window, cx));
    settle(cx);

    assert_eq!(
        blocker(&panel, cx),
        Some(Blocker::Target(Unavailable::Settings))
    );
}

#[gpui::test]
fn the_runtime_status_follows_the_machine_and_retry_verifies_again(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Missing);
    open_note(&fx, cx);
    let panel = open_panel(&fx, cx);
    let check = |cx: &mut VisualTestContext| panel.read_with(cx, |panel, _| panel.check().clone());
    assert!(matches!(
        check(cx),
        Check::Done(RuntimeStatus::Missing { .. })
    ));
    assert_eq!(blocker(&panel, cx), Some(Blocker::Runtime));
    assert_eq!(fx.environment.rechecks(), 0, "opening reuses the cache");
    assert!(cx.debug_bounds("export-runtime-status").is_none());

    for machine in [Machine::Corrupt, Machine::Incompatible] {
        fx.environment.set(machine);
        panel.update_in(cx, |panel, window, cx| panel.recheck(window, cx));
        assert_eq!(check(cx), Check::Checking);
        settle(cx);
        let Check::Done(status) = check(cx) else {
            panic!("the check finished");
        };
        assert!(status.problem().is_some(), "{status:?}");
        assert_eq!(blocker(&panel, cx), Some(Blocker::Runtime));
    }
    assert_eq!(fx.environment.rechecks(), 2);

    fx.environment.set(Machine::Ready);
    panel.update_in(cx, |panel, window, cx| panel.recheck(window, cx));
    settle(cx);
    assert!(panel.read_with(cx, |panel, _| panel.ready().is_some()));
    assert_eq!(blocker(&panel, cx), None);
}

#[gpui::test]
fn an_unusable_runtime_offers_retry_and_reinstall_only(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Corrupt);
    open_note(&fx, cx);
    open_panel(&fx, cx);
    settle(cx);
    assert!(cx.debug_bounds("export-runtime-status").is_none());
    cx.update(|window, cx| window.click("export-runtime-settings", cx));
    settle(cx);
    assert!(!panel_open(&fx, cx));
    assert!(cx.debug_bounds("export-runtime-status").is_some());
    let before = fx.environment.rechecks();
    cx.update(|window, cx| window.click("export-recheck", cx));
    settle(cx);
    assert_eq!(fx.environment.rechecks(), before + 1);
    // No way to point Pica at another Pandoc, or to fetch one.
    for control in [
        "export-choose-pandoc",
        "export-install",
        "export-pandoc-location",
        "export-pandoc-settings-error",
    ] {
        assert!(cx.debug_bounds(control).is_none(), "{control}");
    }
}

#[gpui::test]
fn options_follow_the_format(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let panel = open_panel(&fx, cx);
    let controls = |cx: &mut VisualTestContext| panel.read_with(cx, |panel, _| panel.controls());

    let html = controls(cx);
    assert!(html.standalone && html.embed_resources);

    panel.update_in(cx, |panel, window, cx| {
        panel.set_format(ExportFormat::Pdf, window, cx);
    });
    let pdf = controls(cx);
    assert!(!pdf.standalone && !pdf.embed_resources);
    assert_eq!(blocker(&panel, cx), None, "PDF needs no engine choice");
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.output().to_path_buf()),
        fx.root.join("笔记 📝.pdf")
    );

    panel.update_in(cx, |panel, window, cx| {
        panel.set_format(ExportFormat::Docx, window, cx);
    });
    let docx = controls(cx);
    assert!(!docx.standalone && !docx.embed_resources);
    assert_eq!(blocker(&panel, cx), None);
}

#[gpui::test]
fn pdf_is_exportable_with_the_bundled_runtime(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let panel = open_panel(&fx, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.set_format(ExportFormat::Pdf, window, cx);
    });
    assert_eq!(blocker(&panel, cx), None);
    start(&panel, cx);
    settle(cx);
    assert!(matches!(run_of(&panel, cx), Run::Succeeded(_)));
    assert!(fx.root.join("笔记 📝.pdf").exists());
}

#[gpui::test]
fn cjk_emphasis_reaches_export_through_the_default_workspace_dialect(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    std::fs::write(fx.root.join(NOTE), "这是**内容（括号）**后面\n").expect("CJK note");
    open_note(&fx, cx);
    let panel = open_panel(&fx, cx);

    start(&panel, cx);
    settle(cx);

    let written = std::fs::read_to_string(default_output(&fx)).expect("export output");
    assert!(written.contains("\"Strong\""), "{written}");
    assert!(written.contains("内容（括号）"), "{written}");
}

#[gpui::test]
fn the_exported_revision_is_the_one_captured_while_editing_goes_on(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let captured = edit(&fx, "未保存的段落\n", 1, cx);
    let panel = open_panel(&fx, cx);

    start(&panel, cx);
    assert!(panel.read_with(cx, |panel, _| panel.is_running()));
    let later = edit(&fx, "导出之后的编辑\n", 2, cx);
    settle(cx);

    let Run::Succeeded(report) = run_of(&panel, cx) else {
        panic!("the export should have succeeded");
    };
    assert_eq!(report.revision, captured);
    assert_ne!(report.revision, later);
    let written = std::fs::read_to_string(default_output(&fx)).expect("output");
    assert!(written.contains("未保存的段落"));
    assert!(!written.contains("导出之后的编辑"));
    assert_eq!(cx.update(toast_count), 1);
}

#[gpui::test]
fn replacing_an_existing_output_needs_confirmation(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let output = default_output(&fx);
    std::fs::write(&output, "old").expect("existing output");
    let panel = open_panel(&fx, cx);

    start(&panel, cx);
    settle(cx);
    assert!(cx.update(has_dialog));
    assert_eq!(std::fs::read_to_string(&output).unwrap(), "old");
    cx.update(close_dialog);
    settle(cx);
    assert_eq!(std::fs::read_to_string(&output).unwrap(), "old");
    assert_eq!(fx.environment.runs(), 0);

    start(&panel, cx);
    settle(cx);
    cx.update(|window, cx| window.click(CONFIRM_BUTTON, cx));
    settle(cx);
    assert!(matches!(run_of(&panel, cx), Run::Succeeded(_)));
    assert_ne!(std::fs::read_to_string(&output).unwrap(), "old");
}

#[gpui::test]
fn a_confirmation_from_before_plugin_disable_cannot_restart_export(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let output = default_output(&fx);
    std::fs::write(&output, "old").expect("existing output");
    let panel = open_panel(&fx, cx);
    start(&panel, cx);
    settle(cx);
    assert!(cx.update(has_dialog));

    set_plugin_enabled(&fx, cx, "document_export", false);
    settle(cx);
    assert!(!panel_open(&fx, cx));
    assert!(cx.update(|window, _| window.try_find(("export-document", 0usize)).is_none()));
    cx.dispatch_action(ExportDocument);
    settle(cx);
    assert!(!panel_open(&fx, cx));

    set_plugin_enabled(&fx, cx, "document_export", true);
    settle(cx);
    cx.update(|window, cx| window.click(CONFIRM_BUTTON, cx));
    settle(cx);
    assert_eq!(fx.environment.runs(), 0);
    assert_eq!(
        std::fs::read_to_string(&output).expect("preserved file"),
        "old"
    );
    let fresh = open_panel(&fx, cx);
    assert_ne!(panel, fresh);
    start(&fresh, cx);
    settle(cx);
    cx.update(|window, cx| window.click(CONFIRM_BUTTON, cx));
    settle(cx);
    assert!(matches!(run_of(&fresh, cx), Run::Succeeded(_)));
}

#[gpui::test]
fn disabling_export_cancels_the_task_and_releases_the_form(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let panel = open_panel(&fx, cx);
    start(&panel, cx);
    assert!(matches!(run_of(&panel, cx), Run::Running { .. }));
    let closed = panel.downgrade();
    drop(panel);

    set_plugin_enabled(&fx, cx, "document_export", false);
    settle(cx);
    assert!(!panel_open(&fx, cx));
    assert!(closed.upgrade().is_none());
    assert!(!default_output(&fx).exists());
    cx.update(|window, cx| window.click("task-center-button", cx));
    settle(cx);
    assert!(cx.update(|window, _| window.find("task-center-recent").visible()));
}

#[gpui::test]
fn the_source_document_is_never_an_output(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let source = fx.root.join(NOTE);
    let panel = open_panel(&fx, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.set_format(ExportFormat::Markdown, window, cx);
        panel.set_output(&source, cx);
    });

    start(&panel, cx);
    settle(cx);

    assert!(matches!(
        run_of(&panel, cx),
        Run::Rejected(Failure::OutputIsSource)
    ));
    assert_eq!(
        std::fs::read_to_string(&source).unwrap(),
        "# 标题\n\n正文\n"
    );
    assert_eq!(fx.environment.runs(), 0);
}

#[gpui::test]
fn a_cancelled_export_leaves_nothing_and_reports_it(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let panel = open_panel(&fx, cx);

    start(&panel, cx);
    panel.update(cx, |panel, cx| panel.cancel_export(cx));
    settle(cx);

    assert!(matches!(
        run_of(&panel, cx),
        Run::Failed(Failure::Cancelled)
    ));
    assert!(!panel.read_with(cx, |panel, _| panel.is_running()));
    assert!(!default_output(&fx).exists());
    assert_eq!(cx.update(toast_count), 1);
}

#[gpui::test]
fn switching_tabs_lets_a_running_export_finish(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let panel = open_panel(&fx, cx);

    start(&panel, cx);
    fx.view
        .update_in(cx, |view, window, cx| view.open_settings(window, cx));
    settle(cx);

    let Run::Succeeded(report) = run_of(&panel, cx) else {
        panic!("the export belongs to its document and should finish");
    };
    assert_eq!(report.output, default_output(&fx));
    assert!(default_output(&fx).exists());
    assert_eq!(
        blocker(&panel, cx),
        Some(Blocker::Target(Unavailable::Settings))
    );
}

#[gpui::test]
fn a_running_export_is_labelled_with_its_document_and_survives_another_tab(
    cx: &mut TestAppContext,
) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let panel = open_panel(&fx, cx);

    start(&panel, cx);
    fx.view
        .update_in(cx, |view, window, cx| {
            view.open_file_named(SECOND, window, cx)
        })
        .expect("open second");
    // Before the job runs: it is still the first document's export.
    cx.update(|window, cx| window.render_frame(cx));
    match run_of(&panel, cx) {
        Run::Running { name, .. } => assert_eq!(name, NOTE),
        other => panic!("expected a running export, got {other:?}"),
    }
    assert_eq!(blocker(&panel, cx), Some(Blocker::Busy));
    settle(cx);
    assert!(matches!(run_of(&panel, cx), Run::Succeeded(_)));
    assert!(default_output(&fx).exists());
    assert!(!fx.root.join("第二 篇.html").exists());
}

#[gpui::test]
fn an_open_export_form_uses_the_new_workspaces_task_center(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let panel = open_panel(&fx, cx);
    let other = tempfile::tempdir().expect("another workspace");
    std::fs::write(other.path().join(NOTE), "# In another workspace\n").expect("note");
    fx.view.update_in(cx, |view, window, cx| {
        view.open_folder(other.path(), window, cx)
            .expect("replace workspace");
        view.open_file_named(NOTE, window, cx)
            .expect("open note in the new folder");
    });
    settle(cx);
    start(&panel, cx);
    settle(cx);
    assert!(other.path().join("笔记 📝.html").is_file());
    assert!(!default_output(&fx).exists());
    cx.update(|window, cx| window.click("task-center-button", cx));
    settle(cx);
    cx.update(|window, _| assert!(window.find("task-center-recent").visible()));
}

#[gpui::test]
fn confirming_a_replacement_after_a_tab_change_exports_nothing(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let first = default_output(&fx);
    let second = fx.root.join("第二 篇.html");
    std::fs::write(&first, "old first").expect("first output");
    std::fs::write(&second, "old second").expect("second output");
    let panel = open_panel(&fx, cx);

    start(&panel, cx);
    settle(cx);
    assert!(cx.update(has_dialog));
    fx.view
        .update_in(cx, |view, window, cx| {
            view.open_file_named(SECOND, window, cx)
        })
        .expect("open second");
    settle(cx);
    cx.update(|window, cx| window.click(CONFIRM_BUTTON, cx));
    settle(cx);

    assert_eq!(std::fs::read_to_string(&first).unwrap(), "old first");
    assert_eq!(std::fs::read_to_string(&second).unwrap(), "old second");
    assert_eq!(fx.environment.runs(), 0);
    assert!(matches!(run_of(&panel, cx), Run::Idle));
}

#[gpui::test]
fn only_one_export_runs_at_a_time(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let panel = open_panel(&fx, cx);

    start(&panel, cx);
    start(&panel, cx);
    settle(cx);

    assert_eq!(fx.environment.runs(), 1);
}

#[gpui::test]
fn a_failed_export_keeps_the_choices_and_the_existing_file(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let panel = open_panel(&fx, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.set_format(ExportFormat::Docx, window, cx);
    });
    *fx.environment.failure.lock().unwrap() = Some(ExportError::Failed {
        tool: "pandoc",
        status: Some(64),
        stderr: "boom".to_owned(),
    });

    start(&panel, cx);
    settle(cx);

    assert!(matches!(
        run_of(&panel, cx),
        Run::Failed(Failure::Converter {
            tool: "pandoc",
            status: Some(64),
            ..
        })
    ));
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.format()),
        ExportFormat::Docx
    );
    assert!(!fx.root.join("笔记 📝.docx").exists());
    assert_eq!(cx.update(toast_count), 1);
}

#[gpui::test]
fn the_keyboard_exports_and_closes(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    open_panel(&fx, cx);

    cx.simulate_keystrokes(&format!("{PRIMARY}-enter"));
    settle(cx);
    assert_eq!(fx.environment.runs(), 1);

    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(!panel_open(&fx, cx));
}

#[gpui::test]
fn closing_the_panel_leaves_the_export_and_its_result_in_tasks(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let panel = open_panel(&fx, cx);

    let closed = panel.downgrade();
    start(&panel, cx);
    drop(panel);
    cx.simulate_keystrokes("escape");
    settle(cx);

    assert!(!panel_open(&fx, cx));
    assert!(
        closed.upgrade().is_none(),
        "a completed export releases the closed form"
    );
    assert_eq!(fx.environment.runs(), 1);
    assert!(default_output(&fx).exists());
    assert_eq!(cx.update(toast_count), 1);
    cx.update(|window, _| {
        assert!(window.find("pica-toast-action").visible());
    });
    cx.update(|window, cx| window.click("task-center-button", cx));
    settle(cx);
    cx.update(|window, _| {
        assert!(window.find("task-center-recent").visible());
        assert!(
            window
                .within("task-center-recent")
                .find_by_label("Reveal in file manager")
                .visible()
        );
    });
}

#[gpui::test]
fn a_portable_export_writes_a_folder_with_the_media_it_uses(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    std::fs::create_dir(fx.root.join("资源 🙂")).unwrap();
    std::fs::write(fx.root.join("资源 🙂/声音.wav"), wav()).unwrap();
    open_note(&fx, cx);
    edit(&fx, "\n![声音](资源%20🙂/声音.wav)\n", 1, cx);
    let panel = open_panel(&fx, cx);

    panel.update(cx, |panel, cx| panel.set_portable(true, cx));
    let folder = fx.root.join("笔记 📝-portable");
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.output().to_path_buf()),
        folder
    );
    start(&panel, cx);
    settle(cx);
    let Run::Succeeded(report) = run_of(&panel, cx) else {
        panic!("the export should succeed");
    };
    assert!(report.portable);
    assert_eq!(report.assets, 2, "the sound and the theme");
    assert!(folder.join("笔记 📝.html").is_file());
    assert_eq!(std::fs::read_dir(folder.join("assets")).unwrap().count(), 2);
    assert!(
        std::fs::read_to_string(folder.join("笔记 📝.html"))
            .unwrap()
            .contains("assets/pica-")
    );
}

#[gpui::test]
fn a_portable_folder_that_has_content_is_never_merged_into(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let panel = open_panel(&fx, cx);
    panel.update(cx, |panel, cx| panel.set_portable(true, cx));
    let folder = fx.root.join("笔记 📝-portable");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("keep.txt"), "mine").unwrap();

    start(&panel, cx);
    settle(cx);
    assert!(matches!(
        run_of(&panel, cx),
        Run::Rejected(Failure::OutputOccupied)
    ));
    assert!(
        !cx.update(has_dialog),
        "no overwrite prompt: pick a new name"
    );
    assert_eq!(fx.environment.runs(), 0);
    assert_eq!(
        std::fs::read_to_string(folder.join("keep.txt")).unwrap(),
        "mine"
    );
}

#[gpui::test]
fn the_portable_choice_exists_only_for_formats_with_a_folder_form(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let panel = open_panel(&fx, cx);
    panel.update(cx, |panel, cx| panel.set_portable(true, cx));
    assert!(panel.read_with(cx, |panel, _| panel.is_portable()));

    panel.update_in(cx, |panel, window, cx| {
        panel.set_format(ExportFormat::Docx, window, cx);
    });
    assert!(!panel.read_with(cx, |panel, _| panel.is_portable()));
    assert!(!panel.read_with(cx, |panel, _| panel.controls().portable));
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.output().to_path_buf()),
        fx.root.join("笔记 📝.docx"),
        "a single file again"
    );
}

/// A silent 8 kHz mono WAV: real bytes, so content probing accepts it.
fn wav() -> Vec<u8> {
    let data = vec![0x80_u8; 64];
    let mut out = b"RIFF".to_vec();
    out.extend((36 + data.len() as u32).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16_u32.to_le_bytes());
    out.extend([1, 0, 1, 0, 0x40, 0x1F, 0, 0, 0x40, 0x1F, 0, 0, 1, 0, 8, 0]);
    out.extend(b"data");
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    out
}

#[gpui::test]
fn the_footer_stays_reachable_in_a_small_window(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Missing);
    open_note(&fx, cx);
    cx.simulate_resize(size(px(720.0), px(480.0)));
    open_panel(&fx, cx);
    settle(cx);
    let footer = cx
        .debug_bounds("export-footer")
        .expect("the footer is rendered");
    assert!(
        footer.bottom() <= px(480.0),
        "the footer ends inside the 480px window: {footer:?}"
    );
}

#[gpui::test]
fn a_pdf_of_a_document_with_emoji_warns_that_the_fonts_have_none(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let panel = open_panel(&fx, cx);
    panel.update_in(cx, |panel, window, cx| {
        panel.set_format(ExportFormat::Pdf, window, cx);
    });
    settle(cx);
    assert!(cx.debug_bounds("export-pdf-emoji-warning").is_none());

    edit(&fx, "\n好 😀\n", 5, cx);
    settle(cx);
    assert!(cx.debug_bounds("export-pdf-emoji-warning").is_some());

    panel.update_in(cx, |panel, window, cx| {
        panel.set_format(ExportFormat::Html, window, cx);
    });
    settle(cx);
    assert!(
        cx.debug_bounds("export-pdf-emoji-warning").is_none(),
        "only PDF warns"
    );
}

#[gpui::test]
fn publishing_from_workspace_surfaces_opens_the_same_offline_preview(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let descriptor = pica_ui::action_registry::registry()
        .descriptor(pica_ui::action_registry::SITE_PUBLISH_ID)
        .expect("registered publish action");
    let label = descriptor.title();

    let row = file_row(&fx, cx, NOTE);
    cx.update(|window, cx| window.right_click(("file-row", row), cx));
    settle(cx);
    click_menu_item(&label, cx);
    assert!(cx.update(has_dialog));
    cx.update(|window, cx| window.click("publish-site-cancel", cx));
    settle(cx);

    cx.update(|window, cx| window.click("files-workspace-menu", cx));
    settle(cx);
    click_menu_item(&label, cx);
    assert!(cx.update(has_dialog));
    cx.update(|window, cx| window.click("publish-site-cancel", cx));
    settle(cx);

    fx.view.update_in(cx, |view, window, cx| {
        view.show_panel(pica_ui::sidebar::SidebarPanel::Git, window, cx);
    });
    settle(cx);
    cx.update(|window, cx| window.click("git-panel-publish-site", cx));
    settle(cx);
    assert!(cx.update(has_dialog));
    cx.update(|window, cx| window.click("publish-site-cancel", cx));
    settle(cx);

    set_plugin_enabled(&fx, cx, "git", false);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.panel()),
        Some(pica_ui::sidebar::SidebarPanel::Files)
    );
    fx.view
        .update_in(cx, |view, window, cx| view.show_command_palette(window, cx));
    cx.simulate_input("Publish website");
    settle(cx);
    cx.update(|window, cx| window.click(("command-palette-row", 0usize), cx));
    settle(cx);
    assert!(cx.update(has_dialog));
    let remote = cx.update(|window, _| {
        window
            .find_by_label("Git remote (leave empty to use origin)")
            .bounds()
            .center()
    });
    cx.simulate_click(remote, Modifiers::default());
    cx.simulate_input("/nonexistent/Pica preview remote");
    cx.update(|window, cx| window.click("publish-site-preview", cx));
    settle(cx);
    cx.update(|window, _| window.find("publish-site-compare"));
    assert_eq!(
        fx.environment.runs(),
        0,
        "offline preview runs no converter"
    );
    cx.update(|window, cx| window.click("publish-site-cancel", cx));
    fx.view.update_in(cx, |view, window, cx| {
        view.show_panel(pica_ui::sidebar::SidebarPanel::Files, window, cx);
    });
    settle(cx);
    cx.update(|window, cx| window.click("files-workspace-menu", cx));
    settle(cx);
    click_menu_item(&pica_ui::i18n::tr("files.export_site"), cx);
    let export_root = tempfile::tempdir().expect("export parent");
    let output = export_root.path().join("site");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| Some(vec![output.clone()]));
    settle(cx);
    assert!(cx.update(has_dialog));
    cx.update(|window, cx| window.click(CONFIRM_BUTTON, cx));
    settle(cx);
    assert!(output.join("index.html").exists());
    assert_eq!(cx.update(toast_count), 0);
    cx.update(|window, cx| window.click("task-center-button", cx));
    settle(cx);
    click_menu_item(&label, cx);
    assert!(
        cx.update(has_dialog),
        "the task opens the same publish dialog"
    );
}

#[gpui::test]
fn disabling_site_publishing_retires_folder_picks_and_pending_exports(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    let root = tempfile::tempdir().expect("export parent");
    let output = root.path().join("site");
    let choose = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.click("files-workspace-menu", cx));
        settle(cx);
        click_menu_item("Export as Website…", cx);
        assert!(cx.did_prompt_for_paths());
    };

    choose(cx);
    set_plugin_enabled(&fx, cx, "site_publishing", false);
    set_plugin_enabled(&fx, cx, "site_publishing", true);
    cx.simulate_path_prompt_response(|_| Some(vec![output.clone()]));
    settle(cx);
    assert!(!cx.update(has_dialog));

    choose(cx);
    cx.simulate_path_prompt_response(|_| Some(vec![output.clone()]));
    settle(cx);
    assert!(cx.update(has_dialog));
    set_plugin_enabled(&fx, cx, "site_publishing", false);
    settle(cx);
    assert!(!cx.update(has_dialog));
    assert!(!output.exists());
    assert_eq!(fx.environment.runs(), 0);

    cx.update(|window, cx| window.click("files-workspace-menu", cx));
    settle(cx);
    let items = menu_labels(cx);
    assert!(!items.iter().any(|label| label == "Export as Website…"));
    assert!(!items.iter().any(|label| label == "Publish website…"));
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.update(|window, _| window.find(("export-document", 0usize)).visible()));
}

#[gpui::test]
fn disabling_site_publishing_closes_the_wizard_and_hides_its_sidebar(cx: &mut TestAppContext) {
    use pica_ui::sidebar::SidebarPanel;
    let (fx, cx) = fixture(cx, Machine::Ready);
    open_note(&fx, cx);
    fx.view.update_in(cx, |view, window, cx| {
        view.show_panel(SidebarPanel::Git, window, cx);
    });
    settle(cx);
    cx.update(|window, cx| window.click("git-panel-publish-site", cx));
    settle(cx);
    assert!(cx.update(has_dialog));

    set_plugin_enabled(&fx, cx, "site_publishing", false);
    settle(cx);
    assert!(!cx.update(has_dialog));
    assert!(cx.update(|window, _| window.try_find("git-panel-publish-site").is_none()));

    set_plugin_enabled(&fx, cx, "site_publishing", true);
    fx.view.update_in(cx, |view, window, cx| {
        view.show_panel(SidebarPanel::Publish, window, cx);
    });
    settle(cx);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.panel()),
        Some(SidebarPanel::Publish)
    );
    set_plugin_enabled(&fx, cx, "site_publishing", false);
    settle(cx);
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.panel()),
        Some(SidebarPanel::Files)
    );
}

#[gpui::test]
fn publishing_with_history_replacement_requires_two_confirmations(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, Machine::Ready);
    let remote = tempfile::tempdir().expect("remote parent");
    let bare = remote.path().join("文档 🌱 repo.git");
    let branch = "refs/heads/gh-pages";
    let run_git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .output()
            .expect("test Git")
    };
    assert!(
        run_git(&["init", "-q", "--bare", bare.to_str().unwrap()])
            .status
            .success()
    );
    let head = || {
        let output = run_git(&[
            "-C",
            bare.to_str().unwrap(),
            "rev-parse",
            "--verify",
            branch,
        ]);
        output.status.success().then_some(output.stdout)
    };
    std::fs::write(fx.root.join("index.md"), "# Front page\n").expect("homepage");
    cx.update(|_, cx| {
        let settings = pica_ui::SettingsManager::ensure(cx);
        settings.update(cx, |manager, cx| {
            let mut draft = manager.settings().clone();
            draft.git.push_command = pica_settings::PushCommand::SendPack;
            manager.save(draft, cx).expect("use local send-pack");
        });
    });
    fx.view.update_in(cx, |view, window, cx| {
        view.show_panel(pica_ui::sidebar::SidebarPanel::Git, window, cx);
    });
    settle(cx);
    let click = |id: &'static str, cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.click(id, cx));
        settle(cx);
    };
    click("git-panel-publish-site", cx);
    let remote_input = cx.update(|window, _| {
        window
            .find_by_label("Git remote (leave empty to use origin)")
            .bounds()
            .center()
    });
    cx.simulate_click(remote_input, Modifiers::default());
    cx.simulate_input(bare.to_str().expect("UTF-8 path"));
    click("publish-site-preview", cx);
    click("publish-site-compare", cx);
    assert!(
        head().is_none(),
        "the remote has no branch until confirmation"
    );
    click("publish-site-send", cx);
    assert!(!cx.update(has_dialog));
    let first = head().expect("published once");
    let remembered = || {
        pica_publish::StateStore::new(&fx.root, pica_workspace::WorkspaceConfig::default())
            .load()
            .expect("publish state")
            .targets()
            .len()
    };
    assert_eq!(remembered(), 1, "the destination is remembered");

    std::fs::write(fx.root.join("index.md"), "# Updated front page\n").expect("updated note");
    click("git-panel-publish-site", cx);
    click("publish-site-preview", cx);
    click("publish-site-compare", cx);
    std::fs::write(
        fx.root.join(pica_workspace::SITE_CONFIG_FILE),
        format!("hidden = [\"{SECOND}\"]\n"),
    )
    .expect("update visibility while the plan is open");
    click("publish-site-send", cx);
    assert_eq!(head().as_ref(), Some(&first));
    cx.update(|window, _| window.find("publish-site-compare"));
    click("publish-site-back", cx);
    click("publish-site-advanced", cx);
    click("publish-site-force", cx);
    click("publish-site-preview", cx);
    click("publish-site-compare", cx);
    click("publish-site-send", cx);
    assert!(
        cx.update(has_dialog),
        "the first click shows the force confirmation"
    );
    assert_eq!(head().as_ref(), Some(&first));
    cx.update(|window, _| window.find_by_label("Replace history and publish"));
    click("publish-site-send", cx);
    assert!(!cx.update(has_dialog));
    assert_ne!(head().as_ref(), Some(&first));
    let history = run_git(&["-C", bare.to_str().unwrap(), "rev-list", "--count", branch]);
    assert_eq!(history.stdout, b"1\n");

    fx.view.update_in(cx, |view, window, cx| {
        view.open_settings(window, cx);
        view.settings().update(cx, |settings, cx| {
            settings.select_section(pica_ui::settings::SettingsSection::Git, cx);
        });
    });
    settle(cx);
    click("settings-clear-site-publish-record", cx);
    assert_eq!(remembered(), 0, "clearing forgets the target everywhere");
}

#[gpui::test]
fn a_git_authentication_challenge_offers_a_copyable_terminal_command(cx: &mut TestAppContext) {
    use std::io::{Read as _, Write as _};
    use std::net::{Ipv4Addr, TcpListener};
    use std::time::{Duration, Instant};

    let (fx, cx) = fixture(cx, Machine::Ready);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("local Git HTTP port");
    let address = format!("http://{}/notes.git", listener.local_addr().unwrap());
    listener.set_nonblocking(true).expect("bounded accept");
    let server = std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(10);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < until, "Git connects to the local server");
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("accept: {error}"),
            }
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut request = [0; 4096];
        let received = stream.read(&mut request).expect("Git request");
        assert!(
            String::from_utf8_lossy(&request[..received]).starts_with("GET /notes.git/info/refs")
        );
        stream.write_all(b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"Pica test\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").expect("authentication challenge");
    });
    fx.view.update_in(cx, |view, window, cx| {
        view.show_panel(pica_ui::sidebar::SidebarPanel::Git, window, cx);
    });
    settle(cx);
    let click = |id: &'static str, cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.click(id, cx));
        settle(cx);
    };
    click("git-panel-publish-site", cx);
    let remote = cx.update(|window, _| {
        window
            .find_by_label("Git remote (leave empty to use origin)")
            .bounds()
            .center()
    });
    cx.simulate_click(remote, Modifiers::default());
    cx.simulate_input(&address);
    click("publish-site-preview", cx);
    click("publish-site-compare", cx);
    server.join().expect("the local challenge was delivered");
    click("publish-site-copy-auth-command", cx);
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some(format!("git ls-remote -- '{address}'")),
    );
    let state = pica_publish::StateStore::new(&fx.root, pica_workspace::WorkspaceConfig::default())
        .load()
        .expect("publish state");
    assert!(
        state.targets().is_empty(),
        "a failed first publish is not remembered"
    );
}
