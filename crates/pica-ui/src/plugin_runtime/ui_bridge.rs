//! Native `@rune/ui` host node whitelist, Pica theme palette adapter, and
//! non-intrusive error-card rendering for external PsychoScript panel plugins.
//!
//! Zero VDOM, zero WebView, and strictly zero `.backdrop_blur(...)` on static
//! cards. Every whitelisted component maps directly onto native `rune::El`
//! nodes styled with [`WorkbenchTheme`].

use std::rc::Rc;

use rune::{Color, Cursor, El, TextStyle, Tx, col, el, row, spacer, text};
use rune_psychoscript::{HostNode, NodeArgs, Palette, ScriptOptions};

use crate::i18n::tr;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{Tone, action_chip_tx, status_badge};

/// Stable keys for external plugin panel UI & layout audit tests.
pub(crate) const PLUGIN_PANEL_ROOT_KEY: &str = "external-plugin-panel-root";
pub(crate) const PLUGIN_PANEL_ERROR_KEY: &str = "external-plugin-panel-error-card";
pub(crate) const PLUGIN_PANEL_RELOAD_BTN_KEY: &str = "external-plugin-panel-reload-btn";
pub(crate) const PLUGIN_PANEL_DISABLE_BTN_KEY: &str = "external-plugin-panel-disable-btn";

/// Builds a [`rune_psychoscript::Palette`] backed by Pica's light/dark
/// [`WorkbenchTheme`] semantic tokens.
#[must_use]
pub(crate) fn pica_script_palette() -> Palette {
    let light = WorkbenchTheme::new(false);
    let dark = WorkbenchTheme::new(true);
    Rc::new(move |name: &str, is_dark: bool| {
        let t = if is_dark { dark } else { light };
        Some(match name {
            "bg" | "canvas" => t.canvas,
            "card" | "paper" => t.paper,
            "sunken" => t.sunken,
            "raised" => t.raised,
            "card-border" | "border" | "rule" | "separator" => t.rule,
            "text" | "ink" => t.ink,
            "text-secondary" | "muted" => t.muted,
            "hover" => t.hover,
            "press" | "active" => t.active_tab,
            "control-off" | "control-track" => t.sunken,
            "indicator" | "accent" => t.accent,
            "success" | "saved" => t.saved,
            "warning" => t.warning,
            "danger" | "error" => t.error,
            _ => return None,
        })
    })
}

/// Attaches Pica's whitelisted `@rune/ui` native [`HostNode`] components and
/// theme palette onto `options`.
///
/// Mirrors the component whitelist in `crates/pica-workbench/plugin-contract.json`
/// (`Card`, `Badge`, `KeyValue`, `Button`, `Divider`, `Progress`, `List`,
/// `Toggle`, `Input`, `MarkdownFragment`, `Svg`), alongside `rune-psychoscript`'s
/// built-in `col`, `row`, `box`, `spacer`, `text`, `rich`, `each`, `virtualList`.
#[must_use]
pub(crate) fn install_pica_ui_nodes(options: ScriptOptions) -> ScriptOptions {
    options
        .palette(pica_script_palette())
        .text(TextStyle::new(12.5, 400.0), [400.0, 500.0, 600.0, 700.0])
        .strict_props(false)
        .node(card_host_node())
        .node(badge_host_node())
        .node(key_value_host_node())
        .node(button_host_node())
        .node(divider_host_node())
        .node(progress_host_node())
        .node(list_host_node())
        .node(toggle_host_node())
        .node(input_host_node())
        .node(markdown_fragment_host_node())
        .node(svg_host_node())
}

fn tone_color(tone: Option<&str>, theme: WorkbenchTheme) -> Color {
    match tone.unwrap_or("default") {
        "muted" | "neutral" => theme.muted,
        "accent" | "primary" => theme.accent,
        "success" | "ok" => theme.saved,
        "warning" | "warn" => theme.warning,
        "danger" | "error" => theme.error,
        _ => theme.ink,
    }
}

