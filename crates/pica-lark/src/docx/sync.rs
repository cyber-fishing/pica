//! Pull/merge planning for a linked online document and its application as one
//! editor transaction. Revisions, not text, tell whether the remote moved.

use pica_buffer::Timestamp;
use pica_editor::DocumentSession;

use super::import::render;
use super::link::note_directory;
use super::localize::{ImportProgress, MediaLimits, MediaReport, MediaSink};
use super::transport::{DocSource, DocxTransport};
use crate::error::LarkError;
use crate::merge::{MergeConflict, SyncDecision, decide};
use crate::plan::{LocalSnapshot, PullKind};
use crate::process::CancelToken;
use crate::session::commit_full_text;
use crate::store::{SyncRecord, SyncStore};
use crate::types::{BaseSnapshot, LinkId, RemoteVersion};

/// Result of comparing Base, the note and the online document.
#[derive(Clone, Debug)]
pub enum DocxPlan {
    /// Nothing differs.
    UpToDate,
    /// Only the note changed; a push needs its own confirmation.
    LocalChanges,
    /// The document changed (alone, merged, or to the same text) and the
    /// result can be applied locally.
    Pull(Box<DocxPull>),
    /// Both sides edited the same lines; the user must decide.
    Conflict(Box<DocxConflict>),
    /// Text or merge size exceeds a hard budget.
    ResourceLimit(&'static str),
    /// The link no longer matches the document.
    RelinkRequired(&'static str),
}

/// A reviewed candidate for one local transaction and Base advance.
#[derive(Clone, Debug)]
pub struct DocxPull {
    /// Link to advance.
    pub link_id: LinkId,
    /// Document used for the re-check.
    pub source: DocSource,
    /// Frozen note text the plan was made against.
    pub local: LocalSnapshot,
    /// Previous common text.
    pub base: BaseSnapshot,
    /// Revision the remote text belongs to.
    pub remote_revision: RemoteVersion,
    /// Remote text in the local representation (media already localized).
    pub remote_text: String,
    /// Text the note will have afterwards.
    pub result: String,
    /// Pull, merge or convergence.
    pub kind: PullKind,
    /// What happened to media while rendering the remote.
    pub media: MediaReport,
}

/// Both sides changed overlapping lines.
#[derive(Clone, Debug)]
pub struct DocxConflict {
    /// Link to advance once the user decided.
    pub link_id: LinkId,
    /// Document used for the re-check.
    pub source: DocSource,
    /// Frozen note text.
    pub local: LocalSnapshot,
    /// Common ancestor.
    pub base: BaseSnapshot,
    /// Remote text in the local representation.
    pub remote_text: String,
    /// Remote revision.
    pub remote_revision: RemoteVersion,
    /// Overlapping regions.
    pub conflicts: Vec<MergeConflict>,
}

/// Everything a status check or sync needs besides the record.
pub struct SyncContext<'a> {
    /// Transport to the document.
    pub transport: &'a mut dyn DocxTransport,
    /// Media store of the workspace.
    pub sink: &'a mut dyn MediaSink,
    /// Download budgets.
    pub limits: MediaLimits,
    /// Cancellation.
    pub cancel: &'a CancelToken,
}

/// Compares the note with the online document. Downloads media only when the
/// remote revision differs from Base.
pub fn plan_docx_sync(
    record: &SyncRecord,
    local: LocalSnapshot,
    context: &mut SyncContext<'_>,
    progress: &mut dyn FnMut(ImportProgress),
) -> Result<DocxPlan, LarkError> {
    record.validate_current_location()?;
    local.validate()?;
    let source = record.docx_source()?;
    if context.transport.current_account(context.cancel)? != record.account {
        return Err(LarkError::AccountMismatch);
    }
    let raw = context.transport.fetch_doc(&source, None, context.cancel)?;
    if raw.document_id != record.file_token {
        return Ok(DocxPlan::RelinkRequired("the document identity changed"));
    }
    let moved = raw.revision != record.base.remote_version;
    let (remote_text, media) = if moved {
        let note_dir = note_directory(&record.workspace_root, &record.local_path)
            .ok_or(LarkError::InvalidInput("the note is outside its workspace"))?;
        let rendered = render(
            context.transport,
            context.sink,
            &raw,
            &note_dir,
            context.limits,
            progress,
            context.cancel,
        )?;
        (rendered.text, rendered.report)
    } else {
        (record.base.content.clone(), MediaReport::default())
    };
    let local_text = local.rope.to_string();
    let pull = |result: String, kind: PullKind| {
        DocxPlan::Pull(Box::new(DocxPull {
            link_id: record.id.clone(),
            source: source.clone(),
            local: local.clone(),
            base: record.base.clone(),
            remote_revision: raw.revision.clone(),
            remote_text: remote_text.clone(),
            result,
            kind,
            media: media.clone(),
        }))
    };
    Ok(
        match decide(&record.base.content, &local_text, &remote_text) {
            SyncDecision::UpToDate if moved => pull(local_text, PullKind::Converged),
            SyncDecision::UpToDate => DocxPlan::UpToDate,
            SyncDecision::PushRequired if moved => pull(local_text, PullKind::Merge),
            SyncDecision::PushRequired => DocxPlan::LocalChanges,
            SyncDecision::PullRequired => pull(remote_text.clone(), PullKind::Pull),
            SyncDecision::MergeRequired(result) => pull(result, PullKind::Merge),
            SyncDecision::Converged => pull(local_text, PullKind::Converged),
            SyncDecision::Conflict(conflicts) => DocxPlan::Conflict(Box::new(DocxConflict {
                link_id: record.id.clone(),
                source: source.clone(),
                local,
                base: record.base.clone(),
                remote_text,
                remote_revision: raw.revision,
                conflicts,
            })),
            SyncDecision::ResourceLimit(reason) => DocxPlan::ResourceLimit(reason),
            SyncDecision::RelinkRequired(reason) => DocxPlan::RelinkRequired(reason),
        },
    )
}

/// The whole-file resolution of a conflict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keep {
    /// Keep the note as it is; the next sync offers to push it.
    Local,
    /// Replace the note with the document's text.
    Remote,
}

