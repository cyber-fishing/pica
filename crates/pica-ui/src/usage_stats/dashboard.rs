//! Settings → Statistics dashboard cards and status-bar word count chip.

use pica_workspace::{MANAGED_MEDIA_DIR, MediaCollectPlan, MediaVaultReport};
use rune::{El, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Spinner};

use super::ICON_STATS;
use super::host::UsageInsightsSnapshot;
use super::media_vault::{empty_dirs_card, media_vault_card};
use super::text_stats::{
    ActiveDocWordCount, MediaBucket, WorkspaceStats, format_bytes, format_duration_human,
    format_grouped, format_status_word_count, format_word_volume,
};
use crate::i18n::{tr, tr_fmt};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{button_base, card, section_header, stat_pill, sunken_card};

/// Renders the Settings → Statistics dashboard card (`settings-card-statistics`).
#[allow(clippy::too_many_lines)]
pub(crate) fn statistics_section_view<S: 'static>(
    snap: &UsageInsightsSnapshot,
    theme: WorkbenchTheme,
    on_refresh: impl Fn(&mut S) + 'static,
    on_gc_media: impl Fn(&mut S) + 'static,
    on_toggle_keep_originals: impl Fn(&mut S) + 'static,
    on_collect_media: impl Fn(&mut S) + 'static,
    on_clean_empty_dirs: impl Fn(&mut S) + 'static,
) -> El {
    let kit = theme.kit();
    let ws = snap.workspace.as_ref();

    // Header row with quiet Refresh control.
    let mut refresh_slot = row().shrink_by(0.0).items_center().gap(8.0);
    if snap.workspace_scanning {
        refresh_slot = refresh_slot
            .child(Spinner::new().size(13.0).build(&kit))
            .child(
                text(tr("stats.scanning"))
                    .font(theme.detail)
                    .color(theme.muted),
            );
    }
    refresh_slot = refresh_slot.child(
        Button::new(tr("stats.refresh"))
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .on_press(on_refresh)
            .build(&kit)
            .key("stats-refresh-btn"),
    );

    let header = row()
        .w_full()
        .min_w(0.0)
        .items_start()
        .justify_between()
        .gap(12.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(
                    row()
                        .items_center()
                        .gap(6.0)
                        .child(icon(&ICON_STATS, 15.0).color(theme.accent))
                        .child(
                            text(tr("stats.section_title"))
                                .font(theme.heading_md)
                                .color(theme.ink),
                        ),
                )
                .child(
                    text(tr("stats.section_description"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere(),
                ),
        )
        .child(refresh_slot);

    // 4 KPI Cards in 2×2 rows so cards stay crisp and never overflow 720px max width.
    let ws_lines = ws.map_or(0, |w| w.markdown_lines);
    let ws_md_files = ws.map_or(0, |w| w.markdown_files);
    let ws_words = ws.map_or(0, |w| w.markdown_words);
    let ws_read = ws.map_or(0, |w| w.reading_seconds);
    let ws_total_bytes = ws.map_or(0, |w| w.total_bytes);

    let kpi_lines = metric_card(
        "stats-kpi-lines",
        tr("stats.kpi_lines_title"),
        tr_fmt!("stats.lines_value", n => format_grouped(snap.lifetime_lines_processed)),
        tr_fmt!("stats.kpi_lines_sub", ws_lines => format_grouped(ws_lines), files => format_grouped(ws_md_files as u64)),
        theme,
    );

    let kpi_words = metric_card(
        "stats-kpi-words",
        tr("stats.kpi_words_title"),
        format_word_volume(ws_words),
        tr_fmt!("stats.kpi_words_sub", read => format_duration_human(ws_read), lifetime => format_word_volume(snap.lifetime_words_processed)),
        theme,
    );

    let kpi_usage = metric_card(
        "stats-kpi-usage",
        tr("stats.kpi_usage_title"),
        format_duration_human(snap.total_active_seconds),
        tr_fmt!("stats.kpi_usage_sub", freq => format!("{:.1}", snap.avg_opens_per_day), opens => format_grouped(snap.total_opens), days => snap.active_days),
        theme,
    );

    let kpi_size = metric_card(
        "stats-kpi-size",
        tr("stats.kpi_size_title"),
        format_bytes(ws_total_bytes),
        ws.map_or_else(
            || tr("stats.scanning"),
            |w| {
                tr_fmt!("stats.kpi_size_sub", md => format_bytes(w.markdown_bytes), media => format_bytes(w.media_bytes()), git => format_bytes(w.git_bytes))
            },
        ),
        theme,
    );

    let kpi_grid = col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(10.0)
                .child(kpi_lines)
                .child(kpi_words),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(10.0)
                .child(kpi_usage)
                .child(kpi_size),
        );

    let mut content = col()
        .w_full()
        .min_w(0.0)
        .gap(16.0)
        .child(header)
        .child(kpi_grid);

    let scattered_present = ws
        .and_then(|w| w.scattered_media.as_ref())
        .is_some_and(MediaCollectPlan::has_cleanup_work);
    let mut vault_card_slot = ws.and_then(|w| {
        let scattered = w.scattered_media.as_ref().filter(|p| p.has_cleanup_work());
        if w.media_vault.is_some() || scattered.is_some() {
            let fallback_vault = MediaVaultReport {
                vault_dir: MANAGED_MEDIA_DIR.to_owned(),
                ..MediaVaultReport::default()
            };
            let vault_ref = w.media_vault.as_ref().unwrap_or(&fallback_vault);
            Some(media_vault_card(
                vault_ref,
                scattered,
                snap.media_gc_running,
                snap.media_collect_running,
                snap.media_collect_progress.as_ref(),
                snap.media_collect_keep_originals,
                theme,
                &kit,
                on_gc_media,
                on_toggle_keep_originals,
                on_collect_media,
            ))
        } else {
            None
        }
    });

    // When scattered media awaits consolidation, promote the Media Vault card
    // right below the KPI grid so clicking "Details" from the banner shows it
    // immediately above the fold without requiring manual scrolling.
    if scattered_present && let Some(card) = vault_card_slot.take() {
        content = content.child(card);
    }

    // Current Active Document Breakdown (if open)
    if let (Some(doc_name), Some(doc_stats)) = (&snap.active_doc_name, snap.active_doc_stats) {
        content = content.child(
            sunken_card(theme)
                .key("stats-active-doc-card")
                .px(14.0)
                .py(12.0)
                .gap(8.0)
                .radius(8.0)
                .child(section_header(
                    tr("stats.active_doc_title"),
                    Some(
                        text(doc_name.clone())
                            .min_w(0.0)
                            .font(theme.mono_sm)
                            .color(theme.muted)
                            .truncate(),
                    ),
                    theme,
                ))
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(10.0)
                        .child(
                            stat_pill(
                                tr("stats.doc_words"),
                                format_grouped(doc_stats.words as u64),
                                theme,
                            )
                            .grow(1.0),
                        )
                        .child(
                            stat_pill(
                                tr("stats.doc_chars"),
                                format_grouped(doc_stats.chars_no_ws as u64),
                                theme,
                            )
                            .grow(1.0),
                        )
                        .child(
                            stat_pill(
                                tr("stats.doc_lines"),
                                format_grouped(doc_stats.lines as u64),
                                theme,
                            )
                            .grow(1.0),
                        )
                        .child(
                            stat_pill(
                                tr("stats.doc_reading"),
                                format_duration_human(doc_stats.reading_seconds),
                                theme,
                            )
                            .grow(1.0),
                        ),
                ),
        );
    }

    // 7-Day Daily Open Frequency Chart + Today summary
    content = content.child(daily_frequency_card(snap, theme));

    // Media Assets & Workspace Storage Breakdown
    if let Some(w) = ws {
        content = content.child(media_and_storage_card(w, theme));
        if let Some(card) = vault_card_slot.take() {
            content = content.child(card);
        }
        if let Some(empty_plan) = w.empty_dirs.as_ref() {
            content = content.child(empty_dirs_card(
                empty_plan,
                snap.empty_clean_running,
                theme,
                &kit,
                on_clean_empty_dirs,
            ));
        }
    }

    card(theme)
        .key("settings-card-statistics")
        .max_w(720.0)
        .px(20.0)
        .py(16.0)
        .radius(10.0)
        .child(content)
}

