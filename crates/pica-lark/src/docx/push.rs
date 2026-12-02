//! Overwriting a linked online document. Pushing is never silent: the plan
//! lists the content at risk, the user must acknowledge exactly those classes,
//! and the write is locked to the revision the link is based on. Afterwards
//! the document is fetched again: Base becomes Feishu's own rendering of what
//! was written, so the next sync compares like with like.

use sha2::{Digest, Sha256};

use super::localize::MediaReport;
use super::loss::{Losses, RichKind, RichLoss, detect_losses};
use super::rendering::render_for;
use super::sync::{DocxPull, SyncContext};
use super::transport::{DocSource, DocxTransport, StagedMedia};
use super::upload::{LocalMediaResolver, Upload, compose_upload};
use crate::error::LarkError;
use crate::plan::LocalSnapshot;
use crate::process::CancelToken;
use crate::recovery::{Outcome, RecoveryTarget};
use crate::store::{RecoveryReason, SyncRecord, SyncStore};
use crate::types::{AccountId, ContentHash, FileToken, LinkId, RemoteVersion};

/// A reviewed overwrite waiting for the user's confirmation.
#[derive(Clone, Debug)]
pub struct DocxPush {
    /// Link whose Base advances on success.
    pub link_id: LinkId,
    /// Expected verified account.
    pub account: AccountId,
    /// Target document.
    pub document: FileToken,
    /// Frozen note text.
    pub local: LocalSnapshot,
    /// Revision the write is locked to; equals the link's Base revision.
    pub base_revision: RemoteVersion,
    /// What will be sent, including each uploaded and refused file.
    pub upload: Upload,
    /// Content an overwrite puts at risk.
    pub losses: Vec<RichLoss>,
    record: SyncRecord,
    source: DocSource,
    plan_hash: ContentHash,
}

/// Proof that the user acknowledged every class of content at risk.
#[derive(Debug)]
pub struct OverwriteApproval(ContentHash);

/// A verified create or overwrite.
#[derive(Clone, Debug)]
pub struct WriteOutcome {
    /// The link with Base at the written revision.
    pub record: SyncRecord,
    /// When Feishu's rendering of the written text differs from the note,
    /// the pull that brings the note to it (for the user to review).
    pub follow_up: Option<DocxPull>,
}

impl DocxPush {
    /// Records the user's confirmation. `acknowledged` must include every
    /// class in [`DocxPush::losses`].
    pub fn approve(&self, acknowledged: &[RichKind]) -> Result<OverwriteApproval, LarkError> {
        if self
            .losses
            .iter()
            .all(|loss| acknowledged.contains(&loss.kind))
        {
            Ok(OverwriteApproval(self.plan_hash.clone()))
        } else {
            Err(LarkError::WrongPlan)
        }
    }

    /// Fails when the note changed since planning. Call on the thread that
    /// owns the session, immediately before starting [`DocxPush::execute`].
    pub fn verify_local(&self, session: &pica_editor::DocumentSession) -> Result<(), LarkError> {
        self.local.verify_current(session)
    }

    /// Writes the document, verifies the written revision is the latest and
    /// directly follows Base (the write was locked to it), and advances Base
    /// to Feishu's rendering of it.
    pub fn execute(
        &self,
        approval: &OverwriteApproval,
        context: &mut SyncContext<'_>,
        store: &SyncStore,
    ) -> Result<WriteOutcome, LarkError> {
        if approval.0 != self.plan_hash {
            return Err(LarkError::WrongPlan);
        }
        let record = store.load(&self.link_id)?;
        if record != self.record {
            return Err(LarkError::StalePlan);
        }
        record.validate_current_location()?;
        let (transport, cancel) = (&mut *context.transport, context.cancel);
        if transport.current_account(cancel)? != self.account {
            return Err(LarkError::AccountMismatch);
        }
        self.expect_revision(transport, &self.base_revision, cancel)
            .map_err(|_| LarkError::RemoteChanged)?;
        let content = self.upload.with_title();
        let staged = &self.upload.staged;
        let receipt = match transport.overwrite_doc(
            &self.document,
            &self.base_revision,
            &content,
            staged,
            cancel,
        ) {
            Ok(receipt) => receipt,
            Err(error) => return Err(self.write_failed(transport, store, error, cancel)),
        };
        let advanced = revision_number(&receipt.revision)? > revision_number(&self.base_revision)?;
        let latest = self.expect_revision(transport, &receipt.revision, cancel);
        let raw = match latest {
            Ok(raw) if advanced => raw,
            _ => {
                return Err(self.unverified(
                    store,
                    Some(receipt.revision),
                    RecoveryReason::VersionMismatch,
                ));
            }
        };
        let local = self.local.rope.to_string();
        let (rendered, media) =
            render_for(&record, &raw, &local, context, &mut |_| {}).map_err(|_| {
                self.unverified(
                    store,
                    Some(raw.revision.clone()),
                    RecoveryReason::SnapshotUnavailable,
                )
            })?;
        self.advance(record, store, rendered, raw.revision, media)
    }

