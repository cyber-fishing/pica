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
use pica_buffer::{TextEdit, Timestamp, Transaction};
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
        // Prompt buttons are answered by their English labels; the default
        // "follow the system" language must not depend on this machine.
        pica_ui::i18n::assume_system_languages(&["en"], cx);
        let manager = SettingsManager::install(SettingsStore::load(&settings_path), cx);
        manager.update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("note_media", true);
            manager.save(settings, cx).expect("enable media import");
        });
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
fn new_window_action_opens_another_workbench(cx: &mut TestAppContext) {
    let (_fx, cx) = fixture(cx);

    cx.dispatch_action(keymap::NewWindow);
    cx.run_until_parked();

    assert_eq!(cx.windows().len(), 2);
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
    assert!(!recent_menu.items.last().expect("clear item").is_disabled());
}

#[gpui::test]
fn empty_recents_disable_the_clear_action_in_menu_data() {
    let menus = keymap::menus(&[]);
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
    assert!(recent_menu.items.last().expect("clear item").is_disabled());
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
fn a_native_file_url_opens_the_parent_workspace_and_target_from_an_empty_window(
    cx: &mut TestAppContext,
) {
    let directory = tempfile::tempdir().expect("workspace");
    let workspace = directory.path().join("冷启动 笔记🙂");
    std::fs::create_dir(&workspace).expect("workspace");
    let file = workspace.join("100% 就绪.md");
    std::fs::write(&file, "# Finder\n").expect("note");
    let config = tempfile::tempdir().expect("config");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        // The interface locale is process-wide: letting "follow the system"
        // resolve to this machine's language here would switch every other
        // test in this binary away from English while they run.
        pica_ui::i18n::assume_system_languages(&["en"], cx);
        SettingsManager::install(SettingsStore::load(config.path().join("settings.toml")), cx);
        pica_ui::shell::install_app_state(pica_settings::AppState::default(), None, cx);
    });
    let (view, cx) = cx.add_window_view(WorkbenchView::new);
    let url = url::Url::from_file_path(&file)
        .expect("file URL")
        .to_string();
    view.update_in(cx, |view, window, cx| {
        view.open_file_urls(&[url], window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |view, cx| {
            view.model()
                .expect("workspace")
                .read(cx)
                .session()
                .root()
                .to_path_buf()
        }),
        workspace.canonicalize().expect("canonical workspace")
    );
    assert_eq!(
        view.read_with(cx, |view, cx| {
            let doc = view.active_document()?;
            view.model()?.read(cx).session().document_path(doc).cloned()
        })
        .map(|path| path.to_string())
        .as_deref(),
        Some("100% 就绪.md")
    );
}

