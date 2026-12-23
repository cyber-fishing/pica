//! Rune-native rich clipboard (`text/plain` + `text/html` + image) for Pica.
//!
//! Uses Rune's built-in [`ClipboardContent`] directly so rich copy/paste works
//! identically across native desktop platforms and deterministic headless tests
//! without external clipboard crates or test metadata hacks.

use pica_buffer::TextSource;
use pica_editor::{DocumentSession, PaneState, ProjectionPolicy, commands};
use rune::{ClipboardContent, Tx};

/// Copies the active selection(s) as exact Markdown (`text/plain`) plus rendered
/// HTML (`text/html`, via `pica-markdown::render_html`) for Markdown documents.
pub(crate) fn copy_selection(
    document: &DocumentSession,
    pane: &PaneState,
    is_markdown: bool,
    tx: &mut Tx,
) -> Option<String> {
    let plain = selected_plain_text(document, pane)?;
    if is_markdown {
        let html = render_selection_html(document, &plain);
        let mut content = ClipboardContent::new(plain.clone());
        if !html.is_empty() {
            content = content.with_html(html);
        }
        tx.copy_rich(content);
    } else {
        tx.copy(plain.clone());
    }
    Some(plain)
}

/// Concatenates non-empty selection ranges separated by `\n`, matching GPUI.
#[must_use]
pub(crate) fn selected_plain_text(document: &DocumentSession, pane: &PaneState) -> Option<String> {
    let mut parts = Vec::new();
    for selection in pane.selections().iter() {
        let range = selection.range();
        if !range.is_empty() {
            parts.push(document.text().slice(range).into_owned());
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("\n"))
}

/// Renders Markdown selection text to semantic HTML through `pica-markdown`
/// (the single parser across the entire product).
#[must_use]
pub(crate) fn render_selection_html(document: &DocumentSession, markdown: &str) -> String {
    let parsed = pica_markdown::SyntaxTree::parse(markdown, document.syntax().dialect());
    pica_markdown::render_html(&parsed, markdown, pica_markdown::HtmlOptions::default())
}

/// Result of resolving a [`ClipboardContent`] paste against an editor pane.
#[derive(Debug)]
pub(crate) enum PasteOutcome {
    /// Committed transaction ready to apply to the document.
    Transaction {
        /// The transaction produced by `pica-editor::commands`.
        transaction: pica_buffer::Transaction,
        /// Optional non-fatal warning (e.g. HTML conversion fell back to plain text).
        warning: Option<String>,
    },
    /// Encoded PNG image bytes to import through `AssetStore` when `note_media` is enabled.
    ImportImagePng(Vec<u8>),
    /// Nothing pasteable in the clipboard content.
    Empty,
}

/// Resolves a verbatim plain-text paste (`Cmd/Ctrl+Shift+V`), bypassing HTML
/// conversion, clipboard images, and plain-text LaTeX/TUI normalization.
#[must_use]
pub(crate) fn resolve_plain_paste(
    document: &DocumentSession,
    pane: &PaneState,
    content: &ClipboardContent,
) -> PasteOutcome {
    let plain = content.text();
    if !plain.is_empty()
        && let Some(transaction) = commands::paste_plain_raw(document, pane, plain)
    {
        return PasteOutcome::Transaction {
            transaction,
            warning: None,
        };
    }
    PasteOutcome::Empty
}

/// Imports clipboard PNG bytes into managed workspace media, or shows a hint in single-file mode.
pub(crate) fn handle_pasted_png(
    state: &mut crate::state::WindowViewMut<'_>,
    png_bytes: Vec<u8>,
    tx: &mut Tx,
) {
    let (Some(doc_id), Some(doc_path)) = (
        state.active_document(),
        state
            .active_document()
            .and_then(|id| state.workspace.document_path(id).cloned()),
    ) else {
        return;
    };
    let Some(pane_id) = state.window.active_pane_id(doc_id) else {
        return;
    };
    if matches!(
        state.window.sub.session_mode,
        crate::workbench_host::WindowSessionMode::SingleFile { .. }
    ) {
        state.window.sub.toasts.push_info(
            crate::i18n::tr("shell.single_file_paste_media_hint"),
            tx.clock(),
            Some(tx),
        );
        return;
    }
    let applied = state.window.settings_panel.applied_settings();
    if applied
        .plugins
        .enabled(pica_workbench::plugins::ids::NOTE_MEDIA)
        && let Some(track) = state.workspace.document_mut(doc_id).and_then(|doc| {
            let sel = doc.pane(pane_id)?.selections().clone();
            Some(doc.track(sel))
        })
        && let Err(err) = state.window.sub.media_import.import_png_bytes(
            state.workspace,
            doc_id,
            pane_id,
            doc_path,
            pica_workspace::MANAGED_MEDIA_DIR,
            track,
            png_bytes,
        )
    {
        state
            .window
            .sub
            .toasts
            .push_error(err.to_string(), tx.clock(), Some(tx));
    }
}

/// Resolves paste priority matching GPUI:
/// 1. Encoded clipboard image (Markdown + `note_media` enabled)
/// 2. HTML clipboard content in `LiveWysiwyg` mode -> `commands::paste_html`
/// 3. Plain text fallback -> `commands::paste`
#[must_use]
pub(crate) fn resolve_paste(
    document: &DocumentSession,
    pane: &PaneState,
    policy: ProjectionPolicy,
    is_markdown: bool,
    note_media_enabled: bool,
    content: &ClipboardContent,
) -> PasteOutcome {
    if is_markdown
        && note_media_enabled
        && let Some(image) = content.image()
    {
        return PasteOutcome::ImportImagePng(image.png().to_vec());
    }

    let plain = content.text();
    let trimmed = plain.trim();
    if is_markdown
        && !trimmed.is_empty()
        && !trimmed.contains(['\n', '\r'])
        && pane.selections().selections().len() == 1
        && !pane.selections().primary().is_empty()
        && url::Url::parse(trimmed).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
        && let Some(transaction) = commands::insert_link(document, pane, trimmed)
    {
        return PasteOutcome::Transaction {
            transaction,
            warning: None,
        };
    }

    if is_markdown
        && policy == ProjectionPolicy::LiveWysiwyg
        && let Some(html) = content.html().filter(|s| !s.trim().is_empty())
    {
        match commands::paste_html(document, pane, html) {
            Ok(Some(transaction)) => {
                return PasteOutcome::Transaction {
                    transaction,
                    warning: None,
                };
            }
            Ok(None) => {}
            Err(error) => {
                let plain = content.text();
                if !plain.is_empty()
                    && let Some(transaction) = commands::paste(document, pane, plain)
                {
                    return PasteOutcome::Transaction {
                        transaction,
                        warning: Some(format!("HTML paste fell back to plain text: {error}")),
                    };
                }
            }
        }
    }

    let plain = content.text();
    if !plain.is_empty()
        && let Some(transaction) = commands::paste(document, pane, plain)
    {
        return PasteOutcome::Transaction {
            transaction,
            warning: None,
        };
    }

    PasteOutcome::Empty
}

#[cfg(test)]
mod tests {
    use pica_buffer::{BufferMetadata, BufferOffset, Rope, Selection, SelectionSet};
    use pica_workspace::WorkspaceConfig;

    use super::*;

    fn session(source: &str) -> (DocumentSession, pica_editor::PaneId) {
        let mut doc = DocumentSession::new(
            Rope::from(source),
            BufferMetadata::default(),
            WorkspaceConfig::default().dialect,
        );
        let pane = doc.attach_pane();
        (doc, pane)
    }

    #[test]
    fn renders_html_through_pica_markdown_and_resolves_live_html_paste() {
        let (mut doc, pane_id) = session("hello ");
        doc.pane_mut(pane_id)
            .expect("pane")
            .set_selections(SelectionSet::single(Selection::caret(BufferOffset::new(6))));
        let html = render_selection_html(&doc, "**世界 🙂**");
        assert!(html.contains("<strong>世界 🙂</strong>"));

        let clip = ClipboardContent::new("世界 🙂").with_html(html);
        let pane = doc.pane(pane_id).expect("pane");
        match resolve_paste(&doc, pane, ProjectionPolicy::LiveWysiwyg, true, true, &clip) {
            PasteOutcome::Transaction {
                transaction,
                warning,
            } => {
                assert!(warning.is_none());
                assert!(
                    transaction
                        .edits
                        .iter()
                        .any(|e| e.replacement.contains("**世界 🙂**"))
                );
            }
            other => panic!("expected HTML transaction, got {other:?}"),
        }
    }

    #[test]
    fn raw_source_prefers_plain_text_over_html() {
        let (doc, pane_id) = session("");
        let pane = doc.pane(pane_id).expect("pane");
        let clip = ClipboardContent::new("plain").with_html("<strong>bold</strong>");
        match resolve_paste(&doc, pane, ProjectionPolicy::RawSource, true, true, &clip) {
            PasteOutcome::Transaction { transaction, .. } => {
                assert_eq!(transaction.edits[0].replacement, "plain");
            }
            other => panic!("expected plain transaction, got {other:?}"),
        }
    }

    #[test]
    fn plain_paste_bypasses_html_and_latex_normalization() {
        let (doc, pane_id) = session("");
        let pane = doc.pane(pane_id).expect("pane");
        let clip = ClipboardContent::new("\\(x_1\\)").with_html("<strong>bold</strong>");
        match resolve_plain_paste(&doc, pane, &clip) {
            PasteOutcome::Transaction { transaction, .. } => {
                assert_eq!(transaction.edits[0].replacement, "\\(x_1\\)");
            }
            other => panic!("expected raw plain transaction, got {other:?}"),
        }
    }

    #[test]
    fn pasting_url_onto_selected_text_wraps_as_markdown_link() {
        let (mut doc, pane_id) = session("查看 排版文档 🙂 详情\n");
        let start = "查看 ".len();
        let end = start + "排版文档 🙂".len();
        doc.pane_mut(pane_id)
            .expect("pane")
            .set_selections(SelectionSet::single(Selection::new(
                BufferOffset::new(start),
                BufferOffset::new(end),
            )));
        let clip = ClipboardContent::new("https://example.com/docs");
        let pane = doc.pane(pane_id).expect("pane");
        match resolve_paste(&doc, pane, ProjectionPolicy::LiveWysiwyg, true, true, &clip) {
            PasteOutcome::Transaction { transaction, .. } => {
                doc.commit(
                    Some(pane_id),
                    &transaction,
                    None,
                    pica_buffer::Timestamp::from_millis(0),
                )
                .expect("commit");
                assert_eq!(
                    doc.text().to_string(),
                    "查看 [排版文档 🙂](https://example.com/docs) 详情\n"
                );
            }
            other => panic!("expected URL-wrap link transaction, got {other:?}"),
        }
    }
}
