//! Media Vault housekeeping card, empty-folder cleanup card, and consolidation
//! progress bar views.

use std::rc::Rc;

use pica_workspace::{
    CollectProgress, EmptyDirsPlan, MANAGED_MEDIA_DIR, MediaCollectPlan, MediaVaultReport,
    VaultKindStats,
};
use rune::{El, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, glyphs};

use super::text_stats::{WorkspaceStats, format_bytes, format_grouped};
use crate::i18n::{tr, tr_fmt};
use crate::settings::{PanelLens, SettingsPanel};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{button_base, card, section_header, sunken_card};

pub(super) fn maintenance<S: 'static>(
    w: &WorkspaceStats,
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> Option<El> {
    let scattered = w.scattered_media.as_ref().filter(|p| p.has_cleanup_work());
    if w.media_vault.is_none() && scattered.is_none() && w.empty_dirs.is_none() {
        return None;
    }
    let expanded = panel.stats_maintenance || panel.show_media_first;
    let toggle = Rc::clone(&lens);
    let mut section = col()
        .key("stats-maintenance-section")
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(
            button_base("stats-maintenance", tr("stats.maintenance"), theme)
                .expanded(expanded)
                .w_full()
                .items_center()
                .justify_between()
                .px(14.0)
                .h(44.0)
                .radius(9.0)
                .fill(theme.canvas)
                .on_press(move |host: &mut S, tx: &mut rune::Tx| {
                    let panel = toggle(host);
                    panel.show_media_first = false;
                    panel.stats_maintenance = !expanded;
                    if !expanded {
                        tx.scroll_into_view("stats-maintenance-section");
                    }
                })
                .child(
                    text(tr("stats.maintenance"))
                        .font(theme.heading_sm)
                        .color(theme.ink),
                )
                .child(
                    icon(
                        if expanded {
                            &glyphs::CHEVRON_UP
                        } else {
                            &glyphs::CHEVRON_DOWN
                        },
                        15.0,
                    )
                    .color(theme.muted),
                ),
        );
    if !expanded {
        return Some(section);
    }
    let snap = panel.usage_insights();
    let kit = theme.kit();
    if w.media_vault.is_some() || scattered.is_some() {
        let fallback = MediaVaultReport {
            vault_dir: MANAGED_MEDIA_DIR.to_owned(),
            ..MediaVaultReport::default()
        };
        let gc = Rc::clone(&lens);
        let keep = Rc::clone(&lens);
        let collect = Rc::clone(&lens);
        section = section.child(media_vault_card(
            w.media_vault.as_ref().unwrap_or(&fallback),
            scattered,
            snap.media_gc_running,
            snap.media_collect_running,
            snap.media_collect_progress.as_ref(),
            snap.media_collect_keep_originals,
            theme,
            &kit,
            move |host| gc(host).requests_mut().media_vault_gc = true,
            move |host| keep(host).toggle_media_collect_keep_originals(),
            move |host| collect(host).request_media_collect(),
        ));
    }
    if let Some(plan) = w.empty_dirs.as_ref() {
        section = section.child(empty_dirs_card(
            plan,
            snap.empty_clean_running,
            theme,
            &kit,
            move |host| lens(host).requests_mut().clean_empty_dirs = true,
        ));
    }
    Some(section)
}

fn stat_tile(
    key: &'static str,
    title: String,
    count: usize,
    detail: String,
    detail_color: rune::Color,
    theme: WorkbenchTheme,
) -> El {
    card(theme)
        .key(key)
        .grow(1.0)
        .min_w(90.0)
        .px(10.0)
        .py(8.0)
        .gap(2.0)
        .radius(6.0)
        .child(
            text(title)
                .font(theme.caption)
                .color(theme.muted)
                .truncate(),
        )
        .child(
            text(format_grouped(count as u64))
                .font(theme.heading_md)
                .color(theme.ink)
                .truncate(),
        )
        .child(
            text(detail)
                .font(theme.mono_xs)
                .color(detail_color)
                .wrap_anywhere(),
        )
}

