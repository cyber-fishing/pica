//! Definition/glossary popovers, table interaction callbacks, and trailing caret element.

#[allow(unused_imports)]
use super::super::{blocks::*, chrome_tabs::*, launcher::*, leaves::*, *};
#[allow(unused_imports)]
use super::{canvas::*, chrome::*, semantic::*, virtualized::*};

pub(in crate::view) fn toggle_definition_popover(
    slot: &mut Option<crate::definitions::DefinitionPopover>,
    popover: crate::definitions::DefinitionPopover,
) {
    if slot
        .as_ref()
        .is_some_and(|existing| existing.anchor_key == popover.anchor_key)
    {
        *slot = None;
    } else {
        *slot = Some(popover);
    }
}

/// Opens or closes `popover` for `doc_id`, resolving its live `def_offset` and
/// definition metadata against the document's current revision so memoized blocks
/// never jump to stale offsets after earlier edits.
pub(in crate::view) fn open_definition_popover(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
    mut popover: crate::definitions::DefinitionPopover,
) {
    let is_closing = state
        .windows
        .get(window_key)
        .and_then(|w| w.sub.definition_popover.as_ref())
        .is_some_and(|existing| existing.anchor_key == popover.anchor_key);
    if is_closing {
        if let Some(w) = state.windows.get_mut(window_key) {
            w.sub.definition_popover = None;
        }
        return;
    }
    if let Some(doc) = state.workspace.document(doc_id)
        && let Some(w) = state.windows.get(window_key)
    {
        let rev = doc.revision().get();
        let ws_glossary_epoch = w.sub.glossary_epoch as usize;
        let cached_glossary = w.active_pane_id(doc_id).and_then(|pid| {
            let map = w.snapshot_cache.borrow();
            let entry = map
                .get(&(doc_id, pid))
                .filter(|c| c.id == doc_id && c.revision == rev)?;
            entry
                .doc_meta
                .borrow()
                .as_ref()
                .filter(|m| m.ws_glossary_len == ws_glossary_epoch)
                .map(|m| std::rc::Rc::clone(&m.glossary))
        });
        let fresh_glossary;
        let glossary: &pica_markdown::GlossaryIndex = if let Some(ref cached) = cached_glossary {
            cached.as_ref()
        } else {
            fresh_glossary = pica_markdown::GlossaryIndex::extract(
                doc.syntax(),
                doc.text(),
                &w.sub.workspace_glossary,
            );
            &fresh_glossary
        };
        match &mut popover.kind {
            crate::definitions::DefinitionPopoverKind::Footnote {
                id,
                number,
                body,
                def_offset,
            } => {
                if let Some(def) = glossary.footnote(id) {
                    *number = def.number;
                    *body = def.body_markdown.clone();
                    *def_offset = Some(def.range.start);
                } else {
                    *number = None;
                    body.clear();
                    *def_offset = None;
                }
            }
            crate::definitions::DefinitionPopoverKind::GlossaryTerm {
                term,
                aliases,
                tags,
                definition,
                body,
                mastered,
                source,
                def_offset,
                vault_path,
            } => {
                if let Some((_, entry)) = glossary.lookup(term) {
                    *aliases = entry.aliases.clone();
                    *tags = entry.tags.clone();
                    *definition = entry.definition.clone();
                    *body = entry.body.clone();
                    *mastered = entry.mastered;
                    *source = entry.source;
                    *def_offset = entry.def_range.as_ref().map(|r| r.start);
                    *vault_path = entry.vault_path.clone();
                } else {
                    *def_offset = None;
                }
            }
        }
    }
    popover.doc_id = Some(doc_id);
    if let Some(w) = state.windows.get_mut(window_key) {
        toggle_definition_popover(&mut w.sub.definition_popover, popover);
    }
}

