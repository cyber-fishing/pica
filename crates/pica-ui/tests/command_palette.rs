//! Command palette integration through real Workbench focus and key dispatch.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "integration test failures should include the broken UI state"
)]

use gpui::{Action as _, Entity, MenuItem, Modifiers, TestAppContext, VisualTestContext, px, size};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use pica_buffer::{BufferOffset, TextSource as _};
use pica_editor::ProjectionPolicy;
use pica_ui::action_registry::{
    GITHUB_CREATE_REPOSITORY_ID, GITHUB_SIGN_IN_ID, GITHUB_SIGN_OUT_ID, INSERT_MEDIA_ID,
    NEW_WINDOW_ID, OPEN_SETTINGS_ID, TOGGLE_DRAFT_ID, TOGGLE_PROJECTION_ID,
};
use pica_ui::command_palette::CommandPalette;
use pica_ui::{Theme, WorkbenchView};
use std::sync::{Mutex, MutexGuard, PoisonError};

const PRIMARY: &str = if cfg!(target_os = "macos") {
    "cmd"
} else {
    "ctrl"
};

/// rust-i18n's locale is process-wide, so every test that depends on a locale
/// holds this lock for its whole run; parallel tests would otherwise see each
/// other's `set_locale` calls and match queries against the wrong titles.
static LOCALE_LOCK: Mutex<()> = Mutex::new(());

struct Fixture {
    _dir: tempfile::TempDir,
    view: Entity<WorkbenchView>,
    _locale: MutexGuard<'static, ()>,
}

fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let locale = LOCALE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("a.md"), "# Alpha\n").expect("a");
    std::fs::write(dir.path().join("b.md"), "# Beta\n").expect("b");
    std::fs::write(dir.path().join("deck.pdf"), "%PDF-1.4").expect("pdf");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("note_media", true);
            settings.plugins.set_enabled("github", true);
            settings.plugins.set_enabled("workspace_tools", true);
            manager.save(settings, cx).expect("enable test plugins");
        });
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("pdf_reader", true);
            manager.save(settings, cx).expect("enable PDF reader");
        });
        pica_ui::keymap::install(cx);
        pica_ui::shell::install_app_actions(cx);
        pica_ui::i18n::set_locale("en", cx);
    });
    let (view, visual) = cx.add_window_view(WorkbenchView::new);
    visual.simulate_resize(size(px(1000.0), px(700.0)));
    let root = dir.path().to_path_buf();
    view.update_in(visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
    });
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();
    (
        Fixture {
            _dir: dir,
            view,
            _locale: locale,
        },
        visual,
    )
}

fn open_file(fx: &Fixture, cx: &mut VisualTestContext, name: &str) {
    fx.view
        .update_in(cx, |view, window, cx| {
            view.open_file_named(name, window, cx)
        })
        .expect("open file");
    cx.run_until_parked();
}

fn palette(fx: &Fixture, cx: &mut VisualTestContext) -> Option<Entity<CommandPalette>> {
    fx.view
        .read_with(cx, |view, _| view.command_palette().cloned())
}

fn listed(fx: &Fixture, cx: &mut VisualTestContext) -> Vec<&'static str> {
    palette(fx, cx)
        .expect("command palette")
        .read_with(cx, |palette, _| palette.listed())
}

