//! Glossary note actions, editor QuickFix popover, and fenced-code language picker.

#[allow(unused_imports)]
use super::super::{dock_view::*, modals::*, *};
#[allow(unused_imports)]
use super::{dialogs_status::*, tab_menus::*, *};
use crate::state::WinKey;

pub(super) fn open_glossary_note_path(
    state: &mut WorkbenchState,
    window_key: &str,
    path_str: &str,
    tx: &mut Tx,
) {
    let candidate = std::path::Path::new(path_str);
    if !candidate.is_absolute() {
        let _ = crate::workbench_host::open_workspace_path_interactive(
            state, window_key, path_str, false, tx,
        );
        return;
    }
    if let Ok(rel) = candidate.strip_prefix(state.workspace.root()) {
        let rel_posix = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let _ = crate::workbench_host::open_workspace_path_interactive(
            state, window_key, &rel_posix, false, tx,
        );
    } else {
        let _ = tx.open_path(candidate);
    }
}

pub(super) fn toggle_glossary_note_mastered(
    state: &mut WorkbenchState,
    window_key: &str,
    path_str: &str,
    next_mastered: bool,
    tx: &mut Tx,
) {
    let root = state.workspace.root().to_path_buf();
    let global_dir = state
        .applied_settings(window_key)
        .glossary
        .global_dir_path();
    let abs = {
        let p = std::path::Path::new(path_str);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            root.join(p)
        }
    };
    match pica_workspace::GlossaryVault::set_mastered(&abs, Some(&root), next_mastered) {
        Ok(updated) => {
            for w in state.windows.values_mut() {
                w.sub
                    .schedule_glossary_reload(root.clone(), global_dir.clone());
                if let Some(pop) = w.sub.definition_popover.as_mut()
                    && let crate::definitions::DefinitionPopoverKind::GlossaryTerm {
                        term,
                        mastered,
                        ..
                    } = &mut pop.kind
                    && term.eq_ignore_ascii_case(&updated.term)
                {
                    *mastered = updated.mastered;
                }
            }
        }
        Err(err) => state.toast_error(window_key, err.to_string(), tx),
    }
}

pub(super) fn save_glossary_term_to_vault(
    state: &mut WorkbenchState,
    window_key: &str,
    term: &str,
    summary: &str,
    tx: &mut Tx,
) {
    let root = state.workspace.root().to_path_buf();
    let global_dir = state
        .applied_settings(window_key)
        .glossary
        .global_dir_path();
    let current_source = state
        .with_window(window_key, |w| w.active_document_id())
        .flatten()
        .and_then(|id| state.workspace.document_path(id))
        .map(|p| p.as_str().to_owned());
    match pica_workspace::GlossaryVault::upsert_term(
        &root,
        &pica_workspace::GlossaryUpsert {
            term: term.to_owned(),
            summary: summary.to_owned(),
            aliases: Vec::new(),
            tags: Vec::new(),
            sources: current_source.into_iter().collect(),
            mastered: None,
            body: None,
            dry_run: false,
        },
    ) {
        Ok(written) => {
            let toast_msg = crate::i18n::tr_fmt!("definitions.saved_to_vault_toast", term => written.record.term.clone());
            for w in state.windows.values_mut() {
                w.sub
                    .schedule_glossary_reload(root.clone(), global_dir.clone());
            }
            state.with_window_mut(window_key, |w| {
                if let Some(pop) = w.sub.definition_popover.as_mut()
                    && let crate::definitions::DefinitionPopoverKind::GlossaryTerm {
                        source,
                        vault_path,
                        mastered,
                        ..
                    } = &mut pop.kind
                {
                    *source = pica_markdown::GlossarySource::Workspace;
                    *vault_path =
                        written.record.relative_path.clone().or_else(|| {
                            Some(written.record.file_path.to_string_lossy().into_owned())
                        });
                    *mastered = written.record.mastered;
                }
                w.sub.toasts.push_success(toast_msg, tx.clock(), Some(tx));
            });
        }
        Err(err) => state.toast_error(window_key, err.to_string(), tx),
    }
}

