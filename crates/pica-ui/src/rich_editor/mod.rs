//! Z-axis in-app floating draft editor for atomic rich blocks in Live WYSIWYG mode:
//! block math (`$$ ... $$`), Mermaid diagrams (```` ```mermaid ````), fenced code
//! blocks (```` ```lang ````), and standalone images (`![alt](url)` / `<img ...>`).
//!
//! Guarantees two strict invariants:
//! 1. **Zero document reflow**: renders on `ActiveModalLayer::RichBlockEditor`
//!    above the frozen document viewport instead of docking a side/bottom split.
//! 2. **Draft-only commit + debounced preview**: typing mutates only an isolated
//!    `rune::TextEdit` draft buffer with 350 ms idle preview debouncing; the
//!    underlying Markdown `DocumentSession` is written ONLY when the user
//!    explicitly clicks Apply (`⌘↵`).

pub(crate) mod guard;
mod image_view;
mod markdown;
pub(crate) mod view;

use std::ops::Range;

use pica_buffer::{BufferOffset, Revision, TextEdit as BufTextEdit, Transaction, UndoPolicy};
use pica_editor::{PaneId, ProjectionPolicy};
use pica_workspace::DocumentId;
use rune::{TextEdit, Tx};

use crate::i18n::tr;
use crate::rich_islands::{
    ImageSizeSpec, render_math_svg, render_mermaid_svg, rewrite_image_source_width,
};
use crate::state::WorkbenchState;
use crate::theme::WorkbenchTheme;
use crate::view::blocks::object_toolbar::code_language_extension;

use self::markdown::{
    build_draft_at, find_atomic_node_at, format_prefixed_fenced, min_fence_len, rewrite_html_img,
};
pub(crate) use self::markdown::{
    effective_image_size, has_closing_code_fence, has_closing_math_fence,
};

/// Idle delay (seconds) before re-rendering the Math / Mermaid preview inside
/// the floating editor after typing pauses, keeping CPU/GPU churn minimal.
pub(crate) const PREVIEW_DEBOUNCE_SECS: f64 = 0.35;

/// Boxed image draft fields to keep [`RichDraftKind`] compact across variants.
#[derive(Clone, Debug)]
pub(crate) struct RichImageDraft {
    pub(crate) alt: TextEdit,
    pub(crate) destination: TextEdit,
    pub(crate) size_spec: Option<ImageSizeSpec>,
    pub(crate) custom_px: TextEdit,
    pub(crate) original_alt: String,
    pub(crate) original_dest: String,
    pub(crate) original_size: Option<ImageSizeSpec>,
    pub(crate) original_raw: String,
    pub(crate) doc_rel: String,
    pub(crate) is_html: bool,
}

/// Active draft kind owned by [`RichBlockDraft`].
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug)]
pub(crate) enum RichDraftKind {
    Math {
        source: TextEdit,
        original: String,
        line_prefix: String,
        eq_label: Option<String>,
        last_seen_source: String,
        preview_source: String,
        preview_dirty_since: Option<f64>,
    },
    Mermaid {
        source: TextEdit,
        original: String,
        line_prefix: String,
        fence_char: char,
        fence_len: usize,
        info_string: String,
        last_seen_source: String,
        preview_source: String,
        preview_dirty_since: Option<f64>,
    },
    Code {
        language: TextEdit,
        source: TextEdit,
        original_lang: String,
        original_body: String,
        line_prefix: String,
        fence_char: char,
        fence_len: usize,
        is_fenced: bool,
    },
    Image(Box<RichImageDraft>),
}

/// Active Z-axis floating editor draft session targeting one atomic rich block.
#[derive(Debug)]
pub(crate) struct RichBlockDraft {
    pub(crate) doc_id: DocumentId,
    pub(crate) pane_id: PaneId,
    pub(crate) base_revision: Revision,
    pub(crate) block_index: usize,
    pub(crate) replace_range: Range<BufferOffset>,
    pub(crate) kind: RichDraftKind,
}

