#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use rune::{Env, Key, KeyEvent, Runtime};

use super::*;
use crate::test_support::{has_live_key, live_element};
use crate::theme::WorkbenchTheme;

struct SyncTestHost {
    panel: SyncPanelState,
}

fn sync_host_view(state: &SyncTestHost, cx: &mut rune::Cx<SyncTestHost>) -> El {
    let theme = WorkbenchTheme::new(cx.env().system_dark);
    settings_card_view(&state.panel, theme, |host: &mut SyncTestHost| {
        &mut host.panel
    })
}

fn sync_runtime(panel: SyncPanelState) -> Runtime<SyncTestHost> {
    let mut rt = Runtime::new(
        SyncTestHost { panel },
        sync_host_view,
        (760.0, 900.0),
        Env::new(true, 1.0),
    );
    rt.frame(0.0);
    rt
}

fn settle(rt: &mut Runtime<SyncTestHost>) {
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
}

fn wait_until_idle(panel: &mut SyncPanelState) -> Vec<SyncHostAction> {
    let mut collected = Vec::new();
    for _ in 0..1000 {
        let (_, actions) = panel.poll();
        collected.extend(actions);
        if !panel.is_running() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let (_, actions) = panel.poll();
    collected.extend(actions);
    assert!(
        !panel.is_running(),
        "sync panel worker did not become idle within 10s"
    );
    collected
}

#[test]
fn sync_panel_defaults_to_unencrypted_local_backup_and_roundtrips_immediately() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("notes");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("hello.md"), "# Hello Sync\n\nOriginal copy.\n").unwrap();

    // Out of the box: ready to back up locally with zero setup, unencrypted,
    // manual by default, and 1-hour interval when scheduled backup is enabled.
    let mut panel = SyncPanelState::new(&ws, true);
    assert_eq!(panel.backend_choice, BackendChoice::LocalDir);
    assert!(!panel.editing_config);
    let default_cfg = panel.config().expect("default local config");
    assert!(!default_cfg.encrypted);
    assert!(!default_cfg.auto_backup_on_save);
    assert_eq!(default_cfg.auto_backup_interval_mins, 60);
    assert!(matches!(
        default_cfg.backend,
        BackendConfig::LocalDir { .. }
    ));

    // Request backup immediately without filling out any setup form!
    panel.request_backup();
    let (_, actions) = panel.poll();
    assert!(matches!(
        actions.as_slice(),
        [SyncHostAction::SaveAllThen(PendingSyncOp::Backup)]
    ));
    panel.proceed(PendingSyncOp::Backup);
    wait_until_idle(&mut panel);
    assert_eq!(panel.snapshots().len(), 1);
    let snap_id = panel.snapshots()[0].id.clone();

    // Corrupt note locally and restore from snapshot!
    std::fs::write(ws.join("hello.md"), "# Corrupted\n").unwrap();
    panel.proceed(PendingSyncOp::Restore(snap_id));
    let restore_actions = wait_until_idle(&mut panel);
    assert!(
        restore_actions
            .iter()
            .any(|a| matches!(a, SyncHostAction::ReconcileOpenDocs))
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("hello.md")).unwrap(),
        "# Hello Sync\n\nOriginal copy.\n"
    );

    // Run GC cleanly.
    panel.request_gc();
    wait_until_idle(&mut panel);
    assert!(panel.last_gc.is_some());
}

#[test]
fn sync_settings_card_uses_unified_boolean_and_segmented_controls_with_independent_config_lifecycle()
 {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("notes");
    std::fs::create_dir_all(&ws).unwrap();
    let mut rt = sync_runtime(SyncPanelState::new(&ws, true));

    // Auto-backup starts off, so interval segmented control is hidden.
    assert!(has_live_key(&rt, "sync-auto-backup-switch"));
    assert_eq!(live_element(&rt, "sync-auto-backup-switch").role, "switch");
    assert!(!has_live_key(&rt, "sync-auto-interval"));

    // Toggle auto-backup on -> interval segmented control mounts and persists to `.pica-sync.toml`.
    rt.click("sync-auto-backup-switch");
    settle(&mut rt);
    assert!(rt.state.panel.auto_backup_enabled);
    assert!(has_live_key(&rt, "sync-auto-interval"));
    assert!(has_live_key(&rt, "sync-auto-interval/segment2"));
    assert!(
        ws.join(".pica-sync.toml").is_file(),
        "sync panel persists its own .pica-sync.toml independently of SettingsSession"
    );

    // Pick 30 min (segment1) via click, then arrow right to 60 min (segment2).
    rt.click("sync-auto-interval/segment1");
    settle(&mut rt);
    assert_eq!(rt.state.panel.auto_backup_interval_mins, 30);

    rt.key(KeyEvent::from(Key::Right));
    settle(&mut rt);
    assert_eq!(rt.state.panel.auto_backup_interval_mins, 60);

    // Verify independent `.pica-sync.toml` reflects the interval without global Settings Save.
    let saved_cfg = SyncRepoConfig::load_from_workspace(&ws).unwrap().unwrap();
    assert!(saved_cfg.auto_backup_on_save);
    assert_eq!(saved_cfg.auto_backup_interval_mins, 60);

    // Busy state disables the switch and surfaces explicit disabled reason text.
    rt.state.panel.busy = Some(SyncOpKind::Backup);
    rt.invalidate();
    settle(&mut rt);
    assert!(has_live_key(&rt, "sync-auto-backup-switch-disabled-reason"));
    assert!(has_live_key(&rt, "sync-busy-banner"));
}

