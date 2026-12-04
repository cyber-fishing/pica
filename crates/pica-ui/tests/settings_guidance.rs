//! The settings page tells the user what each category configures, when it
//! applies and what is missing; search and About reach those texts.

#![allow(
    clippy::expect_used,
    reason = "integration test crates do not inherit the lib test allowances"
)]

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use pica_settings::SettingsStore;
use pica_ui::settings::{BuildInfo, MCP_GUIDE_URL, STATUS_PAGE_URL, SettingsSection};
use pica_ui::{SettingsManager, SettingsPanel, WorkbenchView};

use SettingsSection::{
    About, Appearance, Editor, Files, General, Git, Keybindings, Plugins, Typography,
};

fn open(cx: &mut TestAppContext) -> (Entity<SettingsPanel>, &mut VisualTestContext) {
    cx.update(|cx| {
        pica_ui::components::init(cx);
        pica_ui::keymap::install(cx);
        pica_ui::i18n::assume_system_languages(&["en"], cx);
        let manager = SettingsManager::install(SettingsStore::in_memory(), cx);
        manager.update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("git", true);
            settings.plugins.set_enabled("live_mcp", true);
            manager
                .save(settings, cx)
                .expect("enable settings under test");
        });
    });
    let slot: Rc<RefCell<Option<Entity<WorkbenchView>>>> = Rc::default();
    let out = Rc::clone(&slot);
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        pica_ui::components::window_root(view, window, cx)
    });
    let view = slot.borrow_mut().take().expect("workbench built");
    visual.simulate_resize(gpui::size(gpui::px(900.0), gpui::px(650.0)));
    view.update_in(visual, |view, window, cx| view.open_settings(window, cx));
    let panel = view.read_with(visual, |view, _| view.settings().clone());
    (panel, visual)
}

fn sections_for(
    panel: &Entity<SettingsPanel>,
    cx: &mut VisualTestContext,
    query: &str,
) -> Vec<SettingsSection> {
    panel.update(cx, |panel, cx| panel.set_query(query.to_owned(), cx));
    panel.read_with(cx, |panel, _| panel.visible_sections())
}

#[gpui::test]
fn search_matches_status_scope_and_feature_texts(cx: &mut TestAppContext) {
    let (panel, cx) = open(cx);
    let cases: [(&str, &[SettingsSection]); 15] = [
        ("Agent Review", &[Plugins]),
        ("installed with pica", &[About]),
        ("markdown formatter", &[Plugins]),
        ("write permission", &[Plugins]),
        ("Live availability", &[Plugins]),
        ("rolls back only", &[Typography]),
        ("file-opening behavior", &[Files]),
        ("cancels only this window's preview", &[Appearance]),
        ("every open window", &[General]),
        ("wrapped-line", &[Typography]),
        ("platform", &[About]),
        ("after delay", &[Files]),
        ("send-pack", &[Git]),
        ("push command", &[Git]),
        (env!("CARGO_PKG_VERSION"), &[About]),
    ];
    for (query, expected) in cases {
        assert_eq!(sections_for(&panel, cx, query), expected, "{query}");
    }
}

/// Whether an element with this debug selector prefix and text is laid out.
fn shown(cx: &mut VisualTestContext, prefix: &str, text: &str) -> bool {
    // `debug_bounds` wants a `'static` selector; a test may leak a few strings.
    let selector: &'static str = Box::leak(format!("{prefix}:{text}").into_boxed_str());
    cx.debug_bounds(selector).is_some()
}

#[gpui::test]
fn an_empty_search_is_announced_and_cleared_by_click(cx: &mut TestAppContext) {
    let (panel, cx) = open(cx);
    let all = panel.read_with(cx, |panel, _| panel.visible_sections());
    assert!(sections_for(&panel, cx, "no setting matches this").is_empty());
    cx.update(|window, cx| window.render_frame(cx));
    assert!(shown(
        cx,
        "settings-no-results",
        "No settings match \"no setting matches this\"."
    ));
    cx.update(|window, cx| window.click("settings-clear-search", cx));
    assert_eq!(panel.read_with(cx, |panel, _| panel.query().to_owned()), "");
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.visible_sections()),
        all
    );
}

