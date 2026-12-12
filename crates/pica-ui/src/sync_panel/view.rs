use pica_sync::{BackendConfig, SyncRepoConfig};
use rune::{Cursor, El, TextStyle, col, icon, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize};

use crate::i18n::{text as tr_text, tr, tr_fmt};
use crate::setting_item::{self, SettingItemMeta};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::format_bytes;

use super::ops::format_timestamp;
use super::state::{SyncOpKind, SyncPanelState};
use super::view_config::config_form_view;
use super::{ICON_CLOUD_SYNC, ICON_REFRESH, ICON_SLIDERS};

pub(super) fn on_sync<S: 'static>(
    lens: &(impl Fn(&mut S) -> &mut SyncPanelState + Clone + 'static),
    f: impl Fn(&mut SyncPanelState) + 'static,
) -> impl Fn(&mut S) + 'static {
    let l = lens.clone();
    move |s: &mut S| f(l(s))
}

/// Renders Backup & Sync natively inside **Settings → Backup & Sync**
/// (`max_w(720.0)` settings card), including Automatic Background Backup
/// controls, storage backend configuration, and snapshot history.
pub(crate) fn settings_card_view<S: 'static>(
    panel: &SyncPanelState,
    theme: WorkbenchTheme,
    lens: impl Fn(&mut S) -> &mut SyncPanelState + Clone + 'static,
) -> El {
    let kit = theme.kit();
    let busy = panel.busy.is_some();

    let mut header_actions = row().gap(4.0).items_center();
    if panel.config.is_some() && !panel.editing_config {
        header_actions = header_actions
            .child(
                row()
                    .key("sync-refresh-btn")
                    .role("button")
                    .label(tr("sync.refresh"))
                    .focusable(true)
                    .size(24.0, 24.0)
                    .center()
                    .radius(5.0)
                    .hover(theme.hover)
                    .cursor(Cursor::Pointer)
                    .on_press(on_sync(&lens, SyncPanelState::refresh))
                    .child(icon(&ICON_REFRESH, 13.0).color(theme.muted).a11y_hidden()),
            )
            .child(
                row()
                    .key("sync-edit-config-btn")
                    .role("button")
                    .label(tr("sync.configure"))
                    .focusable(true)
                    .size(24.0, 24.0)
                    .center()
                    .radius(5.0)
                    .hover(theme.hover)
                    .cursor(Cursor::Pointer)
                    .on_press(on_sync(&lens, |p| {
                        if let Some(cfg) = p.config.clone() {
                            p.populate_form_from_config(&cfg);
                        }
                        p.editing_config = true;
                    }))
                    .child(icon(&ICON_SLIDERS, 13.0).color(theme.muted).a11y_hidden()),
            );
    }

    let header = row()
        .key("sync-panel-header")
        .w_full()
        .items_center()
        .justify_between()
        .child(
            row()
                .gap(7.0)
                .items_center()
                .child(icon(&ICON_CLOUD_SYNC, 15.0).color(theme.accent))
                .child(
                    text(tr("sync.panel"))
                        .font(TextStyle::new(15.0, 620.0).lh(20.0))
                        .color(theme.ink),
                ),
        )
        .child(header_actions);

    let mut content = col().w_full().min_w(0.0).gap(12.0).child(header);

    // Automatic background backup card (always accessible so users set it once and forget it).
    let auto_enabled = panel
        .config
        .as_ref()
        .map_or(panel.auto_backup_enabled, |c| c.auto_backup_on_save);
    let auto_mins = panel
        .config
        .as_ref()
        .map_or(panel.auto_backup_interval_mins, |c| {
            c.auto_backup_interval_mins
        })
        .max(5);
    let auto_switch_item = setting_item::boolean_item(
        SettingItemMeta::new(
            "sync-auto-backup-switch",
            tr("media_vault.auto_backup_title"),
        )
        .description(tr("media_vault.auto_backup_hint"))
        .disabled(busy)
        .disabled_reason(tr("sync.busy_disabled_reason")),
        auto_enabled,
        theme,
        on_sync(&lens, move |p| p.set_auto_backup_enabled(!auto_enabled)),
    );
    let mut auto_card = col()
        .key("sync-auto-backup-card")
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .radius(8.0)
        .fill(theme.sunken)
        .child(auto_switch_item);

    if auto_enabled {
        const INTERVALS: [u32; 4] = [15, 30, 60, 120];
        let interval_labels: Vec<String> = INTERVALS
            .iter()
            .map(|&mins| {
                if mins == 60 {
                    tr("media_vault.auto_backup_every_hour")
                } else if mins % 60 == 0 {
                    tr_fmt!(
                        "media_vault.auto_backup_every_hours",
                        hours => mins / 60;
                        "Every few hours"
                    )
                } else {
                    tr_fmt!(
                        "media_vault.auto_backup_every_mins",
                        mins => mins;
                        "Every few minutes"
                    )
                }
            })
            .collect();
        let selected_interval = INTERVALS.iter().position(|&m| m == auto_mins);
        let interval_lens = lens.clone();
        auto_card = auto_card.child(setting_item::segmented_item(
            SettingItemMeta::new("sync-auto-interval", tr("media_vault.auto_backup_interval"))
                .disabled(busy)
                .stacked(),
            &interval_labels,
            selected_interval,
            Some(360.0),
            theme,
            move |host: &mut S, idx, _tx| {
                if let Some(&mins) = INTERVALS.get(idx) {
                    interval_lens(host).set_auto_backup_interval(mins);
                }
            },
        ));
    }
    content = content.child(auto_card);

    if let Some(op) = panel.busy {
        let label_key = match op {
            SyncOpKind::Refresh => "sync.busy_refresh",
            SyncOpKind::TestConnection => "sync.busy_test",
            SyncOpKind::Backup => "sync.busy_backup",
            SyncOpKind::Sync => "sync.busy_sync",
            SyncOpKind::Restore => "sync.busy_restore",
            SyncOpKind::Gc => "sync.busy_gc",
        };
        content = content.child(
            col()
                .key("sync-busy-banner")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .radius(6.0)
                .fill(theme.accent.alpha(if theme.dark { 0.14 } else { 0.10 }))
                .child(
                    text(tr(label_key))
                        .w_full()
                        .min_w(0.0)
                        .font(theme.detail)
                        .color(theme.ink)
                        .wrap_anywhere(),
                ),
        );
    }

    if let Some((is_error, msg)) = &panel.notice {
        let tint = if *is_error { theme.error } else { theme.saved };
        content = content.child(
            col()
                .key("sync-notice-banner")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .radius(6.0)
                .fill(tint.alpha(if theme.dark { 0.14 } else { 0.10 }))
                .child(
                    text(msg.clone())
                        .w_full()
                        .min_w(0.0)
                        .font(theme.detail)
                        .color(tint)
                        .wrap_anywhere(),
                ),
        );
    }

    if panel.config.is_none() || panel.editing_config {
        content = content.child(config_form_view(panel, theme, &kit, busy, lens));
    } else if let Some(cfg) = &panel.config {
        content = content.child(dashboard_view(panel, cfg, theme, &kit, busy, lens));
    }

    col()
        .key("settings-card-backup")
        .w_full()
        .min_w(0.0)
        .max_w(720.0)
        .px(20.0)
        .py(16.0)
        .radius(10.0)
        .fill(theme.paper)
        .border(1.0, theme.rule)
        .child(content)
}

