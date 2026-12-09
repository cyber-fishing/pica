//! The editable, Rune-native writing workbench.
//!
//! Rune elements are semantic projections of `WorkbenchState`, never editable
//! document storage. Pointer presses only focus the editor: exact pointer-to-
//! buffer mapping needs measured text layout, not guessed monospace widths.
//! Every block is projected here; the native scroll view is not virtualized.

use std::ops::Range;

use pica_buffer::Bias;
use pica_editor::{DisplayMap, LeafKind, ProjectionPolicy, RunStyle, TokenClass};
use pica_workspace::DocumentId;
use rune::{
    Color, Cursor, Cx, El, InlineBox, ScrollSpec, Span, TextHighlight, TextStyle, col, el, row,
    text,
};

use crate::document::{DocumentSnapshot, LeafSnapshot, TextRun, snapshot};
use crate::input;
use crate::navigation;
use crate::state::{WindowHost, WindowView, WorkbenchError, WorkbenchRead};
use crate::theme::{WorkbenchTheme, focus_color};
use crate::workspace_search::{self, OpenRequest};

pub(crate) const EDITOR_KEY: &str = "editor";
pub(crate) const EDITOR_CARET: &str = "editor-caret";

/// Builds one native window from the shared workspace and its local pane.
pub(crate) fn view<S: WindowHost>(state: &S, cx: &mut Cx<S>) -> El {
    let Some(state) = state.view(cx.window_key()) else {
        return text("This window is no longer part of the workspace.");
    };
    window_view(state, cx)
}

fn window_view<S: WindowHost>(state: WindowView<'_>, cx: &mut Cx<S>) -> El {
    let window_key = cx
        .window_key()
        .unwrap_or(crate::state::MAIN_WINDOW_KEY)
        .to_owned();
    // Every surface paints with the applied (committed or previewed) settings.
    let theme = crate::settings_host::applied_theme(&state, cx.system_dark());
    let active = state.active_document();
    let navigation_key = window_key.clone();
    let mut tabs = row()
        .key("document-tabs")
        .role("tablist")
        .label("Open documents")
        .w_full()
        .min_h(40.0)
        .gap(4.0)
        .items_center()
        .scroll_x();
    for (index, &id) in state.tabs().tabs().iter().enumerate() {
        tabs = tabs.child(tab_view::<S>(&state, id, active == Some(id), index, theme));
    }

    // The settings page replaces the document area while the window's panel is
    // open; closing it restores the active document or empty state.
    let content = if state.window.settings_panel.is_open() {
        crate::settings_host::panel_view(&state, cx, &window_key)
    } else {
        active.map_or_else(
            || empty_state(theme),
            |id| document_view::<S>(&state, id, theme),
        )
    };
    let palette_open = state.window.palette.is_open();
    col()
        .key("workbench")
        .label("Pica writing workspace")
        .w_full()
        .h_full()
        .fill(theme.canvas)
        .on_key(input::key::<S>)
        .on_paste(input::paste::<S>)
        .child(
            col()
                .key("workspace-chrome")
                .w_full()
                .px(28.0)
                .pt(18.0)
                .gap(8.0)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(12.0)
                        .child(
                            text("Pica")
                                .key("app-header")
                                .font(TextStyle::new(16.0, 600.0).lh(22.0))
                                .color(theme.ink),
                        )
                        .child(text("Markdown notes").font(theme.detail).color(theme.muted))
                        .child(crate::window::new_window_button(theme))
                        .child(crate::window::command_palette_button(theme)),
                )
                .child(tabs)
                .child(el().w_full().h(1.0).fill(theme.rule)),
        )
        .child(
            row()
                .key("workspace-body")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(
                    el().key("navigation-column")
                        .w(244.0)
                        .h_full()
                        .child(
                            col()
                                .w_full()
                                .h_full()
                                .child(
                                    el().key("navigation-section")
                                        .grow(2.0)
                                        .min_h(0.0)
                                        .w_full()
                                        .child(navigation::view(
                                            &state,
                                            state.navigation(),
                                            cx,
                                            move |state| {
                                                state
                                                    .navigation_mut(&navigation_key)
                                                    .unwrap_or_else(|| {
                                                        unreachable!(
                                                            "view's Rune window exists"
                                                        )
                                                    })
                                            },
                                            |state, path, tx| {
                                                state
                                                    .route(S::event_key(tx), |state| {
                                                        state.open_markdown(path)
                                                    })
                                                    .unwrap_or_else(|| {
                                                        Err(crate::state::WorkbenchError::Workspace(
                                                            pica_workspace::WorkspaceError::InvalidPath {
                                                                path: std::path::PathBuf::from(path),
                                                                reason: "unknown Rune window",
                                                            },
                                                        ))
                                                    })
                                            },
                                            |state, error, tx| {
                                                state.route(S::event_key(tx), |state| {
                                                    state.report(error)
                                                });
                                            },
                                        )),
                                )
                                .child(search_section::<S>(&state, cx, &window_key))
                                .child(outline_section::<S>(&state, cx, &window_key)),
                        ),
                )
                .child(el().w(1.0).h_full().fill(theme.rule))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .h_full()
                        .child(find_view::<S>(&state, cx))
                        .child(content),
                ),
        )
        .child(status_view(&state, active, theme))
        .child(if palette_open {
            palette_view::<S>(&state, cx)
        } else {
            el()
        })
}

fn palette_view<S: WindowHost>(state: &WindowView<'_>, cx: &mut Cx<S>) -> El {
    let key = cx
        .window_key()
        .unwrap_or(crate::state::MAIN_WINDOW_KEY)
        .to_owned();
    crate::commands::view(
        state,
        &state.window.palette,
        cx,
        move |state| {
            state
                .palette_mut(&key)
                .unwrap_or_else(|| unreachable!("view's Rune window exists"))
        },
        |state, effect, tx| state.command_effect(effect, tx),
    )
}