#[gpui::test]
fn an_empty_search_is_cleared_from_the_keyboard(cx: &mut TestAppContext) {
    let (panel, cx) = open(cx);
    let all = panel.read_with(cx, |panel, _| panel.visible_sections());
    panel.update_in(cx, |panel, window, cx| panel.focus(window, cx));
    assert!(sections_for(&panel, cx, "no setting matches this").is_empty());
    cx.update(|window, cx| window.render_frame(cx));
    // Search is first in keyboard order; the clear button follows it.
    cx.simulate_keystrokes("tab");
    cx.update(|window, cx| window.render_frame(cx));
    let focused = cx.update(|window, _| {
        window
            .elements()
            .iter()
            .find(|element| element.focused() == Some(true))
            .and_then(|element| element.label().map(str::to_owned))
    });
    assert_eq!(focused.as_deref(), Some("Clear search"));
    let enter = gpui::Keystroke::parse("enter").expect("enter");
    cx.simulate_event(gpui::KeyDownEvent {
        keystroke: enter.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(gpui::KeyUpEvent { keystroke: enter });
    cx.run_until_parked();
    assert_eq!(panel.read_with(cx, |panel, _| panel.query().to_owned()), "");
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.visible_sections()),
        all
    );
}

#[gpui::test]
fn every_category_renders_its_status_and_scope_text(cx: &mut TestAppContext) {
    let (panel, cx) = open(cx);
    let expected: [(SettingsSection, Vec<String>); 7] = [
        (General, vec![r#"Available now: interface language."#.to_owned(), r#"Applies when you press Save, in every open window. Cancel discards the change."#.to_owned()]),
        (Appearance, vec![r#"Available now: light, dark or follow the system."#.to_owned(), r#"Previewed at once in every window. Save keeps it for the next launch; Cancel or Esc cancels only this window's preview."#.to_owned()]),
        (Typography, vec![r#"Available now: body font size, line height, paragraph spacing, wrapped-line spacing and letter spacing."#.to_owned(), r#"Previewed live below and in open documents. Save keeps it; Cancel or Esc rolls back only this window's preview. Zoom shortcuts change the body font size and save it immediately."#.to_owned()]),
        (Editor, vec!["Manage formatting and rendering extensions in Official Plugins.".to_owned()]),
        (Files, vec![r#"Configure auto save and file-opening behavior."#.to_owned(), r#"Applies when you press Save."#.to_owned()]),
        (Git, vec![r#"Available now: push command."#.to_owned(), r#"Applies when you press Save, to every push from the Git panel, GitHub docs site and pica publish-site without restarting."#.to_owned()]),
        (About, vec![r#"Export works from the desktop Export panel, the CLI and MCP, using the Pandoc and Typst installed with Pica. The status page lists what is done, partial, missing and only proposed."#.to_owned(), BuildInfo::current().version.to_owned()]),
    ];
    for (section, texts) in expected {
        panel.update(cx, |panel, cx| panel.select_section(section, cx));
        cx.update(|window, cx| window.render_frame(cx));
        for text in texts {
            assert!(
                shown(cx, "settings-guidance", &text) || shown(cx, "settings-about", &text),
                "{section:?} shows {text:?}"
            );
        }
    }
}

#[gpui::test]
fn official_plugins_have_independent_accessible_switches(cx: &mut TestAppContext) {
    let (panel, cx) = open(cx);
    panel.update(cx, |panel, cx| panel.select_section(Plugins, cx));
    cx.update(|window, cx| window.render_frame(cx));
    cx.update(|window, _| {
        for item in ["Markdown Formatter", "Mermaid Diagrams", "Feishu Sync"] {
            window.find_by_label(item);
        }
        #[cfg(feature = "syntax-highlighting")]
        window.find_by_label("Code Highlighting");
    });
}

#[gpui::test]
fn mcp_has_real_controls_and_opens_the_user_guide(cx: &mut TestAppContext) {
    let (panel, cx) = open(cx);
    panel.update(cx, |panel, cx| {
        panel.set_query("live mcp".to_owned(), cx);
        panel.select_section(Plugins, cx);
    });
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("settings-mcp").is_some());
    assert!(shown(
        cx,
        "settings-mcp-live-status",
        "Enabled, but a workspace must be opened first"
    ));
    assert!(cx.debug_bounds("settings-planned").is_none());
    assert!(panel.update(cx, |panel, cx| panel.open_mcp_guide(cx)));
    assert_eq!(cx.opened_url().as_deref(), Some(MCP_GUIDE_URL));
}

#[gpui::test]
fn about_opens_the_status_page_through_the_url_policy(cx: &mut TestAppContext) {
    let (panel, cx) = open(cx);
    assert_eq!(BuildInfo::current().version, env!("CARGO_PKG_VERSION"));
    assert!(panel.update(cx, |panel, cx| panel.open_status_page(cx)));
    assert_eq!(cx.opened_url().as_deref(), Some(STATUS_PAGE_URL));
}

#[gpui::test]
fn an_available_update_is_shown_and_only_its_release_page_opens(cx: &mut TestAppContext) {
    let (panel, cx) = open(cx);
    panel.update(cx, |panel, cx| panel.select_section(About, cx));
    assert!(!panel.update(cx, |panel, cx| panel.open_release_page(cx)));
    panel.update(cx, |panel, cx| {
        panel.check_for_updates_with(cx, || {
            pica_release::evaluate(
                "0.1.0",
                r#"{"tag_name":"v99.0.0","html_url":"https://github.com/shihuaidexianyu/pica/releases/tag/v99.0.0","draft":false,"prerelease":false}"#,
            )
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(shown(cx, "settings-about", "Pica 99.0.0 is available."));
    assert!(panel.update(cx, |panel, cx| panel.open_release_page(cx)));
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("https://github.com/shihuaidexianyu/pica/releases/tag/v99.0.0")
    );
}

#[gpui::test]
fn an_offline_update_check_is_a_nonblocking_status(cx: &mut TestAppContext) {
    let (panel, cx) = open(cx);
    panel.update(cx, |panel, cx| panel.select_section(About, cx));
    panel.update(cx, |panel, cx| {
        panel.check_for_updates_with(cx, || {
            Err(pica_release::UpdateError::Transport(
                "fake offline".to_owned(),
            ))
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(shown(
        cx,
        "settings-about",
        "Updates cannot be checked right now. Editing is unaffected; try again later."
    ));
    assert!(!panel.update(cx, |panel, cx| panel.open_release_page(cx)));
}

#[gpui::test]
fn plugin_management_finds_commands_and_filters_by_the_draft_activation(cx: &mut TestAppContext) {
    let (panel, cx) = open(cx);
    assert_eq!(
        sections_for(&panel, cx, "Insert Image or Media"),
        [Keybindings, Plugins]
    );
    panel.update(cx, |panel, cx| panel.select_section(Plugins, cx));
    cx.update(|window, cx| window.render_frame(cx));
    cx.update(|window, _| window.find_by_label("Note Media"));

    cx.update(|window, cx| window.click("plugins-enabled-only", cx));
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.update(|window, _| window.try_find("plugins-show-all").is_some()));

    panel.update(cx, |panel, cx| {
        panel.set_plugin_enabled("note_media", true, cx)
    });
    cx.update(|window, cx| window.render_frame(cx));
    cx.update(|window, _| {
        window.find_by_label("Note Media");
        window.find_by_label("Media asset folder");
        assert!(window.try_find("plugins-show-all").is_none());
    });

    panel.update_in(cx, |panel, window, cx| panel.cancel(window, cx));
    assert!(!panel.read_with(cx, |panel, _| panel.draft().plugins.enabled("note_media")));
}
