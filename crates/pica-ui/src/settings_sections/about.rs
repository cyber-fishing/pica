//! About and updates share a single contextual action area.

use std::rc::Rc;

use pica_export::RuntimeStatus;
use pica_github::release::{
    DOCS_URL, DownloadError, MACOS_INSTALL_COMMAND, PackageKind, RELEASES_URL, ReleasePackage,
};
use rune::{El, col, el, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize};

use crate::i18n::{SIMPLIFIED_CHINESE, current_locale, tr, tr_fmt};
use crate::setting_item::{self, SettingItemMeta};
use crate::settings::{
    DownloadState, ExportHealthState, PanelLens, SettingsPanel, UpdateCheckState,
};
use crate::theme::WorkbenchTheme;

use super::{section_heading_block, small_button};

pub(crate) fn about_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let version =
        tr_fmt!("settings.about_host_version", version => env!("CARGO_PKG_VERSION"); "Pica");
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macOS · Apple silicon".to_owned(),
        ("macos", "x86_64") => "macOS · Intel".to_owned(),
        ("windows", "x86_64") => "Windows · x64".to_owned(),
        ("linux", arch) => format!("Linux · {arch}"),
        (os, arch) => format!("{os} · {arch}"),
    };
    let mut actions = row().min_w(0.0).flex_wrap().items_center().gap(8.0);
    let mut check_button = true;
    let mut notes_url = None;
    let mut detail = None;
    let (status, color) = match panel.update_check() {
        UpdateCheckState::Idle => (tr("settings.about"), theme.muted),
        UpdateCheckState::Checking => {
            check_button = false;
            (tr("settings.about_update_checking"), theme.muted)
        }
        UpdateCheckState::Done(Err(error)) => {
            notes_url = Some(RELEASES_URL.to_owned());
            (tr(error), theme.error)
        }
        UpdateCheckState::Done(Ok(check)) if !check.is_update_available() => {
            notes_url = Some(check.release_url.clone());
            (tr("settings.update_current"), theme.saved)
        }
        UpdateCheckState::Done(Ok(check)) => {
            notes_url = Some(check.release_url.clone());
            let available = tr_fmt!("settings.update_notice", version => check.latest);
            if let Some(package) = &check.package {
                check_button = false;
                match panel.download_state() {
                    DownloadState::Idle | DownloadState::Failed(_) | DownloadState::Changed => {
                        actions = actions.child(download_button(package, theme, Rc::clone(&lens)));
                        if package.kind() == PackageKind::MacDmg {
                            let copy_lens = Rc::clone(&lens);
                            actions = actions.child(small_button(
                                "settings-about-copy-macos-update",
                                tr("settings.update_copy_macos_cmd"),
                                theme,
                                move |host, tx| {
                                    tx.copy(MACOS_INSTALL_COMMAND.to_owned());
                                    copy_lens(host).set_update_action_error(Some(
                                        "settings.update_macos_cmd_copied",
                                    ));
                                },
                            ));
                        }
                        if let DownloadState::Failed(error) = panel.download_state() {
                            detail = Some((tr(download_error(*error)), theme.error));
                        } else if matches!(panel.download_state(), DownloadState::Changed) {
                            detail = Some((tr("settings.update_changed"), theme.error));
                        }
                        (available, theme.accent)
                    }
                    DownloadState::Downloading(percent) => {
                        let cancel = Rc::clone(&lens);
                        actions = actions.child(small_button(
                            "settings-about-cancel-download",
                            tr("components.cancel"),
                            theme,
                            move |host, _| cancel(host).cancel_update_download(),
                        ));
                        notes_url = None;
                        (
                            tr_fmt!("settings.update_progress", version => check.latest, percent => percent),
                            theme.accent,
                        )
                    }
                    DownloadState::Verifying => {
                        notes_url = None;
                        (tr("settings.update_verifying"), theme.muted)
                    }
                    DownloadState::Ready(path) => {
                        if package.kind().is_installer() {
                            let open = Rc::clone(&lens);
                            actions = actions.child(
                                Button::new(tr("settings.update_open_installer"))
                                    .variant(ButtonVariant::Contrast)
                                    .control_size(ControlSize::Small)
                                    .on_press(move |host: &mut S, _: &mut rune::Tx| {
                                        open(host).open_verified_installer();
                                    })
                                    .build(&theme.kit())
                                    .key("settings-about-open-installer"),
                            );
                        }
                        let path = path.clone();
                        let reveal = Rc::clone(&lens);
                        actions = actions.child(small_button(
                            "settings-about-show-package",
                            tr("settings.update_show_package"),
                            theme,
                            move |host, tx| {
                                let error = tx
                                    .reveal_path(&path)
                                    .err()
                                    .map(|_| "settings.update_reveal_error");
                                reveal(host).set_update_action_error(error);
                            },
                        ));
                        check_button = !package.kind().is_installer();
                        notes_url = None;
                        detail = Some((tr(install_hint(package.kind())), theme.muted));
                        (
                            tr_fmt!("settings.update_verified", version => check.latest),
                            theme.saved,
                        )
                    }
                }
            } else {
                detail = Some((tr("settings.update_no_package"), theme.muted));
                (available, theme.accent)
            }
        }
    };
    if check_button {
        let check = Rc::clone(&lens);
        actions = actions.child(small_button(
            "settings-about-check-updates",
            tr("settings.about_check_updates"),
            theme,
            move |host, _| check(host).start_update_check(),
        ));
    }
    if let Some(url) = notes_url {
        let open = Rc::clone(&lens);
        actions = actions.child(
            Button::new(tr("settings.about_open_release"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |host: &mut S, tx: &mut rune::Tx| {
                    let error = tx
                        .open_url(&url)
                        .err()
                        .map(|_| "settings.update_link_error");
                    open(host).set_update_action_error(error);
                })
                .build(&theme.kit())
                .key("settings-about-open-release"),
        );
    }
    {
        let open_docs = Rc::clone(&lens);
        let docs_url = if current_locale() == SIMPLIFIED_CHINESE {
            DOCS_URL.to_owned()
        } else {
            format!("{DOCS_URL}en/")
        };
        actions = actions.child(
            Button::new(tr("settings.about_open_docs"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |host: &mut S, tx: &mut rune::Tx| {
                    let error = tx
                        .open_url(&docs_url)
                        .err()
                        .map(|_| "settings.update_link_error");
                    open_docs(host).set_update_action_error(error);
                })
                .build(&theme.kit())
                .key("settings-about-open-docs"),
        );
    }

    let mut identity = row().min_w(0.0).items_center().gap(14.0);
    if let Some(mark) = crate::app_icon::about_icon(theme.dark) {
        identity = identity.child(
            el().key("settings-about-icon")
                .label("Pica")
                .w(48.0)
                .h(48.0)
                .min_w(48.0)
                .pixels(mark),
        );
    }
    identity = identity.child(
        col()
            .min_w(0.0)
            .gap(4.0)
            .child(
                text(version)
                    .font(theme.heading_md)
                    .color(theme.ink)
                    .wrap_anywhere(),
            )
            .child(
                text(platform)
                    .font(theme.detail)
                    .color(theme.muted)
                    .wrap_anywhere(),
            ),
    );
    let mut header = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .gap(12.0)
        .items_center()
        .justify_between()
        .child(identity);
    if !matches!(panel.update_check(), UpdateCheckState::Checking) {
        header = header.child(actions);
    }
    let mut info = col().w_full().min_w(0.0).gap(10.0).child(header).child(
        text(status)
            .key("settings-about-status")
            .font(theme.ui)
            .color(color)
            .w_full()
            .min_w(0.0)
            .wrap_anywhere(),
    );
    if let Some((message, color)) = detail {
        info = info.child(
            text(message)
                .font(theme.detail)
                .color(color)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );
    }
    if let Some(message) = panel.update_action_error() {
        let msg_color = if message == "settings.update_macos_cmd_copied" {
            theme.saved
        } else {
            theme.error
        };
        info = info.child(
            text(tr(message))
                .font(theme.detail)
                .color(msg_color)
                .w_full()
                .wrap_anywhere(),
        );
    }
    let automatic = panel.draft().general.check_updates_on_startup;
    let export_runtime = export_runtime_block(panel, theme, Rc::clone(&lens));
    section_heading_block(tr("settings.section_about"), theme)
        .child(info)
        .child(setting_item::boolean_item(
            SettingItemMeta::new("settings-update-on-startup", tr("settings.update_auto"))
                .description(tr("settings.update_auto_detail")),
            automatic,
            theme,
            move |host| lens(host).set_check_updates_on_startup(!automatic),
        ))
        .child(export_runtime)
        .child(
            text(tr("settings.cli_control_plane_note"))
                .font(theme.detail)
                .color(theme.muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        )
}

fn export_runtime_block<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let kit = theme.kit();
    let health = panel.export_health();
    let is_checking = matches!(health, ExportHealthState::Checking);
    let (badge_label, badge_variant, status_text, status_color) = match health {
        ExportHealthState::Unchecked => (
            tr("settings.export_badge_unchecked"),
            BadgeVariant::Subtle,
            tr("settings.export_runtime_unchecked"),
            theme.muted,
        ),
        ExportHealthState::Checking => (
            tr("settings.export_badge_checking"),
            BadgeVariant::Subtle,
            tr("settings.export_runtime_checking"),
            theme.info,
        ),
        ExportHealthState::Checked(RuntimeStatus::Ready(ready)) => (
            tr("settings.export_badge_ready"),
            BadgeVariant::Success,
            tr_fmt!(
                "settings.export_runtime_ready",
                pandoc => ready.pandoc().version,
                typst => ready.typst().version;
                "Ready"
            ),
            theme.saved,
        ),
        ExportHealthState::Checked(status) => {
            let detail = status.problem().unwrap_or("runtime verification failed");
            (
                tr("settings.export_badge_unavailable"),
                BadgeVariant::Danger,
                tr_fmt!(
                    "settings.export_runtime_unavailable",
                    detail => detail;
                    "Unavailable"
                ),
                theme.error,
            )
        }
    };
    let recheck_btn = Button::new(tr("settings.export_recheck"))
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .disabled(is_checking)
        .on_press(move |host: &mut S| {
            lens(host).start_export_health_check();
        })
        .build(&kit)
        .key("settings-export-recheck");

    let mut block = col()
        .key("settings-about-export-runtime")
        .w_full()
        .min_w(0.0)
        .pt(14.0)
        .gap(6.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.55))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    row()
                        .min_w(0.0)
                        .items_center()
                        .gap(8.0)
                        .flex_wrap()
                        .child(
                            text(tr("settings.about_export_runtime"))
                                .font(theme.label_sm)
                                .color(theme.ink),
                        )
                        .child(Badge::new(badge_label).variant(badge_variant).build(&kit)),
                )
                .child(recheck_btn),
        )
        .child(
            text(status_text)
                .key("settings-export-health-status")
                .w_full()
                .min_w(0.0)
                .font(theme.detail)
                .color(status_color)
                .wrap_anywhere(),
        );
    if let Some(summary) = panel.last_publish_summary() {
        block = block.child(
            text(tr_fmt!(
                "settings.last_publish_record",
                summary => summary;
                "Last publish"
            ))
            .key("settings-export-last-publish")
            .w_full()
            .min_w(0.0)
            .font(theme.caption)
            .color(theme.muted)
            .wrap_anywhere(),
        );
    }
    block
}

