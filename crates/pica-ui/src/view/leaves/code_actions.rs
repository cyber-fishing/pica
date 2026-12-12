//! Shared code controls. The document header hosts them only without an editing inspector.
use super::*;
use crate::state::WindowState;
use pica_markdown::{RedNode, SyntaxKind, cst};

pub(in crate::view) fn inspector(
    window: &WindowState,
    wk: &str,
    doc: &pica_editor::DocumentSession,
    id: DocumentId,
    node: &RedNode,
    theme: WorkbenchTheme,
) -> Option<El> {
    let range = node.range();
    let idx = doc.syntax().top_level_index_at(range.start)?;
    let block = doc.syntax().top_level_range(idx)?;
    let mut actions = row()
        .key("inspector-code")
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(4.0);
    if node.kind() == SyntaxKind::FencedCodeBlock {
        let rel = range.start.get() - block.start.get();
        let lang = cst::fenced_code_language(doc.text(), node).unwrap_or_default();
        actions = actions.child(
            language_button(
                format!("code-lang-btn-b{idx}-{rel}"),
                wk,
                id,
                idx,
                rel,
                lang,
                theme,
            )
            .min_w(0.0)
            .shrink(),
        );
    }
    let ov = overlay(window, id, idx, &range);
    let copied = window
        .copied_code_block
        .is_some_and(|(d, b, _)| d == id && b == idx);
    let revision = doc.revision();
    // Resolve on demand so traversing long code blocks never copies the entire
    // block on every frame. Recheck the range and revision before copying.
    Some(
        actions
            .child(wrap_button("", wk, idx, &ov, theme))
            .child(copy_button("", idx, id, copied, theme, move |host| {
                let doc = host.workspace.document(id)?;
                if doc.revision() != revision {
                    return None;
                }
                let token = doc
                    .syntax()
                    .top_level_block(idx)?
                    .token_at_offset(range.start)?;
                let source = token.parent().ancestors().find(|n| {
                    matches!(
                        n.kind(),
                        SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock
                    ) && n.range() == range
                })?;
                Some(
                    cst::code_block_text(doc.text(), &source)
                        .trim_end_matches(['\r', '\n'])
                        .to_owned(),
                )
            })),
    )
}

