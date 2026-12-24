//! Projection mode switcher and frontmatter card.

#[allow(unused_imports)]
use super::super::{blocks::*, chrome_tabs::*, launcher::*, leaves::*, *};
#[allow(unused_imports)]
use super::{canvas::*, popovers::*, semantic::*, virtualized::*};

pub(crate) fn projection_control(
    window_key: &str,
    view: &crate::state::WindowView<'_>,
    target: (DocumentId, Option<crate::dock::PaneSlotId>),
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> (ProjectionPolicy, El) {
    use rune_kit::{Menu, MenuItem, Placement, glyphs};
    let (doc_id, pane_slot) = target;
    let open = view.window.sub.projection_menu == Some(target)
        && crate::ui_layers::resolve_window_popover_unblocked(view.window)
            == Some(crate::ui_layers::ActivePopoverLayer::ProjectionMenu);
    let key_prefix = view.window.pane_key_prefix(pane_slot);
    let projection = view
        .document_and_pane_in_slot(pane_slot, doc_id)
        .map(|(_, pane, _)| pane.projection())
        .or_else(|| view.projection())
        .unwrap_or(ProjectionPolicy::RawSource);
    let wk = WinKey::new(window_key);
    let choices = [
        (
            ProjectionPolicy::LiveWysiwyg,
            "live",
            "settings.markdown_view_live",
            "settings.live_hint",
        ),
        (
            ProjectionPolicy::RawSource,
            "raw",
            "settings.markdown_view_source",
            "settings.source_hint",
        ),
        (
            ProjectionPolicy::Reading,
            "reading",
            "settings.markdown_view_reading",
            "settings.reading_hint",
        ),
    ];
    let current = choices
        .iter()
        .find(|c| c.0 == projection)
        .unwrap_or(&choices[0]);
    let label = crate::i18n::tr(current.2);
    let trigger = crate::ui_kit::button_base(
        format!("{key_prefix}projection-control"),
        crate::i18n::tr_fmt!("settings.current_view", mode => label.clone()),
        theme,
    )
    .preserve_focus_on_press(true)
    .expanded(open)
    .help(crate::i18n::tr(current.3))
    .h(26.0)
    .px(8.0)
    .gap(5.0)
    .items_center()
    .radius(6.0)
    .fill(if projection.is_read_only() {
        theme.accent.alpha(0.12)
    } else {
        Color::TRANSPARENT
    })
    .hover(theme.hover)
    .child(
        if projection == ProjectionPolicy::LiveWysiwyg
            && crate::workbench_chrome::actions::writing(view.window)
        {
            static PENCIL: rune::Icon = rune::Icon {
                name: "live-edit",
                view: 16.,
                body: r#"<path d="m2 14 1-4 8.2-8.2a1.3 1.3 0 0 1 1.8 0L14.2 3a1.3 1.3 0 0 1 0 1.8L6 13zM9.5 3.5l3 3" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" fill="none" />"#,
            };
            rune::icon(&PENCIL, 14.0)
                .color(theme.accent)
                .a11y_hidden()
        } else {
            text(label.clone())
                .font(theme.label_sm)
                .color(if projection.is_read_only() {
                    theme.accent
                } else {
                    theme.ink
                })
                .a11y_hidden()
        },
    )
    .child(
        rune::icon(&glyphs::CHEVRON_DOWN, 12.0)
            .color(theme.muted)
            .a11y_hidden(),
    )
    .on_press(wk.on_tx(move |state, key, _| {
        state.with_window_mut(key, |w| {
            let next = (w.sub.projection_menu != Some(target)).then_some(target);
            w.dismiss_all_popovers();
            w.sub.projection_menu = next;
        });
    }));
    let mut menu = Menu::new(format!("{key_prefix}projection-menu"))
        .label(label)
        .trigger(trigger)
        .open(open)
        .placement(Placement::BottomEnd)
        .min_width(210.0)
        .on_close_tx(wk.on_tx(move |state, key, _| {
            state.with_window_mut(key, |w| {
                if w.sub.projection_menu == Some(target) {
                    w.sub.projection_menu = None;
                }
            });
        }));
    for (policy, slug, title, hint) in choices {
        menu = menu.item(
            MenuItem::new(crate::i18n::tr(title))
                .key(format!("{key_prefix}projection-{slug}"))
                .description(crate::i18n::tr(hint))
                .checked(policy == projection)
                .on_select_tx(wk.on_tx(move |state, key, tx| {
                    if let Some(w) = state.windows.get_mut(key) {
                        w.sub.projection_menu = None;
                        if let Some(slot) = target.1
                            && w.sub.dock.active_pane != slot
                        {
                            w.focus_dock_slot(
                                &mut state.workspace,
                                &mut state.app.save_flow,
                                slot,
                                tx,
                            );
                        }
                    }
                    if state.active_doc_id(key) == Some(target.0) {
                        state.route(key, |s| {
                            s.set_projection(policy);
                        });
                        crate::workbench_host::mark_session_dirty(state, key);
                        tx.focus(state.active_editor_key(key), false);
                    }
                })),
        );
    }
    (projection, menu.build(&theme.kit(), overlays))
}

/// The body can hide the raw header only if this pane can render a valid
/// replacement. Missing, unclosed or malformed metadata remains ordinary text.
pub(in crate::view) fn available_frontmatter(
    state: &WindowView<'_>,
    document: &pica_editor::DocumentSession,
    target: (DocumentId, pica_editor::PaneId),
    read_only: bool,
    reveal: &[Range<BufferOffset>],
    hits: &FindHighlights,
) -> Option<Rc<FrontmatterCard>> {
    if !pica_editor::has_frontmatter(document.syntax()) {
        return None;
    }
    let header = document.syntax().top_level_range(0)?;
    // A caret at the start of the first body line is outside the header.
    // The generic inline delimiter check intentionally treats both ends as inside.
    // Nonempty selections normally suppress inline delimiter reveal. Keep
    // selected metadata visible so replacing a value never edits a hidden line.
    let selected = document.pane(target.1).is_some_and(|pane| {
        pane.selections()
            .iter()
            .any(|s| !s.is_empty() && s.start() < header.end)
    });
    if (!read_only
        && (selected
            || reveal.iter().any(|r| {
                r.start < header.end
                    || (r.start == header.end
                        && crate::rich_islands::frontmatter::body_start(document).is_none())
            })))
        || hits
            .active_range()
            .is_some_and(|hit| hit.start < header.end)
    {
        return None;
    }
    let map = state.window.snapshot_cache.borrow();
    let snapshot = map.get(&target)?;
    snapshot
        .frontmatter
        .get_or_init(|| {
            crate::rich_islands::frontmatter::inspect_frontmatter(document).map(Rc::new)
        })
        .clone()
}

pub(in crate::view) fn build_frontmatter_card(
    window: &crate::state::WindowState,
    target: (DocumentId, pica_editor::PaneId),
    revision: pica_buffer::Revision,
    model: &FrontmatterCard,
    key_prefix: &str,
    editable: bool,
    theme: WorkbenchTheme,
) -> El {
    let expanded = window.sub.expanded_frontmatter.contains(&target);
    let (doc_id, pane_id) = target;
    let current = move |w: &crate::state::WindowViewMut<'_>| {
        w.active_document() == Some(doc_id)
            && w.window.active_pane_id(doc_id) == Some(pane_id)
            && !w.window.syntax_studio.is_open()
            && w.projection() == Some(ProjectionPolicy::LiveWysiwyg)
            && w.workspace
                .document(doc_id)
                .is_some_and(|doc| doc.revision() == revision)
    };
    frontmatter_card_view::<WorkbenchState>(
        model,
        theme,
        crate::rich_islands::frontmatter::CardState {
            key_prefix,
            expanded,
            editable,
        },
        move |s, tx| {
            let k = WorkbenchState::event_key(tx).to_owned();
            s.route(&k, |w| {
                if !w
                    .workspace
                    .document(doc_id)
                    .is_some_and(|doc| doc.pane(pane_id).is_some())
                {
                    return;
                }
                let set = &mut w.window.sub.expanded_frontmatter;
                if !set.remove(&target) {
                    set.insert(target);
                }
            });
        },
        move |s, draft, tx| {
            let k = WorkbenchState::event_key(tx).to_owned();
            let clock = tx.clock();
            s.route(&k, |w| {
                if current(w)
                    && let Some(doc) = w.workspace.document_mut(doc_id)
                {
                    match set_frontmatter_draft(doc, Some(pane_id), draft) {
                        Ok(true) => w.note_document_mutated(doc_id),
                        Ok(false) => {}
                        Err(err) => {
                            let msg = err.user_message();
                            w.window.status = Some(msg.clone());
                            w.window.sub.toasts.push_error(msg, clock, Some(tx));
                        }
                    }
                }
            });
        },
        move |s, tx| {
            let k = WorkbenchState::event_key(tx).to_owned();
            s.route(&k, |w| {
                if current(w) {
                    w.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
                    tx.focus(w.window.active_editor_key(), false);
                    crate::input::reveal_caret(tx);
                }
            });
        },
    )
}