fn metric_card(
    key: &'static str,
    title: String,
    value: String,
    subtitle: String,
    theme: WorkbenchTheme,
) -> El {
    sunken_card(theme)
        .key(key)
        .grow(1.0)
        .px(14.0)
        .py(12.0)
        .gap(5.0)
        .radius(8.0)
        .child(
            text(title)
                .font(theme.caption)
                .color(theme.muted)
                .truncate(),
        )
        .child(
            text(value)
                .font(theme.heading_md.mono())
                .color(theme.ink)
                .truncate(),
        )
        .child(
            text(subtitle)
                .w_full()
                .min_w(0.0)
                .font(theme.caption)
                .color(theme.muted)
                .wrap_anywhere(),
        )
}

fn daily_frequency_card(snap: &UsageInsightsSnapshot, theme: WorkbenchTheme) -> El {
    let max_opens = snap
        .last_7_days
        .iter()
        .map(|d| d.opens)
        .max()
        .unwrap_or(1)
        .max(1);
    let max_bar_h = 54.0_f32;
    let mut bars = row().w_full().min_w(0.0).gap(8.0).items_end();
    for (idx, day) in snap.last_7_days.iter().enumerate() {
        let ratio = (day.opens as f32 / max_opens as f32).clamp(0.0, 1.0);
        let bar_h = if day.opens == 0 {
            3.0
        } else {
            (ratio * max_bar_h).max(8.0)
        };
        let fill = if day.opens == 0 {
            theme.rule.alpha(0.65)
        } else if day.is_today {
            theme.accent
        } else {
            theme.accent.alpha(if theme.dark { 0.56 } else { 0.48 })
        };
        bars = bars.child(
            col()
                .key(format!("stats-day-bar-{idx}"))
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .gap(4.0)
                .child(
                    text(day.opens.to_string())
                        .font(theme.mono_xs)
                        .color(if day.is_today {
                            theme.accent
                        } else {
                            theme.muted
                        }),
                )
                .child(
                    col()
                        .w_full()
                        .h(max_bar_h)
                        .justify_end()
                        .items_center()
                        .child(el().w(24.0).h(bar_h).radius(3.5).fill(fill)),
                )
                .child(
                    text(day.label.clone())
                        .font(if day.is_today {
                            theme.caption_strong.mono()
                        } else {
                            theme.mono_xs
                        })
                        .color(if day.is_today { theme.ink } else { theme.muted }),
                ),
        );
    }

    let today_summary = tr_fmt!("stats.today_summary", opens => snap.today_opens, duration => format_duration_human(snap.today_active_seconds));

    sunken_card(theme)
        .key("stats-frequency-card")
        .px(14.0)
        .py(12.0)
        .gap(10.0)
        .radius(8.0)
        .child(section_header(
            tr("stats.daily_frequency_title"),
            Some(
                text(today_summary)
                    .font(theme.caption)
                    .color(theme.muted)
                    .truncate(),
            ),
            theme,
        ))
        .child(bars)
}

