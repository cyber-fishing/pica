//! Specimen sections rendered inside the live `--components` gallery.

use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant};

use super::ComponentGalleryState;
use crate::elevation::{ElevationLevel, apply_elevation};
use crate::theme::{CalloutFamily, WorkbenchTheme, pica_switch};
use crate::ui_kit::{Tone, action_chip, status_badge};

pub(super) fn render_theme_column(
    prefix: &str,
    state: &ComponentGalleryState,
    theme: WorkbenchTheme,
) -> El {
    let kit = theme.kit();
    let heading = if theme.dark {
        "Dark Surface"
    } else {
        "Light Surface"
    };

    col()
        .key(format!("gallery-col-{prefix}"))
        .w_full()
        .min_w(0.0)
        .px(20.0)
        .py(20.0)
        .gap(20.0)
        .fill(theme.canvas)
        .child(text(heading).font(theme.heading_md).color(theme.ink))
        .child(surface_swatches_section(prefix, theme))
        .child(elevation_ladder_section(prefix, theme))
        .child(controls_section(prefix, state, theme, &kit))
        .child(callouts_and_badges_section(prefix, theme))
        .child(toast_samples_section(prefix, theme))
}

fn section_header(title: &str, theme: WorkbenchTheme) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .pb(4.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.6))
        .child(text(title).font(theme.label_sm).color(theme.muted))
}

fn surface_swatches_section(prefix: &str, theme: WorkbenchTheme) -> El {
    let swatches = [
        ("Canvas", theme.canvas),
        ("Paper", theme.paper),
        ("Raised", theme.raised),
        ("Sunken", theme.sunken),
        ("Accent", theme.accent),
        ("Saved", theme.saved),
        ("Warning", theme.warning),
        ("Error", theme.error),
    ];
    let mut grid = row().w_full().min_w(0.0).flex_wrap().gap(10.0);
    for (name, color) in swatches {
        grid = grid.child(
            col()
                .key(format!("gallery-swatch-{prefix}-{name}"))
                .w(92.0)
                .gap(4.0)
                .child(
                    col()
                        .w(92.0)
                        .h(34.0)
                        .radius(5.0)
                        .fill(color)
                        .border(1.0, theme.rule.alpha(0.55)),
                )
                .child(text(name).font(theme.caption).color(theme.muted)),
        );
    }
    col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(section_header("1. Surface & Semantic Palette", theme))
        .child(grid)
}

fn elevation_ladder_section(prefix: &str, theme: WorkbenchTheme) -> El {
    let tiers = [
        ("Surface", ElevationLevel::Surface, theme.paper),
        ("Raised", ElevationLevel::Raised, theme.raised),
        ("Floating", ElevationLevel::Floating, theme.raised),
        ("Overlay", ElevationLevel::Overlay, theme.raised),
        ("Toast", ElevationLevel::Toast, theme.raised),
    ];
    let mut strip = row().w_full().min_w(0.0).flex_wrap().gap(14.0);
    for (name, level, fill) in tiers {
        let card = apply_elevation(
            col()
                .key(format!("gallery-elev-{prefix}-{name}"))
                .w(104.0)
                .h(58.0)
                .px(10.0)
                .py(10.0)
                .radius(6.0)
                .fill(fill)
                .justify_between()
                .child(text(name).font(theme.caption_strong).color(theme.ink))
                .child(
                    text(match level {
                        ElevationLevel::Surface | ElevationLevel::Raised => "flat",
                        ElevationLevel::Floating => "0.5pt + sm",
                        ElevationLevel::Overlay => "0.5pt + lg",
                        ElevationLevel::Toast => "0.5pt + md",
                    })
                    .font(theme.micro)
                    .color(theme.muted),
                ),
            level,
            theme.dark,
        );
        strip = strip.child(card);
    }
    col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(section_header(
            "2. Elevation Ladder (0.5pt Outer Ring)",
            theme,
        ))
        .child(strip)
}

