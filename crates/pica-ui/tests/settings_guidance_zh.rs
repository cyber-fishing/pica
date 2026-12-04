//! The settings guidance in Simplified Chinese. The UI language is
//! process-wide, so this lives in its own test binary instead of racing the
//! English tests.

#![allow(
    clippy::expect_used,
    reason = "integration test crates do not inherit the lib test allowances"
)]

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use gpui_kit::test::TestWindowExt as _;
use pica_settings::{Language, SettingsStore};
use pica_ui::settings::SettingsSection::{About, Git, Plugins, Typography};
use pica_ui::{SettingsManager, SettingsPanel, WorkbenchView};

fn open(cx: &mut TestAppContext) -> (Entity<SettingsPanel>, &mut VisualTestContext) {
    cx.update(|cx| {
        pica_ui::components::init(cx);
        pica_ui::keymap::install(cx);
        pica_ui::i18n::assume_system_languages(&["en"], cx);
        SettingsManager::install(SettingsStore::in_memory(), cx);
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

#[gpui::test]
fn search_follows_the_saved_language(cx: &mut TestAppContext) {
    let (panel, cx) = open(cx);
    panel.update(cx, |panel, cx| {
        panel.set_language(Language::SimplifiedChinese, cx);
        panel.set_plugin_enabled("git", true, cx);
    });
    assert!(panel.update(cx, |panel, cx| panel.save(cx)));
    let sections = |cx: &mut VisualTestContext, query: &str| {
        panel.update(cx, |panel, cx| panel.set_query(query.to_owned(), cx));
        panel.read_with(cx, |panel, _| panel.visible_sections())
    };
    assert_eq!(sections(cx, "笔记媒体"), [Plugins]);
    assert_eq!(sections(cx, "块内换行间距"), [Typography]);
    assert_eq!(sections(cx, "能力状态页"), [About]);
    assert_eq!(sections(cx, "推送命令"), [Git]);
    assert_eq!(sections(cx, "停顿后").len(), 1);
}

#[gpui::test]
fn conflicting_draft_shows_the_chinese_warning(cx: &mut TestAppContext) {
    let (panel, cx) = open(cx);
    panel.update(cx, |panel, cx| {
        panel.set_language(Language::SimplifiedChinese, cx);
    });
    assert!(panel.update(cx, |panel, cx| panel.save(cx)));
    let input = panel.read_with(cx, |panel, _| panel.font_size().clone());
    cx.update(|window, cx| {
        input.update(cx, |input, cx| input.set_text("24".to_owned(), window, cx));
    });
    cx.update(|_, cx| {
        let manager = SettingsManager::global(cx).expect("manager");
        manager.update(cx, |manager, cx| {
            let mut committed = manager.settings().clone();
            committed.typography.font_size = 20.0;
            manager.save(committed, cx).expect("external save");
        });
    });
    assert!(panel.read_with(cx, |panel, _| panel.has_conflict()));
    cx.update(|window, cx| window.render_frame(cx));
    let message = "另一窗口已修改同一设置。你的未保存值已保留；保存可覆盖另一窗口的修改，取消则重新载入已保存设置。";
    let selector = Box::leak(format!("settings-conflict:{message}").into_boxed_str());
    assert!(cx.debug_bounds(selector).is_some());
}