fn find_view<S: WindowHost>(state: &WindowView<'_>, cx: &mut Cx<S>) -> El {
    if !state.window.find.is_open() {
        return el();
    }
    let key = cx
        .window_key()
        .unwrap_or(crate::state::MAIN_WINDOW_KEY)
        .to_owned();
    fn action<S: WindowHost>(
        state: &mut S,
        tx: &mut rune::Tx,
        operation: impl FnOnce(&mut crate::state::WindowViewMut<'_>) -> bool,
    ) {
        let window_key = S::event_key(tx).to_owned();
        if state.route(&window_key, operation).unwrap_or(false) {
            tx.scroll_into_view(EDITOR_CARET);
        }
    }
    fn close<S: WindowHost>(state: &mut S, tx: &mut rune::Tx) {
        let key = S::event_key(tx).to_owned();
        state.route(&key, |state| state.window.find.close());
        tx.focus(EDITOR_KEY, false);
    }
    crate::find::view(
        &state.window.find,
        crate::settings_host::applied_theme(state, cx.system_dark()),
        move |state| {
            state
                .find_mut(&key)
                .unwrap_or_else(|| unreachable!("view's Rune window exists"))
        },
        crate::find::FindActions::new(
            |state, tx| action(state, tx, |state| state.find(crate::find::FindStep::Next)),
            |state, tx| {
                action(state, tx, |state| {
                    state.find(crate::find::FindStep::Previous)
                })
            },
            |state, tx| action(state, tx, |state| state.replace_match(false)),
            |state, tx| action(state, tx, |state| state.replace_match(true)),
            |state, tx| action(state, tx, |state| state.find(crate::find::FindStep::Search)),
            close::<S>,
        ),
    )
}

/// Opens the workspace search's or outline's target: the document activates
/// and the caret reveals the captured byte range. Focus returns to the editor
/// on success; failures are left for the view's `report` callback.
fn open_request<S: WindowHost>(
    state: &mut S,
    request: OpenRequest,
    tx: &mut rune::Tx,
) -> Result<DocumentId, WorkbenchError> {
    let key = S::event_key(tx).to_owned();
    match state.route(&key, |window| window.open_search_target(&request)) {
        Some(Ok(id)) => {
            tx.focus(EDITOR_KEY, false);
            tx.scroll_into_view(EDITOR_CARET);
            Ok(id)
        }
        Some(Err(error)) => Err(error),
        None => Err(WorkbenchError::Host("unknown Rune window".to_owned())),
    }
}

/// Routes a failed open to the window's status line.
fn report<S: WindowHost>(state: &mut S, message: String, tx: &mut rune::Tx) {
    let key = S::event_key(tx).to_owned();
    state.route(&key, |window| {
        window.report(WorkbenchError::Host(message));
    });
}

/// The workspace search section: shown while `search_open`, hidden otherwise.
///
/// Escape closes the section from anywhere inside it (the query field is a
/// text control, so the key arrives through the preview walk, not `on_key`).
fn search_section<S: WindowHost>(state: &WindowView<'_>, cx: &mut Cx<S>, key: &str) -> El {
    if !state.window.search_open {
        return el();
    }
    let window_key = key.to_owned();
    el().key("search-section")
        .grow(2.0)
        .min_h(0.0)
        .w_full()
        .on_key_preview(|state: &mut S, event: &rune::KeyEvent, tx| {
            if matches!(event.key, rune::Key::Escape) {
                let key = S::event_key(tx).to_owned();
                state.route(&key, |window| window.window.search_open = false);
                tx.focus(EDITOR_KEY, false);
                true
            } else {
                false
            }
        })
        .child(workspace_search::search_view(
            state.window.search_host.search(),
            crate::settings::resolved_dark(
                crate::settings_host::applied_theme_preference(state),
                cx.system_dark(),
            ),
            move |state| {
                state
                    .search_mut(&window_key)
                    .unwrap_or_else(|| unreachable!("view's Rune window exists"))
            },
            |state, tx| {
                let key = S::event_key(tx).to_owned();
                state.route(&key, |window| {
                    window.window.search_host.schedule_search(window.workspace);
                });
            },
            open_request::<S>,
            report::<S>,
        ))
}

/// The outline section: always visible, tracking the active document.
fn outline_section<S: WindowHost>(state: &WindowView<'_>, cx: &mut Cx<S>, _key: &str) -> El {
    el().key("outline-section")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .child(workspace_search::outline_view(
            state.window.search_host.outline(),
            crate::settings::resolved_dark(
                crate::settings_host::applied_theme_preference(state),
                cx.system_dark(),
            ),
            |state, tx| {
                let key = S::event_key(tx).to_owned();
                state.route(&key, |window| {
                    let active = window
                        .active_document()
                        .and_then(|id| window.document_path(id))
                        .cloned();
                    window
                        .window
                        .search_host
                        .refresh_outline(window.workspace, active.as_ref());
                });
            },
            open_request::<S>,
            report::<S>,
        ))
}

fn tab_view<S: WindowHost>(
    state: &WindowView<'_>,
    id: DocumentId,
    active: bool,
    index: usize,
    theme: WorkbenchTheme,
) -> El {
    let path = state
        .document_path(id)
        .map_or("Unknown document", |path| path.as_str());
    let title = state
        .document_path(id)
        .map_or("Unknown document", |path| path.file_name());
    let dirty = state.document_is_dirty(id).unwrap_or(false);
    let tab_title = if dirty {
        format!("{title} — unsaved")
    } else {
        title.to_owned()
    };
    let tab = row()
        .key(tab_key(id))
        .role("tab")
        .label(format!(
            "{path}{}",
            if dirty { ", unsaved changes" } else { "" }
        ))
        .checked(active)
        .position_in_set(index + 1, state.tabs().tabs().len())
        .focusable(true)
        .min_h(36.0)
        .px(12.0)
        .gap(8.0)
        .items_center()
        .fill(if active {
            theme.active_tab
        } else {
            Color::TRANSPARENT
        })
        .border_sides(
            [0.0, 0.0, if active { 3.0 } else { 0.0 }, 0.0],
            theme.accent,
        )
        .hover(theme.hover)
        .press(theme.hover)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press_tx(move |state: &mut S, tx| {
            let key = S::event_key(tx).to_owned();
            state.route(&key, |state| {
                state.activate(id);
            });
            tx.focus(EDITOR_KEY, false);
        })
        .child(
            text(tab_title)
                .font(theme.ui)
                .color(if active { theme.ink } else { theme.muted })
                .a11y_hidden(),
        )
        .child(
            el().key(tab_dirty_key(id))
                .size(5.0, 5.0)
                .radius(3.0)
                .fill(if dirty {
                    theme.accent
                } else {
                    Color::TRANSPARENT
                })
                .label(if dirty { "Unsaved" } else { "Saved" }),
        );
    row().key(tab_item_key(id)).items_center().child(tab).child(
        row()
            .key(close_key(id))
            .role("button")
            .label(format!("Close {path}"))
            .focusable(true)
            .size(30.0, 30.0)
            .center()
            .radius(4.0)
            .hover(theme.hover)
            .press(theme.hover)
            .focus_ring(1.5, 1.0, focus_color(theme))
            .on_press_tx(move |state: &mut S, tx| {
                // Dirty close stays open; this window's status carries the reason.
                let key = S::event_key(tx).to_owned();
                state.route(&key, |state| {
                    let _ = state.close(id);
                });
            })
            .child(text("×").font(theme.ui).color(theme.muted).a11y_hidden()),
    )
}

fn empty_state(theme: WorkbenchTheme) -> El {
    col()
        .key("empty-state")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .center()
        .px(32.0)
        .gap(12.0)
        .child(
            text("A clear page, when you’re ready")
                .key("empty-title")
                .font(theme.title)
                .color(theme.ink),
        )
        .child(
            text("Open a Markdown document from the workspace to start writing.")
                .key("empty-message")
                .font(theme.ui)
                .color(theme.muted),
        )
}

fn document_view<S: WindowHost>(
    state: &WindowView<'_>,
    id: DocumentId,
    theme: WorkbenchTheme,
) -> El {
    let path = state
        .document_path(id)
        .map_or("Unknown document", |path| path.as_str());
    let title = state
        .document_path(id)
        .map_or("Unknown document", |path| path.file_name());
    let projection = state.projection().unwrap_or(ProjectionPolicy::RawSource);
    let snapshot = state
        .document_and_pane(id)
        .map(|(document, pane)| snapshot(document, pane, projection));
    let body = snapshot.as_ref().map_or_else(
        || {
            text("This document session is unavailable. Reopen the file and try again.")
                .font(theme.ui)
                .color(theme.error)
                .wrap()
        },
        |snapshot| semantic_document(state, id, snapshot, theme),
    );

    col()
        .key("document")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(theme.paper)
        .child(
            col()
                .w_full()
                .max_w(1000.0)
                .self_center()
                .px(44.0)
                .pt(30.0)
                .pb(20.0)
                .gap(14.0)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(20.0)
                        .child(
                            col()
                                .min_w(0.0)
                                .gap(5.0)
                                .child(
                                    text(title)
                                        .key("document-title")
                                        .font(theme.title)
                                        .color(theme.ink)
                                        .wrap(),
                                )
                                .child(
                                    text(path)
                                        .key("document-path")
                                        .font(theme.detail)
                                        .color(theme.muted),
                                ),
                        )
                        .child(projection_control::<S>(projection, theme)),
                ),
        )
        .child(
            col()
                .key("document-scroll")
                .role("region")
                .label(format!("Document: {path}"))
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .fill(theme.paper)
                .scroll(ScrollSpec::default())
                .child(
                    col()
                        .key(EDITOR_KEY)
                        .role("textbox")
                        .label(format!(
                            "Edit {path}. Keyboard editing; pointer clicks place the caret, dragging selects."
                        ))
                        .focusable(true)
                        .autofocus()
                        .w_full()
                        .max_w(1000.0)
                        .self_center()
                        .min_h(260.0)
                        .px(44.0)
                        .pt(12.0)
                        .pb(80.0)
                        .fill(theme.paper)
                        .cursor(Cursor::Text)
                        .focus_ring(2.0, -2.0, focus_color(theme))
                        .on_focus_change(|state: &mut S, focused, tx| {
                            if !focused {
                                let key = S::event_key(tx).to_owned();
                                state.route(&key, |state| state.ime_cancel());
                            }
                        })
                        .on_key(input::key::<S>)
                        .on_any_press(crate::pointer::press::<S>)
                        .on_pointer_move_local(crate::pointer::drag::<S>)
                        .child(body),
                ),
        )
}

