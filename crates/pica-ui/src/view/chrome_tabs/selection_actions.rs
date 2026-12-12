//! The inspector reads the current pane and routes edits through existing commands.
mod context;
mod objects;
#[cfg(test)]
mod tests;

use pica_buffer::TextSource;
use pica_editor::ProjectionPolicy;
use pica_media::MediaKind;
use pica_workbench::{actions::WORKSPACE_SEARCH_ID, plugins::ids as plugin_ids};
use rune::{El, col, el, row, text};

use crate::i18n::tr;
use crate::menus::MenuCommand;
use crate::rich_islands::media::MediaSlot;
use crate::state::{
    RightInspectorTab, WinKey, WindowState, WindowView, WorkbenchRead, WorkbenchState,
};
use crate::style_customizer::SyntaxStyleTarget;
use crate::syntax_studio::StudioLaunchTarget;
use crate::theme::{WorkbenchTheme, resolve_color_spec};
use crate::ui_kit::button_base;
use crate::workbench_host::{dispatch_menu_command, open_syntax_studio, selection_query};

pub(crate) fn object_inspector_visible(window: &WindowState) -> bool {
    window.right_inspector_tab == RightInspectorTab::Actions
        && crate::workbench_chrome::outline_inspector_visible(window)
}

fn tools() -> El {
    row().w_full().min_w(0.0).flex_wrap().gap(2.0)
}

fn chip(key: impl Into<String>, title: String, theme: WorkbenchTheme) -> El {
    button_base(key, title.clone(), theme)
        .preserve_focus_on_press(true)
        .items_center()
        .min_h(25.0)
        .px(6.0)
        .radius(5.0)
        .hover(theme.hover)
        .child(
            text(title)
                .font(theme.caption_strong)
                .color(theme.ink)
                .a11y_hidden(),
        )
}