fn controls_section(
    prefix: &str,
    state: &ComponentGalleryState,
    theme: WorkbenchTheme,
    kit: &rune_kit::Kit,
) -> El {
    let buttons = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(
            Button::new("Primary")
                .variant(ButtonVariant::Contrast)
                .on_press(|s: &mut ComponentGalleryState| s.active_chip = 0)
                .build(kit)
                .cursor(rune::Cursor::Pointer)
                .key(format!("gallery-btn-primary-{prefix}")),
        )
        .child(
            Button::new("Neutral")
                .variant(ButtonVariant::Neutral)
                .on_press(|s: &mut ComponentGalleryState| s.active_chip = 1)
                .build(kit)
                .cursor(rune::Cursor::Pointer)
                .key(format!("gallery-btn-neutral-{prefix}")),
        )
        .child(
            Button::new("Disabled")
                .variant(ButtonVariant::Neutral)
                .disabled(true)
                .on_press(|_: &mut ComponentGalleryState| {})
                .build(kit)
                .key(format!("gallery-btn-disabled-{prefix}")),
        )
        .child(action_chip(
            format!("gallery-chip-subtle-{prefix}"),
            "Subtle Chip",
            Tone::Subtle,
            state.active_chip == 0,
            false,
            theme,
            |s: &mut ComponentGalleryState| s.active_chip = 0,
        ))
        .child(action_chip(
            format!("gallery-chip-danger-{prefix}"),
            "Danger",
            Tone::Danger,
            false,
            false,
            theme,
            |s: &mut ComponentGalleryState| s.active_chip = 2,
        ))
        .child(action_chip(
            format!("gallery-chip-disabled-{prefix}"),
            "Locked",
            Tone::Subtle,
            false,
            true,
            theme,
            |_: &mut ComponentGalleryState| {},
        ));

    let switches = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(16.0)
        .child(
            pica_switch(
                state.switch_on,
                "Live Preview",
                true,
                false,
                theme,
                |s: &mut ComponentGalleryState| s.switch_on = !s.switch_on,
            )
            .key(format!("gallery-sw-on-{prefix}")),
        )
        .child(
            pica_switch(
                state.switch_off,
                "Auto-Collapse",
                true,
                false,
                theme,
                |s: &mut ComponentGalleryState| s.switch_off = !s.switch_off,
            )
            .key(format!("gallery-sw-off-{prefix}")),
        )
        .child(
            pica_switch(
                true,
                "Disabled",
                true,
                true,
                theme,
                |_: &mut ComponentGalleryState| {},
            )
            .key(format!("gallery-sw-disabled-{prefix}")),
        );

    col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(section_header(
            "3. Interactive Controls & Cursor Semantics",
            theme,
        ))
        .child(buttons)
        .child(switches)
}

fn callouts_and_badges_section(prefix: &str, theme: WorkbenchTheme) -> El {
    let mut items = col().w_full().min_w(0.0).gap(8.0);
    for (kind, family, copy) in [
        (
            "Note",
            CalloutFamily::Info,
            "Neutral slate surface with hairline rail.",
        ),
        (
            "Warning",
            CalloutFamily::Warning,
            "Restrained warm ochre cue for cautions.",
        ),
        (
            "Danger",
            CalloutFamily::Danger,
            "Muted terracotta alert without neon glare.",
        ),
    ] {
        let (ink, fill) = theme.callout_colors(family);
        items = items.child(
            col()
                .key(format!("gallery-callout-{prefix}-{kind}"))
                .w_full()
                .min_w(0.0)
                .px(12.0)
                .py(8.0)
                .gap(3.0)
                .radius(4.0)
                .fill(fill)
                .border_sides([0.0, 0.0, 0.0, 2.5], ink.alpha(0.70))
                .child(text(kind).font(theme.caption_strong).color(ink))
                .child(
                    text(copy)
                        .font(theme.detail)
                        .color(theme.ink)
                        .wrap_anywhere(),
                ),
        );
    }
    let pills = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .gap(6.0)
        .child(status_badge("Saved", Tone::Success, theme))
        .child(status_badge("Review · 3", Tone::Accent, theme))
        .child(status_badge("Conflict", Tone::Warning, theme))
        .child(status_badge("Read-only", Tone::Subtle, theme));

    col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(section_header(
            "4. Editorial Callouts & Status Pills",
            theme,
        ))
        .child(pills)
        .child(items)
}

fn toast_samples_section(prefix: &str, theme: WorkbenchTheme) -> El {
    let top_pill = apply_elevation(
        row()
            .key(format!("gallery-toast-ok-{prefix}"))
            .px(12.0)
            .py(7.0)
            .gap(8.0)
            .items_center()
            .radius(999.0)
            .fill(theme.raised)
            .child(text("✓").font(theme.caption_strong).color(theme.saved))
            .child(text("Saved · 12 ms").font(theme.caption).color(theme.ink)),
        ElevationLevel::Toast,
        theme.dark,
    );
    let err_card = apply_elevation(
        col()
            .key(format!("gallery-toast-err-{prefix}"))
            .w_full()
            .max_w(320.0)
            .px(12.0)
            .py(9.0)
            .gap(3.0)
            .radius(8.0)
            .fill(theme.raised)
            .child(
                text("Disk changed externally")
                    .font(theme.caption_strong)
                    .color(theme.error),
            )
            .child(
                text("Hover pauses auto-dismiss; review changes before saving.")
                    .font(theme.detail)
                    .color(theme.muted)
                    .wrap_anywhere(),
            ),
        ElevationLevel::Toast,
        theme.dark,
    );
    col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(section_header("5. Toast Elevation Surfaces", theme))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .gap(12.0)
                .child(top_pill)
                .child(err_card),
        )
}