fn projection_control<S: WindowHost>(projection: ProjectionPolicy, theme: WorkbenchTheme) -> El {
    row()
        .key("projection-control")
        .role("group")
        .label("Document projection")
        .gap(2.0)
        .child(projection_button::<S>(
            "projection-raw",
            "Source",
            ProjectionPolicy::RawSource,
            projection,
            theme,
        ))
        .child(projection_button::<S>(
            "projection-live",
            "Live preview",
            ProjectionPolicy::LiveWysiwyg,
            projection,
            theme,
        ))
}

fn projection_button<S: WindowHost>(
    key: &'static str,
    label: &'static str,
    policy: ProjectionPolicy,
    current: ProjectionPolicy,
    theme: WorkbenchTheme,
) -> El {
    let active = policy == current;
    row()
        .key(key)
        .role("button")
        .label(if active {
            format!("{label}, selected")
        } else {
            format!("Show {label}")
        })
        .checked(active)
        .focusable(true)
        .h(31.0)
        .px(10.0)
        .center()
        .radius(4.0)
        .fill(if active {
            theme.active_tab
        } else {
            Color::TRANSPARENT
        })
        .hover(theme.hover)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press_tx(move |state: &mut S, tx| {
            let key = S::event_key(tx).to_owned();
            state.route(&key, |state| {
                state.set_projection(policy);
            });
        })
        .child(
            text(label)
                .font(theme.detail)
                .color(if active { theme.ink } else { theme.muted })
                .a11y_hidden(),
        )
}

/// A transient visual leaf. Its text is immediately consumed by Rune's text
/// element; it is never stored as the editor's text truth.
struct LeafDisplay {
    text: String,
    spans: Vec<Span>,
    caret_at: Option<usize>,
    selections: Vec<Range<usize>>,
}

