//! Shared code controls. The document header hosts them only without an editing inspector.

use std::ops::Range;

use pica_buffer::BufferOffset;
use pica_markdown::{RedNode, SyntaxKind, cst};
use pica_workspace::DocumentId;
use rune::{El, row, text};

use super::element::CodeBlockOverlayCtx;
use crate::state::{WindowHost as _, WindowState, WorkbenchState};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::button_base;
use crate::view::blocks::{BlockControl, DisplayChange};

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
    let ov = overlay(window, id, doc.revision(), idx, block.start, &range);
    Some(
        actions
            .child(wrap_button("inspector-", wk, idx, &ov, true, theme))
            .child(copy_button("inspector-", idx, &ov, true, theme)),
    )
}

/// Resolve from the original revision on press. Neither a folded card nor a
/// memoized header should keep its own copy of the block's source text.
pub(in crate::view) fn copy_body(
    doc: &pica_editor::DocumentSession,
    revision: pica_buffer::Revision,
    idx: usize,
    range: &Range<BufferOffset>,
) -> Option<String> {
    if doc.revision() != revision {
        return None;
    }
    let source = code_node(doc, idx, range)?;
    let mut text = cst::code_block_text(doc.text(), &source);
    text.truncate(text.trim_end_matches(['\r', '\n']).len());
    Some(text)
}

pub(in crate::view) fn code_node(
    doc: &pica_editor::DocumentSession,
    idx: usize,
    range: &Range<BufferOffset>,
) -> Option<RedNode> {
    let block = doc.syntax().top_level_block(idx)?;
    let is_target = |node: &RedNode| {
        matches!(
            node.kind(),
            SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock
        ) && node.range() == *range
    };
    if is_target(&block) {
        return Some(block);
    }
    block
        .token_at_offset(range.start)?
        .parent()
        .ancestors()
        .find(is_target)
}

impl CodeBlockOverlayCtx {
    // Sibling fences can share the same top-level block (quotes and lists).
    pub(super) fn key(&self, prefix: &str, name: &str, block: usize) -> String {
        if self.relative == 0 {
            format!("{prefix}{name}-b{block}")
        } else {
            format!("{prefix}{name}-b{block}-{}", self.relative)
        }
    }
}