impl RichBlockDraft {
    #[must_use]
    pub(crate) fn is_dirty(&self) -> bool {
        match &self.kind {
            RichDraftKind::Math {
                source, original, ..
            } => source.text.as_str() != original,
            RichDraftKind::Mermaid {
                source, original, ..
            } => source.text.as_str() != original,
            RichDraftKind::Code {
                language,
                source,
                original_lang,
                original_body,
                ..
            } => language.text.trim() != original_lang || source.text.as_str() != original_body,
            RichDraftKind::Image(img) => {
                let effective_size =
                    effective_image_size(img.size_spec, img.custom_px.text.as_str());
                img.alt.text.as_str() != img.original_alt
                    || img.destination.text.trim() != img.original_dest
                    || effective_size != img.original_size
            }
        }
    }

    #[must_use]
    pub(crate) fn is_preview_pending(&self) -> bool {
        match &self.kind {
            RichDraftKind::Math {
                source,
                preview_source,
                ..
            }
            | RichDraftKind::Mermaid {
                source,
                preview_source,
                ..
            } => source.text.as_str() != preview_source.as_str(),
            RichDraftKind::Code { .. } | RichDraftKind::Image(_) => false,
        }
    }

    #[must_use]
    pub(crate) fn title(&self) -> String {
        match &self.kind {
            RichDraftKind::Math { .. } => tr("editor.rich_editor_math"),
            RichDraftKind::Mermaid { .. } => tr("editor.rich_editor_mermaid"),
            RichDraftKind::Code { .. } => tr("editor.rich_editor_code"),
            RichDraftKind::Image(_) => tr("editor.rich_editor_image"),
        }
    }

