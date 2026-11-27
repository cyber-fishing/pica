//! The menu bar, editor zoom, recent places and key precedence.

#![allow(
    clippy::expect_used,
    reason = "integration test crates do not inherit the lib test allowances"
)]

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    Context, Entity, FocusHandle, Focusable, IntoElement, KeyBinding, MenuItem, Render,
    TestAppContext, VisualTestContext, Window, div, px, size,
};
use pica_settings::{RecentKind, SettingsStore};
use pica_ui::keymap::{self, ActualSize, ZoomIn, ZoomOut};
use pica_ui::settings::SettingsManager;
use pica_ui::{Theme, WorkbenchView};

struct Fixture {
    dir: tempfile::TempDir,
    settings_path: PathBuf,
    _config: tempfile::TempDir,
    view: Entity<WorkbenchView>,
}

fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("workspace");
    let config = tempfile::tempdir().expect("config");
    let settings_path = config.path().join("settings.toml");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        SettingsManager::install(SettingsStore::load(&settings_path), cx);
        pica_ui::shell::install_app_state(pica_settings::AppState::default(), None, cx);
        keymap::install(cx);
        pica_ui::shell::install_quit(cx, |_| {});
        pica_ui::shell::install_app_actions(cx);
    });
    let slot: Rc<RefCell<Option<Entity<WorkbenchView>>>> = Rc::default();
    let out = Rc::clone(&slot);
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        pica_ui::components::window_root(view, window, cx)
    });
    visual.simulate_resize(size(px(1000.0), px(700.0)));
    let view = slot.borrow_mut().take().expect("workbench");
    let root = dir.path().to_path_buf();
    view.update_in(visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
    });
    visual.run_until_parked();
    (
        Fixture {
            dir,
            settings_path,
            _config: config,
            view,
        },
        visual,
    )
}

fn saved_font_size(fx: &Fixture) -> f32 {
    SettingsStore::load(&fx.settings_path)
        .settings()
        .typography
        .font_size
}

#[gpui::test]
fn new_file_creates_the_first_free_untitled_name_and_opens_it(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let stem = pica_ui::i18n::tr("shell.untitled_stem");
    for expected in [format!("{stem}.md"), format!("{stem} 2.md")] {
        fx.view
            .update_in(cx, |view, window, cx| view.new_file(window, cx));
        cx.run_until_parked();
        assert!(fx.dir.path().join(&expected).is_file(), "{expected}");
        let active = fx.view.read_with(cx, |view, cx| {
            let doc = view.active_document()?;
            view.model()?.read(cx).session().document_path(doc).cloned()
        });
        assert_eq!(
            active.map(|path| path.to_string()).as_deref(),
            Some(expected.as_str())
        );
    }
}

#[gpui::test]
fn zoom_chords_step_the_persisted_editor_font_size(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    cx.simulate_keystrokes("secondary-=");
    cx.simulate_keystrokes("secondary-=");
    assert_eq!(saved_font_size(&fx), 18.0);
    cx.simulate_keystrokes("secondary--");
    assert_eq!(saved_font_size(&fx), 17.0);
    cx.simulate_keystrokes("secondary-0");
    assert_eq!(saved_font_size(&fx), 16.0);
}

#[gpui::test]
fn zoom_stops_at_the_font_size_limits(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    for _ in 0..40 {
        cx.dispatch_action(ZoomIn);
    }
    assert_eq!(saved_font_size(&fx), pica_settings::FONT_SIZE_MAX);
    for _ in 0..40 {
        cx.dispatch_action(ZoomOut);
    }
    assert_eq!(saved_font_size(&fx), pica_settings::FONT_SIZE_MIN);
    cx.dispatch_action(ActualSize);
    assert_eq!(saved_font_size(&fx), pica_settings::FONT_SIZE_DEFAULT);
}

