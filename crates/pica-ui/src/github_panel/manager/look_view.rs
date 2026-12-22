//! The name and theme of the selected site, in the Sites tab.

use std::sync::Arc;

use pica_export::{CUSTOM_THEMES_MAX, CustomTheme, SITE_THEMES, SiteTheme};
use rune::{Color, El, ScrollSpec, Tx, col, el, row, spacer, text, text_input};
use rune_kit::{Button, ButtonVariant, Callout, ControlSize, TextInput};

use crate::i18n;
use crate::text_bounds::BoundedElExt;
use crate::theme::{WorkbenchTheme, focus_color, parse_hex_color};

use super::super::state::GitHubHostState;
use super::super::view::open_preview;
use super::look::ThemeEditor;

fn built_in_name(theme: &SiteTheme) -> String {
    if i18n::current_locale() == "zh-CN" {
        theme.name_zh.to_owned()
    } else {
        theme.name_en.to_owned()
    }
}

fn swatch_of(theme: &SiteTheme) -> [Color; 3] {
    theme
        .swatch
        .map(|rgb| parse_hex_color(&format!("#{rgb:06x}")).unwrap_or(Color::TRANSPARENT))
}

fn custom_swatch(theme: &CustomTheme) -> [Color; 3] {
    let base = SITE_THEMES
        .iter()
        .find(|t| t.id == theme.base)
        .unwrap_or(&SITE_THEMES[0]);
    let [bg, card, accent] = swatch_of(base);
    [
        parse_hex_color(&theme.background).unwrap_or(bg),
        card,
        parse_hex_color(&theme.accent).unwrap_or(accent),
    ]
}

/// The look panel for the docs home or one site.
pub(super) fn look_view<S: 'static, F>(
    host: &GitHubHostState,
    default_title: String,
    theme: WorkbenchTheme,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let kit = theme.kit();
    let mgr = &host.manager;
    let look = &mgr.look;
    if let Some(reason) = &look.blocked {
        return Callout::warning()
            .description(i18n::tr_fmt!("github_manager.look_blocked", reason => reason))
            .build(&kit);
    }
    let caption = |key: &str| text(i18n::tr(key)).font(theme.detail).color(theme.muted);
    let problem = look.editor.problem();
    let dirty = mgr.look_dirty();
    let blocked = mgr.busy || problem.is_some();
    let mut actions = row().w_full().min_w(0.0).center_y().gap(8.0);
    if let Some(problem) = problem {
        actions = actions.child(
            text(problem)
                .role("alert")
                .font(theme.detail)
                .color(theme.warning)
                .wrap_in_row(),
        );
    }
    actions = actions.child(spacer()).children(dirty.then(|| {
        Button::new(i18n::tr("github_manager.look_revert"))
            .variant(ButtonVariant::Ghost)
            .disabled(mgr.busy)
            .on_press(move |s: &mut S| access(s).manager.revert_look())
            .build(&kit)
            .key("gh-mgr-look-revert")
    }));
    actions = actions.child(match look.preview.clone() {
        Some(page) => Button::new(i18n::tr("github_manager.look_open_preview"))
            .variant(ButtonVariant::Outline)
            .on_press(move |s: &mut S, tx: &mut Tx| {
                open_preview(access(s), &page, tx);
            })
            .build(&kit)
            .key("gh-mgr-look-open-preview"),
        None => Button::new(i18n::tr("github_manager.look_preview"))
            .variant(ButtonVariant::Outline)
            .disabled(blocked)
            .on_press(move |s: &mut S| {
                let gh = access(s);
                let svc = Arc::clone(&gh.service);
                gh.manager.apply_look(svc, false);
            })
            .build(&kit)
            .key("gh-mgr-look-preview"),
    });
    // On top, so they stay in view however long the editor below gets.
    let actions = actions.child(
        Button::new(i18n::tr("github_manager.look_apply"))
            .variant(ButtonVariant::Submit)
            .disabled(blocked || !dirty)
            .on_press(move |s: &mut S| {
                let gh = access(s);
                let svc = Arc::clone(&gh.service);
                gh.manager.apply_look(svc, true);
            })
            .build(&kit)
            .key("gh-mgr-look-apply"),
    );
    let mut root = col()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(actions)
        .child(caption("github_manager.look_title"))
        .child(
            TextInput::new(&look.title)
                .label(i18n::tr("github_manager.look_title"))
                .placeholder(default_title)
                .width(None)
                .on_edit(move |s: &mut S| &mut access(s).manager.look.title)
                .build(&kit)
                .key("gh-mgr-look-title"),
        )
        .child(caption("github_manager.look_theme"))
        .child(gallery(host, theme, access));
    if look.editor.is_open() {
        root = root.child(editor_view(&look.editor, theme, access));
    }
    root
}