fn semantic_document(
    state: &WindowView<'_>,
    id: DocumentId,
    snapshot: &DocumentSnapshot,
    theme: WorkbenchTheme,
) -> El {
    let revision = snapshot.revision.get();
    let Some((document, pane)) = state.document_and_pane(id) else {
        return text("Document unavailable").color(theme.error);
    };
    // Applied typography spacing follows the settings preview like the theme.
    let typography = crate::settings_host::applied_typography(state);
    let reveal: Vec<_> = pane
        .selections()
        .iter()
        .map(|selection| selection.range())
        .chain(pane.marked_range())
        .collect();
    // This full document slice already visits every block. Its DisplayMap also
    // supplies exact buffer/display offsets for the caret and raw selection.
    let map = DisplayMap::build(
        document.text(),
        document.syntax(),
        snapshot.policy,
        &reveal,
        None,
    );
    let selection = pane.selections().primary();
    let caret_buffer = pane
        .marked_range()
        .as_ref()
        .map_or(selection.head, |range| range.start);
    let caret_display = map.to_display(caret_buffer, Bias::Right).get();
    let display_selection = map.buffer_range_to_display_range(&selection.range());
    let preedit = state.composition_text();
    let mut caret_rendered = false;
    let mut display_start = 0_usize;
    let mut blocks = col().w_full().gap(typography.paragraph_spacing.max(0.0));

    for block in &snapshot.blocks {
        let mut block_element = col()
            .key(block_key(id, revision, block.index))
            .w_full()
            .gap(typography.leaf_spacing.max(0.0));
        for leaf in &block.leaves {
            let display_end = map.to_display(leaf.range.end, Bias::Right).get();
            // A block-leaf boundary is a source boundary, not an invented
            // display character. Resolve a boundary to the following leaf;
            // only the final document boundary belongs to the previous leaf.
            let is_final_leaf = leaf.range.end == document.text().end();
            let caret_here = !caret_rendered
                && caret_display >= display_start
                && (caret_display < display_end || is_final_leaf && caret_display == display_end);
            let caret_start =
                caret_here.then(|| map.to_display(leaf.range.start, Bias::Right).get());
            let leaf_selection = map.buffer_range_to_display_range(&leaf.range);
            let display = leaf_display(
                leaf,
                leaf_selection.start.get(),
                caret_start.zip(caret_here.then_some(caret_display)),
                snapshot.policy,
                &display_selection,
                &leaf_selection,
                preedit,
                theme,
            );
            caret_rendered |= display.caret_at.is_some();
            block_element = block_element.child(leaf_element(leaf, display, theme));
            display_start = display_end;
        }
        blocks = blocks.child(block_element);
    }
    if !caret_rendered {
        let spans = preedit
            .filter(|text| !text.is_empty())
            .map(|text| {
                vec![
                    Span::new(0, text.len())
                        .color(theme.preedit)
                        .underline(theme.preedit),
                ]
            })
            .unwrap_or_default();
        blocks = blocks.child(
            text(preedit.unwrap_or(""))
                .key("document-trailing-caret")
                .font(theme.source)
                .color(theme.ink)
                .w_full()
                .wrap()
                .spans(spans)
                .inline(
                    0,
                    InlineBox::new(2.0, theme.source.line_px()),
                    caret(theme).ime_cursor(),
                ),
        );
    }
    blocks
}

#[allow(clippy::too_many_arguments)]
fn leaf_display(
    leaf: &LeafSnapshot,
    display_start: usize,
    caret: Option<(usize, usize)>,
    policy: ProjectionPolicy,
    selection: &Range<pica_editor::DisplayOffset>,
    leaf_selection: &Range<pica_editor::DisplayOffset>,
    preedit: Option<&str>,
    theme: WorkbenchTheme,
) -> LeafDisplay {
    let mut content = String::new();
    let mut spans = Vec::new();
    let mut caret_at = None;
    let mut selections = Vec::new();
    for run in &leaf.runs {
        let start = content.len();
        content.push_str(&run.text);
        let end = content.len();
        if end > start {
            spans.push(run_span(run, start..end, &leaf.kind, theme));
        }
        let run_start = display_start + start;
        let run_end = display_start + end;
        if caret_at.is_none()
            && let Some((caret_leaf_start, caret)) = caret
        {
            if caret == run_start {
                caret_at = Some(start);
            } else if caret == run_end {
                caret_at = Some(end);
            } else if caret > run_start && caret < run_end {
                caret_at = Some(start + caret - run_start);
            } else if caret_leaf_start >= run_start && caret_leaf_start <= run_end {
                // A fold can collapse this leaf's leading source range. Its
                // caret still belongs at the first actually visible glyph.
                caret_at = Some(start);
            }
        }
        if policy == ProjectionPolicy::RawSource
            && preedit.is_none()
            && selection.start < selection.end
            && leaf_selection.start.get() <= run_start
            && leaf_selection.end.get() >= run_end
        {
            let start = selection.start.get().clamp(run_start, run_end) - run_start + start;
            let end = selection.end.get().clamp(run_start, run_end) - run_start + start;
            if start < end {
                selections.push(start..end);
            }
        }
    }
    if caret.is_some() && caret_at.is_none() && leaf.runs.is_empty() {
        caret_at = Some(0);
    }
    let preedit_start = caret_at.and_then(|at| {
        preedit.map(|text| {
            content.insert_str(at, text);
            at
        })
    });
    if let Some(start) = preedit_start {
        let end = start + preedit.map_or(0, str::len);
        spans.push(
            Span::new(start, end)
                .color(theme.preedit)
                .underline(theme.preedit),
        );
    }
    LeafDisplay {
        text: content,
        spans,
        caret_at,
        selections,
    }
}

fn leaf_element(leaf: &LeafSnapshot, display: LeafDisplay, theme: WorkbenchTheme) -> El {
    let LeafDisplay {
        text: content,
        spans,
        caret_at,
        selections,
    } = display;
    let font = leaf_font(leaf, theme);
    let label = format!("Markdown {:?}: {}", leaf.kind, content);
    let mut element = text(content)
        .key(leaf_key(leaf))
        .label(label)
        .font(font)
        .color(theme.ink)
        .w_full()
        .wrap()
        .spans(spans);
    if let Some(at) = caret_at {
        element = element.inline(
            at,
            InlineBox::new(2.0, font.line_px()),
            caret(theme).ime_cursor(),
        );
    }
    for selection in selections {
        element = element.text_highlight(TextHighlight::new(selection, theme.selection));
    }
    element
}

fn caret(theme: WorkbenchTheme) -> El {
    el().key(EDITOR_CARET)
        .size(2.0, theme.source.line_px())
        .fill(theme.accent)
        .a11y_hidden()
}

fn leaf_font(leaf: &LeafSnapshot, theme: WorkbenchTheme) -> TextStyle {
    match leaf.kind {
        LeafKind::Heading { level: 1 } => TextStyle::new(26.0, 600.0).lh(37.0),
        LeafKind::Heading { level: 2 } => TextStyle::new(21.0, 600.0).lh(31.0),
        LeafKind::Heading { .. } => TextStyle::new(17.0, 600.0).lh(28.0),
        _ => theme.source,
    }
}