fn style_link(
    state: &WindowView<'_>,
    wk: &WinKey,
    target: SyntaxStyleTarget,
    theme: WorkbenchTheme,
) -> El {
    let settings = state.window.settings_panel.applied_settings();
    let color = target
        .inline_ref(&settings.styles)
        .and_then(|s| s.color.as_deref())
        .or_else(|| {
            target
                .block_ref(&settings.styles)
                .and_then(|s| s.color.as_deref())
        })
        .and_then(|c| resolve_color_spec(c, theme))
        .unwrap_or(theme.ink);
    let label = tr("inspector.style");
    let name = target.label();
    button_base("inspector-style", format!("{label} · {name}"), theme)
        .help(tr("inspector.global_hint"))
        .preserve_focus_on_press(true)
        .w_full()
        .min_w(0.0)
        .px(6.0)
        .py(6.0)
        .items_center()
        .gap(6.0)
        .radius(5.0)
        .hover(theme.hover)
        .child(
            el().size(10.0, 10.0)
                .radius(5.0)
                .fill(color)
                .shrink_by(0.0)
                .a11y_hidden(),
        )
        .child(
            text(label)
                .font(theme.caption_strong)
                .color(theme.ink)
                .a11y_hidden(),
        )
        .child(
            text(name)
                .font(theme.micro)
                .color(theme.muted)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .on_press(wk.on_tx(move |s, k, tx| {
            open_syntax_studio(s, k, StudioLaunchTarget::DocumentStyle(target), Some(tx))
        }))
}

pub(crate) fn context_controls(
    host: &WorkbenchState,
    state: &WindowView<'_>,
    window_key: &str,
    theme: WorkbenchTheme,
) -> Option<(Option<&'static str>, El)> {
    let id = state.active_document()?;
    let (doc, pane) = state.document_and_pane(id)?;
    let path = state.document_path(id)?;
    if !path.is_markdown() || pane.marked_range().is_some() {
        return None;
    }
    let wk = WinKey::new(window_key);
    let workspace = host.is_workspace_session(window_key);
    let editable = !pane.projection().is_read_only();
    let live = pane.projection() == ProjectionPolicy::LiveWysiwyg;
    let sel = pane.selections().primary();
    let selected = !sel.is_empty();
    let ctx = context::resolve(doc, &sel.range());
    let target = objects::Target {
        id,
        pane: state.window.active_pane_id(id)?,
        revision: doc.revision(),
        selection: sel,
    };
    let mut block = col()
        .key("inspector-actions")
        .w_full()
        .min_w(0.0)
        .px(6.0)
        .py(5.0)
        .gap(3.0);
    let action = |key: &'static str, title: &str, cmd: MenuCommand| {
        chip(key, tr(title), theme).on_press(wk.on_tx(move |s, k, tx| {
            dispatch_menu_command(s, k, cmd.clone(), tx);
        }))
    };
    if live
        && let Some(img) = ctx.image
        && state
            .window
            .settings_panel
            .applied_settings()
            .plugins
            .enabled(plugin_ids::NOTE_MEDIA)
        && !matches!(
            host.app
                .islands
                .media
                .snapshot(path.as_str(), &img.destination),
            Some(
                MediaSlot::PlayerReady { .. }
                    | MediaSlot::Failed {
                        kind: Some(MediaKind::Audio | MediaKind::Video),
                        ..
                    }
            )
        )
    {
        block = block.child(objects::image(target, &wk, &img, theme));
        if !img.alt.trim().is_empty() {
            block = block.child(crate::workbench_chrome::agent::prepare(
                &wk, id, img.alt, theme,
            ));
        }
        if selected && workspace {
            block = block.child(action(
                "selection-comment",
                "menu.add_comment",
                MenuCommand::AddComment,
            ));
        }
        return Some((Some("desk.image"), block));
    }
    let mut kind = None;
    if live && let Some(node) = ctx.code {
        kind = Some("desk.code");
        block = block.children(crate::view::leaves::code_actions::inspector(
            state.window,
            window_key,
            doc,
            id,
            &node,
            theme,
        ));
    }
    if live
        && ctx.table
        && state
            .window
            .settings_panel
            .applied_settings()
            .plugins
            .enabled(plugin_ids::TABLE_OPERATIONS)
    {
        kind = Some("desk.table");
        block = block.children(objects::table(target, state, &wk, sel.start(), theme));
    }
    let excerpt = if ctx.table {
        pica_editor::TableView::at(doc.syntax(), sel.start()).and_then(|table| {
            let (r, c) = table.cell_at(sel.start())?;
            table.cell_range(r, c)
        })
    } else {
        selected.then(|| sel.range())
    };
    if let Some(range) = excerpt
        && !range.is_empty()
    {
        block = block.child(crate::workbench_chrome::agent::prepare(
            &wk,
            id,
            doc.text().slice(range).into_owned(),
            theme,
        ));
    }
    if selected {
        let mut selection = col().key("selection-actions").w_full().min_w(0.0).gap(2.0);
        if workspace && selection_query(doc, pane).is_some() {
            let mut search = action(
                "selection-search",
                "menu.search_selection",
                MenuCommand::Action(WORKSPACE_SEARCH_ID),
            );
            if let Some(shortcut) = host.app.keybindings.borrow().label(WORKSPACE_SEARCH_ID) {
                search = search.help(format!("{} ({shortcut})", tr("menu.search_selection")));
            }
            selection = selection.child(search);
        }
        let mut primary = tools();
        if editable && !ctx.literal {
            let modifier = if cfg!(target_os = "macos") {
                "⌘"
            } else {
                "Ctrl+"
            };
            primary = primary
                .child(
                    action("selection-bold", "menu.bold", MenuCommand::ToggleBold)
                        .help(format!("{} ({modifier}B)", tr("menu.bold"))),
                )
                .child(
                    action("selection-italic", "menu.italic", MenuCommand::ToggleItalic)
                        .help(format!("{} ({modifier}I)", tr("menu.italic"))),
                );
        }
        if workspace {
            primary = primary.child(action(
                "selection-comment",
                "menu.add_comment",
                MenuCommand::AddComment,
            ));
        }
        block = block.child(selection.child(primary));
    }

    if editable && !ctx.literal {
        let expanded = state.window.inspector_format_open;
        block = block.child(
            chip("inspector-format", tr("menu.format"), theme)
                .expanded(expanded)
                .child(
                    rune::icon(
                        if expanded {
                            &rune_kit::glyphs::CHEVRON_DOWN
                        } else {
                            &rune_kit::glyphs::CHEVRON_RIGHT
                        },
                        12.0,
                    )
                    .color(theme.muted)
                    .a11y_hidden(),
                )
                .on_press(wk.on_win_tx(|w, _| w.inspector_format_open = !w.inspector_format_open)),
        );
        if expanded {
            let mut more = tools();
            for (key, title, cmd) in [
                (
                    "selection-code",
                    "menu.inline_code",
                    MenuCommand::ToggleCode,
                ),
                (
                    "selection-highlight",
                    "menu.highlight",
                    MenuCommand::ToggleHighlight,
                ),
                (
                    "selection-strike",
                    "menu.strikethrough",
                    MenuCommand::ToggleStrikethrough,
                ),
                (
                    "selection-link",
                    "menu.insert_link",
                    MenuCommand::InsertLink,
                ),
            ] {
                more = more.child(action(key, title, cmd));
            }
            if !ctx.table {
                for (key, title, cmd) in [
                    (
                        "format-paragraph",
                        "menu.paragraph",
                        MenuCommand::SetHeadingLevel(0),
                    ),
                    (
                        "format-h1",
                        "menu.heading_1",
                        MenuCommand::SetHeadingLevel(1),
                    ),
                    (
                        "format-h2",
                        "menu.heading_2",
                        MenuCommand::SetHeadingLevel(2),
                    ),
                    (
                        "format-h3",
                        "menu.heading_3",
                        MenuCommand::SetHeadingLevel(3),
                    ),
                    (
                        "format-ul",
                        "menu.unordered_list",
                        MenuCommand::ToggleUnorderedList,
                    ),
                    (
                        "format-ol",
                        "menu.ordered_list",
                        MenuCommand::ToggleOrderedList,
                    ),
                    ("format-task", "menu.task_list", MenuCommand::ToggleTaskList),
                    (
                        "format-quote",
                        "menu.blockquote",
                        MenuCommand::ToggleBlockquote,
                    ),
                ] {
                    more = more.child(action(key, title, cmd));
                }
            }
            block = block.child(more);
        }
    }
    if pane.projection().is_rendered()
        && let Some(style) = ctx.style
    {
        block = block.child(style_link(state, &wk, style, theme));
    }
    Some((kind, block))
}