    fn advance(
        &self,
        record: SyncRecord,
        store: &SyncStore,
        rendered: String,
        revision: RemoteVersion,
        media: MediaReport,
    ) -> Result<WriteOutcome, LarkError> {
        let local = self.local.rope.to_string();
        let mut updated = record.clone();
        updated
            .advance_merged_base(
                rendered,
                &local,
                revision.clone(),
                Some(self.local.revision.get()),
            )
            .and_then(|()| store.compare_and_save(&record, &updated))
            .map_err(|source| {
                let _ = self.unverified(store, Some(revision.clone()), RecoveryReason::BasePersist);
                LarkError::from(source)
            })?;
        let follow_up = DocxPull::to_rendering(&updated, &self.source, &self.local, media);
        Ok(WriteOutcome {
            record: updated,
            follow_up,
        })
    }

    /// The latest revision must be `expected` and belong to the document.
    fn expect_revision(
        &self,
        transport: &mut dyn DocxTransport,
        expected: &RemoteVersion,
        cancel: &CancelToken,
    ) -> Result<super::transport::RawDoc, LarkError> {
        let raw = transport.fetch_doc(&self.source, None, cancel)?;
        if raw.document_id == self.document && raw.revision == *expected {
            Ok(raw)
        } else {
            Err(LarkError::RemoteChanged)
        }
    }

    /// A failed write: if the document still sits at Base nothing was
    /// written and the error stands; otherwise the outcome is unknown and the
    /// note's text is retained.
    fn write_failed(
        &self,
        transport: &mut dyn DocxTransport,
        store: &SyncStore,
        error: LarkError,
        cancel: &CancelToken,
    ) -> LarkError {
        match self.expect_revision(transport, &self.base_revision, cancel) {
            Ok(_) => error,
            Err(_) => self.unverified(store, None, RecoveryReason::Transport),
        }
    }

    fn unverified(
        &self,
        store: &SyncStore,
        receipt_version: Option<RemoteVersion>,
        reason: RecoveryReason,
    ) -> LarkError {
        let target = RecoveryTarget {
            link_id: &self.link_id,
            account: &self.account,
            file_token: &self.document,
            base_version: Some(&self.base_revision),
        };
        let outcome = Outcome {
            receipt_version,
            observed: None,
            reason,
        };
        match target.retain(store, self.local.rope.to_string(), outcome) {
            Ok(()) => LarkError::VerificationFailed,
            Err(error) => error,
        }
    }
}

fn revision_number(revision: &RemoteVersion) -> Result<u64, LarkError> {
    revision
        .as_str()
        .parse()
        .map_err(|_| LarkError::InvalidOutput("revision is not a number"))
}

/// Plans an overwrite of the linked document with `local`. Refuses when the
/// document moved past the link's revision: pull first.
pub fn prepare_push(
    record: &SyncRecord,
    local: LocalSnapshot,
    resolver: &dyn LocalMediaResolver,
    transport: &mut dyn DocxTransport,
    cancel: &CancelToken,
) -> Result<DocxPush, LarkError> {
    record.validate_current_location()?;
    local.validate()?;
    let source = record.docx_source()?;
    if transport.current_account(cancel)? != record.account {
        return Err(LarkError::AccountMismatch);
    }
    let raw = transport.fetch_doc(&source, None, cancel)?;
    if raw.document_id != record.file_token {
        return Err(LarkError::UnsupportedRemoteType);
    }
    if raw.revision != record.base.remote_version {
        return Err(LarkError::RemoteChanged);
    }
    let upload = compose_upload(
        &local.rope.to_string(),
        &record.file_name,
        Some(&record.file_token),
        resolver,
    )?;
    let mut losses = Losses::from(detect_losses(&raw));
    losses.add(RichKind::RemoteReference, upload.remote_references);
    let plan_hash = push_hash(record, &local, &upload.staged, &upload.with_title());
    Ok(DocxPush {
        link_id: record.id.clone(),
        account: record.account.clone(),
        document: record.file_token.clone(),
        base_revision: raw.revision.clone(),
        losses: losses.into_vec(),
        local,
        upload,
        record: record.clone(),
        source,
        plan_hash,
    })
}

fn push_hash(
    record: &SyncRecord,
    local: &LocalSnapshot,
    staged: &[StagedMedia],
    content: &str,
) -> ContentHash {
    let mut hasher = Sha256::new();
    for part in [
        record.id.as_str(),
        record.file_token.as_str(),
        record.base.remote_version.as_str(),
        local.content_hash.as_str(),
        content,
    ] {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    for media in staged {
        hasher.update(media.stage_path.as_bytes());
        hasher.update(media.source.as_os_str().as_encoded_bytes());
    }
    ContentHash::from_bytes(&hasher.finalize())
}