fn run_span(run: &TextRun, range: Range<usize>, kind: &LeafKind, theme: WorkbenchTheme) -> Span {
    let mut span = Span::new(range.start, range.end);
    if run.style.contains(RunStyle::STRONG) || matches!(kind, LeafKind::Heading { .. }) {
        span = span.bold();
    }
    if run.style.contains(RunStyle::EMPHASIS) {
        span = span.italic();
    }
    if run.style.contains(RunStyle::CODE)
        || run.style.contains(RunStyle::MATH)
        || run.style.contains(RunStyle::HTML)
    {
        span = span.mono();
    }
    if run.style.contains(RunStyle::LINK) {
        span = span.color(theme.accent).underline(theme.accent);
    } else {
        let color = match run.class {
            TokenClass::Text | TokenClass::Heading | TokenClass::Table | TokenClass::Code => None,
            TokenClass::Marker | TokenClass::Delimiter | TokenClass::LinkTarget => {
                Some(theme.muted)
            }
            TokenClass::Math | TokenClass::Link => Some(theme.accent),
            TokenClass::Frontmatter | TokenClass::Html => Some(theme.preedit),
        };
        if let Some(color) = color {
            span = span.color(color);
        }
    }
    if run.style.contains(RunStyle::SYNTAX) {
        span = span.color(theme.muted);
    }
    span
}

fn status_view(state: &WindowView<'_>, active: Option<DocumentId>, theme: WorkbenchTheme) -> El {
    let status = state.window.notice.as_deref().or_else(|| state.status());
    let error = status.is_some_and(|status| {
        status.starts_with("could not")
            || status.starts_with("save changes before closing")
            || status.starts_with("not a Markdown document")
            || status.contains("outside the workspace")
    });
    let save_state = match active {
        Some(_) if state.is_dirty() => "Unsaved changes",
        Some(_) => "Saved",
        None => "No open document",
    };
    row()
        .key("document-status")
        .role("status")
        .label(status.unwrap_or(save_state))
        .w_full()
        .min_h(40.0)
        .px(28.0)
        .gap(14.0)
        .items_center()
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule)
        .child(el().size(6.0, 6.0).radius(3.0).fill(if error {
            theme.error
        } else if state.is_dirty() {
            theme.accent
        } else {
            theme.saved
        }))
        .child(
            text(status.unwrap_or(save_state))
                .key("status-message")
                .font(theme.detail)
                .color(if error { theme.error } else { theme.muted })
                .a11y_hidden(),
        )
        .child(
            text(if active.is_some() {
                "Ctrl/Cmd+S to save"
            } else {
                ""
            })
            .font(theme.detail)
            .color(theme.muted)
            .a11y_hidden(),
        )
}

