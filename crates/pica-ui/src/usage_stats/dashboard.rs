//! Settings → Statistics and status-bar word count.

use std::rc::Rc;

use rune::{El, TextStyle, col, el, icon, row, text};
use rune_kit::Spinner;

use super::host::{DailyChartBar, UsageInsightsSnapshot};
use super::media_vault::maintenance;
use super::text_stats::{
    ActiveDocWordCount, WorkspaceStats, format_bytes, format_duration_human, format_grouped,
    format_status_word_count, format_word_volume,
};
use crate::i18n::{tr, tr_fmt};
use crate::settings::{PanelLens, SettingsPanel};
use crate::theme::{WorkbenchTheme, mix_surface};
use crate::ui_kit::button_base;

pub(crate) fn statistics_section_view<S: 'static>(
    panel: &SettingsPanel,
    short: bool,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let snap = panel.usage_insights();
    let ws = snap.workspace.as_deref().filter(|w| !w.unavailable);
    let scope_lens = Rc::clone(&lens);
    let mut content = col()
        .key("settings-card-statistics")
        .w_full()
        .min_w(0.0)
        .gap(if short { 12.0 } else { 24.0 })
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .flex_wrap()
                .child(
                    text(tr("stats.section_title"))
                        .role("heading")
                        .level(2)
                        .font(theme.title)
                        .color(theme.ink),
                )
                .child(
                    button_base("stats-scope", tr("stats.details"), theme)
                        .expanded(panel.stats_scope)
                        .h(28.0)
                        .px(8.0)
                        .radius(5.0)
                        .items_center()
                        .on_press(move |host: &mut S, _: &mut rune::Tx| {
                            let p = scope_lens(host);
                            p.stats_scope = !p.stats_scope;
                        })
                        .child(
                            text(tr("stats.details"))
                                .font(theme.detail)
                                .color(theme.muted),
                        ),
                ),
        );
    if panel.stats_scope {
        let mut details = col()
            .key("stats-explanation")
            .w_full()
            .gap(6.0)
            .child(note(tr("stats.section_description"), theme));
        if snap.workspace.is_some() || snap.workspace_scanning {
            details = details.child(note(tr("stats.scope"), theme));
        }
        content = content.child(
            details
                .child(note(tr("stats.usage_scope"), theme))
                .child(note(
                    tr_fmt!("stats.kpi_usage_sub", freq => format!("{:.1}",snap.avg_opens_per_day),
                    opens => format_grouped(snap.total_opens), days => snap.active_days),
                    theme,
                )),
        );
    }

    // A direct link from the scattered-media banner must keep the action in view.
    let mut tools = ws.and_then(|w| maintenance(w, panel, theme, Rc::clone(&lens)));
    if panel.show_media_first
        && let Some(section) = tools.take()
    {
        content = content.child(section);
    }

    if let (Some(name), Some(doc)) = (&snap.active_doc_name, snap.active_doc_stats) {
        content = content.child(
            col()
                .key("stats-active-doc-card")
                .w_full()
                .min_w(0.0)
                .pb(if short { 12.0 } else { 20.0 })
                .gap(if short { 10.0 } else { 14.0 })
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.55))
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .items_baseline()
                        .gap(10.0)
                        .child(
                            text(name.clone())
                                .min_w(0.0)
                                .truncate()
                                .font(theme.heading_md)
                                .color(theme.ink)
                                .help(name.clone()),
                        )
                        .child(
                            text(tr("stats.active_doc_title"))
                                .shrink_by(0.0)
                                .font(theme.caption)
                                .color(theme.muted),
                        ),
                )
                .child(
                    // Asymmetric editorial focal hierarchy (#583 Rule 5): prominent primary
                    // word count paired with quiet secondary figures instead of an equal 4-col grid.
                    row()
                        .w_full()
                        .min_w(0.0)
                        .flex_wrap()
                        .items_end()
                        .gap(28.0)
                        .child(primary_metric(
                            "stats.doc_words",
                            format_grouped(doc.words as u64),
                            theme,
                        ))
                        .child(
                            row()
                                .min_w(0.0)
                                .flex_wrap()
                                .items_center()
                                .gap(20.0)
                                .child(secondary_metric(
                                    "stats.doc_chars",
                                    format_grouped(doc.chars_no_ws as u64),
                                    theme,
                                ))
                                .child(secondary_metric(
                                    "stats.doc_lines",
                                    format_grouped(doc.lines as u64),
                                    theme,
                                ))
                                .child(secondary_metric(
                                    "stats.doc_reading",
                                    format_duration_human(doc.reading_seconds),
                                    theme,
                                )),
                        ),
                ),
        );
    }

    content = content
        .child(workspace(snap, ws, theme, Rc::clone(&lens)))
        .child(divider(theme))
        .child(activity(snap, panel.stats_time, theme, lens));
    if let Some(section) = tools {
        content = content.child(section);
    }
    content
}