#[gpui::test]
fn a_native_url_batch_opens_every_nested_file_in_order(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let root = root_of(&fx, cx);
    let nested = fx.dir.path().join("日记 本/🙂");
    std::fs::create_dir_all(&nested).expect("nested");
    let first = fx.dir.path().join("100% 完成.md");
    let second = nested.join("会议 记录.markdown");
    std::fs::write(&first, "# first\n").expect("first");
    std::fs::write(&second, "# second\n").expect("second");
    let urls = [&first, &second].map(|path| {
        url::Url::from_file_path(path)
            .expect("file URL")
            .to_string()
    });
    fx.view.update_in(cx, |view, window, cx| {
        view.open_file_urls(&urls, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(root_of(&fx, cx), root);
    assert_eq!(
        active_path(&fx, cx).as_deref(),
        Some("日记 本/🙂/会议 记录.markdown"),
        "the last item is active, not the only item opened"
    );
    let recents = cx.update(|_, cx| pica_ui::shell::recents(cx));
    for file in [first, second] {
        assert!(
            recents
                .iter()
                .any(|entry| entry.path == file.canonicalize().expect("canonical file")),
            "the batch did not open and record {}",
            file.display()
        );
    }
}

#[gpui::test]
fn a_native_folder_url_opens_that_folder_as_the_workspace(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let other = tempfile::tempdir().expect("other workspace");
    std::fs::write(other.path().join("note.md"), "# other\n").expect("note");
    let url = url::Url::from_directory_path(other.path())
        .expect("folder URL")
        .to_string();
    fx.view.update_in(cx, |view, window, cx| {
        view.open_file_urls(&[url], window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        root_of(&fx, cx),
        other.path().canonicalize().expect("canonical other")
    );
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        None,
        "a folder event must not invent a file target"
    );
}

#[gpui::test]
fn a_native_cross_workspace_url_keeps_the_unsaved_confirmation(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let original_root = root_of(&fx, cx);
    let original = fx.dir.path().join("未保存.md");
    std::fs::write(&original, "# disk\n").expect("original");
    cx.update(|_, cx| {
        let manager = SettingsManager::global(cx).expect("settings");
        manager.update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.files.auto_save = pica_settings::AutoSaveMode::Off;
            manager.save(settings, cx).expect("disable autosave");
        });
    });
    let doc = fx.view.update_in(cx, |view, window, cx| {
        view.open_file_named("未保存.md", window, cx)
            .expect("document")
    });
    let model = fx
        .view
        .read_with(cx, |view, _| view.model().cloned().expect("model"));
    model.update(cx, |model, cx| {
        model
            .update_document(doc, cx, |document| {
                document.commit(
                    None,
                    &Transaction::new(vec![TextEdit::insert(document.text().end(), "未保存🙂")]),
                    None,
                    Timestamp::from_millis(1),
                )
            })
            .expect("document")
            .expect("edit");
    });
    let other = tempfile::tempdir().expect("other workspace");
    let target = other.path().join("外部 文件🙂.md");
    std::fs::write(&target, "# other\n").expect("target");
    let url = url::Url::from_file_path(&target)
        .expect("file URL")
        .to_string();
    fx.view.update_in(cx, |view, window, cx| {
        view.open_file_urls(std::slice::from_ref(&url), window, cx);
    });
    assert!(cx.has_pending_prompt(), "the native event must ask first");
    assert_eq!(root_of(&fx, cx), original_root);
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(root_of(&fx, cx), original_root);
    assert_eq!(active_path(&fx, cx).as_deref(), Some("未保存.md"));

    fx.view.update_in(cx, |view, window, cx| {
        view.open_file_urls(std::slice::from_ref(&url), window, cx);
    });
    cx.simulate_prompt_answer("Discard");
    cx.run_until_parked();
    assert_eq!(
        root_of(&fx, cx),
        other.path().canonicalize().expect("canonical other")
    );
    assert_eq!(active_path(&fx, cx).as_deref(), Some("外部 文件🙂.md"));
    assert_eq!(
        std::fs::read_to_string(original).expect("original disk"),
        "# disk\n",
        "discarding the in-memory edit must not write it"
    );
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

#[test]
fn document_commands_in_the_application_menu_are_available_for_focus_dispatch() {
    use gpui::Action as _;
    use pica_ui::i18n::tr;
    use pica_ui::keymap::{OpenSettings, ToggleProjection};

    let menus = keymap::menus(&[]);
    for (section, label, expected) in [
        ("menu.app", "menu.settings", OpenSettings.name()),
        (
            "menu.view",
            "menu.toggle_projection",
            ToggleProjection.name(),
        ),
    ] {
        let menu = menus
            .iter()
            .find(|menu| menu.name == tr(section))
            .expect("menu section");
        assert!(
            menu.items.iter().any(|item| matches!(
                item,
                MenuItem::Action { name, action, disabled: false, .. }
                    if name == &tr(label) && action.name() == expected
            )),
            "{label} must be available for focus dispatch in {section}"
        );
    }
}

#[cfg(not(target_os = "macos"))]
mod window_menu_tests {
    use gpui::{FocusHandle, Focusable as _, Modifiers, Role, TestAppContext, VisualTestContext};
    use gpui_kit::test::TestQueryExt as _;
    use pica_buffer::{BufferOffset, TextSource};
    use pica_settings::RecentKind;

    use super::{Fixture, fixture};

    fn click(label: &str, cx: &mut VisualTestContext) {
        let point = cx.update(|window, _| window.find_by_label(label).bounds().center());
        cx.simulate_click(point, Modifiers::default());
        cx.run_until_parked();
    }

    fn items(cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|window, _| {
            window
                .find_all_by_role(Role::MenuItem)
                .iter()
                .filter_map(|item| item.label().map(str::to_owned))
                .collect()
        })
    }

    fn item(label: &str, cx: &mut VisualTestContext) -> String {
        items(cx)
            .into_iter()
            .find(|candidate| candidate == label)
            .expect("window menu item is listed")
    }

    fn editor_focus(fx: &Fixture, cx: &mut VisualTestContext) -> FocusHandle {
        fx.view
            .read_with(cx, |view, cx| {
                view.active_editor()
                    .map(|editor| editor.read(cx).focus_handle(cx))
            })
            .expect("active editor")
    }

    fn active_text(fx: &Fixture, cx: &mut VisualTestContext) -> String {
        fx.view.read_with(cx, |view, cx| {
            let document = view.active_document().expect("active document");
            let model = view.model().expect("workspace").read(cx);
            let document = model.document(document).expect("document");
            document
                .text()
                .slice(BufferOffset::ZERO..document.text().end())
                .into_owned()
        })
    }

    fn png() -> Vec<u8> {
        let pixels = image::ImageBuffer::from_pixel(8, 6, image::Rgba([20, 80, 200, 255]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(pixels)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .expect("PNG");
        bytes.into_inner()
    }

    #[gpui::test]
    fn the_window_menu_exposes_export_and_the_standard_menus(cx: &mut TestAppContext) {
        let (fx, cx) = fixture(cx);
        let menu_buttons = cx.update(|window, _| {
            ["Pica", "File", "Edit", "View", "Go", "Window"]
                .map(|label| window.find_by_label(label))
        });
        for button in menu_buttons {
            assert!(button.visible());
            assert!(button.bounds().origin.y < gpui::px(34.0));
        }
        click("File", cx);
        item("Open Recent", cx);
        assert!(!items(cx).iter().any(|label| label == "Export…"));
        cx.simulate_keystrokes("escape");
        let settings = fx
            .view
            .read_with(cx, |view, _| view.settings_manager().clone());
        settings.update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("document_export", true);
            manager.save(settings, cx).expect("enable document export");
        });
        cx.run_until_parked();
        click("File", cx);
        item("Export…", cx);
        click("Export…", cx);
        assert!(
            fx.view
                .read_with(cx, |view, _| view.export_panel().is_some())
        );
    }

    #[gpui::test]
    fn empty_recents_expose_the_clear_action_in_the_window_menu(cx: &mut TestAppContext) {
        let (_fx, cx) = fixture(cx);
        click("File", cx);
        click("Open Recent", cx);
        item("Clear Menu", cx);
    }

    #[gpui::test]
    fn recents_added_after_the_window_opens_reload_its_menu(cx: &mut TestAppContext) {
        let (fx, cx) = fixture(cx);
        let path = fx.dir.path().join("最近 笔记.md");
        std::fs::write(&path, "# Recent\n").expect("recent note");
        let label = cx.update(|_, cx| {
            pica_ui::shell::record_recent(&path, RecentKind::File, cx);
            let recents = pica_ui::shell::recents(cx);
            pica_ui::shell::recent_label(&recents[0].path).to_string()
        });
        click("File", cx);
        click("Open Recent", cx);
        item(&label, cx);
        item("Clear Menu", cx);
    }

    #[gpui::test]
    fn escape_restores_the_editor_focus_captured_by_the_menu(cx: &mut TestAppContext) {
        let (fx, cx) = fixture(cx);
        fx.view
            .update_in(cx, |view, window, cx| view.new_file(window, cx));
        cx.run_until_parked();
        let focus = editor_focus(&fx, cx);
        click("File", cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|window, cx| assert_eq!(window.focused(cx).as_ref(), Some(&focus)));
    }

    #[gpui::test]
    fn the_insert_media_menu_action_imports_into_the_original_editor(cx: &mut TestAppContext) {
        let (fx, cx) = fixture(cx);
        fx.view
            .update_in(cx, |view, window, cx| view.new_file(window, cx));
        cx.run_until_parked();
        let focus = editor_focus(&fx, cx);
        let sources = tempfile::tempdir().expect("sources");
        let source = sources.path().join("menu picked.png");
        std::fs::write(&source, png()).expect("source PNG");
        click("Edit", cx);
        item("Insert Image or Media…", cx);
        click("Insert Image or Media…", cx);
        cx.simulate_path_prompt_response(move |options| {
            assert!(options.files);
            assert!(!options.directories);
            assert!(options.multiple);
            Some(vec![source])
        });
        cx.run_until_parked();
        let inserted = active_text(&fx, cx);
        assert!(inserted.starts_with("![](assets/pica-"), "{inserted}");
        assert!(inserted.ends_with(".png)"), "{inserted}");
        cx.update(|window, cx| assert_eq!(window.focused(cx).as_ref(), Some(&focus)));
    }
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
