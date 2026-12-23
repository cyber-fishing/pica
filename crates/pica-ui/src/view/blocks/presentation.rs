//! Presentation changes belong to the document revision whose controls were drawn.
use std::ops::Range;

use pica_buffer::{BufferOffset, Revision};
use pica_workspace::{DocumentId, SidecarError};
use rune::Tx;

use crate::i18n::tr;
use crate::sidecar_host::{SidecarDocRef, SidecarHost};
use crate::state::{WindowHost as _, WorkbenchState};

use super::containers::toggle_doc_block_flag;

/// Reading and writing presentation must have the same failure semantics.
/// A failed write must not shadow the disk value with a window-local toggle.
pub(in crate::view) fn write_presentation(
    host: &mut WorkbenchState,
    window: &str,
    id: DocumentId,
    tx: &mut Tx,
    write: impl FnOnce(&mut SidecarHost, SidecarDocRef<'_>) -> Result<(), SidecarError>,
) {
    if !host.is_workspace_session(window) {
        return;
    }
    let Some(mut ctx) = host.window_ctx(window) else {
        return;
    };
    let (Some(path), Some(doc)) = (ctx.workspace.document_path(id), ctx.workspace.document(id))
    else {
        return;
    };
    let target = SidecarDocRef {
        doc_id: id,
        doc_rel: path.as_str(),
        doc,
    };
    if let Err(e) = write(&mut ctx.window.sub.sidecar, target) {
        let message = match e {
            SidecarError::InvalidData { .. } => tr("comments.presentation_error"),
            _ => tr("comments.presentation_save_error"),
        };
        ctx.toast_error(message, tx.clock(), Some(tx));
    }
}

#[derive(Clone)]
pub(in crate::view) struct BlockControl {
    pub id: DocumentId,
    pub revision: Revision,
    pub fold_key: Option<String>,
}

pub(in crate::view) enum DisplayChange {
    CodeWrap(bool, usize),
    CodeFold(bool, usize),
    Callout(bool),
    Custom(bool),
    HeadingSection {
        collapsed: bool,
        body_range: Range<BufferOffset>,
        heading_end: BufferOffset,
    },
}

impl BlockControl {
    pub(in crate::view) fn apply(
        &self,
        host: &mut WorkbenchState,
        window: &str,
        block: usize,
        change: DisplayChange,
        tx: &mut Tx,
    ) {
        if host.active_doc_id(window) != Some(self.id)
            || !host
                .workspace
                .document(self.id)
                .is_some_and(|doc| doc.revision() == self.revision)
        {
            return;
        }
        // When collapsing a heading section whose body currently contains the
        // caret or selection, snap the caret cleanly to the end of the heading
        // line so auto-peek never blocks an explicit collapse click.
        if let DisplayChange::HeadingSection {
            collapsed: true,
            ref body_range,
            heading_end,
        } = change
            && !body_range.is_empty()
        {
            let body_r = body_range.clone();
            let _ = host.route(window, |w| {
                let inside = w.document_and_pane(self.id).is_some_and(|(_, pane)| {
                    let sel = pane.selections().primary();
                    let range = sel.range();
                    (sel.head >= body_r.start && sel.head < body_r.end)
                        || (!range.is_empty()
                            && range.start < body_r.end
                            && range.end > body_r.start)
                });
                if inside {
                    w.select_buffer_range(heading_end..heading_end, false);
                }
            });
        }
        if let Some(key) = self.fold_key.as_deref()
            && host.is_workspace_session(window)
        {
            let (wrap, fold) = match change {
                DisplayChange::CodeWrap(v, _) => (Some(v), None),
                DisplayChange::CodeFold(v, _)
                | DisplayChange::Callout(v)
                | DisplayChange::Custom(v)
                | DisplayChange::HeadingSection { collapsed: v, .. } => (None, Some(v)),
            };
            write_presentation(host, window, self.id, tx, |sidecar, target| {
                sidecar.set_block_overlay(target, key, wrap, fold)
            });
            return;
        }
        // Standalone files and non-persistable blocks have window-local state.
        if let Some(w) = host.windows.get_mut(window) {
            let (flags, value, relative) = match change {
                DisplayChange::CodeWrap(value, relative) => {
                    (&mut w.sub.ephemeral_code_wrap, value, relative)
                }
                DisplayChange::CodeFold(value, relative) => {
                    (&mut w.sub.ephemeral_folded_code, value, relative)
                }
                DisplayChange::Callout(_) => {
                    return toggle_doc_block_flag(&mut w.sub.toggled_callouts, self.id, block);
                }
                DisplayChange::Custom(_) => {
                    return toggle_doc_block_flag(&mut w.sub.toggled_custom_blocks, self.id, block);
                }
                DisplayChange::HeadingSection { .. } => {
                    return toggle_doc_block_flag(
                        &mut w.sub.toggled_heading_sections,
                        self.id,
                        block,
                    );
                }
            };
            let key = (self.id, (block, relative));
            if value {
                flags.insert(key);
            } else {
                flags.remove(&key);
            }
        }
    }
}