fn divider(theme: WorkbenchTheme) -> El {
    el().w_full().h(1.0).fill(theme.rule.alpha(0.48))
}

fn note(message: String, theme: WorkbenchTheme) -> El {
    text(message)
        .w_full()
        .min_w(0.0)
        .font(theme.ui)
        .color(theme.muted)
        .wrap_anywhere()
}

fn primary_metric(label: &'static str, value: String, theme: WorkbenchTheme) -> El {
    col()
        .shrink_by(0.0)
        .gap(2.0)
        .child(text(tr(label)).font(theme.caption).color(theme.muted))
        .child(
            text(value)
                .font(TextStyle::new(30.0, 620.0).lh(36.0))
                .color(theme.ink),
        )
}

fn secondary_metric(label: &'static str, value: String, theme: WorkbenchTheme) -> El {
    col()
        .shrink_by(0.0)
        .gap(2.0)
        .child(text(tr(label)).font(theme.caption).color(theme.muted))
        .child(
            text(value)
                .font(TextStyle::new(16.0, 560.0).lh(22.0))
                .color(theme.ink),
        )
}

fn workspace<S: 'static>(
    snap: &UsageInsightsSnapshot,
    ws: Option<&WorkspaceStats>,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let mut section = col().key("stats-workspace").w_full().min_w(0.0).gap(16.0);
    if snap.workspace_scanning || snap.workspace.is_some() {
        let title = ws.map_or_else(
            || tr("settings.group_workspace"),
            |w| tr_fmt!("stats.workspace_title", name => w.workspace_name.clone()),
        );
        let mut header = row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .justify_between()
            .gap(8.0)
            .child(
                text(title.clone())
                    .role("heading")
                    .level(3)
                    .min_w(0.0)
                    .truncate()
                    .help(title)
                    .font(theme.heading_md)
                    .color(theme.ink),
            );
        if snap.workspace_scanning {
            header = header.child(
                row()
                    .shrink_by(0.0)
                    .items_center()
                    .gap(7.0)
                    .h(28.0)
                    .child(Spinner::new().size(14.0).build(&theme.kit()))
                    .child(
                        text(tr("stats.scanning"))
                            .key("stats-scanning")
                            .role("status")
                            .font(theme.ui)
                            .color(theme.muted),
                    ),
            );
        } else {
            header = header.child(
                button_base("stats-refresh-btn", tr("stats.refresh"), theme)
                    .h(28.0)
                    .px(8.0)
                    .items_center()
                    .radius(6.0)
                    .gap(6.0)
                    .on_press(move |host: &mut S, _: &mut rune::Tx| {
                        lens(host).requests_mut().stats_refresh = true
                    })
                    .child(icon(&crate::status_chrome::ICON_REFRESH, 14.0).color(theme.muted))
                    .child(text(tr("stats.refresh")).font(theme.ui).color(theme.muted)),
            );
        }
        section = section.child(header);
    }
    let Some(w) = ws else {
        if !snap.workspace_scanning {
            let msg = if snap.workspace.is_some() {
                "stats.unavailable"
            } else {
                "stats.no_workspace"
            };
            section = section.child(note(tr(msg), theme).key("stats-unavailable").role("status"));
        }
        return section;
    };
    if w.truncated || w.skipped_notes > 0 || w.unreadable_entries > 0 {
        let mut message =
            tr_fmt!("stats.partial", notes => w.skipped_notes, entries => w.unreadable_entries);
        if w.truncated {
            message.push(' ');
            message.push_str(&tr("stats.truncated"));
        }
        section = section.child(
            text(message)
                .key("stats-partial")
                .role("status")
                .font(theme.detail)
                .color(theme.warning)
                .wrap_anywhere(),
        );
    }
    // Files can still be counted even when none of their content was readable.
    let unknown = w.markdown_files > 0 && w.skipped_notes == w.markdown_files;
    let mut words = primary_metric(
        "stats.kpi_words_title",
        if unknown {
            "—".into()
        } else {
            format_grouped(w.markdown_words)
        },
        theme,
    );
    if !unknown {
        words = words.help(format!(
            "{} · {}",
            format_word_volume(w.markdown_words),
            tr_fmt!("stats.kpi_words_sub",read => format_duration_human(w.reading_seconds))
        ));
    }
    let lines = if unknown {
        tr("stats.text_unavailable")
    } else {
        tr_fmt!("stats.lines_value", n => format_grouped(w.markdown_lines))
    };
    let disk_total = tr_fmt!(
        "stats.total_files_size",
        files => format_grouped(w.total_files as u64),
        size => format_bytes(w.total_bytes)
    );
    let counts = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_end()
        .gap(28.0)
        .child(words.key("stats-kpi-words"))
        .child(
            row()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .gap(20.0)
                .child(
                    secondary_metric(
                        "stats.kpi_lines_title",
                        format_grouped(w.markdown_files as u64),
                        theme,
                    )
                    .key("stats-kpi-lines")
                    .help(lines),
                )
                .child(
                    secondary_metric("stats.kpi_size_title", format_bytes(w.total_bytes), theme)
                        .key("stats-kpi-size")
                        .help(disk_total),
                ),
        );
    section = section.child(counts).child(storage(w, theme));
    if let Some(dir_dist) = super::dir_chart::directory_distribution(w, theme) {
        section = section.child(dir_dist);
    }
    section
}