/// Applies one editor QuickFix popover action against its recorded `(doc_id, pane_id)`,
/// enforcing read-only validation and routing unified post-commit mutation notification.
pub(crate) fn apply_editor_quickfix_popover(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: pica_workspace::DocumentId,
    pane_id: pica_editor::PaneId,
    diag_idx: usize,
    fix_index: usize,
) -> Option<
    Result<(pica_buffer::Revision, pica_buffer::BufferOffset), crate::problems::QuickFixError>,
> {
    let res = state.with_window_ctx(window_key, |ctx| {
        ctx.window.sub.problems.apply_active_quickfix_in_pane(
            ctx.workspace,
            doc_id,
            pane_id,
            diag_idx,
            fix_index,
        )
    });
    if matches!(res, Some(Ok(_))) {
        state.notify_document_mutated(window_key, doc_id);
    }
    res
}

pub(super) const CODE_BLOCK_LANGUAGES: &[(&str, &str)] = &[
    ("", ""),
    ("rust", "Rust"),
    ("typescript", "TypeScript"),
    ("javascript", "JavaScript"),
    ("python", "Python"),
    ("bash", "Bash"),
    ("json", "JSON"),
    ("yaml", "YAML"),
    ("toml", "TOML"),
    ("html", "HTML"),
    ("css", "CSS"),
    ("sql", "SQL"),
    ("go", "Go"),
    ("c", "C"),
    ("cpp", "C++"),
    ("java", "Java"),
    ("markdown", "Markdown"),
    ("mermaid", "Mermaid"),
    ("diff", "Diff"),
    ("latex", "LaTeX"),
];

pub(super) fn apply_code_language_choice(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
    block_index: usize,
    rel_offset: usize,
    language: &str,
    tx: &mut Tx,
) {
    let clean: String = language
        .trim()
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != '`')
        .collect();
    state.with_window_mut(window_key, |w| w.sub.code_lang_popover = None);
    let _ = crate::state::WindowHost::route(state, window_key, |w| {
        if w.active_document() != Some(doc_id) {
            return;
        }
        let target_offset = w.workspace.document(doc_id).and_then(|doc| {
            let start = doc.syntax().top_level_range(block_index)?.start.get();
            let end = doc.text().end().get();
            Some(pica_buffer::BufferOffset::new(
                start.saturating_add(rel_offset).min(end),
            ))
        });
        if let Some(off) = target_offset {
            let _ = w.set_code_block_language_at(off, &clean);
        } else {
            let _ = w.set_code_block_language(&clean);
        }
    });
    state.with_window_mut(window_key, |w| {
        w.sub.code_lang_popover = None;
        crate::window::shortcuts::restore_surface_focus(w, tx);
    });
}