#[gpui::test]
fn open_recent_lists_places_newest_first_with_a_clear_item(cx: &mut TestAppContext) {
    cx.update(|cx| {
        pica_ui::shell::install_app_state(pica_settings::AppState::default(), None, cx);
        pica_ui::shell::record_recent(
            std::path::Path::new("/notes/笔记 本"),
            RecentKind::Folder,
            cx,
        );
        pica_ui::shell::record_recent(
            std::path::Path::new("/notes/日记 🙂.md"),
            RecentKind::File,
            cx,
        );
    });
    let recents = cx.update(|cx| pica_ui::shell::recents(cx));
    let menus = keymap::menus(&recents);
    let file = menus
        .iter()
        .find(|menu| menu.name == pica_ui::i18n::tr("menu.file"))
        .expect("file menu");
    let recent_menu = file
        .items
        .iter()
        .find_map(|item| match item {
            MenuItem::Submenu(menu) if menu.name == pica_ui::i18n::tr("menu.open_recent") => {
                Some(menu)
            }
            _ => None,
        })
        .expect("open recent submenu");
    let names: Vec<String> = recent_menu
        .items
        .iter()
        .filter_map(|item| match item {
            MenuItem::Action { name, .. } => Some(name.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(names, ["/notes/日记 🙂.md", "/notes/笔记 本", "Clear Menu"]);
}

#[gpui::test]
fn opening_a_file_place_opens_it_and_remembers_file_and_folder(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let file = fx.dir.path().join("日记 本.md");
    std::fs::write(&file, "# 今天 🙂\n").expect("note");
    fx.view
        .update_in(cx, |view, window, cx| view.open_place(&file, window, cx));
    cx.run_until_parked();
    let active = fx.view.read_with(cx, |view, cx| {
        let doc = view.active_document()?;
        view.model()?.read(cx).session().document_path(doc).cloned()
    });
    assert_eq!(
        active.map(|path| path.to_string()).as_deref(),
        Some("日记 本.md")
    );
    let recents = cx.update(|_, cx| pica_ui::shell::recents(cx));
    let canonical = file.canonicalize().expect("canonical");
    assert_eq!(recents[0].path, canonical);
    assert_eq!(recents[0].kind, RecentKind::File);
}

#[gpui::test]
fn a_vanished_place_is_forgotten_instead_of_opened(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let gone = fx.dir.path().join("gone");
    cx.update(|_, cx| pica_ui::shell::record_recent(&gone, RecentKind::Folder, cx));
    fx.view
        .update_in(cx, |view, window, cx| view.open_place(&gone, window, cx));
    cx.run_until_parked();
    let recents = cx.update(|_, cx| pica_ui::shell::recents(cx));
    assert!(recents.iter().all(|entry| entry.path != gone));
}

fn active_path(fx: &Fixture, cx: &mut VisualTestContext) -> Option<String> {
    fx.view.read_with(cx, |view, cx| {
        let doc = view.active_document()?;
        let path = view.model()?.read(cx).session().document_path(doc)?.clone();
        Some(path.to_string())
    })
}

fn root_of(fx: &Fixture, cx: &mut VisualTestContext) -> PathBuf {
    fx.view.read_with(cx, |view, cx| {
        view.model()
            .expect("model")
            .read(cx)
            .session()
            .root()
            .to_path_buf()
    })
}

#[gpui::test]
fn a_nested_file_opens_in_the_current_workspace_by_every_route(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let root = root_of(&fx, cx);
    let nested = fx.dir.path().join("日记 本/二〇二六");
    std::fs::create_dir_all(&nested).expect("dirs");
    std::fs::write(nested.join("今天 🙂.md"), "# 今天\n").expect("note");
    std::fs::write(nested.join("明天.md"), "# 明天\n").expect("note");
    fx.view.update_in(cx, |view, window, cx| {
        view.open_place(&nested.join("今天 🙂.md"), window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        active_path(&fx, cx).as_deref(),
        Some("日记 本/二〇二六/今天 🙂.md")
    );
    assert_eq!(root_of(&fx, cx), root, "the workspace was not replaced");
    fx.view.update_in(cx, |view, window, cx| {
        view.open_ipc_path(&nested.join("明天.md"), window, cx)
            .expect("inside the workspace");
    });
    cx.run_until_parked();
    assert_eq!(
        active_path(&fx, cx).as_deref(),
        Some("日记 本/二〇二六/明天.md")
    );
    assert_eq!(root_of(&fx, cx), root);
}

#[gpui::test]
fn zooming_keeps_unsaved_settings_edits_and_steps_from_the_size_on_screen(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let manager = cx.update(|_, cx| SettingsManager::global(cx).expect("manager"));
    let panel = fx.view.read_with(cx, |view, _| view.settings().clone());
    panel.update(cx, |panel, cx| {
        panel.set_theme(pica_settings::ThemeSetting::Dark, cx);
    });
    let mut previewed = manager.read_with(cx, |manager, _| manager.settings().clone());
    previewed.typography.font_size = 20.0;
    previewed.appearance.theme = pica_settings::ThemeSetting::Dark;
    let owner = panel.entity_id();
    manager.update(cx, |manager, cx| {
        manager.preview(owner, previewed, cx).expect("preview");
    });
    cx.dispatch_action(ZoomIn);
    assert_eq!(saved_font_size(&fx), 21.0, "stepped from the preview");
    assert_eq!(
        SettingsStore::load(&fx.settings_path)
            .settings()
            .appearance
            .theme,
        pica_settings::ThemeSetting::Light,
        "the previewed theme was not saved"
    );
    let applied = manager.read_with(cx, |manager, _| manager.applied().clone());
    assert_eq!(applied.appearance.theme, pica_settings::ThemeSetting::Dark);
    assert_eq!(applied.typography.font_size, 21.0);
    panel.read_with(cx, |panel, _| {
        assert_eq!(
            panel.draft().appearance.theme,
            pica_settings::ThemeSetting::Dark
        );
        assert_eq!(panel.draft().typography.font_size, 21.0);
    });
}

#[gpui::test]
fn a_failed_zoom_save_shows_an_error_toast_and_changes_nothing(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let blocker = fx.dir.path().join("blocker");
    std::fs::write(&blocker, "a file, not a directory").expect("blocker");
    cx.update(|_, cx| {
        SettingsManager::install(SettingsStore::load(blocker.join("settings.toml")), cx);
    });
    cx.dispatch_action(ZoomIn);
    cx.run_until_parked();
    let toasts = cx.update(pica_ui::components::toast_count);
    assert_eq!(toasts, 1);
    let font = cx.update(|_, cx| {
        SettingsManager::global(cx)
            .expect("manager")
            .read(cx)
            .settings()
            .typography
            .font_size
    });
    assert_eq!(font, pica_settings::FONT_SIZE_DEFAULT);
}

#[gpui::test]
fn the_menu_bar_has_the_standard_top_level_menus() {
    let names: Vec<String> = keymap::menus(&[])
        .iter()
        .map(|menu| menu.name.to_string())
        .collect();
    assert_eq!(names, ["Pica", "File", "Edit", "View", "Go", "Window"]);
}

#[allow(
    missing_docs,
    reason = "the `actions!` macro generates undocumented unit structs"
)]
mod stand_in {
    gpui::actions!(shell_menus_test, [PdfStandIn]);
}
use stand_in::PdfStandIn;

struct Probe {
    focus: FocusHandle,
    context: Option<&'static str>,
    pdf: Rc<Cell<usize>>,
    zoom: Rc<Cell<usize>>,
}

impl Focusable for Probe {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Probe {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (pdf, zoom) = (Rc::clone(&self.pdf), Rc::clone(&self.zoom));
        let mut root = div()
            .size_full()
            .track_focus(&self.focus)
            .on_action(cx.listener(move |_, _: &PdfStandIn, _, _| pdf.set(pdf.get() + 1)))
            .on_action(cx.listener(move |_, _: &ZoomIn, _, _| zoom.set(zoom.get() + 1)));
        if let Some(context) = self.context {
            root = root.key_context(context);
        }
        root
    }
}

fn press_zoom_in(context: Option<&'static str>, cx: &mut TestAppContext) -> (usize, usize) {
    cx.update(|cx| {
        keymap::install(cx);
        cx.bind_keys([KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-="
            } else {
                "ctrl-="
            },
            PdfStandIn,
            Some("PicaPdf"),
        )]);
    });
    let (pdf, zoom) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
    let (probe_pdf, probe_zoom) = (Rc::clone(&pdf), Rc::clone(&zoom));
    let (probe, cx) = cx.add_window_view(move |_, cx| Probe {
        focus: cx.focus_handle(),
        context,
        pdf: probe_pdf,
        zoom: probe_zoom,
    });
    let focus = probe.read_with(cx, |probe, _| probe.focus.clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.simulate_keystrokes("secondary-=");
    (pdf.get(), zoom.get())
}

#[gpui::test]
fn a_focused_pdf_context_wins_the_zoom_chord(cx: &mut TestAppContext) {
    assert_eq!(press_zoom_in(Some("PicaPdf"), cx), (1, 0));
}

#[gpui::test]
fn the_zoom_chord_is_the_workbench_zoom_outside_a_pdf(cx: &mut TestAppContext) {
    assert_eq!(press_zoom_in(None, cx), (0, 1));
}