fn storage(ws: &WorkspaceStats, theme: WorkbenchTheme) -> El {
    let mut storage = col()
        .key("stats-media-storage-card")
        .w_full()
        .min_w(0.0)
        .gap(10.0);
    let mut bar = row().w_full().h(8.0).clip_rounded(4.0);
    let mut legend = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(16.0);
    let media_types = [
        ("stats-media-images", "stats.media_images", ws.images),
        ("stats-media-videos", "stats.media_videos", ws.videos),
        ("stats-media-audio", "stats.media_audio", ws.audio),
        ("stats-media-pdfs", "stats.media_pdfs", ws.pdfs),
    ];
    let populated = media_types.iter().filter(|(_, _, b)| b.count > 0).count();
    // Single-accent + 3 opaque monochrome slate steps (#583 Rule 4): never misuse warning amber for neutral files.
    let slate_high = mix_surface(theme.paper, theme.ink, if theme.dark { 0.44 } else { 0.46 });
    let slate_mid = mix_surface(theme.paper, theme.ink, if theme.dark { 0.26 } else { 0.28 });
    let slate_low = mix_surface(theme.paper, theme.ink, if theme.dark { 0.14 } else { 0.15 });
    for (name, bytes, color) in [
        ("stats.storage_markdown", ws.markdown_bytes, theme.accent),
        ("stats.storage_media", ws.media_bytes(), slate_high),
        ("stats.storage_other", ws.other_bytes, slate_mid),
        ("stats.storage_git", ws.git_bytes, slate_low),
    ] {
        if bytes == 0 {
            continue;
        }
        bar = bar.child(
            el().grow(bytes as f32 / ws.total_bytes.max(1) as f32)
                .h_full()
                .fill(color),
        );
        let mut label = text(tr(name));
        if name == "stats.storage_media" {
            label = label.help(tr_fmt!("stats.media_summary",count => format_grouped(ws.media_count() as u64),size => format_bytes(ws.media_bytes())));
            if populated == 1
                && let Some((key, kind, b)) = media_types.iter().find(|(_, _, b)| b.count > 0)
            {
                label =
                    text(format!("{} × {}", tr(kind), format_grouped(b.count as u64))).key(*key);
            }
        }
        legend = legend.child(
            row()
                .items_center()
                .shrink_by(0.0)
                .gap(6.0)
                .child(el().size(8.0, 8.0).radius(4.0).fill(color))
                .child(label.font(theme.ui).color(theme.muted))
                .child(text(format_bytes(bytes)).font(theme.ui).color(theme.ink)),
        );
    }
    if ws.total_bytes > 0 {
        storage = storage.child(bar).child(legend);
    }
    if populated > 1 || (populated > 0 && ws.media_bytes() == 0) {
        let mut media = row().w_full().min_w(0.0).gap(16.0).flex_wrap();
        for (key, label, bucket) in media_types {
            if bucket.count > 0 {
                media = media.child(
                    text(format!(
                        "{}  {}",
                        tr(label),
                        format_grouped(bucket.count as u64)
                    ))
                    .key(key)
                    .font(theme.ui)
                    .color(theme.muted)
                    .help(format_bytes(bucket.bytes)),
                );
            }
        }
        storage = storage.child(media);
    }
    storage
}

