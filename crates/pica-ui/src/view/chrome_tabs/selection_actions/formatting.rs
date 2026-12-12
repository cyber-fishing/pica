//! Use the same commands and shortcuts as the palette. Keep paragraph changes
//! separate from inline formatting, especially inside a table cell.
use super::context::Context;
use crate::commands::{COMMANDS, CommandId as Cmd};
use crate::i18n::tr;
use crate::state::{WinKey, WindowView};
use crate::style_customizer::SyntaxStyleTarget as Style;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::button_base;
use crate::workbench_chrome::{actions, right_inspector_width};
use rune::{Color, El, Icon, col, icon, row, text};
use rune_kit::glyphs;

static BOLD: Icon = Icon {
    name: "format-bold",
    view: 16.,
    body: r#"<path d="M4 2h4.7c4.6 0 5.1 4.5 2.3 5.7C14.5 8.5 14 14 9 14H4ZM6.6 4v2.9h2c2.2 0 2.2-2.9 0-2.9Zm0 4.9V12H9c2.4 0 2.4-3.1 0-3.1Z" fill="currentColor" fill-rule="evenodd"/>"#,
};
static ITALIC: Icon = Icon {
    name: "format-italic",
    view: 16.,
    body: r#"<path d="M7 2h6v1.5h-2L7 12.5h2V14H3v-1.5h2l4-9H7Z" fill="currentColor"/>"#,
};
static FORMAT: Icon = Icon {
    name: "format-text",
    view: 16.,
    body: r#"<path d="M2 5V3H14V5M8 3V13M5 13H11" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
};

pub(super) fn controls(
    v: &WindowView<'_>,
    wk: &WinKey,
    ctx: &Context,
    selected: bool,
    t: WorkbenchTheme,
) -> El {
    let expanded = if selected {
        v.window.selection_format_open
    } else {
        v.window.inspector_format_open
    };
    let wide = right_inspector_width(v.window) >= 232.;
    let toggle = wk.on_win_tx(move |w, _| {
        if selected {
            w.selection_format_open = !expanded;
        } else {
            w.inspector_format_open = !expanded;
        }
    });
    let arrow = icon(
        if expanded {
            &glyphs::CHEVRON_UP
        } else {
            &glyphs::CHEVRON_DOWN
        },
        12.,
    )
    .color(t.muted);
    let mut controls = col().w_full().min_w(0.);
    let command = |key: &'static str, cmd: Cmd, active: bool, glyph: Option<&'static Icon>| {
        let spec = &COMMANDS[cmd as usize];
        let label = spec.display_title();
        let hint = v
            .window
            .settings_panel
            .keybindings()
            .label(cmd.id())
            .unwrap_or_else(|| spec.shortcut().unwrap_or_default().to_owned());
        let help = if hint.is_empty() {
            label.clone()
        } else {
            format!("{label} ({hint})")
        };
        let color = if active { t.accent } else { t.ink };
        let mut button = button_base(key, label.clone(), t)
            .help(help)
            .preserve_focus_on_press(true)
            .min_w(0.)
            .h(30.)
            .items_center()
            .gap(7.)
            .radius(5.)
            .fill(if active {
                t.accent.alpha(0.14)
            } else {
                Color::TRANSPARENT
            })
            .on_press(wk.on_tx(move |s, k, tx| actions::run(s, k, cmd, tx)));
        if let Some(glyph) = glyph {
            button = button
                .checked(active)
                .w(0.)
                .grow(1.)
                .center()
                .child(icon(glyph, 16.).color(color).shrink_by(0.));
        } else {
            button = button.w_full().px(8.).child(
                text(label)
                    .font(t.ui)
                    .color(color)
                    .grow(1.)
                    .min_w(0.)
                    .truncate()
                    .a11y_hidden(),
            );
        }
        button.children(
            (wide && !hint.is_empty())
                .then(|| text(hint).font(t.micro).color(t.muted).a11y_hidden()),
        )
    };
    if selected {
        let label = tr("inspector.more_format");
        let strip = row()
            .w_full()
            .min_w(0.)
            .padding(3.)
            .radius(8.)
            .gap(2.)
            .fill(t.hover)
            .child(command(
                "selection-bold",
                Cmd::ToggleBold,
                ctx.inline.contains(&Style::Strong),
                Some(&BOLD),
            ))
            .child(command(
                "selection-italic",
                Cmd::ToggleItalic,
                ctx.inline.contains(&Style::Emphasis),
                Some(&ITALIC),
            ))
            .child(
                button_base("inspector-format", label.clone(), t)
                    .preserve_focus_on_press(true)
                    .help(label)
                    .expanded(expanded)
                    .grow(1.)
                    .w(0.)
                    .min_w(0.)
                    .h(30.)
                    .center()
                    .gap(3.)
                    .radius(5.)
                    .children(wide.then(|| {
                        text(tr("inspector.more"))
                            .font(t.caption)
                            .color(t.ink)
                            .a11y_hidden()
                    }))
                    .child(arrow)
                    .on_press(toggle),
            );
        controls = controls.child(col().w_full().pb(6.).child(strip));
    } else {
        controls = controls.child(
            actions::item("inspector-format", tr("menu.format"), &FORMAT, "", t)
                .expanded(expanded)
                .child(arrow)
                .on_press(toggle),
        );
    }
    if !expanded {
        return controls;
    }
    for (key, cmd, style) in [
        ("selection-code", Cmd::ToggleCode, Style::InlineCode),
        (
            "selection-highlight",
            Cmd::ToggleHighlight,
            Style::Highlight,
        ),
        (
            "selection-strike",
            Cmd::ToggleStrikethrough,
            Style::Strikethrough,
        ),
        ("selection-link", Cmd::InsertLink, Style::Link),
    ] {
        controls = controls.child(command(key, cmd, ctx.inline.contains(&style), None));
    }
    if !ctx.table {
        controls = controls.child(actions::group(&tr("inspector.block_format"), t));
        for (key, cmd) in [
            ("format-paragraph", Cmd::SetParagraph),
            ("format-h1", Cmd::SetHeading1),
            ("format-h2", Cmd::SetHeading2),
            ("format-h3", Cmd::SetHeading3),
            ("format-ul", Cmd::ToggleUnorderedList),
            ("format-ol", Cmd::ToggleOrderedList),
            ("format-task", Cmd::ToggleTaskList),
            ("format-quote", Cmd::ToggleBlockquote),
        ] {
            controls = controls.child(command(key, cmd, false, None));
        }
    }
    controls.pb(8.)
}