fn document_key(id: DocumentId) -> String {
    format!("{id:?}")
}
fn tab_item_key(id: DocumentId) -> String {
    format!("tab-item-{}", document_key(id))
}
fn tab_key(id: DocumentId) -> String {
    format!("tab-{}", document_key(id))
}
fn tab_dirty_key(id: DocumentId) -> String {
    format!("tab-dirty-{}", document_key(id))
}
fn close_key(id: DocumentId) -> String {
    format!("close-{}", document_key(id))
}
fn block_key(id: DocumentId, revision: u64, index: usize) -> String {
    format!("block-{}-r{revision}-{index}", document_key(id))
}
fn leaf_key(leaf: &LeafSnapshot) -> String {
    format!(
        "leaf-{}-{}-{}",
        leaf.range.start.get(),
        leaf.range.end.get(),
        leaf.index
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use rune::{ElementInfo, Env, Key, KeyEvent, Mods, Runtime};
    use std::fs;
    use tempfile::TempDir;

    use crate::state::WorkbenchState;

    fn workspace() -> (TempDir, WorkbenchState) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        let state = WorkbenchState::open_for_tests(&root).unwrap();
        (temp, state)
    }

    fn write(temp: &TempDir, relative: &str, contents: &str) {
        let path = temp.path().join("workspace").join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
    }

    fn runtime(state: WorkbenchState) -> Runtime<WorkbenchState> {
        let mut runtime = Runtime::new(state, view, (900.0, 650.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        runtime
    }

    fn element(runtime: &Runtime<WorkbenchState>, key: &str) -> ElementInfo {
        runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element {key:?}"))
    }

    fn has_key(runtime: &Runtime<WorkbenchState>, key: &str) -> bool {
        runtime
            .elements()
            .iter()
            .any(|element| element.key.as_deref() == Some(key))
    }

    #[test]
    fn empty_workspace_invites_writing() {
        let (_temp, state) = workspace();
        let runtime = runtime(state);
        assert_eq!(
            element(&runtime, "app-header").text.as_deref(),
            Some("Pica")
        );
        assert_eq!(
            element(&runtime, "empty-title").text.as_deref(),
            Some("A clear page, when you’re ready")
        );
        assert_eq!(
            element(&runtime, "empty-message").text.as_deref(),
            Some("Open a Markdown document from the workspace to start writing.")
        );
    }

    #[test]
    fn semantic_tabs_switch_and_close_with_pointer_events_preserving_unicode() {
        let (temp, mut state) = workspace();
        write(&temp, "第一篇.md", "# 第一篇\r\n\r\n你好，Rune！🦀🙂\r\n");
        write(
            &temp,
            "nested/second.markdown",
            "# Second\n\nNested 中文 🙂\n",
        );
        let first = state.open_markdown("第一篇.md").unwrap();
        let second = state.open_markdown("nested/second.markdown").unwrap();
        let mut runtime = runtime(state);
        assert_eq!(element(&runtime, &tab_key(second)).role, "tab");
        assert_eq!(
            element(&runtime, &close_key(second)).label.as_deref(),
            Some("Close nested/second.markdown")
        );
        assert!(has_key(&runtime, &block_key(second, 0, 0)));
        assert!(element(&runtime, EDITOR_KEY).focusable);

        runtime.click(&tab_key(first));
        assert_eq!(runtime.state.active_document(), Some(first));
        assert!(element(&runtime, EDITOR_KEY).focused);
        assert!(has_key(&runtime, &block_key(first, 0, 0)));
        let removed = block_key(second, 0, 0);
        assert!(runtime.find(&removed).is_none());
        assert!(
            runtime
                .elements()
                .iter()
                .filter(|element| element.key.as_deref() == Some(removed.as_str()))
                .all(|element| element.exiting && element.inert)
        );
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        assert!(!has_key(&runtime, &removed));

        runtime.click(&close_key(first));
        assert_eq!(runtime.state.active_document(), Some(second));
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        assert!(!has_key(&runtime, &tab_key(first)));
        assert_eq!(
            runtime.state.document_text(second).as_deref(),
            Some("# Second\n\nNested 中文 🙂\n")
        );
        runtime.click(&close_key(second));
        assert_eq!(runtime.state.active_document(), None);
        assert_eq!(
            element(&runtime, "empty-title").text.as_deref(),
            Some("A clear page, when you’re ready")
        );
    }

    #[test]
    fn dirty_close_keeps_tab_and_surfaces_save_direction() {
        let (temp, mut state) = workspace();
        write(&temp, "draft.md", "draft");
        let id = state.open_markdown("draft.md").unwrap();
        state.insert_text("edited");
        let mut runtime = runtime(state);
        runtime.click(&close_key(id));
        assert_eq!(runtime.state.active_document(), Some(id));
        assert_eq!(
            element(&runtime, "status-message").text.as_deref(),
            Some("save changes before closing: draft.md")
        );
        assert_eq!(element(&runtime, "document-status").role, "status");
    }

    #[test]
    fn command_palette_shortcut_filters_and_executes_in_the_originating_window() {
        let (temp, mut state) = workspace();
        write(&temp, "note.md", "first 中文🙂");
        let id = state.open_markdown("note.md").unwrap();
        let mut runtime =
            crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        runtime.key(KeyEvent {
            key: Key::Command('p'),
            mods: Mods {
                cmd: true,
                ctrl: !cfg!(any(target_os = "macos", target_os = "ios")),
                shift: true,
                ..Mods::default()
            },
        });
        runtime.frame(1.0 / 60.0);
        assert!(has_key(&runtime, crate::commands::PALETTE_KEY));
        assert!(element(&runtime, crate::commands::QUERY_KEY).focused);

        runtime.key(Key::Text("实时".to_owned()).into());
        runtime.frame(1.0 / 60.0);
        runtime.key(KeyEvent::from(Key::Enter));
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime.state.projection(),
            Some(ProjectionPolicy::LiveWysiwyg)
        );
        assert_eq!(
            runtime.state.document_text(id).as_deref(),
            Some("first 中文🙂")
        );
    }

    #[test]
    fn palette_quit_command_checks_shared_dirty_windows_before_quitting() {
        let (temp, mut state) = workspace();
        write(&temp, "note.md", "before");
        state.open_markdown("note.md").unwrap();
        state.insert_text("draft ");
        let mut runtime =
            crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        runtime.click(crate::window::COMMANDS_KEY);
        runtime.frame(1.0 / 60.0);
        runtime.key(Key::Text("退出".to_owned()).into());
        runtime.frame(1.0 / 60.0);
        runtime.click(&crate::commands::row_key(crate::commands::CommandId::Quit));
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        assert!(!runtime.quitted());
        assert!(runtime.state.is_dirty());
        // A refused quit surfaces through the window's close notice, which the
        // status line renders ahead of ordinary status text.
        assert_eq!(
            element(&runtime, "status-message").text.as_deref(),
            Some("Save unsaved changes in note.md before closing this window."),
            "quit command did not preserve the dirty-close notice; palette state: {:#?}",
            runtime
                .elements()
                .into_iter()
                .map(|element| element.key)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            runtime.shell_request, None,
            "a refused quit must not issue a quit request"
        );

        runtime.state.save_active().unwrap();
        runtime.click(crate::window::COMMANDS_KEY);
        runtime.frame(1.0 / 60.0);
        runtime.key(Key::Text("退出".to_owned()).into());
        runtime.frame(1.0 / 60.0);
        runtime.click(&crate::commands::row_key(crate::commands::CommandId::Quit));
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        // `Tx::quit` leaves a pending quit request for the native driver to
        // consume; the headless runtime exposes it rather than completing the
        // quit itself.
        assert_eq!(runtime.shell_request, Some(rune::el::Shell::Quit));
    }

    #[test]
    fn live_projection_control_uses_the_pica_projection() {
        let (temp, mut state) = workspace();
        write(&temp, "live.md", "before *强调🙂* after");
        state.open_markdown("live.md").unwrap();
        let mut runtime = runtime(state);
        assert_eq!(
            runtime.state.projection(),
            Some(ProjectionPolicy::RawSource)
        );
        runtime.click("projection-live");
        assert_eq!(
            runtime.state.projection(),
            Some(ProjectionPolicy::LiveWysiwyg)
        );
        assert_eq!(
            element(&runtime, "projection-live").label.as_deref(),
            Some("Live preview, selected")
        );
        assert!(has_key(&runtime, EDITOR_CARET));
    }

    /// Drives frames until `probe` holds or the deadline passes. Background
    /// search/outline workers report through each frame's poll.
    fn wait_for(
        runtime: &mut Runtime<WorkbenchState>,
        probe: impl Fn(&Runtime<WorkbenchState>) -> bool,
    ) -> bool {
        for _ in 0..1000 {
            runtime.frame(1.0 / 60.0);
            if probe(runtime) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        false
    }

    fn wait_for_window(
        runtime: &mut Runtime<WorkbenchState>,
        key: &str,
        probe: impl Fn(&Runtime<WorkbenchState>, &str) -> bool,
    ) -> bool {
        for _ in 0..1000 {
            let done = runtime
                .with_window(key, |window| {
                    window.frame(1.0 / 60.0);
                    probe(window, key)
                })
                .unwrap_or(false);
            if done {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        false
    }

    #[test]
    fn palette_workspace_search_opens_the_panel_and_results_jump_to_the_hit() {
        let (temp, mut state) = workspace();
        write(&temp, "第一篇.md", "# 第一篇\r\n\r\n你好 RUNE🙂\r\n");
        write(
            &temp,
            "nested/second.md",
            "# Second\r\n\r\nRUNE elsewhere\r\n",
        );
        let first = state.open_markdown("第一篇.md").unwrap();
        let mut runtime =
            crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        runtime.click(crate::window::COMMANDS_KEY);
        runtime.frame(1.0 / 60.0);
        runtime.key(Key::Text("workspace".to_owned()).into());
        runtime.frame(1.0 / 60.0);
        runtime.key(KeyEvent::from(Key::Enter));
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        // The palette command opened this window's search section and focused
        // its native query field.
        assert!(runtime.state.windows[crate::state::MAIN_WINDOW_KEY].search_open);
        assert!(has_key(&runtime, crate::workspace_search::SEARCH_KEY));
        assert!(element(&runtime, crate::workspace_search::SEARCH_FIELD_KEY).focused);

        // Typing schedules a worker; its result publishes through the poll.
        runtime.key(Key::Text("RUNE".to_owned()).into());
        let ready = wait_for(&mut runtime, |runtime| {
            element(runtime, crate::workspace_search::SEARCH_STATUS_KEY)
                .text
                .as_deref()
                == Some("2 matches in 2 files")
        });
        assert!(ready, "search results did not publish");

        // Activating a hit opens its document at the captured UTF-8 range.
        let hit_key = runtime
            .elements()
            .into_iter()
            .filter_map(|element| element.key)
            .find(|key| key.starts_with("search-hit-"))
            .expect("a rendered search hit");
        runtime.click(&hit_key);
        runtime.frame(1.0 / 60.0);
        let active = runtime.state.active_document().unwrap();
        assert_ne!(active, first);
        assert_eq!(
            runtime
                .state
                .document_path(active)
                .map(pica_workspace::WorkspacePath::as_str),
            Some("nested/second.md")
        );
        assert_eq!(runtime.state.selected_text().as_deref(), Some("RUNE"));
        assert!(element(&runtime, EDITOR_KEY).focused);
    }

    #[test]
    fn outline_tracks_the_active_document_and_jumps_to_heading_targets() {
        let (temp, mut state) = workspace();
        write(
            &temp,
            "outline.md",
            "# 标题 🙂\r\n\r\n## 计划\r\n\r\n正文\r\n",
        );
        let id = state.open_markdown("outline.md").unwrap();
        let mut runtime =
            crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        // The poll schedules the outline worker; entries render once it
        // publishes on a later frame.
        let ready = wait_for(&mut runtime, |runtime| {
            has_key(runtime, &crate::workspace_search::outline_entry_key(0))
        });
        assert!(ready, "outline entries did not publish");
        assert_eq!(
            element(&runtime, crate::workspace_search::OUTLINE_COUNT_KEY)
                .text
                .as_deref(),
            Some("2")
        );

        runtime.click(&crate::workspace_search::outline_entry_key(1));
        runtime.frame(1.0 / 60.0);
        let (_, pane) = runtime.state.document_and_pane(id).unwrap();
        let selection = pane.selections().primary();
        assert!(selection.is_empty());
        let text = runtime.state.document_text(id).unwrap();
        assert!(
            text.get(selection.head.get()..)
                .is_some_and(|rest| rest.starts_with("计划")),
            "the caret lands at the second heading's title start"
        );
        assert!(element(&runtime, EDITOR_KEY).focused);
    }

    #[test]
    fn escape_closes_workspace_search_and_returns_focus_to_the_editor() {
        let (temp, mut state) = workspace();
        write(&temp, "note.md", "alpha RUNE\n");
        state.open_markdown("note.md").unwrap();
        let mut runtime =
            crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        runtime.click(crate::window::COMMANDS_KEY);
        runtime.frame(1.0 / 60.0);
        runtime.key(Key::Text("workspace".to_owned()).into());
        runtime.frame(1.0 / 60.0);
        runtime.key(KeyEvent::from(Key::Enter));
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        assert!(element(&runtime, crate::workspace_search::SEARCH_FIELD_KEY).focused);

        runtime.key(KeyEvent::from(Key::Escape));
        runtime.frame(1.0 / 60.0);
        assert!(!runtime.state.windows[crate::state::MAIN_WINDOW_KEY].search_open);
        assert!(element(&runtime, EDITOR_KEY).focused);
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        assert!(!has_key(&runtime, crate::workspace_search::SEARCH_KEY));
    }

    #[test]
    fn workspace_search_runs_per_window_over_the_shared_workspace() {
        let (temp, mut state) = workspace();
        write(&temp, "第一篇.md", "# 第一篇\r\n\r\n你好 RUNE🙂\r\n");
        write(&temp, "second.md", "second\r\n");
        let first = state.open_markdown("第一篇.md").unwrap();
        let mut runtime =
            crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        runtime.click(crate::window::NEW_WINDOW_KEY);
        runtime.frame(1.0 / 60.0);
        let key = "workspace-1".to_owned();
        runtime.with_window(&key, |window| {
            window.click(crate::window::COMMANDS_KEY);
            window.frame(1.0 / 60.0);
            window.key(Key::Text("workspace".to_owned()).into());
            window.frame(1.0 / 60.0);
            window.key(KeyEvent::from(Key::Enter));
            window.frame(1.0 / 60.0);
            assert!(window.state.view(Some(&key)).unwrap().window.search_open);
            window.key(Key::Text("RUNE".to_owned()).into());
        });
        // Only the secondary window's search panel opened.
        assert!(!runtime.state.windows[crate::state::MAIN_WINDOW_KEY].search_open);

        // The secondary window's worker publishes through its own poll.
        let ready = wait_for_window(&mut runtime, &key, |window, key| {
            window
                .state
                .view(Some(key))
                .unwrap()
                .window
                .search_host
                .search()
                .phase()
                == &crate::workspace_search::SearchPhase::Ready { hits: 1, files: 1 }
        });
        assert!(ready, "the secondary window's search did not publish");
        // The main window's search stayed idle and its tab stayed active.
        assert_eq!(
            runtime.state.windows[crate::state::MAIN_WINDOW_KEY]
                .search_host
                .search()
                .phase(),
            &crate::workspace_search::SearchPhase::Idle
        );
        assert_eq!(runtime.state.active_document(), Some(first));
    }

    /// Opens the settings page through the palette's `Settings` command.
    fn open_settings(runtime: &mut Runtime<WorkbenchState>) {
        runtime.click(crate::window::COMMANDS_KEY);
        runtime.frame(1.0 / 60.0);
        runtime.key(Key::Text("settings".to_owned()).into());
        runtime.frame(1.0 / 60.0);
        runtime.key(KeyEvent::from(Key::Enter));
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
    }

    /// Runs queued handlers, then lets colour and layout springs settle so
    /// assertions see the presented end state instead of a transition frame.
    fn settle(runtime: &mut Runtime<WorkbenchState>) {
        runtime.frame(1.0 / 60.0);
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
    }

    #[test]
    fn palette_settings_opens_the_page_and_escape_closes_it() {
        let (temp, mut state) = workspace();
        write(&temp, "note.md", "# Note\n\nbody\n");
        let id = state.open_markdown("note.md").unwrap();
        let mut runtime =
            crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(false, 1.0));
        runtime.frame(0.0);
        open_settings(&mut runtime);
        // The page replaces the document in the window's content area.
        assert!(
            runtime.state.windows[crate::state::MAIN_WINDOW_KEY]
                .settings_panel
                .is_open()
        );
        assert!(has_key(&runtime, crate::settings::PANEL_KEY));
        assert!(runtime.find(&block_key(id, 0, 0)).is_none());

        // Focus a control inside the page; Escape still arrives through the
        // preview walk and returns focus to the editor.
        runtime.click(crate::settings::THEME_DARK_KEY);
        settle(&mut runtime);
        assert!(element(&runtime, crate::settings::THEME_DARK_KEY).focused);
        runtime.key(KeyEvent::from(Key::Escape));
        runtime.frame(1.0 / 60.0);
        assert!(
            !runtime.state.windows[crate::state::MAIN_WINDOW_KEY]
                .settings_panel
                .is_open()
        );
        assert!(element(&runtime, EDITOR_KEY).focused);
        settle(&mut runtime);
        assert!(!has_key(&runtime, crate::settings::PANEL_KEY));
        // The document came back. Closing the page is not Cancel: the Dark
        // preview stays applied until Cancel or window close releases it.
        assert!(has_key(&runtime, &block_key(id, 0, 0)));
        assert_eq!(
            element(&runtime, "workbench").fill,
            crate::theme::WorkbenchTheme::new(true).canvas
        );
    }

    #[test]
    fn settings_preview_repaints_every_surface_and_save_persists() {
        let (temp, root) = {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("workspace");
            fs::create_dir(&root).unwrap();
            (temp, root)
        };
        write(&temp, "note.md", "# Note\n\nbody\n");
        let settings_path = temp.path().join("settings.json");
        let session = crate::settings::session_at(&settings_path);
        let mut state = WorkbenchState::open_with_settings_for_tests(&root, session).unwrap();
        state.open_markdown("note.md").unwrap();
        let mut runtime =
            crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(false, 1.0));
        runtime.frame(0.0);
        open_settings(&mut runtime);
        assert_eq!(
            element(&runtime, "workbench").fill,
            crate::theme::WorkbenchTheme::new(false).canvas
        );

        // Preview Dark: every surface repaints immediately, nothing persists.
        runtime.click(crate::settings::THEME_DARK_KEY);
        settle(&mut runtime);
        assert_eq!(
            element(&runtime, "workbench").fill,
            crate::theme::WorkbenchTheme::new(true).canvas
        );
        assert_eq!(
            element(&runtime, crate::settings::PANEL_KEY).fill,
            crate::theme::WorkbenchTheme::new(true).canvas
        );
        assert!(
            !settings_path.exists(),
            "a preview never writes the settings file"
        );

        // Cancel releases the preview and repaints light again.
        runtime.click(crate::settings::CANCEL_KEY);
        settle(&mut runtime);
        assert_eq!(
            element(&runtime, "workbench").fill,
            crate::theme::WorkbenchTheme::new(false).canvas
        );

        // Preview Dark again and Save: the file now holds the choice and the
        // page stays dark from the committed value.
        runtime.click(crate::settings::THEME_DARK_KEY);
        settle(&mut runtime);
        runtime.click(crate::settings::SAVE_KEY);
        settle(&mut runtime);
        assert_eq!(
            element(&runtime, "workbench").fill,
            crate::theme::WorkbenchTheme::new(true).canvas
        );
        let reloaded = crate::settings::session_at(&settings_path);
        let committed = reloaded.borrow().settings().clone();
        assert_eq!(
            committed.appearance.theme,
            pica_settings::ThemeSetting::Dark
        );
    }

    #[test]
    fn settings_preview_is_shared_and_noted_in_the_other_window() {
        let (temp, mut state) = workspace();
        write(&temp, "note.md", "# Note\n\nbody\n");
        state.open_markdown("note.md").unwrap();
        let mut runtime =
            crate::window::app(state).headless_runtime((900.0, 650.0), Env::new(false, 1.0));
        runtime.frame(0.0);
        // The main window previews Dark.
        open_settings(&mut runtime);
        runtime.click(crate::settings::THEME_DARK_KEY);
        runtime.frame(1.0 / 60.0);

        // The second window sees the same applied preview and explains its
        // owner instead of offering it as its own draft.
        runtime.click(crate::window::NEW_WINDOW_KEY);
        runtime.frame(1.0 / 60.0);
        let key = "workspace-1".to_owned();
        runtime.with_window(&key, |window| {
            window.click(crate::window::COMMANDS_KEY);
            window.frame(1.0 / 60.0);
            window.key(Key::Text("settings".to_owned()).into());
            window.frame(1.0 / 60.0);
            window.key(KeyEvent::from(Key::Enter));
            window.settle_all();
            window.frame(1.0 / 60.0);
            let panel = window
                .elements()
                .into_iter()
                .find(|element| element.key.as_deref() == Some(crate::settings::PANEL_KEY))
                .expect("settings page mounted in the second window");
            assert_eq!(panel.fill, crate::theme::WorkbenchTheme::new(true).canvas);
            let note = window
                .elements()
                .into_iter()
                .find(|element| element.key.as_deref() == Some(crate::settings::PREVIEW_NOTE_KEY))
                .expect("preview note shown while another window owns the preview");
            assert_eq!(
                note.text.as_deref(),
                Some("Another window is previewing unsaved settings. Save here to replace it.")
            );
        });

        // Releasing the owner's preview (the window-drop path uses the same
        // cancel) repaints the second window's page without any save. The
        // state is shared, so this mutates it in place.
        runtime
            .state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .expect("main window state exists")
            .settings_panel
            .reload();
        let mut light = false;
        runtime.with_window(&key, |window| {
            window.frame(1.0 / 60.0);
            window.settle_all();
            window.frame(1.0 / 60.0);
            light = window.elements().into_iter().any(|element| {
                element.key.as_deref() == Some(crate::settings::PANEL_KEY)
                    && element.fill == crate::theme::WorkbenchTheme::new(false).canvas
            });
        });
        assert!(light, "releasing the owner's preview repaints the page");
    }
}
