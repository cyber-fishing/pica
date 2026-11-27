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
use pica_settings::{Language, SettingsStore};
use pica_ui::settings::SettingsSection::{About, Agent, Editor, Mcp, Typography};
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
    });
    assert!(panel.update(cx, |panel, cx| panel.save(cx)));
    let sections = |cx: &mut VisualTestContext, query: &str| {
        panel.update(cx, |panel, cx| panel.set_query(query.to_owned(), cx));
        panel.read_with(cx, |panel, _| panel.visible_sections())
    };
    assert_eq!(sections(cx, "尚未实装"), [Editor, Agent, Mcp]);
    assert_eq!(sections(cx, "块内换行间距"), [Typography]);
    assert_eq!(sections(cx, "能力状态页"), [About]);
    assert_eq!(sections(cx, "停顿后").len(), 1);
}
