use gpui::{AppContext as _, TestAppContext};
use pica_publish::{ConfigValues, StateStore};

use super::*;

fn panel(root: &std::path::Path, cx: &mut TestAppContext) -> gpui::Entity<PublishPanel> {
    let registry = Arc::new(Registry::builtin());
    cx.new(|_| PublishPanel::new(root.to_path_buf(), WorkspaceConfig::default(), registry))
}

#[gpui::test]
fn the_state_is_read_once_each_time_the_panel_is_shown(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("workspace");
    let store = StateStore::new(root.path(), WorkspaceConfig::default());
    let mut state = PublishState::default();
    let mut values = ConfigValues::new();
    values.set_text("folder", "站点 🌱 docs");
    state.upsert("git-remote", "origin:gh-pages/站点 🌱 docs", &values);
    store.save(&state).expect("save");
    let panel = panel(root.path(), cx);
    panel.update(cx, |panel, cx| panel.set_visible(false, cx));
    cx.run_until_parked();
    assert!(panel.read_with(cx, |panel, _| panel.targets().is_none()));
    panel.update(cx, |panel, cx| panel.set_visible(true, cx));
    cx.run_until_parked();
    panel.read_with(cx, |panel, _| {
        let targets = panel.targets().expect("read");
        assert_eq!(targets[0].name, "origin:gh-pages/站点 🌱 docs");
        assert!(panel.failure().is_none());
    });
}

#[gpui::test]
fn a_damaged_state_file_is_reported(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("workspace");
    let store = StateStore::new(root.path(), WorkspaceConfig::default());
    store.save(&PublishState::default()).expect("folder");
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
