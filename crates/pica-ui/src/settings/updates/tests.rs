#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::settings::{in_memory_session, view};
use crate::settings_sections::SettingsSection;
use crate::test_support::has_live_key;
use rune::{Env, Runtime};
use serde_json::json;

fn new_panel() -> SettingsPanel {
    let mut panel = SettingsPanel::new("main", in_memory_session());
    panel.set_open(true);
    panel.set_active_section(SettingsSection::About);
    panel
}

fn checked() -> Box<UpdateCheck> {
    test_target(false)
}

fn test_target(installed: bool) -> Box<UpdateCheck> {
    let assets: Vec<_> = [
        "arm64.dmg",
        "x86_64.dmg",
        "windows-x86_64.zip",
        "windows-x86_64.msi",
        "linux-amd64.deb",
        "linux-x86_64.tar.gz",
        "linux-aarch64.tar.gz",
    ]
    .iter()
    .map(|suffix| {
        let name = format!("Pica-1.2.0-{suffix}");
        json!({
            "name": name,
            "browser_download_url": format!("{}/download/v1.2.0/{name}", release::RELEASES_URL),
            "state": "uploaded",
            "digest": "sha256:8c618fa5f1b78a7101706f191b2033f4cab14701c52c57413e4478e1de2be475",
            "size": 4,
        })
    })
    .collect();
    Box::new(
        release::evaluate_test_target(
            "1.0.0",
            &json!({
                "tag_name":"v1.2.0",
                "html_url":format!("{}/tag/v1.2.0", release::RELEASES_URL),
                "assets":assets,
            })
            .to_string(),
            "linux",
            "x86_64",
            installed,
        )
        .unwrap(),
    )
}

#[test]
fn startup_checks_are_opt_in_and_throttled_across_launches() {
    let mut panel = new_panel();
    panel.check_updates_on_startup();
    assert!(matches!(panel.update_check(), UpdateCheckState::Idle));
    assert!(!panel.updates.check.is_running());
    panel.set_check_updates_on_startup(true);
    assert!(panel.dirty());
    assert!(panel.save());
    assert!(panel.committed().general.check_updates_on_startup);
    let dir = tempfile::tempdir().unwrap();
    assert!(claim_daily_check(dir.path()).unwrap());
    assert!(!claim_daily_check(dir.path()).unwrap());
    let path = dir.path().join("last-update-check");
    let file = OpenOptions::new().write(true).open(path).unwrap();
    assert_eq!(file.metadata().unwrap().len(), 0);
    file.set_modified(SystemTime::now() - Duration::from_secs(86_401))
        .unwrap();
    assert!(claim_daily_check(dir.path()).unwrap());
    assert!(!claim_daily_check(dir.path()).unwrap());
    assert!(!claim_daily_check(Path::new("relative")).unwrap());
}

#[test]
fn only_an_unseen_background_update_emits_a_single_notice() {
    let mut panel = new_panel();
    for (automatic, visible, expected) in [
        (true, false, true),
        (true, true, false),
        (false, false, false),
    ] {
        panel.set_open(visible);
        panel.updates.automatic = automatic;
        panel.updates.check.inject(Some(Ok(checked())));
        assert!(panel.poll());
        assert_eq!(panel.take_update_notice().is_some(), expected);
        assert!(panel.take_update_notice().is_none());
    }
}

#[test]
fn about_only_offers_actions_that_match_the_current_step() {
    for dark in [false, true] {
        let mut rt = Runtime::new(
            new_panel(),
            |panel, cx| view(panel, cx, |p| p),
            (860.0, 720.0),
            Env::new(dark, 1.0),
        );
        let check_actions = |rt: &mut Runtime<SettingsPanel>, expected: &[&str]| {
            rt.frame(0.016);
            rt.settle_all();
            rt.frame(0.016);
            for suffix in [
                "check-updates",
                "open-release",
                "download",
                "cancel-download",
                "show-package",
                "open-installer",
            ] {
                let key = format!("settings-about-{suffix}");
                assert_eq!(
                    has_live_key(rt, &key),
                    expected.contains(&suffix),
                    "{key} {expected:?}"
                );
            }
            assert!(has_live_key(rt, "settings-update-on-startup"));
        };
        check_actions(&mut rt, &["check-updates"]);
        rt.click("settings-update-on-startup");
        rt.frame(0.016);
        assert!(rt.state.draft().general.check_updates_on_startup);
        rt.state.updates.state = UpdateCheckState::Checking;
        check_actions(&mut rt, &[]);
        rt.state.updates.state = UpdateCheckState::Done(Err("settings.update_limited"));
        check_actions(&mut rt, &["check-updates", "open-release"]);
        rt.state.updates.state = UpdateCheckState::Done(Ok(checked()));
        check_actions(&mut rt, &["download", "open-release"]);
        rt.state.updates.download = DownloadState::Downloading(49);
        let flag = Arc::new(DownloadControl::default());
        rt.state.updates.cancel = Some(Arc::clone(&flag));
        check_actions(&mut rt, &["cancel-download"]);
        rt.click("settings-about-cancel-download");
        check_actions(&mut rt, &["download", "open-release"]);
        assert!(flag.is_cancelled());
        rt.state.updates.download = DownloadState::Failed(DownloadError::Integrity);
        check_actions(&mut rt, &["download", "open-release"]);
        rt.state.updates.download = DownloadState::Ready("verified".into());
        check_actions(&mut rt, &["show-package", "check-updates"]);
        rt.state.open_verified_installer();
        assert!(
            !rt.state.updates.transfer.is_running(),
            "portable archives must never launch"
        );
        rt.state.updates.state = UpdateCheckState::Done(Ok(test_target(true)));
        check_actions(&mut rt, &["show-package", "open-installer"]);
        rt.state.updates.download = DownloadState::Verifying;
        check_actions(&mut rt, &[]);
        rt.state.updates.download = DownloadState::Changed;
        check_actions(&mut rt, &["download", "open-release"]);
    }
}