pub(super) fn mount_code_lang_popover(
    popover: &crate::workbench_host::CodeLanguagePopover,
    wk: &WinKey,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) {
    let query = popover.filter.text.trim().to_ascii_lowercase();
    let plain_label = tr("code.language_plain");
    let current_lower = popover.current_language.trim().to_ascii_lowercase();

    let mut filtered: Vec<(String, String)> = CODE_BLOCK_LANGUAGES
        .iter()
        .filter_map(|&(id, label)| {
            let display = if id.is_empty() {
                plain_label.clone()
            } else {
                label.to_owned()
            };
            (query.is_empty()
                || id.contains(&query)
                || display.to_ascii_lowercase().contains(&query))
            .then(|| (id.to_owned(), display))
        })
        .collect();

    if !query.is_empty()
        && !filtered.iter().any(|(id, _)| id == &query)
        && !query.contains(char::is_whitespace)
    {
        filtered.push((query.clone(), query.clone()));
    }

    let doc_id = popover.doc_id;
    let block_index = popover.block_index;
    let rel_offset = popover.rel_offset;
    let first_choice = filtered
        .first()
        .map(|(id, _)| id.clone())
        .unwrap_or_else(|| query.clone());

    let search_input = rune::text_input(&popover.filter, theme.ui)
        .key("code-lang-filter-input")
        .label(tr("code.change_language"))
        .placeholder(tr("code.language_search_placeholder"), theme.muted)
        .single_line()
        .w_full()
        .h(28.0)
        .px(8.0)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .radius(6.0)
        .fill(theme.sunken)
        .border(1.0, theme.rule)
        .on_edit(wk.lens(|w| {
            &mut w
                .sub
                .code_lang_popover
                .as_mut()
                .unwrap_or_else(|| unreachable!("code lang popover open"))
                .filter
        }))
        .on_submit(wk.on_tx(move |s, k, tx| {
            apply_code_language_choice(s, k, doc_id, block_index, rel_offset, &first_choice, tx);
        }));

    let mut list = col().w_full().min_w(0.0).px(4.0).py(4.0).gap(2.0);
    for (lang_id, display) in filtered {
        let is_current = lang_id == current_lower;
        let opt_key = if lang_id.is_empty() {
            "code-lang-opt-plain".to_owned()
        } else {
            format!("code-lang-opt-{lang_id}")
        };
        let lang_cb = lang_id.clone();
        list = list.child(
            row()
                .key(opt_key)
                .role("option")
                .label(display.clone())
                .focusable(true)
                .w_full()
                .min_w(0.0)
                .px(8.0)
                .py(5.0)
                .gap(8.0)
                .items_center()
                .justify_between()
                .radius(5.0)
                .cursor(Cursor::Pointer)
                .fill(if is_current {
                    theme.active_tab
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(theme.hover)
                .on_press(wk.on_tx(move |s, k, tx| {
                    apply_code_language_choice(s, k, doc_id, block_index, rel_offset, &lang_cb, tx);
                }))
                .child(
                    row()
                        .gap(6.0)
                        .items_center()
                        .min_w(0.0)
                        .grow(1.0)
                        .child(
                            text(display)
                                .font(theme.ui)
                                .color(theme.ink)
                                .truncate()
                                .min_w(0.0)
                                .shrink(),
                        )
                        .child(
                            text(if lang_id.is_empty() {
                                String::new()
                            } else {
                                lang_id
                            })
                            .font(theme.mono_xs)
                            .color(theme.muted)
                            .shrink_by(0.0),
                        ),
                )
                .child(
                    text(if is_current { "✓" } else { "" })
                        .font(theme.detail)
                        .color(theme.accent)
                        .shrink_by(0.0)
                        .a11y_hidden(),
                ),
        );
    }

    let search_header = col()
        .w_full()
        .px(8.0)
        .py(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.5))
        .child(search_input);

    anchored_menu_overlay(
        AnchoredMenuConfig {
            backdrop_key: "code-lang-popover-scrim",
            card_key: "code-lang-popover",
            role: "dialog",
            label: tr("code.change_language"),
            anchor_key: &popover.anchor_key,
            align: rune::Align::Start,
            width: 236.0,
            max_width: Some(260.0),
            radius: 10.0,
            scroll_key: "code-lang-list",
            scrollbar_key: "code-lang-scrollbar",
            max_height: 260.0,
            absorb_card_press: true,
        },
        Some(search_header),
        list,
        theme,
        wk.on_win(|w| w.sub.code_lang_popover = None),
        overlays,
    );
}

/// Mounts the anchored Document Location Line Bookmarks popover.
pub(super) fn mount_bookmarks_popover_overlay(
    window_view: &WindowView<'_>,
    popover: &crate::bookmarks::BookmarksPopoverState,
    wk: &WinKey,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) {
    let window = window_view.window;
    let Some(doc_id) = window.active_document_id() else {
        return;
    };
    let Some((doc, pane)) = window_view.document_and_pane(doc_id) else {
        return;
    };
    let bookmarks = crate::workbench_host::resolved_bookmarks_for_doc(window, doc_id, doc);
    let caret_line = doc
        .text()
        .offset_to_point(pane.selections().primary().head)
        .row as usize
        + 1;
    let last_id = window.sub.last_bookmark_id.get(&doc_id).map(String::as_str);
    crate::bookmarks::view::mount_bookmarks_popover::<WorkbenchState>(
        &popover.anchor_key,
        &bookmarks,
        caret_line,
        last_id,
        theme,
        wk.on_action_tx(crate::workbench_host::dispatch_bookmark_ui_action),
        overlays,
    );
}