#[allow(clippy::too_many_arguments)]
fn media_vault_card<S: 'static>(
    vault: &MediaVaultReport,
    scattered: Option<&MediaCollectPlan>,
    gc_running: bool,
    collect_running: bool,
    collect_progress: Option<&CollectProgress>,
    keep_originals: bool,
    theme: WorkbenchTheme,
    kit: &rune_kit::Kit,
    on_gc_media: impl Fn(&mut S) + 'static,
    on_toggle_keep_originals: impl Fn(&mut S) + 'static,
    on_collect_media: impl Fn(&mut S) + 'static,
) -> El {
    let vault_tile = |key: &'static str, title: String, stats: VaultKindStats| -> El {
        let detail = tr_fmt!("media_vault.kind_detail", linked => stats.referenced_count, orphans => stats.orphan_count, size => format_bytes(stats.total_bytes));
        stat_tile(
            key,
            title,
            stats.total_count,
            detail,
            if stats.orphan_count > 0 {
                theme.warning
            } else {
                theme.muted
            },
            theme,
        )
    };

    let summary = tr_fmt!("media_vault.summary", total => vault.total_assets, referenced => vault.referenced_assets, orphans => vault.orphan_assets);

    let status_line = if vault.orphan_assets == 0 {
        text(tr("media_vault.all_clean"))
            .font(theme.detail)
            .color(theme.saved)
            .wrap_anywhere()
    } else {
        text(tr_fmt!("media_vault.orphans_reclaimable", count => vault.orphan_assets, size => format_bytes(vault.orphan_bytes)))
            .font(theme.detail)
            .color(theme.warning)
            .wrap_anywhere()
    };

    let gc_label = if gc_running {
        tr("media_vault.gc_running")
    } else {
        tr("media_vault.gc_button")
    };

    let mut vault_card = sunken_card(theme)
        .key("stats-media-vault-card")
        .px(14.0)
        .py(12.0)
        .gap(10.0)
        .radius(8.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    row()
                        .items_center()
                        .gap(6.0)
                        .child(
                            text(tr("media_vault.title"))
                                .font(theme.label_sm)
                                .color(theme.ink),
                        )
                        .child(
                            text(vault.vault_dir.clone())
                                .font(theme.mono_sm)
                                .color(theme.muted),
                        ),
                )
                .flex_wrap()
                .child(text(summary).font(theme.detail).color(theme.muted)),
        )
        .child(
            text(tr("media_vault.subtitle"))
                .w_full()
                .min_w(0.0)
                .font(theme.caption)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    if vault.total_assets > 0 {
        let mut kinds = row().w_full().min_w(0.0).gap(8.0).flex_wrap();
        for (key, label, stats) in [
            (
                "stats-vault-images",
                "media_vault.kind_images",
                vault.images,
            ),
            ("stats-vault-audio", "media_vault.kind_audio", vault.audio),
            ("stats-vault-video", "media_vault.kind_video", vault.video),
        ] {
            if stats.total_count != 0 {
                kinds = kinds.child(vault_tile(key, tr(label), stats));
            }
        }
        vault_card = vault_card.child(kinds);
    }
    vault_card = vault_card.child(
        row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .justify_between()
            .gap(10.0)
            .flex_wrap()
            .child(status_line.grow(1.0).min_w(0.0))
            .child(
                Button::new(gc_label)
                    .variant(if vault.orphan_assets > 0 {
                        ButtonVariant::Submit
                    } else {
                        ButtonVariant::Outline
                    })
                    .control_size(ControlSize::Small)
                    .disabled(gc_running || vault.orphan_assets == 0)
                    .on_press(on_gc_media)
                    .build(kit)
                    .key("stats-media-vault-gc-btn"),
            ),
    );

    if let Some(plan) = scattered {
        let (collect_summary, breakdown) = if plan.total_files == 0
            && !plan.legacy_asset_dirs.is_empty()
        {
            let dirs_sample = plan
                .legacy_asset_dirs
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            (
                tr_fmt!("media_vault.collect_summary_legacy_dirs", dirs => plan.legacy_asset_dirs.len(), files => plan.unreferenced_asset_files),
                tr_fmt!("media_vault.collect_breakdown_legacy_dirs", dirs => dirs_sample.clone(), files => plan.unreferenced_asset_files),
            )
        } else {
            (
                tr_fmt!("media_vault.collect_summary", files => plan.total_files, notes => plan.affected_notes.len(), size => format_bytes(plan.total_bytes)),
                tr_fmt!("media_vault.collect_breakdown", images => plan.images, audio => plan.audio, video => plan.video),
            )
        };
        let mode_label = if keep_originals {
            tr("media_vault.collect_keep_originals")
        } else {
            tr("media_vault.collect_trash_originals")
        };
        let btn_label = if collect_running {
            tr("media_vault.collect_running")
        } else {
            tr("media_vault.collect_button")
        };
        let mut collect_box = card(theme)
            .key("stats-media-collect-card")
            .radius(6.0)
            .border(
                1.0,
                theme.accent.alpha(if theme.dark { 0.34 } else { 0.28 }),
            )
            .child(section_header(
                tr("media_vault.collect_title"),
                Some(
                    text(collect_summary)
                        .font(theme.mono_xs)
                        .color(theme.accent),
                ),
                theme,
            ))
            .child(
                text(breakdown)
                    .w_full()
                    .min_w(0.0)
                    .font(theme.caption)
                    .color(theme.muted)
                    .wrap_anywhere(),
            );
        if let Some(progress) = collect_progress {
            collect_box = collect_box.child(collect_progress_bar(progress, theme));
        }
        collect_box = collect_box.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .flex_wrap()
                .child(
                    Button::new(mode_label)
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .disabled(collect_running)
                        .on_press(on_toggle_keep_originals)
                        .build(kit)
                        .key("stats-media-keep-originals-toggle"),
                )
                .child(
                    Button::new(btn_label)
                        .variant(ButtonVariant::Submit)
                        .control_size(ControlSize::Small)
                        .disabled(collect_running)
                        .on_press(on_collect_media)
                        .build(kit)
                        .key("stats-media-collect-btn"),
                ),
        );
        vault_card = vault_card.child(collect_box);
    }

    vault_card
}