pub(in crate::view) fn overlay(
    window: &WindowState,
    id: DocumentId,
    block_index: usize,
    range: &Range<BufferOffset>,
) -> CodeBlockOverlayCtx {
    let fold_lookup = window.sub.sidecar.for_document(id).and_then(|s| {
        s.fold_for_range(
            range,
            &[
                pica_workspace::FoldBlockKind::FencedCode,
                pica_workspace::FoldBlockKind::IndentedCode,
            ],
        )
    });
    let code_wrap = fold_lookup
        .and_then(|f| f.presentation)
        .and_then(|p| p.code_wrap)
        .unwrap_or_else(|| window.sub.ephemeral_code_wrap.contains(&(id, block_index)));
    let folded = fold_lookup
        .and_then(|f| f.presentation)
        .and_then(|p| p.folded)
        .unwrap_or_else(|| {
            window
                .sub
                .ephemeral_folded_code
                .contains(&(id, block_index))
        });
    CodeBlockOverlayCtx {
        doc_id: id,
        fold_key: fold_lookup.map(|f| f.fold_key.to_owned()),
        code_wrap,
        folded,
    }
}
pub(super) fn language_button(
    btn_key: String,
    wkey: &str,
    doc_id: DocumentId,
    block_index: usize,
    rel_off: usize,
    cur_lang: String,
    theme: WorkbenchTheme,
) -> El {
    let anchor_cb = btn_key.clone();
    let wkey_cb = wkey.to_owned();
    let cur_lang_cb = cur_lang.clone();
    let display_lang = if cur_lang.trim().is_empty() {
        crate::i18n::tr("code.language_plain")
    } else {
        cur_lang
    };
    button_base(btn_key, crate::i18n::tr("code.change_language"), theme)
        .preserve_focus_on_press(true)
        .h(20.0)
        .px(6.0)
        .gap(4.0)
        .items_center()
        .radius(4.0)
        .on_press(move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
            if let Some(w) = s.windows.get_mut(&wkey_cb) {
                let already_open = w
                    .sub
                    .code_lang_popover
                    .as_ref()
                    .is_some_and(|p| p.anchor_key == anchor_cb);
                if already_open {
                    w.sub.code_lang_popover = None;
                } else {
                    w.sub.code_lang_popover = Some(crate::workbench_host::CodeLanguagePopover {
                        doc_id,
                        block_index,
                        rel_offset: rel_off,
                        anchor_key: anchor_cb.clone(),
                        current_language: cur_lang_cb.clone(),
                        filter: rune::TextEdit::default(),
                    });
                    tx.focus("code-lang-filter-input", false);
                }
            }
        })
        .child(
            text(display_lang)
                .font(theme.mono_sm)
                .truncate()
                .min_w(0.0)
                .color(theme.muted)
                .a11y_hidden(),
        )
        .child(
            text("▾")
                .font(theme.micro)
                .color(theme.muted.alpha(0.75))
                .a11y_hidden(),
        )
}
pub(super) fn wrap_button(
    key_prefix: &str,
    wkey: &str,
    block_index: usize,
    ov: &CodeBlockOverlayCtx,
    theme: WorkbenchTheme,
) -> El {
    let wrap_label = if ov.code_wrap {
        crate::i18n::tr("code.nowrap")
    } else {
        crate::i18n::tr("code.wrap")
    };
    let wkey_w = wkey.to_owned();
    let doc_id_w = ov.doc_id;
    let fk_w = ov.fold_key.clone();
    let next_wrap = !ov.code_wrap;
    button_base(
        format!("{key_prefix}code-wrap-btn-b{block_index}"),
        wrap_label.clone(),
        theme,
    )
    .preserve_focus_on_press(true)
    .h(20.0)
    .px(6.0)
    .items_center()
    .radius(4.0)
    .fill(if ov.code_wrap {
        theme.accent.alpha(if theme.dark { 0.22 } else { 0.14 })
    } else {
        Color::TRANSPARENT
    })
    .on_press(move |s: &mut WorkbenchState, _: &mut rune::Tx| {
        if !persist_block_overlay(s, &wkey_w, doc_id_w, fk_w.as_deref(), Some(next_wrap), None) {
            s.with_window_mut(&wkey_w, |w| {
                let pair = (doc_id_w, block_index);
                if !w.sub.ephemeral_code_wrap.remove(&pair) {
                    w.sub.ephemeral_code_wrap.insert(pair);
                }
            });
        }
    })
    .child(
        text(wrap_label)
            .font(if ov.code_wrap {
                theme.caption_strong
            } else {
                theme.micro
            })
            .color(if ov.code_wrap {
                theme.accent
            } else {
                theme.muted
            })
            .a11y_hidden(),
    )
}
pub(super) fn copy_button(
    key_prefix: &str,
    block_index: usize,
    doc_id: DocumentId,
    is_copied: bool,
    theme: WorkbenchTheme,
    get_body: impl Fn(&WorkbenchState) -> Option<String> + 'static,
) -> El {
    let copy_label = if is_copied {
        crate::i18n::tr("editor.copied_code")
    } else {
        crate::i18n::tr("editor.copy_code")
    };
    button_base(
        format!("{key_prefix}code-copy-btn-b{block_index}"),
        copy_label.clone(),
        theme,
    )
    .preserve_focus_on_press(true)
    .h(20.0)
    .px(7.0)
    .items_center()
    .radius(4.0)
    .fill(if is_copied {
        theme.accent.alpha(if theme.dark { 0.22 } else { 0.14 })
    } else {
        Color::TRANSPARENT
    })
    .on_press(move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
        let Some(body) = get_body(s) else {
            return;
        };
        tx.copy(body);
        let until = tx.clock() + 1.6;
        let wkey = WorkbenchState::event_key(tx).to_owned();
        if let Some(w) = s.windows.get_mut(&wkey) {
            w.copied_code_block = Some((doc_id, block_index, until));
        }
        tx.wake_at(until);
    })
    .child(
        text(copy_label)
            .font(if is_copied {
                theme.caption_strong
            } else {
                theme.micro
            })
            .color(if is_copied { theme.accent } else { theme.muted })
            .a11y_hidden(),
    )
}