fn card_host_node() -> HostNode {
    HostNode::new("card", |args: &mut NodeArgs| {
        let theme = WorkbenchTheme::new(args.dark());
        let title = args.string("title").unwrap_or("").to_owned();
        let subtitle = args.string("subtitle").map(str::to_owned);
        let badge = args.string("badge").map(str::to_owned);
        let accent = tone_color(args.string("tone"), theme);

        let mut header_left = col().grow(1.0).min_w(0.0).gap(2.0);
        if !title.is_empty() {
            header_left = header_left.child(
                text(title)
                    .font(theme.label_sm)
                    .color(theme.ink)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            );
        }
        if let Some(sub) = subtitle
            && !sub.is_empty()
        {
            header_left = header_left.child(
                text(sub)
                    .font(theme.micro)
                    .color(theme.muted)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            );
        }

        let mut header = row()
            .w_full()
            .min_w(0.0)
            .items_start()
            .justify_between()
            .gap(6.0)
            .child(header_left);

        if let Some(b) = badge
            && !b.is_empty()
        {
            header = header.child(
                row()
                    .shrink_by(0.0)
                    .px(5.0)
                    .py(1.5)
                    .radius(3.0)
                    .fill(accent.alpha(if theme.dark { 0.12 } else { 0.08 }))
                    .child(text(b).font(theme.micro).color(accent)),
            );
        }

        let mut node = col()
            .w_full()
            .min_w(0.0)
            .px(10.0)
            .py(9.0)
            .gap(6.0)
            .fill(theme.sunken)
            .border_sides([0.0, 0.0, 0.0, 2.0], accent.alpha(0.55))
            .child(header);

        for child in std::mem::take(&mut args.children) {
            node = node.child(child);
        }
        Ok(node)
    })
}

fn badge_host_node() -> HostNode {
    HostNode::new("badge", |args: &mut NodeArgs| {
        let theme = WorkbenchTheme::new(args.dark());
        let label = args
            .string("label")
            .or_else(|| args.content())
            .unwrap_or("")
            .to_owned();
        let color = tone_color(args.string("tone"), theme);
        Ok(row()
            .shrink_by(0.0)
            .px(5.0)
            .py(1.5)
            .radius(3.0)
            .fill(color.alpha(if theme.dark { 0.12 } else { 0.08 }))
            .child(text(label).font(theme.micro).color(color)))
    })
}

fn key_value_host_node() -> HostNode {
    HostNode::new("keyValue", |args: &mut NodeArgs| {
        let theme = WorkbenchTheme::new(args.dark());
        let key = args.string("key").unwrap_or("").to_owned();
        let value = args.string("value").unwrap_or("").to_owned();
        let val_color = tone_color(args.string("tone"), theme);
        Ok(row()
            .w_full()
            .min_w(0.0)
            .items_start()
            .justify_between()
            .gap(8.0)
            .child(
                text(key)
                    .font(theme.micro)
                    .color(theme.muted)
                    .shrink_by(0.0),
            )
            .child(
                text(value)
                    .font(theme.detail)
                    .color(val_color)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap_anywhere(),
            ))
    })
}

fn button_host_node() -> HostNode {
    HostNode::new("button", |args: &mut NodeArgs| {
        let theme = WorkbenchTheme::new(args.dark());
        let label = args
            .string("label")
            .or_else(|| args.content())
            .unwrap_or("Action")
            .to_owned();
        let color = tone_color(args.string("tone"), theme);
        let fill = if args.string("tone") == Some("accent") {
            crate::theme::mix_surface(
                theme.paper,
                theme.accent,
                if theme.dark { 0.10 } else { 0.12 },
            )
        } else {
            theme.sunken
        };
        let btn = row()
            .role("button")
            .label(label.clone())
            .focusable(true)
            .shrink_by(0.0)
            .px(9.0)
            .py(4.0)
            .radius(5.0)
            .cursor(Cursor::Pointer)
            .fill(fill)
            .hover(theme.hover)
            .child(text(label).font(theme.caption).color(color).a11y_hidden());
        Ok(args.on_press(btn, "onPress"))
    })
}

fn divider_host_node() -> HostNode {
    HostNode::new("divider", |args: &mut NodeArgs| {
        let theme = WorkbenchTheme::new(args.dark());
        Ok(el().w_full().h(1.0).fill(theme.rule.alpha(0.65)))
    })
}

fn progress_host_node() -> HostNode {
    HostNode::new("progress", |args: &mut NodeArgs| {
        let theme = WorkbenchTheme::new(args.dark());
        let pct = args.number("value").unwrap_or(0.0).clamp(0.0, 1.0) as f32;
        let msg = args.string("message").map(str::to_owned);
        let bar = row()
            .w_full()
            .h(5.0)
            .radius(999.0)
            .fill(theme.sunken)
            .child(el().h(5.0).grow(pct).radius(999.0).fill(theme.accent))
            .child(el().h(5.0).grow((1.0 - pct).max(0.0)));
        let mut container = col().w_full().min_w(0.0).gap(4.0).child(bar);
        if let Some(m) = msg
            && !m.is_empty()
        {
            container = container.child(
                text(m)
                    .font(theme.micro)
                    .color(theme.muted)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            );
        }
        Ok(container)
    })
}

