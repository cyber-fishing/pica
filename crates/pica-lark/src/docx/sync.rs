//! Pull/merge planning for a linked online document and its application as one
//! editor transaction. Revisions, not text, tell whether the remote moved.

use pica_buffer::Timestamp;
use pica_editor::DocumentSession;

use super::localize::{ImportProgress, MediaLimits, MediaReport, MediaSink};
use super::rendering::render_for;
use super::transport::{DocSource, DocxTransport};
use crate::error::LarkError;
use crate::merge::{SyncDecision, decide};
use crate::plan::{LocalSnapshot, PullKind};
use crate::process::CancelToken;
use crate::recovery::{Outcome, RecoveryTarget};
use crate::resolve::{Blocks, ConflictBlock, Keep, conflict_blocks};
use crate::session::commit_full_text;
use crate::store::{RecoveryReason, SyncRecord, SyncStore};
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
    /// Both sides edited the same lines; the user must decide per block.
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
    /// The pull this conflict becomes once decided.
    pub pull: DocxPull,
    /// The regions both sides changed, in document order.
    pub blocks: Vec<ConflictBlock>,
    merge: Blocks,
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
    let local_text = local.rope.to_string();
    let (remote_text, media) = if moved {
        render_for(record, &raw, &local_text, context, progress)?
    } else {
        (record.base.content.clone(), MediaReport::default())
    };
    let candidate = DocxPull {
        link_id: record.id.clone(),
        source,
        local,
        base: record.base.clone(),
        remote_revision: raw.revision,
        remote_text,
        result: String::new(),
        kind: PullKind::Pull,
        media,
    };
    let pull = |result: String, kind: PullKind| {
        DocxPlan::Pull(Box::new(DocxPull {
            result,
            kind,
            ..candidate.clone()
        }))
    };
    let remote = candidate.remote_text.as_str();
    Ok(match decide(&record.base.content, &local_text, remote) {
        SyncDecision::UpToDate if moved => pull(local_text, PullKind::Converged),
        SyncDecision::UpToDate => DocxPlan::UpToDate,
        SyncDecision::PushRequired if moved => pull(local_text, PullKind::Merge),
        SyncDecision::PushRequired => DocxPlan::LocalChanges,
        SyncDecision::PullRequired => pull(remote.to_owned(), PullKind::Pull),
        SyncDecision::MergeRequired(result) => pull(result, PullKind::Merge),
        SyncDecision::Converged => pull(local_text, PullKind::Converged),
        SyncDecision::Conflict(_) => {
            match conflict_blocks(&record.base.content, &local_text, remote) {
                Some(merge) => DocxPlan::Conflict(Box::new(DocxConflict {
                    blocks: merge.blocks.clone(),
                    merge,
                    pull: candidate,
                })),
                None => DocxPlan::ResourceLimit("merge input exceeds the line or hunk budget"),
            }
        }
        SyncDecision::ResourceLimit(reason) => DocxPlan::ResourceLimit(reason),
        SyncDecision::RelinkRequired(reason) => DocxPlan::RelinkRequired(reason),
    })
}

impl DocxConflict {
    /// Turns one choice per block into an applicable merge. Every edit only
    /// one side made is kept whatever the choices; the note's previous text
    /// is retained as a recovery copy when the pull is applied.
    pub fn resolve(&self, choices: &[Keep]) -> Result<DocxPull, LarkError> {
        let result =
            self.merge
                .resolve(&self.pull.base.content, choices)
                .ok_or(LarkError::InvalidInput(
                    "one choice per conflict block is required",
                ))?;
        Ok(DocxPull {
            result,
            kind: PullKind::Merge,
            ..self.pull.clone()
        })
    }
}

impl DocxPull {
    /// After a write, Base holds Feishu's rendering of it. When that differs
    /// from the note, this is the pull that brings the note to it.
    pub(super) fn to_rendering(
        record: &SyncRecord,
        source: &DocSource,
        local: &LocalSnapshot,
        media: MediaReport,
    ) -> Option<Self> {
        let rendered = &record.base.content;
        (local.rope != rendered.as_str()).then(|| Self {
            link_id: record.id.clone(),
            source: source.clone(),
            local: local.clone(),
            base: record.base.clone(),
            remote_revision: record.base.remote_version.clone(),
            remote_text: rendered.clone(),
            result: rendered.clone(),
            kind: PullKind::Pull,
            media,
        })
    }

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
    /// Base. A copy of the note's text is retained in the private recovery
    /// store first. Never touches the disk or the saved revision.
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
            self.retain_local(&stored, store)?;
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

    fn retain_local(&self, record: &SyncRecord, store: &SyncStore) -> Result<(), LarkError> {
        let target = RecoveryTarget {
            link_id: &record.id,
            account: &record.account,
            file_token: &record.file_token,
            base_version: Some(&self.base.remote_version),
        };
        let outcome = Outcome::reason(RecoveryReason::BeforePull);
        target.retain(store, self.local.rope.to_string(), outcome)
    }
}
