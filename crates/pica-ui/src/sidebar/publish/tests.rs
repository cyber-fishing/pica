use std::cell::RefCell;
use std::rc::Rc;

use gpui::{AppContext as _, TestAppContext};
use pica_publish::{ConfigValues, LastResult, PublishState, StateStore};

use super::row::result_text;
use super::*;
use crate::shell::site_publish::age_text;

fn panel(root: &std::path::Path, cx: &mut TestAppContext) -> gpui::Entity<PublishPanel> {
    let registry = Arc::new(Registry::builtin());
    cx.new(|_| PublishPanel::new(root.to_path_buf(), WorkspaceConfig::default(), registry))
}

fn store(root: &std::path::Path) -> StateStore {
    StateStore::new(root, WorkspaceConfig::default())
}

fn remote(folder: &str) -> ConfigValues {
    let mut values = ConfigValues::new();
    values.set_text("remote", "/srv/远端 🙂/site.git");
    values.set_text("branch", "gh-pages");
    values.set_text("folder", folder);
    values
}

#[gpui::test]
fn the_state_is_read_once_each_time_the_panel_is_shown(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("workspace");
    store(root.path())
        .update(|state| state.upsert("git-remote", "stored name", &remote("站点 🌱 docs")))
        .expect("save");
    let panel = panel(root.path(), cx);
    panel.update(cx, |panel, cx| panel.set_visible(false, cx));
    cx.run_until_parked();
    assert!(panel.read_with(cx, |panel, _| panel.targets().is_none()));
    panel.update(cx, |panel, cx| panel.set_visible(true, cx));
    cx.run_until_parked();
    panel.read_with(cx, |panel, _| {
        let targets = panel.targets().expect("read");
        assert_eq!(
            targets[0].title(),
            Some("/srv/远端 🙂/site.git:gh-pages/站点 🌱 docs")
        );
        assert!(panel.failure().is_none());
    });
}

#[gpui::test]
fn a_forged_state_is_titled_by_its_settings_and_never_presets_force(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("workspace");
    let mut forged = remote("站点 🌱 docs");
    forged.set_flag("force", true);
    forged.set_flag("strict", true);
    let mut bad = remote("x");
    bad.set_text("url", "https://example.org/?token=example-secret");
    store(root.path())
        .update(|state| {
            state.upsert("git-remote", "origin:gh-pages", &forged);
            state.upsert("git-remote", "origin:gh-pages", &bad);
        })
        .expect("forge");
    let panel = panel(root.path(), cx);
    panel.update(cx, |panel, cx| panel.set_visible(true, cx));
    cx.run_until_parked();
    panel.read_with(cx, |panel, _| {
        let targets = panel.targets().expect("read");
        assert_eq!(
            targets[0].title(),
            Some("/srv/远端 🙂/site.git:gh-pages/站点 🌱 docs"),
            "never the stored name"
        );
        let values = &targets[0].restored.as_ref().expect("valid").values;
        assert!(!values.flag("force"));
        assert!(!values.flag("strict"));
        assert!(
            targets[1].restored.is_err(),
            "unsafe settings are not offered"
        );
        assert_eq!(targets[1].title(), None);
    });
}

#[gpui::test]
fn removing_a_target_forgets_it_and_tells_the_workbench(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("workspace");
    let (kept, gone) = store(root.path())
        .update(|state| {
            (
                state.upsert("git-remote", "a", &remote("留下")),
                state.upsert("git-remote", "b", &remote("去掉 🙂")),
            )
        })
        .expect("save");
    let panel = panel(root.path(), cx);
    let removed = Rc::new(RefCell::new(0));
    let count = Rc::clone(&removed);
    cx.update(|cx| {
        cx.subscribe(&panel, move |_, event: &PublishPanelEvent, _| {
            if matches!(event, PublishPanelEvent::Removed) {
                *count.borrow_mut() += 1;
            }
        })
        .detach();
    });
    panel.update(cx, |panel, cx| {
        panel.set_visible(true, cx);
        panel.remove(gone.clone(), cx);
    });
    cx.run_until_parked();
    assert_eq!(*removed.borrow(), 1);
    let state = store(root.path()).load().expect("load");
    assert!(state.get(&gone).is_none());
    assert!(state.get(&kept).is_some());
    panel.read_with(cx, |panel, _| {
        let targets = panel.targets().expect("read again");
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].id, kept);
    });
}

#[gpui::test]
fn a_damaged_state_file_is_reported(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("workspace");
    std::fs::create_dir(root.path().join(".pica-publish")).expect("folder");
    std::fs::write(
        root.path().join(pica_workspace::PUBLISH_STATE_FILE),
        "{ not json",
    )
    .expect("damage");
    let panel = panel(root.path(), cx);
    panel.update(cx, |panel, cx| panel.set_visible(true, cx));
    cx.run_until_parked();
    panel.read_with(cx, |panel, _| {
        assert!(panel.targets().is_none());
        assert!(
            panel
                .failure()
                .is_some_and(|detail| detail.contains("damaged"))
        );
    });
    panel.update(cx, |panel, cx| {
        let mut state = PublishState::default();
        let id = state.upsert("git-remote", "x", &remote("x"));
        panel.remove(id, cx);
    });
    cx.run_until_parked();
    panel.read_with(cx, |panel, _| {
        assert!(panel.failure().is_some(), "a failed removal is reported");
    });
}

#[test]
fn the_result_line_says_never_published_or_how_long_ago() {
    assert_eq!(result_text(None), i18n::tr("publish_center.never"));
    let failed = LastResult {
        at: 0,
        ok: false,
        url: None,
        message: "x".to_owned(),
    };
    let age = age_text(0).to_string();
    assert_eq!(
        result_text(Some(&failed)),
        i18n::text("publish_center.failed_ago", &[("age".to_owned(), age)], "")
    );
}