pub(in crate::view) fn make_table_callbacks(
    window_key: &str,
    doc_id: DocumentId,
    pane_id: pica_editor::PaneId,
    revision: pica_buffer::Revision,
) -> TableCallbacks<WorkbenchState> {
    // Menus and drag gestures can finish after changing the tab, editing the
    // table, or entering reading mode. Never apply them to the new context.
    let current = move |s: &WorkbenchState, key: &str, controls: bool| {
        s.active_doc_id(key) == Some(doc_id)
            && s.windows.get(key).is_some_and(|w| {
                w.active_pane_id(doc_id) == Some(pane_id)
                    && (!controls
                        || (!crate::workbench_chrome::actions::focused(w)
                            && w.settings_panel.with_applied(|settings| {
                                settings.plugins.enabled(plugin_ids::TABLE_OPERATIONS)
                            })))
            })
            && s.workspace.document(doc_id).is_some_and(|doc| {
                doc.revision() == revision
                    && doc.pane(pane_id).is_some_and(|pane| {
                        pane.projection() == ProjectionPolicy::LiveWysiwyg
                            && pane.marked_range().is_none()
                    })
            })
    };
    let wk = WinKey::new(window_key);
    let wk_cell = wk.clone();
    let wk_t1 = wk.clone();
    let wk_t3 = wk.clone();
    let wk_t4 = wk.clone();
    let wk_pres = wk.clone();
    let wk_live = wk.clone();
    TableCallbacks::<WorkbenchState> {
        inspector_trigger: false,
        on_cell_click: Rc::new(move |s, table_range, r, c, tx| {
            if !current(s, &wk_cell, false) {
                return;
            }
            let clock = tx.clock();
            s.route(&wk_cell, |w| {
                w.touch_caret(clock);
                if let Some(doc) = w.workspace.document_mut(doc_id)
                    && TableView::at(doc.syntax(), table_range.start)
                        .is_some_and(|table| table.range() == table_range)
                {
                    let before_rev = doc.revision();
                    if matches!(
                        enter_table_cell(doc, pane_id, table_range.start, r, c),
                        Ok(true)
                    ) {
                        let changed = w
                            .workspace
                            .document(doc_id)
                            .is_some_and(|d| d.revision() != before_rev);
                        if changed {
                            w.note_document_mutated(doc_id);
                        } else {
                            w.sync_table_menu(doc_id);
                        }
                    }
                }
            });
            tx.focus(s.active_editor_key(&wk_cell), false);
        }),
        on_toggle_menu: Rc::new(move |s, range, cell, _| {
            if !current(s, &wk_t1, true) {
                return;
            }
            s.route(&wk_t1, |w| {
                // A secondary click can target a table far from the current caret.
                // Move to that cell before the inspector supplies its menu anchor.
                if crate::view::chrome_tabs::object_inspector_visible(w.window)
                    && !w.window.sub.table_menu.is_open_for(&range)
                    && let Some(doc) = w.workspace.document(doc_id)
                    && let Some(table) = TableView::at(doc.syntax(), range.start)
                    && let Some(at) = table.cell_range(cell.0, cell.1)
                    && let Some(pane) = w.window.active_pane_id(doc_id).and_then(|id| doc.pane(id))
                    && table.cell_at(pane.selections().primary().head) != Some(cell)
                {
                    w.select_buffer_range(at.start..at.start, false);
                }
                w.window.sub.table_menu.toggle_for(range, cell);
            });
        }),
        on_close_menu: Rc::new(wk.on_win_tx(|w, _| w.sub.table_menu.close())),
        on_hover_op: Rc::new(move |s, op, tx| {
            if !current(s, &wk_t3, true) {
                return;
            }
            if let Some(w) = s.windows.get_mut(wk_t3.as_str()) {
                if w.sub.table_menu.hovered_op == op {
                    tx.live_only();
                    return;
                }
                w.sub.table_menu.hovered_op = op;
            }
        }),
        on_apply_op: Rc::new(move |s, range, op, tx| {
            if !current(s, &wk_t4, true) {
                return;
            }
            let applied = s.route(&wk_t4, |w| {
                w.window.sub.table_menu.close();
                if let Some(doc) = w.workspace.document_mut(doc_id)
                    && TableView::at(doc.syntax(), range.start)
                        .is_some_and(|table| table.range() == range)
                    && apply_table_op_at(doc, pane_id, range.start, &op).is_ok()
                {
                    w.note_document_mutated(doc_id);
                    return true;
                }
                false
            });
            if applied == Some(false) {
                s.toast_error(&wk_t4, crate::i18n::tr("table.change_failed"), tx);
            }
        }),
        on_open_definition: Some(Rc::new(wk.on_action_tx(move |s, k, pop, _| {
            open_definition_popover(s, k, doc_id, pop);
        }))),
        on_follow_link: Some(Rc::new(move |s, dest, tx| {
            s.follow_link(dest, tx);
        })),
        on_presentation: Some(Rc::new(move |s, table_key, cols, rows, op, tx| {
            if current(s, &wk_pres, true) {
                write_presentation(s, &wk_pres, doc_id, tx, |sidecar, target| {
                    sidecar.apply_table_op(target, &table_key, cols, rows, op)
                });
            }
        })),
        on_live_resize: Some(Rc::new(move |s, preview, _tx| {
            if preview.is_none() || current(s, &wk_live, true) {
                s.with_window_mut(&wk_live, |w| {
                    w.sub.table_resize_preview = preview;
                });
            }
        })),
    }
}