fn list_host_node() -> HostNode {
    HostNode::new("list", |args: &mut NodeArgs| {
        let mut container = col().w_full().min_w(0.0).gap(4.0);
        for child in std::mem::take(&mut args.children) {
            container = container.child(child);
        }
        Ok(container)
    })
}

fn toggle_host_node() -> HostNode {
    HostNode::new("toggle", |args: &mut NodeArgs| {
        let theme = WorkbenchTheme::new(args.dark());
        let label = args.string("label").unwrap_or("Toggle").to_owned();
        let checked = args.flag("checked");
        let indicator = if checked { "●" } else { "○" };
        let color = if checked { theme.accent } else { theme.muted };
        let node = row()
            .role("switch")
            .label(label.clone())
            .checked(checked)
            .focusable(true)
            .w_full()
            .min_w(0.0)
            .px(8.0)
            .py(4.0)
            .gap(6.0)
            .items_center()
            .radius(5.0)
            .cursor(Cursor::Pointer)
            .fill(theme.sunken)
            .hover(theme.hover)
            .child(
                text(indicator)
                    .font(theme.caption)
                    .color(color)
                    .shrink_by(0.0),
            )
            .child(
                text(label)
                    .font(theme.caption)
                    .color(theme.ink)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap_anywhere()
                    .a11y_hidden(),
            );
        Ok(args.on_press(node, "onPress"))
    })
}

fn input_host_node() -> HostNode {
    HostNode::new("input", |args: &mut NodeArgs| {
        let theme = WorkbenchTheme::new(args.dark());
        let value = args.string("value").unwrap_or("").to_owned();
        let placeholder = args.string("placeholder").unwrap_or("").to_owned();
        let display = if value.is_empty() { placeholder } else { value };
        let is_placeholder = args.string("value").is_none_or(str::is_empty);
        Ok(row()
            .w_full()
            .min_w(0.0)
            .px(8.0)
            .py(5.0)
            .radius(5.0)
            .fill(theme.sunken)
            .border(1.0, theme.rule)
            .child(
                text(display)
                    .font(theme.detail)
                    .color(if is_placeholder {
                        theme.muted
                    } else {
                        theme.ink
                    })
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            ))
    })
}

fn markdown_fragment_host_node() -> HostNode {
    HostNode::new("markdownFragment", |args: &mut NodeArgs| {
        let theme = WorkbenchTheme::new(args.dark());
        let md = args
            .string("markdown")
            .or_else(|| args.content())
            .unwrap_or("")
            .to_owned();
        Ok(text(md)
            .font(theme.detail)
            .color(theme.ink)
            .w_full()
            .min_w(0.0)
            .wrap_anywhere())
    })
}

fn svg_host_node() -> HostNode {
    HostNode::new("svg", |args: &mut NodeArgs| {
        let markup = args.string("markup").unwrap_or("");
        let lower = markup.to_ascii_lowercase();
        if lower.contains("<script")
            || lower.contains("javascript:")
            || lower.contains("onload=")
            || lower.contains("onclick=")
            || lower.contains("onerror=")
            || lower.contains("<foreignobject")
        {
            return Err("SVG markup contains forbidden script or event handler".to_owned());
        }
        let width = args.number("width").unwrap_or(24.0).clamp(8.0, 512.0) as u32;
        let height = args.number("height").unwrap_or(24.0).clamp(8.0, 512.0) as u32;
        let theme = WorkbenchTheme::new(args.dark());
        Ok(row()
            .px(8.0)
            .py(4.0)
            .radius(4.0)
            .fill(theme.sunken)
            .border(1.0, theme.rule)
            .child(
                text(format!("SVG {width}×{height}"))
                    .font(theme.micro)
                    .color(theme.muted),
            ))
    })
}