fn activity<S: 'static>(
    snap: &UsageInsightsSnapshot,
    time: bool,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let mut switch = row()
        .items_center()
        .radius(8.0)
        .px(3.0)
        .py(3.0)
        .fill(theme.canvas);
    for (key, title, duration) in [
        ("stats-opens", "stats.opens", false),
        ("stats-time", "stats.duration", true),
    ] {
        let selected = duration == time;
        let toggle = Rc::clone(&lens);
        let mut option = button_base(key, tr(title), theme)
            .checked(selected)
            .h(26.0)
            .px(12.0)
            .items_center()
            .radius(6.0)
            .on_press(move |host: &mut S, _: &mut rune::Tx| toggle(host).stats_time = duration)
            .child(
                text(tr(title))
                    .font(if selected { theme.ui_strong } else { theme.ui })
                    .color(if selected { theme.accent } else { theme.muted }),
            );
        if selected {
            option = option.fill(theme.paper);
        }
        switch = switch.child(option);
    }
    let value = |d: &DailyChartBar| {
        if time {
            d.active_seconds
        } else {
            u64::from(d.opens)
        }
    };
    let display = |n: u64| {
        if time {
            format_duration_human(n)
        } else if n == 1 {
            tr("stats.first_launch")
        } else {
            tr_fmt!("stats.launches", n => format_grouped(n))
        }
    };
    let total = snap
        .last_7_days
        .iter()
        .map(value)
        .fold(0u64, u64::saturating_add);
    let max = snap
        .last_7_days
        .iter()
        .map(value)
        .max()
        .unwrap_or_default()
        .max(1);
    let mut bars = row()
        .key(if time {
            "stats-duration-bars"
        } else {
            "stats-launch-bars"
        })
        .grow(1.0)
        .min_w(270.0)
        .items_end()
        .gap(4.0);
    if time && total == 0 {
        bars = bars.child(note(tr("stats.awaiting_activity"), theme));
    } else {
        for (idx, d) in snap.last_7_days.iter().enumerate() {
            let n = value(d);
            let color = if d.is_today {
                theme.accent
            } else {
                theme.muted
            };
            let mut bar = col()
                .key(format!("stats-day-bar-{idx}"))
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .justify_end()
                .gap(6.0)
                .h(116.0)
                .help(format!("{} · {}", d.label, display(n)));
            if n > 0 {
                let label = if time && n < 60 {
                    tr("stats.short_minute")
                } else if time {
                    format!("{}:{:02}", n / 3600, (n / 60) % 60)
                } else {
                    format_grouped(n)
                };
                bar = bar
                    .child(text(label).font(theme.detail).color(color))
                    .child(
                        el().w(26.0)
                            .h((n as f32 / max as f32 * 64.0).max(2.0))
                            .radius(4.0)
                            .fill(if d.is_today {
                                theme.accent
                            } else {
                                mix_surface(
                                    theme.paper,
                                    theme.muted,
                                    if theme.dark { 0.34 } else { 0.32 },
                                )
                            }),
                    );
            }
            bars = bars.child(
                bar.child(
                    text(if d.is_today {
                        tr("stats.today")
                    } else {
                        d.label.clone()
                    })
                    .font(theme.detail)
                    .color(color),
                ),
            );
        }
    }
    let today = tr_fmt!(
        "stats.today_summary",
        opens => snap.today_opens,
        duration => format_duration_human(snap.today_active_seconds)
    );
    let lifetime = display(if time {
        snap.total_active_seconds
    } else {
        snap.total_opens
    });
    let summary = col()
        .key("stats-kpi-usage")
        .gap(6.0)
        .child(text(display(total)).font(theme.title).color(theme.ink))
        .child(text(today).font(theme.ui).color(theme.muted))
        .child(
            text(format!("{}  {lifetime}", tr("stats.lifetime")))
                .font(theme.ui)
                .color(theme.muted),
        );
    col()
        .key("stats-frequency-card")
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(
            row()
                .w_full()
                .flex_wrap()
                .items_center()
                .justify_between()
                .child(
                    text(tr("stats.week"))
                        .role("heading")
                        .level(3)
                        .font(theme.heading_md)
                        .color(theme.ink),
                )
                .child(switch),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .flex_wrap()
                .gap(12.0)
                .child(summary)
                .child(bars),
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
        .on_press(on_press)
        .child(
            text(label)
                .font(theme.caption.features(crate::theme::TNUM))
                .color(theme.muted.alpha(0.86))
                .a11y_hidden(),
        )
}