#[test]
fn sync_config_form_uses_segmented_backend_selector_and_switches_fields_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("notes");
    std::fs::create_dir_all(&ws).unwrap();
    let mut rt = sync_runtime(SyncPanelState::new(&ws, true));

    rt.click("sync-edit-config-btn");
    settle(&mut rt);
    assert!(has_live_key(&rt, "sync-config-form"));
    assert!(has_live_key(&rt, "sync-backend-selector"));
    assert_eq!(
        live_element(&rt, "sync-backend-selector").role,
        "radiogroup"
    );

    // Local backend mounts local path SettingItem with trailing Browse & Reset buttons.
    assert!(has_live_key(&rt, "sync-local-path"));
    assert!(has_live_key(&rt, "sync-local-browse-btn"));
    assert!(has_live_key(&rt, "sync-local-default-btn"));
    assert!(!has_live_key(&rt, "sync-s3-endpoint"));
    assert!(!has_live_key(&rt, "sync-webdav-url"));

    // Switch to S3 via SegmentedControl -> S3 fields + path-style boolean switch mount.
    rt.click("sync-backend-selector/segment1");
    settle(&mut rt);
    assert_eq!(rt.state.panel.backend_choice, BackendChoice::S3);
    assert!(has_live_key(&rt, "sync-s3-endpoint"));
    assert!(has_live_key(&rt, "sync-s3-secret-key"));
    assert!(has_live_key(&rt, "sync-s3-path-style"));
    assert_eq!(live_element(&rt, "sync-s3-path-style").role, "switch");
    assert!(rt.state.panel.s3_path_style);

    rt.click("sync-s3-path-style");
    settle(&mut rt);
    assert!(!rt.state.panel.s3_path_style);

    // Empty S3 form save routes validation error to SyncHostAction::Toast without inline banner.
    rt.click("sync-backend-selector/segment1");
    settle(&mut rt);
    rt.click("sync-save-config-btn");
    settle(&mut rt);
    assert!(!has_live_key(&rt, "sync-notice-banner"));
    assert!(
        rt.state
            .panel
            .pending_actions
            .iter()
            .any(|a| matches!(a, SyncHostAction::Toast { is_error: true, .. }))
    );

    // Switch to WebDAV via SegmentedControl, then back to Local with Home key.
    rt.click("sync-backend-selector/segment2");
    settle(&mut rt);
    assert_eq!(rt.state.panel.backend_choice, BackendChoice::WebDav);
    assert!(has_live_key(&rt, "sync-webdav-url"));
    assert!(has_live_key(&rt, "sync-webdav-pass"));
    assert!(!has_live_key(&rt, "sync-s3-endpoint"));

    rt.key(KeyEvent::from(Key::Home));
    settle(&mut rt);
    assert_eq!(rt.state.panel.backend_choice, BackendChoice::LocalDir);
    assert!(has_live_key(&rt, "sync-local-path"));
}

#[test]
fn tick_auto_backup_loads_config_only_and_trims_summaries_when_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("notes");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&ws).unwrap();
    let mut cfg = SyncRepoConfig::new(
        "repo-lazy".to_owned(),
        BackendConfig::LocalDir { path: repo.clone() },
        false,
    );
    cfg.auto_backup_on_save = false;
    cfg.save_to_workspace(&ws).unwrap();

    let backend = pica_sync::LocalDirBackend::new(repo.clone()).unwrap();
    let engine = SyncEngine::open(&ws, &cfg, &backend, &RepoSecrets::default()).unwrap();
    for i in 0..5 {
        std::fs::write(ws.join("note.md"), format!("version {i}\n")).unwrap();
        engine.backup(&format!("snap {i}"), |_| {}).unwrap();
    }

    let mut panel = SyncPanelState::new(&ws, true);
    panel.tick_auto_backup(Instant::now(), true);
    wait_until_idle(&mut panel);
    assert!(panel.config_loaded);
    assert!(!panel.snapshots_loaded);
    assert!(panel.snapshots().is_empty());
    assert_eq!(panel.cached_snapshot_count(), 0);
    assert_eq!(panel.cached_snapshot_bytes(), 0);

    // Opening the Backup settings card loads lightweight summaries lazily.
    panel.set_visible(true);
    wait_until_idle(&mut panel);
    assert!(panel.snapshots_loaded);
    assert_eq!(panel.cached_snapshot_count(), 5);
    assert!(panel.cached_snapshot_bytes() > 0);
    assert!(panel.cached_snapshot_bytes() < 4096);

    // Closing the card and trimming idle capacity releases cached summary memory back to 0.
    panel.set_visible(false);
    panel.trim_idle_capacity();
    assert!(!panel.snapshots_loaded);
    assert_eq!(panel.cached_snapshot_count(), 0);
    assert_eq!(panel.cached_snapshot_bytes(), 0);
}