pub(in crate::view) fn trailing_caret_element(
    key_prefix: &str,
    preedit: Option<crate::input_modality::PreeditDisplay<'_>>,
    caret: CaretDisplay,
    policy: ProjectionPolicy,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    source_line_number: Option<usize>,
) -> El {
    let font = if policy.is_rendered() {
        sheet.paragraph.font
    } else {
        theme.source
    };
    let text_color = if policy.is_rendered() {
        sheet.paragraph.color
    } else {
        theme.ink
    };
    let mut spans = Vec::new();
    let mut highlights = Vec::new();
    if let Some(pre) = preedit {
        pre.push_styled_spans(0, theme, &mut spans, &mut highlights);
    }
    let has_caret = matches!(caret, CaretDisplay::Visible { .. });
    let mut el = text(preedit.map_or("", |p| p.text))
        .key(format!("{key_prefix}{TRAILING_CARET_KEY}"))
        .no_scroll_anchor()
        .font(font)
        .color(text_color)
        .w_full()
        .min_h(font.line_px())
        .wrap_anywhere()
        .spans(spans);
    for (range, color) in highlights {
        el = el.text_highlight(rune::TextHighlight::new(range, color));
    }
    if let CaretDisplay::Visible {
        blink_on,
        live_fill,
        onscreen,
        modality,
        show_caret_badges,
        ..
    } = caret
    {
        let (slot, bar) = caret_slot(
            theme,
            font,
            blink_on,
            &live_fill,
            onscreen,
            modality,
            show_caret_badges,
        );
        let at = preedit.map_or(0, crate::input_modality::PreeditDisplay::caret_byte);
        el = el.inline(at, slot, bar);
    }
    if let Some(line_num) = source_line_number {
        let gutter_color = if has_caret {
            theme.ink.alpha(0.82)
        } else {
            theme.muted.alpha(0.62)
        };
        let gutter = build_line_numbers_column(
            format!("{key_prefix}source-line-gutter-trailing"),
            &[line_num.to_string()],
            font,
            gutter_color,
            theme.rule.alpha(0.42),
            Color::TRANSPARENT,
            40.0,
            0.0,
        );
        return row()
            .key(format!("{key_prefix}{TRAILING_CARET_KEY}-row"))
            .no_scroll_anchor()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .child(gutter)
            .child(col().grow(1.0).min_w(0.0).child(el));
    }
    el
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::sidecar_host::TableOverlayOp;
    use crate::state::MAIN_WINDOW_KEY;
    use crate::test_support::TestWorkbench;
    use pica_editor::TableOp;

    #[test]
    fn stale_table_actions_never_overwrite_a_replacement_at_the_same_offset() {
        let raw = "| name | age |\n| --- | --- |\n| lang | 100 |\n";
        let mut rt = TestWorkbench::new()
            .with_file("note.md", raw)
            .enable_all_plugins()
            .open_markdown("note.md")
            .live()
            .boot_strict((1280.0, 820.0), false);
        let id = rt.active_doc();
        let doc = rt.state.workspace.document(id).unwrap();
        let pane = rt.main_win().active_pane_id(id).unwrap();
        let range = TableView::at(doc.syntax(), BufferOffset::ZERO)
            .unwrap()
            .range();
        let actions = make_table_callbacks(MAIN_WINDOW_KEY, id, pane, doc.revision());
        let start = raw.find("lang").unwrap();
        rt.with_tx(|s, _| {
            s.select_buffer_range(
                BufferOffset::new(start)..BufferOffset::new(start + 4),
                false,
            );
            assert!(s.insert_text("test"));
        });
        rt.with_tx(|s, tx| {
            (actions.on_apply_op)(s, range, TableOp::InsertRow { at: 1 }, tx);
            (actions.on_live_resize.unwrap())(s, Some(("old".into(), 0, 99.0)), tx);
            (actions.on_presentation.unwrap())(
                s,
                "old".into(),
                2,
                2,
                TableOverlayOp::ToggleNowrap { col: 0 },
                tx,
            );
        });
        assert_eq!(rt.doc_text(id), raw.replace("lang", "test"));
        assert!(rt.main_win().sub.table_resize_preview.is_none());

        // The newly rendered table still works after replacing the source.
        rt.place_caret_at("test");
        rt.click_frame("inspector-add-row");
        assert_eq!(rt.doc_text(id).lines().count(), 4);
    }
}