fn open_palette(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(&format!("{PRIMARY}-shift-p"));
    cx.run_until_parked();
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
fn view_menu_exposes_the_same_registered_palette_action(cx: &mut TestAppContext) {
    let (_fx, _cx) = fixture(cx);
    let menus = pica_ui::keymap::menus(&[]);
    let view = menus
        .iter()
        .find(|menu| menu.name == pica_ui::i18n::tr("menu.view"))
        .expect("View menu");
    let item = view
        .items
        .iter()
        .find(|item| match item {
            MenuItem::Action { name, .. } => *name == pica_ui::i18n::tr("command_palette.title"),
            _ => false,
        })
        .expect("Command palette menu item");
    match item {
        MenuItem::Action {
            action, disabled, ..
        } => {
            assert!(!disabled);
            assert_eq!(action.name(), pica_ui::keymap::ShowCommandPalette.name());
        }
        _ => panic!("palette entry is an action"),
    }
}

#[gpui::test]
fn file_and_command_palettes_have_distinct_chords_and_data(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open_file(&fx, cx, "a.md");
    cx.simulate_keystrokes(&format!("{PRIMARY}-p"));
    cx.run_until_parked();
    assert!(fx.view.read_with(cx, |view, _| view.quick_open().is_some()));
    assert!(palette(&fx, cx).is_none());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    open_palette(cx);
    assert!(fx.view.read_with(cx, |view, _| view.quick_open().is_none()));
    assert_eq!(
        listed(&fx, cx),
        [
            OPEN_SETTINGS_ID,
            TOGGLE_PROJECTION_ID,
            NEW_WINDOW_ID,
            INSERT_MEDIA_ID,
            GITHUB_SIGN_IN_ID,
            GITHUB_SIGN_OUT_ID,
            GITHUB_CREATE_REPOSITORY_ID,
            "workspace.search",
            TOGGLE_DRAFT_ID,
        ]
    );
    assert!(!listed(&fx, cx).contains(&"a.md"));
    cx.update(|window, _| {
        window.find_by_label("Command palette");
        window
            .within("command-palette-rows")
            .find_by_label("Insert Image or Media…");
    });
}

#[gpui::test]
fn fuzzy_search_arrows_and_mouse_execute_settings(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open_palette(cx);
    cx.simulate_input("setng");
    assert_eq!(listed(&fx, cx), [OPEN_SETTINGS_ID]);
    cx.simulate_keystrokes("down up");
    assert_eq!(
        palette(&fx, cx)
            .expect("palette")
            .read_with(cx, |p, _| p.selected()),
        0
    );
    cx.update(|window, cx| window.click(("command-palette-row", 0usize), cx));
    cx.run_until_parked();
    assert!(palette(&fx, cx).is_none());
    assert!(fx.view.read_with(cx, |view, _| view.settings_open()));

    fx.view.update_in(cx, |view, window, cx| {
        view.close_settings(window, cx);
    });
    open_palette(cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(fx.view.read_with(cx, |view, _| view.settings_open()));
}

#[gpui::test]
fn palette_toggles_standard_draft_in_the_active_editor(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open_file(&fx, cx, "a.md");
    let editor = fx
        .view
        .read_with(cx, |view, _| view.active_editor().expect("editor").clone());
    let model = fx
        .view
        .read_with(cx, |view, _| view.model().expect("workspace").clone());

    open_palette(cx);
    cx.simulate_input("Toggle Draft Status");
    assert_eq!(listed(&fx, cx), [TOGGLE_DRAFT_ID]);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    let text = model.read_with(cx, |model, cx| {
        model
            .document(editor.read(cx).document_id())
            .expect("document")
            .text()
            .to_string()
    });
    assert_eq!(text, "---\ndraft: true\n---\n\n# Alpha\n");
    assert!(palette(&fx, cx).is_none());
    assert!(cx.update(|window, cx| editor.read(cx).focus().is_focused(window)));
}

#[gpui::test]
fn escape_restores_editor_focus_and_projection_targets_the_original_split(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open_file(&fx, cx, "a.md");
    fx.view.update_in(cx, |view, window, cx| {
        view.split_right(window, cx);
    });
    open_file(&fx, cx, "b.md");
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_pane_index()),
        Some(1)
    );
    let a = fx.view.read_with(cx, |view, _cx| {
        view.editor_in_pane(0, view.pane_tabs(0).expect("left tabs")[0])
            .expect("left editor")
            .clone()
    });
    let b = fx.view.read_with(cx, |view, _| {
        view.active_editor().expect("right editor").clone()
    });

    open_palette(cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.update(|window, cx| b.read(cx).focus().is_focused(window)));

    open_palette(cx);
    cx.simulate_input("Toggle Live");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        b.read_with(cx, |editor, cx| editor.projection(cx)),
        ProjectionPolicy::RawSource
    );
    assert_eq!(
        a.read_with(cx, |editor, cx| editor.projection(cx)),
        ProjectionPolicy::LiveWysiwyg
    );
    assert!(cx.update(|window, cx| b.read(cx).focus().is_focused(window)));
}

