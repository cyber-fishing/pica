//! Overwriting a linked online document. Pushing is never silent: the plan
//! lists the rich content at risk, the user must acknowledge exactly those
//! classes, and the write is locked to the revision the link is based on.

use sha2::{Digest, Sha256};

use super::loss::{RichKind, RichLoss, detect_losses};
use super::transport::{DocxTransport, StagedMedia};
use super::upload::{LocalMediaResolver, Upload, compose_upload};
use crate::error::LarkError;
use crate::plan::LocalSnapshot;
use crate::process::CancelToken;
use crate::store::{RecoveryReason, RecoveryRecord, SyncRecord, SyncStore};
use crate::types::{AccountId, ContentHash, FileToken, LinkId, RemoteVersion};

use super::transport::DocSource;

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
    /// What will be sent.
    pub upload: Upload,
    /// Remote rich content an overwrite puts at risk.
    pub losses: Vec<RichLoss>,
    source: DocSource,
    plan_hash: ContentHash,
}

/// Proof that the user acknowledged every class of content at risk.
#[derive(Debug)]
pub struct OverwriteApproval(ContentHash);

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

    /// Writes the document and advances Base after verifying the new revision.
    pub fn execute(
        &self,
        approval: &OverwriteApproval,
        transport: &mut dyn DocxTransport,
        store: &SyncStore,
        cancel: &CancelToken,
    ) -> Result<SyncRecord, LarkError> {
        if approval.0 != self.plan_hash {
            return Err(LarkError::WrongPlan);
        }
        let record = store.load(&self.link_id)?;
        if record.id != self.link_id
            || record.account != self.account
            || record.file_token != self.document
            || record.base.remote_version != self.base_revision
        {
            return Err(LarkError::StalePlan);
        }
        record.validate_current_location()?;
        if transport.current_account(cancel)? != self.account {
            return Err(LarkError::AccountMismatch);
        }
        let current = transport.fetch_doc(&self.source, None, cancel)?;
        if current.revision != self.base_revision {
            return Err(LarkError::RemoteChanged);
        }
        let receipt = match transport.overwrite_doc(
            &self.document,
            &self.base_revision,
            &self.upload.with_title(),
            &self.upload.staged,
            cancel,
        ) {
            Ok(receipt) => receipt,
            Err(error) => {
                self.retain_recovery(store, None, RecoveryReason::Transport)?;
                return Err(error);
            }
        };
        let advanced = revision_number(&receipt.revision)? > revision_number(&self.base_revision)?;
        let verified = transport.fetch_doc(&self.source, Some(&receipt.revision), cancel);
        if !advanced
            || verified
                .as_ref()
                .map_or(true, |doc| doc.revision != receipt.revision)
        {
            self.retain_recovery(
                store,
                Some(receipt.revision),
                RecoveryReason::VersionMismatch,
            )?;
            return Err(LarkError::VerificationFailed);
        }
        let mut updated = record.clone();
        updated
            .advance_base_from_rope(
                &self.local.rope,
                receipt.revision.clone(),
                Some(self.local.revision.get()),
            )
            .and_then(|()| store.compare_and_save(&record, &updated))
            .map_err(|source| {
                let _ = self.retain_recovery(
                    store,
                    Some(receipt.revision.clone()),
                    RecoveryReason::BasePersist,
                );
                LarkError::from(source)
            })?;
        Ok(updated)
    }

    fn retain_recovery(
        &self,
        store: &SyncStore,
        receipt_version: Option<RemoteVersion>,
        reason: RecoveryReason,
    ) -> Result<(), LarkError> {
        let attempted_content = self.local.rope.to_string();
        store.save_recovery(RecoveryRecord {
            link_id: self.link_id.clone(),
            account: self.account.clone(),
            file_token: self.document.clone(),
            base_version: Some(self.base_revision.clone()),
            attempted_hash: ContentHash::from_bytes(attempted_content.as_bytes()),
            attempted_content,
            receipt_version,
            observed: None,
            reason,
        })?;
        Ok(())
    }
}

pub(super) fn revision_number(revision: &RemoteVersion) -> Result<u64, LarkError> {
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
    let fallback = record.file_name.clone();
    let upload = compose_upload(
        &local.rope.to_string(),
        &fallback,
        Some(&record.file_token),
        resolver,
    )?;
    let plan_hash = push_hash(record, &local, &upload.staged, &upload.with_title());
    Ok(DocxPush {
        link_id: record.id.clone(),
        account: record.account.clone(),
        document: record.file_token.clone(),
        base_revision: raw.revision.clone(),
        losses: detect_losses(&raw),
        local,
        upload,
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
    }
    ContentHash::from_bytes(&hasher.finalize())
}