pub(super) fn stat_tile(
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
                .font(theme.heading_md.mono())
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

fn media_and_storage_card(ws: &WorkspaceStats, theme: WorkbenchTheme) -> El {
    let media_tile = |key: &'static str, title: String, bucket: MediaBucket| -> El {
        stat_tile(
            key,
            title,
            bucket.count,
            format_bytes(bucket.bytes),
            theme.muted,
            theme,
        )
    };

    // Proportional storage breakdown bar (Markdown / Media / Other / .git)
    let total = ws.total_bytes.max(1) as f32;
    let segments = [
        (
            tr("stats.storage_markdown"),
            ws.markdown_bytes,
            theme.accent,
        ),
        (tr("stats.storage_media"), ws.media_bytes(), theme.warning),
        (tr("stats.storage_other"), ws.other_bytes, theme.info),
        (
            tr("stats.storage_git"),
            ws.git_bytes,
            theme.muted.alpha(0.55),
        ),
    ];
    let mut bar_row = row()
        .w_full()
        .h(7.0)
        .radius(3.5)
        .clip_rounded(3.5)
        .fill(theme.rule.alpha(0.45));
    for (_, bytes, color) in &segments {
        if *bytes > 0 {
            let weight = (*bytes as f32 / total).max(0.015);
            bar_row = bar_row.child(el().grow(weight).h_full().fill(*color));
        }
    }

    let mut legend = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .gap(12.0)
        .items_center();
    for (label, bytes, color) in segments {
        legend = legend.child(
            row()
                .shrink_by(0.0)
                .items_center()
                .gap(5.0)
                .child(el().size(7.0, 7.0).radius(3.5).fill(color))
                .child(
                    text(format!("{label} {}", format_bytes(bytes)))
                        .font(theme.mono_xs)
                        .color(theme.muted),
                ),
        );
    }

    let summary_text = tr_fmt!("stats.media_summary", count => format_grouped(ws.media_count() as u64), size => format_bytes(ws.media_bytes()));

    sunken_card(theme)
        .key("stats-media-storage-card")
        .px(14.0)
        .py(12.0)
        .gap(10.0)
        .radius(8.0)
        .child(section_header(
            tr("stats.media_title"),
            Some(text(summary_text).font(theme.mono_sm).color(theme.muted)),
            theme,
        ))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(media_tile(
                    "stats-media-images",
                    tr("stats.media_images"),
                    ws.images,
                ))
                .child(media_tile(
                    "stats-media-videos",
                    tr("stats.media_videos"),
                    ws.videos,
                ))
                .child(media_tile(
                    "stats-media-audio",
                    tr("stats.media_audio"),
                    ws.audio,
                ))
                .child(media_tile(
                    "stats-media-pdfs",
                    tr("stats.media_pdfs"),
                    ws.pdfs,
                )),
        )
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .pt(4.0)
                .gap(6.0)
                .child(section_header(
                    tr("stats.workspace_storage_title"),
                    Some(
                        text(tr_fmt!("stats.total_files_size", files => format_grouped(ws.total_files as u64), size => format_bytes(ws.total_bytes)))
                            .font(theme.mono_sm)
                            .color(theme.muted),
                    ),
                    theme,
                ))
                .child(bar_row)
                .child(legend),
        )
}

/// Renders a quiet clickable word-count chip for the bottom status bar.
pub(crate) fn status_word_count_chip<S: 'static>(
    key: &'static str,
    wc: ActiveDocWordCount,
    compact: bool,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S, &mut rune::Tx) + 'static,
) -> El {
    let label = format_status_word_count(wc, compact);
    let tip = tr_fmt!("status.word_count_tooltip", words => format_grouped(wc.total.words as u64), chars => format_grouped(wc.total.chars_no_ws as u64), lines => format_grouped(wc.total.lines as u64), read => format_duration_human(wc.total.reading_seconds));
    button_base(key, tip.clone(), theme)
        .help(tip)
        .h(20.0)
        .px(6.0)
        .gap(4.0)
        .items_center()
        .radius(4.0)
        .on_press_tx(on_press)
        .child(
            text(label)
                .font(theme.caption)
                .color(theme.muted.alpha(0.86))
                .a11y_hidden(),
        )
}