impl DocxConflict {
    /// Turns the user's whole-file choice into an applicable pull. Nothing is
    /// decided for the user: both ways keep the other side recoverable (the
    /// remote in the document, the local text through Undo).
    #[must_use]
    pub fn resolve(&self, keep: Keep) -> DocxPull {
        let (result, kind) = match keep {
            Keep::Local => (self.local.rope.to_string(), PullKind::Merge),
            Keep::Remote => (self.remote_text.clone(), PullKind::Pull),
        };
        DocxPull {
            link_id: self.link_id.clone(),
            source: self.source.clone(),
            local: self.local.clone(),
            base: self.base.clone(),
            remote_revision: self.remote_revision.clone(),
            remote_text: self.remote_text.clone(),
            result,
            kind,
            media: MediaReport::default(),
        }
    }
}

impl DocxPull {
    /// Confirms the document has not moved since planning. Run it in the
    /// background just before applying.
    pub fn recheck_remote(
        &self,
        transport: &mut dyn DocxTransport,
        cancel: &CancelToken,
    ) -> Result<(), LarkError> {
        let raw = transport.fetch_doc(&self.source, None, cancel)?;
        if raw.revision == self.remote_revision {
            Ok(())
        } else {
            Err(LarkError::RemoteChanged)
        }
    }

    /// Applies the approved result as one undoable transaction and advances
    /// Base. Never touches the disk or the saved revision.
    pub fn apply(
        &self,
        session: &mut DocumentSession,
        store: &SyncStore,
        at: Timestamp,
    ) -> Result<SyncRecord, LarkError> {
        self.local.verify_current(session)?;
        let stored = store.load(&self.link_id)?;
        if stored.base != self.base {
            return Err(LarkError::StalePlan);
        }
        stored.validate_current_location()?;
        if self.kind != PullKind::Converged && session.text() != self.result.as_str() {
            commit_full_text(session, &self.result, self.local.revision, at)?;
        } else if session.text() != self.result.as_str() {
            return Err(LarkError::StalePlan);
        }
        let revision = session.revision();
        let mut record = stored.clone();
        let persist = if self.kind == PullKind::Merge {
            record.advance_merged_base(
                self.remote_text.clone(),
                &self.result,
                self.remote_revision.clone(),
                Some(revision.get()),
            )
        } else {
            record.advance_base(
                self.result.clone(),
                self.remote_revision.clone(),
                Some(revision.get()),
            )
        }
        .and_then(|()| store.compare_and_save(&stored, &record));
        persist.map_err(|source| LarkError::BasePersist { revision, source })?;
        Ok(record)
    }
}