fn finish_transfer(panel: &mut SettingsPanel) {
    crate::test_support::wait_until(10, 5, "package verification", || {
        panel.poll();
        !panel.updates.transfer.is_running()
    });
}

#[test]
fn installer_handoff_requires_click_and_fresh_digest_and_respects_navigation() {
    let mut panel = new_panel();
    let directory = tempfile::tempdir().unwrap();
    let check = test_target(true);
    let package = check.package.clone().unwrap();
    let path = directory.path().join(package.file_name());
    // Existing matching bytes exercise the real transfer path without network.
    fs::write(&path, b"Pica").unwrap();
    panel.updates.state = UpdateCheckState::Done(Ok(check));
    panel.download_update(&package, directory.path().into());
    panel.set_open(false);
    finish_transfer(&mut panel);
    assert_eq!(panel.take_update_notice(), Some(UpdateNotice::Downloaded));
    assert!(panel.take_update_notice().is_none());

    panel.set_open(true);
    panel.open_verified_installer();
    assert!(matches!(panel.download_state(), DownloadState::Verifying));
    panel.set_active_section(SettingsSection::General);
    finish_transfer(&mut panel);
    assert_eq!(panel.take_update_notice(), Some(UpdateNotice::Downloaded));

    panel.set_active_section(SettingsSection::About);
    panel.open_verified_installer();
    finish_transfer(&mut panel);
    assert_eq!(
        panel.take_update_notice(),
        Some(UpdateNotice::OpenInstaller(path.clone()))
    );
    assert!(panel.take_update_notice().is_none());

    fs::write(&path, b"nope").unwrap();
    panel.open_verified_installer();
    finish_transfer(&mut panel);
    assert!(matches!(panel.download_state(), DownloadState::Changed));
    assert!(panel.take_update_notice().is_none());
}

#[test]
fn cancelled_and_visible_downloads_do_not_duplicate_notifications() {
    let mut panel = new_panel();
    panel.updates.transfer.inject_result(Ok("saved".into()));
    assert!(panel.poll());
    assert!(panel.take_update_notice().is_none());
    panel.set_open(false);
    panel
        .updates
        .transfer
        .inject_result(Err(DownloadError::Cancelled));
    assert!(panel.poll());
    assert!(panel.take_update_notice().is_none());
    panel
        .updates
        .transfer
        .inject_result(Err(DownloadError::Network));
    assert!(panel.poll());
    assert_eq!(panel.take_update_notice(), Some(UpdateNotice::Failed));
    assert!(panel.take_update_notice().is_none());
}

#[test]
fn dropping_the_window_cancels_an_active_package_transfer() {
    let control = Arc::new(DownloadControl::default());
    let mut panel = new_panel();
    panel.updates.cancel = Some(Arc::clone(&control));
    panel.set_open(false);
    assert!(
        !control.is_cancelled(),
        "the editor keeps the download running"
    );
    drop(panel);
    assert!(control.is_cancelled());
}

#[test]
fn an_explicit_quit_cancels_the_transfer_before_state_is_dropped() {
    let (_dir, mut state, _) = crate::test_support::TestWorkbench::new()
        .with_file("note.md", "hello")
        .open_markdown("note.md")
        .into_state_and_ids();
    let control = Arc::new(DownloadControl::default());
    state.with_window_mut(crate::state::MAIN_WINDOW_KEY, |window| {
        window.settings_panel.updates.cancel = Some(Arc::clone(&control));
    });
    crate::window::request_workspace_quit(&mut state, &mut rune::Tx::default());
    assert!(control.is_cancelled());
}
