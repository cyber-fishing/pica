//! The inspector reads the current pane and routes edits through existing commands.
mod context;
mod formatting;
mod objects;
#[cfg(test)]
mod tests;

use crate::workbench_chrome::agent::{self, Excerpt};
use pica_editor::ProjectionPolicy;
use pica_media::MediaKind;
use pica_workbench::{actions::WORKSPACE_SEARCH_ID, plugins::ids as plugin_ids};
use rune::{El, col, el, row, text};

use crate::i18n::tr;
use crate::menus::MenuCommand;
use crate::rich_islands::media::MediaSlot;
use crate::state::{
    RightInspectorTab, WinKey, WindowHost, WindowState, WindowView, WorkbenchRead, WorkbenchState,
};
use crate::style_customizer::SyntaxStyleTarget;
use crate::syntax_studio::StudioLaunchTarget;
use crate::theme::{WorkbenchTheme, resolve_color_spec};
use crate::ui_kit::button_base;
use crate::workbench_chrome::{ICON_SEARCH, actions};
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
    let label = tr("inspector.global_style");
    let name = target.label();
    button_base("inspector-style", format!("{label} · {name}"), theme)
        .help(tr("inspector.global_hint"))
        .preserve_focus_on_press(true)
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .h(34.)
        .items_center()
        .gap(9.0)
        .radius(6.0)
        .hover(theme.hover)
        .child(
            el().size(15., 15.)
                .center()
                .shrink_by(0.)
                .child(el().size(10., 10.).radius(5.).fill(color).a11y_hidden()),
        )
        .child(
            text(label)
                .font(theme.ui)
                .color(theme.ink)
                .min_w(0.)
                .truncate()
                .grow(1.)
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
        .py(6.)
        .gap(2.);
    let comment = || {
        actions::comment_item("selection-comment", host, state.window, theme).on_press(
            wk.on_tx(|s, k, tx| actions::run(s, k, crate::commands::CommandId::AddComment, tx)),
        )
    };
    let prepare = |source| agent::prepare(&wk, id, target.revision, sel, source, theme);
    if live
        && let Some(ref img) = ctx.image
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
        block = block.child(objects::image(target, &wk, img, theme));
        if selected && workspace {
            block = block.child(comment());
        }
        if !img.alt.trim().is_empty() {
            block = block.child(prepare(Excerpt::Alt(img.alt.clone())));
        } else if !img.destination.trim().is_empty() {
            block = block.child(prepare(Excerpt::Alt(format!(
                "![]({})",
                img.destination.trim()
            ))));
        }
        return Some((Some("desk.image"), block));
    }
    let mut kind = None;
    if ctx.frontmatter
        && live
        && let Some(start) = crate::rich_islands::frontmatter::body_start(doc)
    {
        kind = Some("frontmatter.title");
        block = block.child(
            actions::item(
                "inspector-return-to-body",
                tr("frontmatter.back_to_body"),
                &rune_kit::glyphs::CHEVRON_DOWN,
                "",
                theme,
            )
            .on_press(wk.on_tx(move |s, k, tx| {
                if target.current(s, k) {
                    s.route(k, |w| {
                        if w.window.find.is_open() {
                            w.close_find();
                        }
                        w.select_buffer_range(start..start, false);
                    });
                    tx.focus(s.active_editor_key(k), false);
                    crate::input::reveal_caret(tx);
                }
            })),
        );
    }
    if live && let Some(ref node) = ctx.code {
        kind = Some("desk.code");
        block = block.children(crate::view::leaves::code_actions::inspector(
            state.window,
            window_key,
            doc,
            id,
            node,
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
    if editable && !ctx.literal {
        block = block.child(formatting::controls(state, &wk, &ctx, selected, theme));
    }
    if selected {
        let mut selection = col().key("selection-actions").w_full().min_w(0.);
        if workspace {
            selection = selection.child(comment());
            if selection_query(doc, pane).is_some() {
                let hint = host
                    .app
                    .keybindings
                    .borrow()
                    .label(WORKSPACE_SEARCH_ID)
                    .unwrap_or_default();
                let label = tr("menu.search_selection");
                let help = if hint.is_empty() {
                    label.clone()
                } else {
                    format!("{label} ({hint})")
                };
                selection = selection.child(
                    actions::item(
                        "selection-search",
                        label,
                        &ICON_SEARCH,
                        if crate::workbench_chrome::right_inspector_width(state.window) >= 238. {
                            &hint
                        } else {
                            ""
                        },
                        theme,
                    )
                    .help(help)
                    .on_press(wk.on_tx(|s, k, tx| {
                        dispatch_menu_command(s, k, MenuCommand::Action(WORKSPACE_SEARCH_ID), tx)
                    })),
                );
            }
        }
        block = block.child(selection);
    }
    let excerpt = if selected {
        Some(sel.range())
    } else if ctx.table {
        pica_editor::TableView::at(doc.syntax(), sel.start()).and_then(|table| {
            let (r, c) = table.cell_at(sel.start())?;
            table.cell_range(r, c)
        })
    } else {
        None
    };
    if let Some(range) = excerpt
        && !range.is_empty()
    {
        block = block.child(prepare(Excerpt::Range(range)));
    }
    if !selected
        && pane.projection().is_rendered()
        && let Some(style) = ctx.style
    {
        block = block.child(style_link(state, &wk, style, theme));
    }
    Some((kind, block))
}