fn dashboard_view<S: 'static>(
    panel: &SyncPanelState,
    cfg: &SyncRepoConfig,
    theme: WorkbenchTheme,
    kit: &rune_kit::Kit,
    busy: bool,
    lens: impl Fn(&mut S) -> &mut SyncPanelState + Clone + 'static,
) -> El {
    let backend_label = match &cfg.backend {
        BackendConfig::S3 { .. } => tr("sync.backend_s3"),
        BackendConfig::WebDav { .. } => tr("sync.backend_webdav"),
        BackendConfig::LocalDir { .. } => tr("sync.backend_local"),
    };

    let mut badges = row()
        .gap(5.0)
        .items_center()
        .child(
            Badge::new(backend_label)
                .variant(BadgeVariant::Accent)
                .build(kit),
        )
        .child(
            Badge::new(tr("sync.badge_dedup"))
                .variant(BadgeVariant::Neutral)
                .build(kit),
        );
    if cfg.encrypted {
        badges = badges.child(
            Badge::new(tr("sync.badge_encrypted"))
                .variant(BadgeVariant::Accent)
                .build(kit),
        );
    }

    let summary_card = col()
        .key("sync-summary-card")
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(10.0)
        .gap(6.0)
        .radius(8.0)
        .fill(theme.paper)
        .clip_rounded(8.0)
        .child(badges)
        .child(
            text(cfg.backend.display_target())
                .font(theme.detail)
                .color(theme.ink)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );

    let primary_actions = row()
        .w_full()
        .gap(6.0)
        .items_center()
        .child(
            Button::new(tr("sync.backup_now"))
                .variant(ButtonVariant::Submit)
                .control_size(ControlSize::Small)
                .disabled(busy)
                .on_press(on_sync(&lens, SyncPanelState::request_backup))
                .build(kit)
                .key("sync-backup-now-btn"),
        )
        .child(
            Button::new(tr("sync.sync_now"))
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .disabled(busy)
                .on_press(on_sync(&lens, SyncPanelState::request_sync))
                .build(kit)
                .key("sync-sync-now-btn"),
        );

    let utility_actions = row().w_full().gap(6.0).items_center().child(
        Button::new(tr("sync.gc_now"))
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .disabled(busy)
            .on_press(on_sync(&lens, SyncPanelState::request_gc))
            .build(kit)
            .key("sync-gc-btn"),
    );

    let mut snap_section = col()
        .key("sync-snapshots-section")
        .w_full()
        .gap(6.0)
        .pt(4.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    text(tr("sync.snapshots_title"))
                        .font(TextStyle::new(11.5, 600.0).lh(16.0))
                        .color(theme.muted),
                )
                .child(
                    text(panel.snapshots.len().to_string())
                        .font(theme.detail)
                        .color(theme.muted),
                ),
        );

    if panel.snapshots.is_empty() {
        snap_section = snap_section.child(
            col()
                .key("sync-snapshots-empty")
                .w_full()
                .px(10.0)
                .py(10.0)
                .radius(7.0)
                .fill(theme.paper)
                .child(
                    text(tr("sync.snapshots_empty"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere(),
                ),
        );
    } else {
        for (idx, snap) in panel.snapshots.iter().take(20).enumerate() {
            let snap_id = snap.id.clone();
            let confirming = panel.confirm_restore_id.as_deref() == Some(snap.id.as_str());
            let meta = tr_text(
                "sync.snapshot_meta",
                &[
                    ("files".to_owned(), snap.entries.len().to_string()),
                    ("size".to_owned(), format_bytes(snap.total_bytes)),
                ],
                &format!(
                    "{} files · {}",
                    snap.entries.len(),
                    format_bytes(snap.total_bytes)
                ),
            );

            let mut card = col()
                .key(format!("sync-snapshot-{idx}"))
                .w_full()
                .px(9.0)
                .py(9.0)
                .gap(4.0)
                .radius(7.0)
                .fill(theme.paper)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(6.0)
                        .child(
                            text(format_timestamp(snap.created_at_secs))
                                .font(TextStyle::new(12.0, 560.0).lh(16.0))
                                .color(theme.ink)
                                .truncate(),
                        )
                        .child({
                            let id_click = snap_id.clone();
                            Button::new(tr("sync.restore"))
                                .variant(ButtonVariant::Ghost)
                                .control_size(ControlSize::Small)
                                .disabled(busy)
                                .on_press(on_sync(&lens, move |p| {
                                    p.confirm_restore_id = Some(id_click.clone());
                                }))
                                .build(kit)
                                .key(format!("sync-restore-ask-{idx}"))
                        }),
                )
                .child(
                    text(format!("{} · {}", snap.device, meta))
                        .font(TextStyle::new(11.0, 420.0).lh(15.0))
                        .color(theme.muted)
                        .wrap_anywhere(),
                );

            if confirming {
                let id_go = snap_id.clone();
                card = card.child(
                    col()
                        .key(format!("sync-restore-confirm-{idx}"))
                        .w_full()
                        .pt(4.0)
                        .gap(6.0)
                        .child(
                            text(tr("sync.confirm_restore_prompt"))
                                .font(theme.detail)
                                .color(theme.warning)
                                .wrap_anywhere(),
                        )
                        .child(
                            row()
                                .gap(6.0)
                                .child(
                                    Button::new(tr("sync.confirm_restore_btn"))
                                        .variant(ButtonVariant::Submit)
                                        .control_size(ControlSize::Small)
                                        .disabled(busy)
                                        .on_press(on_sync(&lens, move |p| {
                                            p.request_restore(id_go.clone());
                                        }))
                                        .build(kit)
                                        .key(format!("sync-restore-go-{idx}")),
                                )
                                .child(
                                    Button::new(tr("sync.cancel"))
                                        .variant(ButtonVariant::Ghost)
                                        .control_size(ControlSize::Small)
                                        .on_press(on_sync(&lens, |p| {
                                            p.confirm_restore_id = None;
                                        }))
                                        .build(kit)
                                        .key(format!("sync-restore-cancel-{idx}")),
                                ),
                        ),
                );
            }
            snap_section = snap_section.child(card);
        }
    }

    col()
        .key("sync-dashboard")
        .w_full()
        .gap(8.0)
        .child(summary_card)
        .child(primary_actions)
        .child(utility_actions)
        .child(snap_section)
}