/// Renders a non-intrusive error card when an external plugin fails to compile,
/// hot-reload, or render — strictly opaque `ui_kit` cards with **Reload** and
/// **Disable** actions so Pica never crashes or panics.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_panel_error_card<S: 'static>(
    plugin_id: &str,
    plugin_name: &str,
    error_message: &str,
    has_last_good: bool,
    theme: WorkbenchTheme,
    on_reload: impl Fn(&mut S, &mut Tx) + 'static,
    on_disable: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let (_, err_bg) = theme.callout_colors(crate::theme::CalloutFamily::Danger);
    let mut err_card = col()
        .key(PLUGIN_PANEL_ERROR_KEY)
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .fill(err_bg)
        .border_sides([0.0, 0.0, 0.0, 2.0], theme.error.alpha(0.70))
        .child(
            row().w_full().min_w(0.0).items_center().gap(6.0).child(
                text(format!(
                    "{} · {plugin_name}",
                    tr("plugins_runtime.panel_error_title")
                ))
                .font(theme.caption_strong)
                .color(theme.error)
                .grow(1.0)
                .min_w(0.0)
                .wrap_anywhere(),
            ),
        )
        .child(
            text(error_message.to_owned())
                .font(theme.mono_xs)
                .color(theme.ink)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );
    if has_last_good {
        err_card = err_card.child(
            text(tr("plugins_runtime.panel_last_good_hint"))
                .key("external-plugin-last-good-banner")
                .font(theme.detail)
                .color(theme.warning)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );
    }
    err_card.child(
        row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(6.0)
            .child(action_chip_tx(
                format!("{PLUGIN_PANEL_RELOAD_BTN_KEY}-{plugin_id}"),
                tr("plugins_runtime.panel_reload"),
                Tone::Accent,
                false,
                false,
                theme,
                on_reload,
            ))
            .child(action_chip_tx(
                format!("{PLUGIN_PANEL_DISABLE_BTN_KEY}-{plugin_id}"),
                tr("plugins_runtime.panel_disable"),
                Tone::Danger,
                false,
                false,
                theme,
                on_disable,
            )),
    )
}

/// Wraps an external plugin's native `@rune/ui` `El` subtree inside Pica's
/// Plugin Panel header with live status badge and optional Reload / Disable
/// actions (`show_header_actions = false` when an embedded error card already
/// provides Reload / Disable, preventing D22 duplicate action buttons).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_plugin_panel_frame<S: 'static>(
    plugin_id: &str,
    panel_title: &str,
    version: &str,
    is_awake: bool,
    show_header_actions: bool,
    body: El,
    theme: WorkbenchTheme,
    on_reload: impl Fn(&mut S, &mut Tx) + 'static,
    on_disable: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let badge_text = if is_awake {
        tr("plugins_runtime.status_awake")
    } else {
        tr("plugins_runtime.status_dormant")
    };
    let badge_tone = if is_awake {
        Tone::Success
    } else {
        Tone::Subtle
    };

    let header = row()
        .key(format!("external-plugin-panel-header-{plugin_id}"))
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(6.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(panel_title.to_owned())
                        .font(theme.label_sm)
                        .color(theme.ink)
                        .truncate()
                        .shrink(),
                )
                .child(
                    text(format!("v{version}"))
                        .font(theme.micro)
                        .color(theme.muted),
                ),
        )
        .child(status_badge(badge_text, badge_tone, theme));

    let actions = show_header_actions.then(|| {
        row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(6.0)
            .child(action_chip_tx(
                format!("{PLUGIN_PANEL_RELOAD_BTN_KEY}-hdr-{plugin_id}"),
                tr("plugins_runtime.panel_reload"),
                Tone::Neutral,
                false,
                false,
                theme,
                on_reload,
            ))
            .child(spacer())
            .child(action_chip_tx(
                format!("{PLUGIN_PANEL_DISABLE_BTN_KEY}-hdr-{plugin_id}"),
                tr("plugins_runtime.panel_disable"),
                Tone::Subtle,
                false,
                false,
                theme,
                on_disable,
            ))
    });

    col()
        .key(PLUGIN_PANEL_ROOT_KEY)
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .py(8.0)
        .gap(8.0)
        .child(header)
        .children(actions)
        .child(el().w_full().h(1.0).fill(theme.rule.alpha(0.6)))
        .child(body)
}

/// Empty-state placeholder when no external panel plugin is active.
#[must_use]
pub(crate) fn render_empty_plugin_panel(theme: WorkbenchTheme) -> El {
    col()
        .key("external-plugin-panel-empty")
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(18.0)
        .items_center()
        .child(
            text(tr("plugins_runtime.panel_empty"))
                .font(theme.detail)
                .color(theme.muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        )
}