fn gallery<S: 'static, F>(host: &GitHubHostState, theme: WorkbenchTheme, access: F) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let mgr = &host.manager;
    let chosen = mgr.chosen_theme();
    let editing = mgr.look.editor.theme();
    let mut cards = Vec::new();
    if mgr.look_folder().is_some() {
        let home = mgr.look_draft();
        let id = home.theme_of(None).to_owned();
        let colors = SITE_THEMES.iter().find(|t| t.id == id).map(swatch_of);
        let colors = colors.or_else(|| home.themes.iter().find(|t| t.id == id).map(custom_swatch));
        cards.push((
            String::new(),
            i18n::tr("github_manager.look_follow_home"),
            colors.unwrap_or([Color::TRANSPARENT; 3]),
        ));
    }
    cards.extend(
        SITE_THEMES
            .iter()
            .map(|t| (t.id.to_owned(), built_in_name(t), swatch_of(t))),
    );
    cards.extend(mgr.custom_themes().iter().map(|t| {
        let t = if editing.id == t.id { &editing } else { t };
        (t.id.clone(), t.name.clone(), custom_swatch(t))
    }));
    let mut grid = row().w_full().min_w(0.0).flex_wrap().gap(8.0);
    for (id, name, colors) in cards {
        let selected = id == chosen;
        let key = if id.is_empty() { "follow" } else { &id };
        let key = format!("gh-mgr-theme-{key}");
        let pick = id.clone();
        grid = grid.child(
            theme_card(key, &name, Some(colors), selected, theme)
                .on_press(move |s: &mut S| access(s).manager.pick_theme(&pick)),
        );
    }
    if mgr.custom_themes().len() < CUSTOM_THEMES_MAX {
        let name = i18n::tr("github_manager.look_new_theme");
        grid = grid.child(
            theme_card("gh-mgr-theme-new".to_owned(), &name, None, false, theme)
                .on_press(move |s: &mut S| access(s).manager.new_theme()),
        );
    }
    grid
}

/// A small picture of a page: its background with two cards and the accent.
fn theme_card(
    key: String,
    name: &str,
    colors: Option<[Color; 3]>,
    selected: bool,
    theme: WorkbenchTheme,
) -> El {
    let mut picture = row()
        .w_full()
        .h(44.0)
        .px(8.0)
        .gap(5.0)
        .center_y()
        .radius(6.0)
        .outline(1.0, 0.0, theme.rule);
    picture = match colors {
        Some([background, card, accent]) => picture
            .fill(background)
            .child(el().size(24.0, 20.0).radius(4.0).fill(card))
            .child(el().size(24.0, 20.0).radius(4.0).fill(card))
            .child(el().size(10.0, 10.0).radius(5.0).fill(accent)),
        None => picture
            .justify_center()
            .child(text("+").font(theme.heading_sm).color(theme.muted)),
    };
    let (width, color) = if selected {
        (2.0, theme.accent)
    } else {
        (1.0, theme.rule)
    };
    crate::ui_kit::button_base(key, name.to_owned(), theme)
        .role("radio")
        .checked(selected)
        .w(100.0)
        .px(5.0)
        .py(5.0)
        .radius(8.0)
        .outline(width, 0.0, color)
        .child(
            col().w_full().min_w(0.0).gap(4.0).child(picture).child(
                text(name.to_owned())
                    .font(theme.caption)
                    .color(theme.ink)
                    .clamp_in_box(1),
            ),
        )
}

fn editor_view<S: 'static, F>(editor: &ThemeEditor, theme: WorkbenchTheme, access: F) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    type Field = fn(&mut ThemeEditor) -> &mut rune::TextEdit;
    let kit = theme.kit();
    let fields: [(&str, &rune::TextEdit, &str, Field); 3] = [
        ("name", &editor.name, "", |e| &mut e.name),
        ("background", &editor.background, "#f7f6f3", |e| {
            &mut e.background
        }),
        ("accent", &editor.accent, "#2f6fd0", |e| &mut e.accent),
    ];
    let mut inputs = row().w_full().min_w(0.0).gap(8.0);
    for (name, value, placeholder, field) in fields {
        let label = i18n::tr(match name {
            "name" => "github_manager.look_theme_name",
            "background" => "github_manager.look_background",
            _ => "github_manager.look_accent",
        });
        inputs = inputs.child(
            col()
                .grow(1.0)
                .w(0.0)
                .min_w(0.0)
                .gap(4.0)
                .child(text(label.clone()).font(theme.caption).color(theme.muted))
                .child(
                    TextInput::new(value)
                        .label(label)
                        .placeholder(placeholder)
                        .width(None)
                        .on_edit(move |s: &mut S| field(&mut access(s).manager.look.editor))
                        .build(&kit)
                        .key(format!("gh-mgr-look-{name}")),
                ),
        );
    }
    crate::ui_kit::sunken_card(theme)
        .w_full()
        .gap(8.0)
        .child(inputs)
        .child(
            text(i18n::tr("github_manager.look_css"))
                .font(theme.caption)
                .color(theme.muted),
        )
        .child(
            text_input(&editor.css, theme.mono_sm)
                .key("gh-mgr-look-css")
                .role("textbox")
                .label(i18n::tr("github_manager.look_css"))
                .color(theme.ink)
                .caret(theme.accent, theme.selection)
                .w_full()
                .h(96.0)
                .px(10.0)
                .py(8.0)
                .radius(6.0)
                .fill(theme.canvas)
                .outline(1.0, 0.0, theme.rule)
                .focus_ring(1.5, 1.0, focus_color(theme))
                .scroll(ScrollSpec::default())
                .on_edit(move |s: &mut S| &mut access(s).manager.look.editor.css),
        )
        .child(
            row().w_full().child(spacer()).child(
                Button::new(i18n::tr("github_manager.look_delete_theme"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S| access(s).manager.delete_theme())
                    .build(&kit)
                    .key("gh-mgr-look-delete-theme"),
            ),
        )
}