pub(in crate::view) fn overlay(
    window: &WindowState,
    id: DocumentId,
    revision: pica_buffer::Revision,
    block_index: usize,
    block_start: BufferOffset,
    range: &Range<BufferOffset>,
) -> CodeBlockOverlayCtx {
    let relative = range.start.get().saturating_sub(block_start.get());
    let local = (id, (block_index, relative));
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
        .unwrap_or_else(|| window.sub.ephemeral_code_wrap.contains(&local));
    let folded = fold_lookup
        .and_then(|f| f.presentation)
        .and_then(|p| p.folded)
        .unwrap_or_else(|| window.sub.ephemeral_folded_code.contains(&local));
    CodeBlockOverlayCtx {
        relative,
        range: range.clone(),
        copied: window
            .copied_code_block
            .is_some_and(|(d, rev, start, _)| d == id && rev == revision && start == range.start),
        control: BlockControl {
            id,
            revision,
            fold_key: fold_lookup.map(|f| f.fold_key.to_owned()),
        },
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
                    crate::window::shortcuts::restore_surface_focus(w, tx);
                } else {
                    if w.sub.code_lang_popover.is_none() {
                        crate::window::shortcuts::capture_overlay_origin(w, tx);
                    }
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
static ICON_CODE_WRAP: rune::Icon = rune::Icon {
    name: "pica-code-wrap",
    view: 16.0,
    body: r#"<path d="M2.5 4.2H13.5M2.5 8H11C12.38 8 13.5 9.12 13.5 10.5C13.5 11.88 12.38 13 11 13H8.2M10 11.2L8.2 13L10 14.4M2.5 11.8H6" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

static ICON_CODE_FOLD: rune::Icon = rune::Icon {
    name: "pica-code-fold",
    view: 16.0,
    body: r#"<path d="M5 4.2L8 7.2L11 4.2M5 11.8L8 8.8L11 11.8" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

static ICON_CODE_UNFOLD: rune::Icon = rune::Icon {
    name: "pica-code-unfold",
    view: 16.0,
    body: r#"<path d="M5 6.4L8 3.4L11 6.4M5 9.6L8 12.6L11 9.6" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub(super) fn wrap_button(
    key_prefix: &str,
    wkey: &str,
    block_index: usize,
    ov: &CodeBlockOverlayCtx,
    visible_at_rest: bool,
    theme: WorkbenchTheme,
) -> El {
    let wrap_label = if ov.code_wrap {
        crate::i18n::tr("code.nowrap")
    } else {
        crate::i18n::tr("code.wrap")
    };
    let wkey_w = wkey.to_owned();
    let control = ov.control.clone();
    let next_wrap = !ov.code_wrap;
    let relative = ov.relative;
    crate::view::blocks::object_toolbar::rich_icon_button_with_visibility(
        ov.key(key_prefix, "code-wrap-btn", block_index),
        &ICON_CODE_WRAP,
        wrap_label,
        ov.code_wrap,
        visible_at_rest,
        theme,
        move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
            control.apply(
                s,
                &wkey_w,
                block_index,
                DisplayChange::CodeWrap(next_wrap, relative),
                tx,
            );
        },
    )
}
pub(super) fn copy_button(
    key_prefix: &str,
    block_index: usize,
    ov: &CodeBlockOverlayCtx,
    visible_at_rest: bool,
    theme: WorkbenchTheme,
) -> El {
    let doc_id = ov.control.id;
    let revision = ov.control.revision;
    let range = ov.range.clone();
    let is_copied = ov.copied;
    let copy_label = if is_copied {
        crate::i18n::tr("editor.copied_code")
    } else {
        crate::i18n::tr("editor.copy_code")
    };
    let key = ov.key(key_prefix, "code-copy-btn", block_index);
    let on_press = move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
        let Some(body) = s
            .workspace
            .document(doc_id)
            .and_then(|doc| copy_body(doc, revision, block_index, &range))
        else {
            return;
        };
        tx.copy(body);
        let until = tx.clock() + 1.6;
        let wkey = WorkbenchState::event_key(tx).to_owned();
        if let Some(w) = s.windows.get_mut(&wkey) {
            w.copied_code_block = Some((doc_id, revision, range.start, until));
        }
        tx.wake_at(until);
    };
    if is_copied {
        return button_base(key, copy_label.clone(), theme)
            .h(22.0)
            .px(6.0)
            .gap(4.0)
            .items_center()
            .radius(4.0)
            .shrink_by(0.0)
            .hover_fill(theme.hover)
            .help(copy_label.clone())
            .on_press(on_press)
            .child(
                rune::icon(&rune_kit::glyphs::CHECK, 12.0)
                    .color(theme.saved)
                    .shrink_by(0.0)
                    .a11y_hidden(),
            )
            .child(
                text(copy_label)
                    .font(theme.micro)
                    .color(theme.saved)
                    .single_line()
                    .shrink_by(0.0),
            );
    }
    crate::view::blocks::object_toolbar::rich_icon_button_with_visibility(
        key,
        &rune_kit::glyphs::COPY,
        copy_label,
        false,
        visible_at_rest,
        theme,
        on_press,
    )
}

pub(super) fn fold_button(
    key_prefix: &str,
    wkey: &str,
    block_index: usize,
    ov: &CodeBlockOverlayCtx,
    visible_at_rest: bool,
    theme: WorkbenchTheme,
) -> El {
    let fold_label = if ov.folded {
        crate::i18n::tr("code.unfold")
    } else {
        crate::i18n::tr("code.fold")
    };
    let wkey_f = wkey.to_owned();
    let control = ov.control.clone();
    let next_fold = !ov.folded;
    let relative = ov.relative;
    crate::view::blocks::object_toolbar::rich_icon_button_with_visibility(
        ov.key(key_prefix, "code-fold-btn", block_index),
        if ov.folded {
            &ICON_CODE_UNFOLD
        } else {
            &ICON_CODE_FOLD
        },
        fold_label,
        ov.folded,
        visible_at_rest,
        theme,
        move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
            control.apply(
                s,
                &wkey_f,
                block_index,
                DisplayChange::CodeFold(next_fold, relative),
                tx,
            );
        },
    )
}
