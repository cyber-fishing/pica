//! Shared editorial layout primitives for Pica workbench utility surfaces:
//! Task Center, Notification Center, and Agent Review Center.
//!
//! Enforces Issue `#583` UI prohibitions across every utility surface:
//! - Open editorial hierarchy driven by whitespace, typography, and 1px hairlines
//!   rather than stacked decorative cards or loud multi-colored pill clusters.
//! - Asymmetric mastheads (eyebrow + title + tabular count + subtitle on left,
//!   quiet actions aligned right) separated from content by a crisp hairline.
//! - Calm left-aligned editorial empty states with a short typographic rule,
//!   clear headline, and one-line context hint.

use rune::{Color, El, col, el, row, spacer, text};

use crate::theme::{TNUM, WorkbenchTheme};

/// Crisp 6×6 circular semantic status indicator replacing noisy pill badges.
#[must_use]
pub(crate) fn editorial_status_dot(color: Color) -> El {
    el().size(6.0, 6.0)
        .radius(3.0)
        .fill(color)
        .shrink_by(0.0)
        .a11y_hidden()
}

/// Editorial top masthead shared by full-pane workbench pages (Task Center,
/// Agent Review Center).
///
/// Renders on a crisp `theme.paper` surface bounded by a single 1px bottom
/// hairline (`theme.rule.alpha(0.55)`).
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(crate) fn editorial_page_header(
    key: &'static str,
    eyebrow: String,
    title: String,
    counter: Option<(String, Option<&'static str>, Color)>,
    subtitle: Option<String>,
    trailing: El,
    max_width: Option<f32>,
    theme: WorkbenchTheme,
) -> El {
    let mut title_line = row().w_full().min_w(0.0).items_center().gap(10.0).child(
        text(title)
            .font(theme.heading_md)
            .color(theme.ink)
            .truncate()
            .min_w(0.0)
            .shrink(),
    );
    if let Some((count_text, count_key, count_color)) = counter {
        let mut badge = row()
            .items_center()
            .gap(5.0)
            .shrink_by(0.0)
            .child(editorial_status_dot(count_color))
            .child(
                text(count_text)
                    .font(theme.mono_xs.features(TNUM))
                    .color(count_color)
                    .truncate()
                    .min_w(0.0)
                    .shrink(),
            );
        if let Some(k) = count_key {
            badge = badge.key(k);
        }
        title_line = title_line.child(badge);
    }

    let mut left = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(3.0)
        .child(
            text(eyebrow)
                .font(theme.micro)
                .color(theme.muted.alpha(0.82))
                .truncate()
                .min_w(0.0),
        )
        .child(title_line);
    if let Some(sub) = subtitle {
        left = left.child(
            text(sub)
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    }

    let inner_row = row()
        .w_full()
        .min_w(0.0)
        .items_end()
        .justify_between()
        .gap(16.0)
        .child(left)
        .child(trailing.shrink_by(0.0));

    let content = if let Some(mw) = max_width {
        col().w_full().max_w(mw).min_w(0.0).child(inner_row)
    } else {
        inner_row
    };

    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .items_center()
        .px(24.0)
        .pt(18.0)
        .pb(14.0)
        .fill(theme.paper)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.55))
        .child(content)
}

/// Editorial section divider: crisp label + optional tabular count + extending 1px hairline.
#[must_use]
pub(crate) fn editorial_section_rule(
    label: String,
    count: Option<usize>,
    accent: Option<Color>,
    theme: WorkbenchTheme,
) -> El {
    let mut header = row().w_full().min_w(0.0).items_center().gap(8.0).pb(6.0);
    if let Some(dot_color) = accent {
        header = header.child(editorial_status_dot(dot_color));
    }
    header = header.child(
        text(label)
            .font(theme.caption_strong)
            .color(theme.muted)
            .truncate()
            .min_w(0.0)
            .shrink(),
    );
    if let Some(n) = count {
        header = header.child(
            text(n.to_string())
                .font(theme.mono_xs.features(TNUM))
                .color(theme.muted.alpha(0.75))
                .single_line()
                .shrink_by(0.0),
        );
    }
    header.child(
        el().grow(1.0)
            .min_w(16.0)
            .h(1.0)
            .fill(theme.rule.alpha(0.45)),
    )
}

/// Quiet editorial empty state: short typographic rule, crisp headline, and calm
/// explanatory note aligned to the reading measure (never a lonely centered line).
#[must_use]
pub(crate) fn editorial_empty_state(
    key: &'static str,
    headline: String,
    hint: String,
    theme: WorkbenchTheme,
) -> El {
    col()
        .key(key)
        .w_full()
        .max_w(520.0)
        .min_w(0.0)
        .pt(36.0)
        .pb(24.0)
        .gap(8.0)
        .items_start()
        .child(
            el().w(24.0)
                .h(2.0)
                .radius(1.0)
                .fill(theme.rule.alpha(0.85))
                .a11y_hidden(),
        )
        .child(
            text(headline)
                .font(theme.ui_strong)
                .color(theme.ink)
                .wrap_anywhere(),
        )
        .child(
            text(hint)
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        )
}

/// Compact popover masthead used by the floating Notification Center, visually
/// matching [`editorial_page_header`] at compact scale.
#[must_use]
pub(crate) fn editorial_popover_header(
    key: &'static str,
    eyebrow: String,
    title: String,
    trailing: El,
    theme: WorkbenchTheme,
) -> El {
    row()
        .key(key)
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .pt(12.0)
        .pb(10.0)
        .items_center()
        .gap(10.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.55))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(eyebrow)
                        .font(theme.micro)
                        .color(theme.muted.alpha(0.82))
                        .truncate()
                        .min_w(0.0),
                )
                .child(
                    text(title)
                        .font(theme.ui_strong)
                        .color(theme.ink)
                        .truncate()
                        .min_w(0.0)
                        .shrink(),
                ),
        )
        .child(spacer())
        .child(trailing.shrink_by(0.0))
}