    /// Reconstructs the exact replacement Markdown slice to write back on Apply.
    #[must_use]
    pub(crate) fn build_replacement(&self) -> String {
        match &self.kind {
            RichDraftKind::Math {
                source,
                line_prefix,
                ..
            } => format_prefixed_fenced(line_prefix, "$$", "$$", source.text.as_str()),
            RichDraftKind::Mermaid {
                source,
                line_prefix,
                fence_char,
                fence_len,
                info_string,
                ..
            } => {
                let len = (*fence_len)
                    .max(3)
                    .max(min_fence_len(source.text.as_str(), *fence_char));
                let delim: String = std::iter::repeat_n(*fence_char, len).collect();
                let open = format!("{delim}{info_string}");
                format_prefixed_fenced(line_prefix, &open, &delim, source.text.as_str())
            }
            RichDraftKind::Code {
                language,
                source,
                line_prefix,
                fence_char,
                fence_len,
                is_fenced,
                ..
            } => {
                let lang = language.text.trim();
                if *is_fenced || !lang.is_empty() {
                    let len = (*fence_len)
                        .max(3)
                        .max(min_fence_len(source.text.as_str(), *fence_char));
                    let delim: String = std::iter::repeat_n(*fence_char, len).collect();
                    let open = if lang.is_empty() {
                        delim.clone()
                    } else {
                        format!("{delim}{lang}")
                    };
                    format_prefixed_fenced(line_prefix, &open, &delim, source.text.as_str())
                } else {
                    source
                        .text
                        .lines()
                        .map(|l| format!("{line_prefix}    {l}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                }
            }
            RichDraftKind::Image(img) => {
                let eff_size = effective_image_size(img.size_spec, img.custom_px.text.as_str());
                let dest = img.destination.text.trim();
                let alt_clean = img.alt.text.trim();
                if img.is_html {
                    let mut rebuilt = rewrite_html_img(&img.original_raw, dest, alt_clean);
                    if let Some(sized) = rewrite_image_source_width(&rebuilt, eff_size) {
                        rebuilt = sized;
                    }
                    rebuilt
                } else {
                    let encoded_dest = if dest.contains(char::is_whitespace)
                        && !(dest.starts_with('<') && dest.ends_with('>'))
                    {
                        format!("<{dest}>")
                    } else {
                        dest.to_owned()
                    };
                    let base = format!("![{alt_clean}]({encoded_dest})");
                    rewrite_image_source_width(&base, eff_size).unwrap_or(base)
                }
            }
        }
    }

    #[must_use]
    pub(crate) fn copy_payload(&self) -> String {
        match &self.kind {
            RichDraftKind::Math { source, .. }
            | RichDraftKind::Mermaid { source, .. }
            | RichDraftKind::Code { source, .. } => source.text.as_str().to_owned(),
            RichDraftKind::Image(_) => self.build_replacement(),
        }
    }
}

/// Per-window controller for the Z-axis floating atomic-block editor.
#[derive(Default)]
pub(crate) struct RichBlockEditorState {
    pub(crate) active: Option<RichBlockDraft>,
    pub(crate) mermaid_zoom: rune_kit::ZoomPan,
}

impl RichBlockEditorState {
    #[must_use]
    pub(crate) fn is_open(&self) -> bool {
        self.active.is_some()
    }

    #[must_use]
    pub(crate) fn active_range_for(&self, doc_id: DocumentId) -> Option<Range<BufferOffset>> {
        self.active
            .as_ref()
            .filter(|d| d.doc_id == doc_id)
            .map(|d| d.replace_range.clone())
    }

    pub(crate) fn cancel(&mut self) {
        self.active = None;
    }

    /// Advances the 350 ms idle preview debounce for Math & Mermaid drafts.
    /// Returns `true` only when a debounced preview snapshot actually commits.
    pub(crate) fn poll_debounce(&mut self, now: f64, tx: &mut Tx) -> bool {
        let Some(draft) = self.active.as_mut() else {
            return false;
        };
        match &mut draft.kind {
            RichDraftKind::Math {
                source,
                last_seen_source,
                preview_source,
                preview_dirty_since,
                ..
            }
            | RichDraftKind::Mermaid {
                source,
                last_seen_source,
                preview_source,
                preview_dirty_since,
                ..
            } => {
                if source.text.as_str() != last_seen_source.as_str() {
                    *last_seen_source = source.text.as_str().to_owned();
                    *preview_dirty_since = Some(now);
                    tx.wake_at(now + PREVIEW_DEBOUNCE_SECS);
                    return false;
                }
                if let Some(since) = *preview_dirty_since {
                    if now - since >= PREVIEW_DEBOUNCE_SECS {
                        *preview_source = last_seen_source.clone();
                        *preview_dirty_since = None;
                        return true;
                    }
                    tx.wake_at(since + PREVIEW_DEBOUNCE_SECS);
                }
                false
            }
            RichDraftKind::Code { .. } | RichDraftKind::Image(_) => false,
        }
    }
}

/// Returns the buffer range when `offset` sits inside a closed atomic rich block
/// in `LiveWysiwyg` mode.
#[must_use]
pub(crate) fn atomic_rich_block_range_at(
    doc: &pica_editor::DocumentSession,
    offset: BufferOffset,
    math_enabled: bool,
    mermaid_enabled: bool,
    media_enabled: bool,
) -> Option<Range<BufferOffset>> {
    let syntax = doc.syntax();
    let idx = syntax.top_level_index_at(offset)?;
    let top = syntax.top_level_block(idx)?;
    find_atomic_node_at(
        doc,
        idx,
        &top,
        offset,
        math_enabled,
        mermaid_enabled,
        media_enabled,
    )
}

/// Opens the Z-axis floating draft editor directly inside a borrowed window +
/// workspace (used by both icon buttons and keyboard `Enter` in `input.rs`).
pub(crate) fn open_rich_editor_in_window(
    window: &mut crate::state::WindowState,
    workspace: &mut pica_workspace::WorkspaceSession,
    block_index: usize,
    target_offset: BufferOffset,
    tx: &mut Tx,
) -> bool {
    let Some(doc_id) = window.active_document_id() else {
        return false;
    };
    let Some(pane_id) = window.active_pane_id(doc_id) else {
        return false;
    };
    let Some(doc) = workspace.document(doc_id) else {
        return false;
    };
    let Some(pane) = doc.pane(pane_id) else {
        return false;
    };
    if pane.projection() != ProjectionPolicy::LiveWysiwyg {
        return false;
    }
    let plugins = &window.settings_panel.applied_settings().plugins;
    let math_enabled = plugins.enabled(pica_workbench::plugins::ids::MATH_PREVIEW);
    let mermaid_enabled = plugins.enabled(pica_workbench::plugins::ids::MERMAID);
    let media_enabled = plugins.enabled(pica_workbench::plugins::ids::NOTE_MEDIA);
    let doc_rel = workspace
        .document_path(doc_id)
        .map_or_else(String::new, |p| p.as_str().to_owned());
    let eq_numbers = window
        .snapshot_cache
        .borrow()
        .get(&(doc_id, pane_id))
        .and_then(|c| c.doc_meta.borrow().clone())
        .map(|m| (*m.math_block_numbers).clone())
        .unwrap_or_default();

    let Some(top) = doc.syntax().top_level_block(block_index) else {
        return false;
    };
    let Some(draft) = build_draft_at(
        doc,
        doc_id,
        pane_id,
        block_index,
        &top,
        target_offset,
        math_enabled,
        mermaid_enabled,
        media_enabled,
        &doc_rel,
        &eq_numbers,
    ) else {
        return false;
    };
    let focus_key = match &draft.kind {
        RichDraftKind::Image(_) => "rich-editor-img-alt",
        _ => "rich-editor-source",
    };
    window.dismiss_competing_transient_modals(Some(
        crate::ui_layers::ActiveModalLayer::RichBlockEditor,
    ));
    window.cancel_composition_in(workspace);
    window.sub.rich_editor.mermaid_zoom = rune_kit::ZoomPan::new();
    window.sub.rich_editor.active = Some(draft);
    tx.focus_when_shown(focus_key, false);
    true
}

/// Opens the Z-axis floating draft editor for the atomic rich block containing
/// `target_offset` in the active document.
pub(crate) fn open_rich_editor_at(
    state: &mut WorkbenchState,
    window_key: &str,
    block_index: usize,
    target_offset: BufferOffset,
    tx: &mut Tx,
) -> bool {
    let Some(window) = state.windows.get_mut(window_key) else {
        return false;
    };
    open_rich_editor_in_window(window, &mut state.workspace, block_index, target_offset, tx)
}

/// Applies the active floating editor draft as ONE atomic document transaction
/// and closes the overlay.
pub(crate) fn apply_rich_editor_draft(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) -> bool {
    let Some((doc_id, pane_id, base_revision, replace_range, dirty, replacement)) = state
        .windows
        .get(window_key)
        .and_then(|w| w.sub.rich_editor.active.as_ref())
        .map(|d| {
            (
                d.doc_id,
                d.pane_id,
                d.base_revision,
                d.replace_range.clone(),
                d.is_dirty(),
                d.build_replacement(),
            )
        })
    else {
        return false;
    };
    if !dirty {
        dismiss_rich_editor(state, window_key, tx);
        return true;
    }
    let commit_res = state
        .workspace
        .document_mut(doc_id)
        .ok_or_else(|| "document closed".to_owned())
        .and_then(|doc| {
            if doc.revision() != base_revision {
                return Err(tr("editor.rich_editor_conflict"));
            }
            let end_bound = doc.text().end();
            if replace_range.start > replace_range.end || replace_range.end > end_bound {
                return Err(tr("editor.rich_editor_conflict"));
            }
            let edit_tx = Transaction::new(vec![BufTextEdit::replace(replace_range, replacement)])
                .with_undo_policy(UndoPolicy::Boundary);
            doc.commit(
                Some(pane_id),
                &edit_tx,
                Some(base_revision),
                crate::state::monotonic_now_timestamp(),
            )
            .map_err(|err| err.to_string())?;
            doc.break_undo_step();
            Ok(())
        });

    match commit_res {
        Ok(()) => {
            if let Some(w) = state.windows.get_mut(window_key) {
                w.sub.rich_editor.cancel();
            }
            state.notify_document_mutated(window_key, doc_id);
            tx.focus(state.active_editor_key(window_key), false);
            true
        }
        Err(msg) => {
            state.toast_warning(window_key, msg, tx);
            false
        }
    }
}

/// Cancels the floating draft editor with zero document mutations and restores focus.
pub(crate) fn dismiss_rich_editor(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    if let Some(w) = state.windows.get_mut(window_key) {
        w.sub.rich_editor.cancel();
    }
    tx.focus(state.active_editor_key(window_key), false);
}

/// Copies the current draft source into the system clipboard and flashes a toast.
pub(crate) fn copy_rich_editor_draft(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let Some(payload) = state
        .windows
        .get(window_key)
        .and_then(|w| w.sub.rich_editor.active.as_ref())
        .map(RichBlockDraft::copy_payload)
    else {
        return;
    };
    tx.copy(payload);
    if let Some(w) = state.windows.get_mut(window_key) {
        w.sub
            .toasts
            .push_success(tr("editor.copied_code"), tx.clock(), Some(tx));
    }
}

/// Exports the active floating editor draft as SVG (Math / Mermaid), source file (Code),
/// or local file copy (Image).
pub(crate) fn export_rich_editor_draft(
    state: &mut WorkbenchState,
    window_key: &str,
    theme: WorkbenchTheme,
    tx: &mut Tx,
) {
    enum ExportJob {
        Math(usize, String),
        Mermaid(usize, String),
        Code(usize, String, String),
        Image(DocumentId, String),
    }
    let Some(job) = state
        .windows
        .get(window_key)
        .and_then(|w| w.sub.rich_editor.active.as_ref())
        .map(|draft| {
            let idx = draft.block_index + 1;
            match &draft.kind {
                RichDraftKind::Math { source, .. } => ExportJob::Math(idx, source.text.to_string()),
                RichDraftKind::Mermaid { source, .. } => {
                    ExportJob::Mermaid(idx, source.text.to_string())
                }
                RichDraftKind::Code {
                    language, source, ..
                } => ExportJob::Code(idx, language.text.to_string(), source.text.to_string()),
                RichDraftKind::Image(img) => {
                    ExportJob::Image(draft.doc_id, img.destination.text.trim().to_owned())
                }
            }
        })
    else {
        return;
    };
    match job {
        ExportJob::Math(idx, src) => match render_math_svg(&src, true, 18.0, theme.ink) {
            Ok(svg) => crate::native_export::export_svg_file(
                svg,
                format!("formula-{idx}.svg"),
                window_key.to_owned(),
                tx,
            ),
            Err(err) => state.toast_warning(window_key, err.to_string(), tx),
        },
        ExportJob::Mermaid(idx, src) => match render_mermaid_svg(&src, theme) {
            Ok(svg) => crate::native_export::export_svg_file(
                svg,
                format!("diagram-{idx}.svg"),
                window_key.to_owned(),
                tx,
            ),
            Err(err) => state.toast_warning(window_key, err, tx),
        },
        ExportJob::Code(idx, lang, src) => {
            let ext = code_language_extension(&lang);
            crate::native_export::export_text_file(
                src,
                format!("snippet-{idx}.{ext}"),
                ext.to_owned(),
                window_key.to_owned(),
                tx,
            );
        }
        ExportJob::Image(doc_id, dest) => {
            let resolved = state.workspace.document_path(doc_id).and_then(|doc_path| {
                let rel = crate::rich_islands::local_destination(&dest)?;
                state
                    .workspace
                    .media_files(doc_path)
                    .resolve_local_preview(rel)
            });
            if let Some(abs) = resolved {
                let name = abs
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("image.png")
                    .to_owned();
                crate::native_export::export_local_file_copy(
                    state,
                    abs,
                    name,
                    window_key.to_owned(),
                    tx,
                );
            } else {
                state.toast_warning(window_key, tr("editor.export_image"), tx);
            }
        }
    }
}
