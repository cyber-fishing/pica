//! Titlebar tab pills, palette/find chrome, smooth caret scrolling, and search/outline panels.

#[allow(unused_imports)]
use super::{blocks::*, document::*, launcher::*, leaves::*, *};

mod selection_actions;
pub(crate) use selection_actions::{context_controls, object_inspector_visible};

pub(crate) fn palette_view<S: WindowHost>(state: &WindowView<'_>, cx: &mut Cx<S>) -> El {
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

pub(super) fn find_view<S: WindowHost>(state: &WindowView<'_>, cx: &mut Cx<S>) -> El {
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
            scroll_to_caret_smooth(state, &window_key, tx);
        }
    }
    fn close<S: WindowHost>(state: &mut S, tx: &mut rune::Tx) {
        let key = S::event_key(tx).to_owned();
        state.route(&key, |state| state.window.find.close());
        tx.focus(EDITOR_KEY, false);
    }
    crate::find::view(
        &state.window.find,
        state.projection().is_some_and(|mode| mode.is_read_only()),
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

/// Smoothly glides the document viewport to center the active caret when offscreen,
/// transparently mounting the target virtual row first for long virtualized documents.
pub(crate) fn scroll_to_caret_smooth<S: WindowHost>(
    state: &mut S,
    window_key: &str,
    tx: &mut rune::Tx,
) {
    let vrow = state
        .route(window_key, |w| {
            let doc_id = w.active_document()?;
            let doc = w.workspace.document(doc_id)?;
            if doc.syntax().top_level_count() > VIRTUALIZE_BLOCK_THRESHOLD {
                let pane_id = w.window.active_pane_id(doc_id)?;
                let caret = doc.pane(pane_id)?.selections().primary().head;
                let blk = doc
                    .syntax()
                    .top_level_index_at(caret)
                    .unwrap_or_else(|| doc.syntax().top_level_count().saturating_sub(1));
                Some(format!("vrow-{}-{blk}", document_key(doc_id)))
            } else {
                None
            }
        })
        .flatten();
    if let Some(vrow_key) = vrow {
        // First ensure the offscreen virtual row is mounted, then center the
        // exact live `EDITOR_CARET` element inside it (ignoring intermediate keyed wrappers).
        tx.scroll_center_unless_visible_in("document-scroll", vrow_key);
    }
    tx.scroll_center_unless_visible_in("document-scroll", EDITOR_CARET);
}

/// Unconditionally centers the active caret (mounting its virtual row first on
/// virtualized documents) in the vertical middle of `"document-scroll"`.
pub(crate) fn scroll_to_caret_center_always<S: WindowHost>(
    state: &mut S,
    window_key: &str,
    tx: &mut rune::Tx,
) {
    scroll_to_hunk_center(state, window_key, None, tx);
}

/// Unconditionally centers an inline review change (or the active caret) in the
/// vertical middle of `"document-scroll"`, ensuring every `↑` / `↓` jump and diff
/// mode switch places the changed text right in the center of the viewport.
pub(crate) fn scroll_to_hunk_center<S: WindowHost>(
    state: &mut S,
    window_key: &str,
    hunk_id: Option<u64>,
    tx: &mut rune::Tx,
) {
    let target = state
        .route(window_key, |w| {
            let doc_id = w.active_document()?;
            let doc = w.workspace.document(doc_id)?;
            let pane_id = w.window.active_pane_id(doc_id)?;
            let pane = doc.pane(pane_id)?;
            let caret = pane.selections().primary().head;
            let leaf_key = if pane.projection().is_read_only() {
                hunk_id
                    .map(|id| format!("agent-hunk-card-{id}"))
                    .unwrap_or_else(|| EDITOR_CARET.to_owned())
            } else {
                EDITOR_CARET.to_owned()
            };
            let vrow_key =
                (doc.syntax().top_level_count() > VIRTUALIZE_BLOCK_THRESHOLD).then(|| {
                    let blk = doc
                        .syntax()
                        .top_level_index_at(caret)
                        .unwrap_or_else(|| doc.syntax().top_level_count().saturating_sub(1));
                    format!("vrow-{}-{blk}", document_key(doc_id))
                });
            Some((vrow_key, leaf_key))
        })
        .flatten();
    if let Some((vrow_key, leaf_key)) = target {
        if let Some(vrow) = vrow_key {
            // Mount the offscreen virtual row instantly first so the second reveal
            // resolves the exact live `EDITOR_CARET` (or hunk card) across nested
            // keyed wrappers and glides it cleanly to vertical viewport center.
            tx.scroll_center_in_instant("document-scroll", vrow);
        }
        tx.scroll_center_in("document-scroll", leaf_key);
    } else {
        tx.scroll_center_in("document-scroll", EDITOR_CARET);
    }
}

/// Fast O(1) per-block height estimate for `El::virtual_row_estimates`, calibrated
/// from CST block kind, UTF-8 byte length, available text measure, and the active
/// `DocumentStyleSheet` so scrollbar thumb size and continuous glide velocity stay
/// rock-solid from frame 1 without laying out offscreen blocks.
pub(super) fn estimate_virtual_block_height(
    doc: &pica_editor::DocumentSession,
    index: usize,
    avail_width: f32,
    policy: pica_editor::ProjectionPolicy,
    sheet: &DocumentStyleSheet,
) -> f32 {
    use pica_markdown::SyntaxKind;
    let top_range = doc.syntax().top_level_range(index);
    let bytes = top_range
        .as_ref()
        .map_or(0, |r| r.end.get().saturating_sub(r.start.get()));
    let kind = doc.syntax().top_level_kind(index);
    let body_lh = sheet.paragraph.font.line_px();
    let para_gap = sheet.paragraph.margin_bottom;
    let measure = (avail_width - 16.0).max(240.0);
    // Average logical width per UTF-8 byte across mixed CJK (~font_size/3) and
    // Latin (~0.54*font_size) prose is ~0.46 * font_size.
    let px_per_byte = (sheet.paragraph.font.size * 0.46).max(5.5);
    match kind {
        Some(SyntaxKind::BlankLines) => {
            let newlines = top_range
                .map(|r| {
                    let capped_end = pica_buffer::BufferOffset::new(
                        r.end.get().min(r.start.get().saturating_add(4096)),
                    );
                    doc.text()
                        .slice(r.start..capped_end)
                        .as_bytes()
                        .iter()
                        .filter(|&&b| b == b'\n')
                        .count()
                })
                .unwrap_or(1);
            if policy.is_read_only() {
                (newlines.saturating_sub(1) as f32) * 14.0
            } else {
                (newlines.max(1) as f32) * body_lh
            }
        }
        Some(SyntaxKind::Heading) => {
            let hb = sheet.h2;
            let lines = ((bytes as f32 * (hb.font.size * 0.46)) / measure)
                .ceil()
                .clamp(1.0, 3.0);
            hb.margin_top + lines * hb.font.line_px() + hb.margin_bottom
        }
        Some(SyntaxKind::ThematicBreak) => 28.0 + para_gap,
        Some(SyntaxKind::MathBlock) => 92.0 + para_gap,
        Some(SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock) => {
            let approx_lines = (bytes as f32 / 36.0).ceil().clamp(2.0, 44.0);
            42.0 + approx_lines * sheet.code_block.font.line_px() + para_gap
        }
        Some(SyntaxKind::Table) => {
            let approx_rows = (bytes as f32 / 48.0).ceil().clamp(2.0, 36.0);
            40.0 + approx_rows * 34.0 + para_gap
        }
        Some(SyntaxKind::Frontmatter) => 84.0 + para_gap,
        Some(SyntaxKind::BlockQuote | SyntaxKind::Callout) => {
            let lines = ((bytes as f32 * px_per_byte) / (measure - 32.0).max(180.0))
                .ceil()
                .clamp(1.0, 18.0);
            24.0 + lines * body_lh + para_gap
        }
        Some(SyntaxKind::Paragraph)
            if !policy.is_read_only() && !sheet.paragraph_margin_bottom_explicit =>
        {
            let lines = ((bytes as f32 * px_per_byte) / measure)
                .ceil()
                .clamp(1.0, 24.0);
            lines * body_lh
        }
        _ => {
            let lines = ((bytes as f32 * px_per_byte) / measure)
                .ceil()
                .clamp(1.0, 24.0);
            lines * body_lh + para_gap
        }
    }
}

/// Opens the workspace search's or outline's target: the document activates
/// and the caret reveals the captured byte range. Focus returns to the editor
/// on success; failures are left for the view's `report` callback.
pub(super) fn open_request<S: WindowHost>(
    state: &mut S,
    request: OpenRequest,
    tx: &mut rune::Tx,
) -> Result<DocumentId, WorkbenchError> {
    let key = S::event_key(tx).to_owned();
    match state.route(&key, |window| {
        window.window.settings_panel.set_open(false);
        window.window.sub.active_surface = ActiveSurface::Document;
        window.open_search_target(&request)
    }) {
        Some(Ok(id)) => {
            tx.focus(EDITOR_KEY, false);
            scroll_to_caret_smooth(state, &key, tx);
            Ok(id)
        }
        Some(Err(error)) => Err(error),
        None => Err(WorkbenchError::Host("unknown Rune window".to_owned())),
    }
}

/// Routes a failed open to the window's status line.
pub(super) fn report<S: WindowHost>(state: &mut S, message: String, tx: &mut rune::Tx) {
    let key = S::event_key(tx).to_owned();
    state.route(&key, |window| {
        window.report(WorkbenchError::Host(message));
    });
}

/// The workspace search section: shown while `search_open` or Search tab active.
pub(crate) fn search_section<S: WindowHost>(
    state: &WindowView<'_>,
    cx: &mut Cx<S>,
    key: &str,
) -> El {
    let window_key = key.to_owned();
    el().key("search-section")
        .grow(2.0)
        .min_h(0.0)
        .w_full()
        .on_key_preview(|state: &mut S, event: &rune::KeyEvent, tx| {
            if event.key != rune::Key::Escape {
                return false;
            }
            let key = S::event_key(tx).to_owned();
            state.route(&key, |view| {
                let w = &mut view.window;
                w.search_open = false;
                w.sub.sidebar_tab = SidebarTab::Files;
                if w.settings_panel.is_open() {
                    w.settings_panel.show_files = false;
                    tx.focus("settings-search", false);
                } else {
                    tx.focus(EDITOR_KEY, false);
                }
            });
            true
        })
        .child(workspace_search::search_view_with_palette(
            state.window.search_host.search(),
            workspace_search::SearchPalette::from_theme(crate::settings_host::applied_theme(
                state,
                cx.system_dark(),
            )),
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

/// Fast non-cryptographic fingerprint for memoizing unchanged blocks and outline rows.
pub(super) fn fast_hash_bytes(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// The outline section: tracks the active document and renders inline LaTeX math
/// inside headings using the active document's canonical CST when `MATH_PREVIEW` is on.
pub(crate) fn outline_section(
    host: &WorkbenchState,
    state: &WindowView<'_>,
    cx: &mut Cx<WorkbenchState>,
    window_key: &str,
) -> El {
    let outline = state.window.search_host.outline();
    let applied = state.window.settings_panel.applied_settings();
    let math_enabled = applied.plugins.enabled(plugin_ids::MATH_PREVIEW);
    let dark = crate::settings::resolved_dark(
        crate::settings_host::applied_theme_preference(state),
        cx.system_dark(),
    );
    let outline_palette = workspace_search::SearchPalette::from_theme(
        crate::settings_host::applied_theme(state, cx.system_dark()),
    );
    let scale = state.window.display_scale.max(1.0);
    let active_doc = state.active_document().and_then(|id| {
        let path = state.document_path(id)?;
        (outline.path() == Some(path)).then(|| state.workspace.document(id))?
    });

    // Fingerprint only heading levels & titles (not shifting byte ranges) so typing
    // in body paragraphs skips rebuilding & re-shaping all outline rows even after
    // background outline refreshes land; clicks resolve fresh ranges dynamically.
    let mut entries_hash: u64 = 0xcbf2_9ce4_8422_2325;
    for entry in outline.entries() {
        entries_hash ^= u64::from(entry.level);
        entries_hash = entries_hash.wrapping_mul(0x0100_0000_01b3);
        entries_hash ^= fast_hash_bytes(entry.title.as_bytes());
        entries_hash = entries_hash.wrapping_mul(0x0100_0000_01b3);
    }
    let phase_tag: u8 = match outline.phase() {
        workspace_search::OutlinePhase::Idle => 0,
        workspace_search::OutlinePhase::Loading => 1,
        workspace_search::OutlinePhase::Ready => 2,
        workspace_search::OutlinePhase::Failed(_) => 3,
        workspace_search::OutlinePhase::Cancelled => 4,
    };
    let path_hash = outline
        .path()
        .map_or(0_u64, |p| fast_hash_bytes(p.as_str().as_bytes()));
    let math_epoch = if math_enabled && active_doc.is_some() {
        Some(host.app.islands.math.ready_epoch())
    } else {
        None
    };
    let memo_id = format!("outline-section-memo-{window_key}");
    let memo_ver = (
        host.app.locale.epoch(),
        path_hash,
        phase_tag,
        outline.entries().len(),
        entries_hash,
        dark,
        state.window.sub.theme_epoch,
        math_epoch,
        scale.to_bits(),
    );

    col()
        .key("outline-section")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .child(rune::region_with(&memo_id, memo_ver, || {
            let math_ctx = active_doc.filter(|_| math_enabled).map(|doc| {
                workspace_search::OutlineMathContext {
                    rope: doc.text(),
                    tree: doc.syntax(),
                    math: &host.app.islands.math,
                    scale,
                }
            });
            el().grow(1.0).min_h(0.0).w_full().child(
                workspace_search::outline_view_with_palette_dynamic(
                    outline,
                    outline_palette,
                    math_ctx,
                    |state: &mut WorkbenchState, tx| {
                        let key = WorkbenchState::event_key(tx).to_owned();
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
                    open_request::<WorkbenchState>,
                    report::<WorkbenchState>,
                    |state: &WorkbenchState, index: usize, tx: &rune::Tx| {
                        let key = WorkbenchState::event_key(tx);
                        let w = state.windows.get(key)?;
                        let live_outline = w.search_host.outline();
                        let path = live_outline.path()?.clone();
                        let entry = live_outline.entries().get(index)?;
                        Some(OpenRequest::new(path, Some(entry.caret_range())))
                    },
                ),
            )
        }))
}

/// Fixed tab width so adjacent tabs never overlap and left-aligned close buttons
/// line up at the exact same horizontal coordinate for rapid consecutive closing.
pub(super) const TAB_ITEM_WIDTH: f32 = 158.0;

#[allow(clippy::too_many_arguments)]
pub(super) fn tab_view(
    state: &WindowView<'_>,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    id: DocumentId,
    active: bool,
    is_preview: bool,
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
    let tc = theme.tab_chrome(active);
    let title_font = theme.tab_label_font(active, is_preview);
    let wk = WinKey::new(window_key);
    let wk_ctx = wk.clone();
    let close_btn = super::titlebar::tab_close_button(
        close_key(id),
        format!("Close {path}"),
        tc.close_icon,
        theme,
        move |state, tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            let _ = crate::workbench_host::request_dirty_guarded_action(
                state,
                &key,
                crate::workbench_host::PendingDirtyAction::CloseDocument(id),
                tx,
            );
        },
    );
    let mut label = super::titlebar::note_label(state, slot, id, title);
    let is_title = active && super::titlebar::tab_is_title(state, id);
    let parent = (is_title && super::titlebar::single_tab(state))
        .then(|| {
            path.rsplit_once('/')
                .map(|(dir, _)| dir.rsplit('/').next().unwrap_or(dir))
        })
        .flatten();
    if is_title {
        label = label.key("document-title");
    }
    let tab = row()
        .key(tab_key(id))
        .help(path.to_owned())
        .role("tab")
        .label(format!(
            "{path}{}{}",
            if dirty { ", unsaved changes" } else { "" },
            if is_preview { ", preview" } else { "" }
        ))
        .checked(active)
        .position_in_set(index + 1, state.tabs().tabs().len())
        .focusable(true)
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .pl(2.0)
        .pr(8.0)
        .gap(5.0)
        .items_center()
        .clip_rounded(0.0)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press(move |state: &mut WorkbenchState, tx: &mut rune::Tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            // Clicking an already-active preview tab pins it permanently.
            if active && is_preview {
                crate::workbench_host::keep_preview_tab(
                    state,
                    &key,
                    slot,
                    &crate::dock::PaneTab::Document(id),
                );
            }
            state.route(&key, |state| {
                state.window.settings_panel.set_open(false);
                state.window.sub.active_surface = ActiveSurface::Document;
                state.activate(id);
            });
            tx.focus(EDITOR_KEY, false);
        })
        .on_secondary_press(move |s: &mut WorkbenchState, pos, _tx| {
            crate::workbench_host::open_tab_context_menu(
                s,
                &wk_ctx,
                slot,
                crate::dock::PaneTab::Document(id),
                [pos.x, pos.y],
            );
        })
        .children(parent.map(|name| {
            text(format!("{name}  / "))
                .font(theme.detail)
                .color(theme.muted)
                .max_w(52.)
                .truncate()
        }))
        .child(
            label
                .font(title_font)
                .color(tc.label)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .child(
            el().key(tab_dirty_key(id))
                .size(5.0, 5.0)
                .shrink_by(0.0)
                .radius(3.0)
                .fill(if dirty {
                    theme.accent
                } else {
                    Color::TRANSPARENT
                })
                .label(if dirty { "Unsaved" } else { "Saved" }),
        );
    let mut pill = row()
        .key(tab_item_key(id))
        .w(if super::titlebar::single_tab(state) {
            super::titlebar::single_width(state, id)
        } else {
            TAB_ITEM_WIDTH
        })
        .shrink_by(0.0)
        .h(25.0)
        .pl(4.0)
        .gap(2.0)
        .items_center()
        .radius(6.0)
        .clip_rounded(6.0)
        .motion(rune::Spring::NONE)
        .cursor(Cursor::Pointer)
        .fill(tc.fill)
        .hover(tc.hover)
        .on_middle_press(move |state: &mut WorkbenchState, tx: &mut rune::Tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            let _ = crate::workbench_host::request_dirty_guarded_action(
                state,
                &key,
                crate::workbench_host::PendingDirtyAction::CloseDocument(id),
                tx,
            );
        })
        .child(close_btn)
        .child(tab);
    if let Some((oy, blur, color)) = tc.shadow {
        pill = pill.shadow(oy, blur, color);
    }
    pill
}

pub(super) fn surface_tab_view(
    state: &WindowView<'_>,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: &crate::dock::PaneTab,
    active: bool,
    is_preview: bool,
    theme: WorkbenchTheme,
) -> El {
    let title = pane_tab_title(state, tab);
    let tc = theme.tab_chrome(active);
    let title_font = theme.tab_label_font(active, is_preview);
    let wk = WinKey::new(window_key);
    let tab_act = tab.clone();
    let tab_cls = tab.clone();
    let tab_mid = tab.clone();
    let tab_ctx = tab.clone();
    let wk_ctx = wk.clone();
    let mut pill = row()
        .key(format!("surface-tab-{}", tab.tab_key()))
        .w(TAB_ITEM_WIDTH)
        .shrink_by(0.0)
        .h(25.0)
        .pl(4.0)
        .gap(2.0)
        .items_center()
        .radius(6.0)
        .clip_rounded(6.0)
        .motion(rune::Spring::NONE)
        .cursor(Cursor::Pointer)
        .fill(tc.fill)
        .hover(tc.hover)
        .on_middle_press(wk.on_tx(move |s, k, tx| {
            crate::workbench_host::close_pane_tab_guarded(s, k, slot, &tab_mid, tx);
        }))
        .child(super::titlebar::tab_close_button(
            format!("close-surface-tab-{}", tab.tab_key()),
            "Close tab".to_owned(),
            tc.close_icon,
            theme,
            wk.on_tx(move |s, k, tx| {
                crate::workbench_host::close_pane_tab_guarded(s, k, slot, &tab_cls, tx);
            }),
        ))
        .child(
            row()
                .role("tab")
                .label(title.clone())
                .checked(active)
                .focusable(true)
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .pl(2.0)
                .pr(8.0)
                .items_center()
                .clip_rounded(0.0)
                .focus_ring(1.5, 1.0, focus_color(theme))
                .on_press(wk.on_tx(move |s, k, tx| {
                    if active && is_preview {
                        crate::workbench_host::keep_preview_tab(s, k, slot, &tab_act);
                    }
                    crate::workbench_host::activate_pane_tab(s, k, slot, &tab_act, tx);
                }))
                .on_secondary_press(move |s: &mut WorkbenchState, pos, _tx| {
                    crate::workbench_host::open_tab_context_menu(
                        s,
                        &wk_ctx,
                        slot,
                        tab_ctx.clone(),
                        [pos.x, pos.y],
                    );
                })
                .child(
                    text(title)
                        .font(title_font)
                        .color(tc.label)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .a11y_hidden(),
                ),
        );
    if let Some((oy, blur, color)) = tc.shadow {
        pill = pill.shadow(oy, blur, color);
    }
    pill
}