fn empty_dirs_card<S: 'static>(
    plan: &EmptyDirsPlan,
    running: bool,
    theme: WorkbenchTheme,
    kit: &rune_kit::Kit,
    on_clean_empty_dirs: impl Fn(&mut S) + 'static,
) -> El {
    let count = plan.empty_dirs.len();
    let count_badge = if count == 0 {
        tr("workspace_clean.status_clean")
    } else {
        tr_fmt!("workspace_clean.count_badge", count => count)
    };
    let description = if count == 0 {
        tr("workspace_clean.all_clean")
    } else {
        let sample = plan
            .top_level_empty_dirs
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        tr_fmt!("workspace_clean.found_summary", count => count, sample => sample.clone())
    };
    let btn_label = if running {
        tr("workspace_clean.cleaning")
    } else {
        tr("workspace_clean.button")
    };

    sunken_card(theme)
        .key("stats-empty-dirs-card")
        .px(14.0)
        .py(12.0)
        .gap(10.0)
        .radius(8.0)
        .child(section_header(
            tr("workspace_clean.title"),
            Some(text(count_badge).font(theme.mono_sm).color(if count > 0 {
                theme.accent
            } else {
                theme.muted
            })),
            theme,
        ))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(
                    text(description)
                        .grow(1.0)
                        .min_w(0.0)
                        .font(theme.caption)
                        .color(theme.muted)
                        .wrap_anywhere(),
                )
                .child(
                    Button::new(btn_label)
                        .variant(if count > 0 {
                            ButtonVariant::Submit
                        } else {
                            ButtonVariant::Outline
                        })
                        .control_size(ControlSize::Small)
                        .disabled(running || count == 0)
                        .on_press(on_clean_empty_dirs)
                        .build(kit)
                        .key("stats-clean-empty-dirs-btn"),
                ),
        )
}

/// Formats a live [`CollectProgress`] phase into a localized status string.
#[must_use]
pub(crate) fn format_collect_progress(progress: &CollectProgress) -> String {
    match progress {
        CollectProgress::Scanning {
            done_notes,
            total_notes,
        } => tr_fmt!("media_vault.progress_scanning", done => done_notes, total => total_notes),
        CollectProgress::Importing {
            done_files,
            total_files,
            deduplicated,
            current_file,
        } => {
            let short_name = current_file.rsplit('/').next().unwrap_or(current_file);
            tr_fmt!("media_vault.progress_importing", done => done_files, total => total_files, dedup => deduplicated, file => short_name)
        }
        CollectProgress::Rewriting {
            done_notes,
            total_notes,
        } => tr_fmt!("media_vault.progress_rewriting", done => done_notes, total => total_notes),
        CollectProgress::Cleaning {
            done_files,
            total_files,
        } => tr_fmt!("media_vault.progress_cleaning", done => done_files, total => total_files),
    }
}

/// Renders a crisp matte horizontal progress bar + localized stage readout for
/// an active media consolidation job.
#[must_use]
pub(crate) fn collect_progress_bar(progress: &CollectProgress, theme: WorkbenchTheme) -> El {
    let frac = progress.fraction().clamp(0.03, 1.0);
    let pct = (progress.fraction() * 100.0).round() as u32;
    let mut track = row()
        .w_full()
        .h(4.0)
        .radius(2.0)
        .clip_rounded(2.0)
        .fill(theme.rule.alpha(0.45))
        .child(el().grow(frac).h_full().fill(theme.accent));
    if frac < 0.995 {
        track = track.child(el().grow(1.0 - frac).h_full());
    }
    col()
        .key("media-collect-progress")
        .w_full()
        .min_w(0.0)
        .gap(5.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(format_collect_progress(progress))
                        .grow(1.0)
                        .min_w(0.0)
                        .font(theme.caption)
                        .color(theme.ink)
                        .truncate(),
                )
                .child(
                    text(format!("{pct}%"))
                        .font(theme.mono_xs)
                        .color(theme.accent),
                ),
        )
        .child(track)
}
