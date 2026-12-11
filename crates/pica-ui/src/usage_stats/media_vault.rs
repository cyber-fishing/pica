//! Media Vault housekeeping card, empty-folder cleanup card, and consolidation
//! progress bar views.

use pica_workspace::{
    CollectProgress, EmptyDirsPlan, MediaCollectPlan, MediaVaultReport, VaultKindStats,
};
use rune::{El, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};

use super::dashboard::stat_tile;
use super::text_stats::format_bytes;
use crate::i18n::{tr, tr_fmt};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{card, section_header, sunken_card};

#[allow(clippy::too_many_arguments)]
pub(super) fn media_vault_card<S: 'static>(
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
                .child(text(summary).font(theme.mono_sm).color(theme.muted)),
        )
        .child(
            text(tr("media_vault.subtitle"))
                .w_full()
                .min_w(0.0)
                .font(theme.caption)
                .color(theme.muted)
                .wrap_anywhere(),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(vault_tile(
                    "stats-vault-images",
                    tr("media_vault.kind_images"),
                    vault.images,
                ))
                .child(vault_tile(
                    "stats-vault-audio",
                    tr("media_vault.kind_audio"),
                    vault.audio,
                ))
                .child(vault_tile(
                    "stats-vault-video",
                    tr("media_vault.kind_video"),
                    vault.video,
                )),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(10.0)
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

pub(super) fn empty_dirs_card<S: 'static>(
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