fn download_button<S: 'static>(
    asset: &ReleasePackage,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let asset = asset.clone();
    let size = asset.size().div_ceil(1_000_000);
    Button::new(tr_fmt!("settings.update_download", size => size))
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Small)
        .on_press(move |host: &mut S, tx: &mut rune::Tx| {
            lens(host).set_update_action_error(None);
            let choose = Rc::clone(&lens);
            let expected = asset.clone();
            tx.open_folder(
                rune::FileDialogOptions {
                    title: tr("settings.update_choose_folder"),
                    ..Default::default()
                },
                move |host: &mut S, result, _| match result {
                    Ok(Some(folder)) => choose(host).download_update(&expected, folder),
                    Ok(None) => {}
                    Err(_) => {
                        choose(host).set_update_action_error(Some("settings.update_folder_error"))
                    }
                },
            );
        })
        .build(&theme.kit())
        .key("settings-about-download")
}

fn download_error(error: DownloadError) -> &'static str {
    match error {
        DownloadError::Storage => "settings.update_write_error",
        DownloadError::Conflict => "settings.update_conflict",
        DownloadError::Integrity | DownloadError::Redirect => "settings.update_integrity",
        DownloadError::Network | DownloadError::Cancelled => "settings.update_download_error",
    }
}

fn install_hint(kind: PackageKind) -> &'static str {
    match kind {
        PackageKind::MacDmg => "settings.update_install_mac",
        PackageKind::WindowsMsi => "settings.update_install_windows",
        PackageKind::WindowsZip => "settings.update_install_zip",
        PackageKind::Debian => "settings.update_install_deb",
        PackageKind::LinuxTar => "settings.update_install_tar",
    }
}