#[gpui::test]
fn disabled_context_commands_show_reason_and_never_open_the_media_picker(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    fx.view
        .update_in(cx, |view, window, cx| {
            let path = view
                .model()
                .expect("workspace")
                .read(cx)
                .session()
                .resolve("deck.pdf")
                .expect("PDF path");
            view.open_pdf(&path, window, cx)
        })
        .expect("open PDF");
    cx.run_until_parked();
    assert!(fx.view.read_with(cx, |view, _| view.active_pdf().is_some()));
    open_palette(cx);
    cx.simulate_input("Insert Image");
    assert_eq!(listed(&fx, cx), [INSERT_MEDIA_ID]);
    assert!(
        !palette(&fx, cx)
            .expect("palette")
            .read_with(cx, |p, _| p.selected_enabled())
    );
    cx.simulate_keystrokes("enter");
    assert!(!cx.did_prompt_for_paths());
    assert!(palette(&fx, cx).is_some(), "disabled Enter is inert");
    cx.update(|window, cx| window.click(("command-palette-row", 0usize), cx));
    cx.run_until_parked();
    assert!(!cx.did_prompt_for_paths());
    assert!(palette(&fx, cx).is_some(), "disabled click is inert");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(palette(&fx, cx).is_none());
}

#[gpui::test]
fn cjk_search_and_recent_ids_survive_locale_changes(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    cx.update(|_, cx| {
        pica_ui::i18n::set_locale("zh-CN", cx);
    });
    open_palette(cx);
    cx.simulate_input("设置");
    assert_eq!(listed(&fx, cx), [OPEN_SETTINGS_ID]);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(fx.view.read_with(cx, |view, _| view.settings_open()));
    fx.view.update_in(cx, |view, window, cx| {
        view.close_settings(window, cx);
    });
    cx.update(|_, cx| {
        pica_ui::i18n::set_locale("en", cx);
    });
    open_palette(cx);
    assert_eq!(listed(&fx, cx).first(), Some(&OPEN_SETTINGS_ID));
}

#[gpui::test]
fn focus_loss_cancels_without_executing(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open_file(&fx, cx, "a.md");
    let editor = fx
        .view
        .read_with(cx, |view, _| view.active_editor().expect("editor").clone());
    open_palette(cx);
    cx.simulate_input("Toggle Live");
    fx.view.update_in(cx, |view, window, cx| {
        view.open_settings(window, cx);
    });
    cx.run_until_parked();
    assert!(palette(&fx, cx).is_none());
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.projection(cx)),
        ProjectionPolicy::LiveWysiwyg
    );
    cx.simulate_keystrokes("enter");
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.projection(cx)),
        ProjectionPolicy::LiveWysiwyg
    );
}

#[gpui::test]
fn palette_media_command_imports_through_the_original_editor(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    fx.view.update_in(cx, |view, window, cx| {
        view.new_file(window, cx);
    });
    cx.run_until_parked();
    let editor = fx
        .view
        .read_with(cx, |view, _| view.active_editor().expect("editor").clone());
    let focus = editor.read_with(cx, |editor, _cx| editor.focus().clone());
    let sources = tempfile::tempdir().expect("sources");
    let source = sources.path().join("palette picked.png");
    std::fs::write(&source, png()).expect("source PNG");

    open_palette(cx);
    cx.simulate_input("Insert Image");
    cx.simulate_keystrokes("enter");
    cx.simulate_path_prompt_response(move |options| {
        assert!(options.files);
        assert!(!options.directories);
        assert!(options.multiple);
        Some(vec![source])
    });
    cx.run_until_parked();
    assert!(palette(&fx, cx).is_none());
    let inserted = active_text(&fx, cx);
    assert!(inserted.starts_with("![](assets/pica-"), "{inserted}");
    assert!(inserted.ends_with(".png)"), "{inserted}");
    cx.update(|window, cx| assert_eq!(window.focused(cx).as_ref(), Some(&focus)));
}

#[gpui::test]
fn backdrop_click_cancels(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open_palette(cx);
    assert!(palette(&fx, cx).is_some());
    cx.simulate_click(gpui::point(px(5.0), px(5.0)), Modifiers::default());
    cx.run_until_parked();
    assert!(palette(&fx, cx).is_none());
}
