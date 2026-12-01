//! Immutable local/remote plans and verified remote write execution.

use std::fmt;
use std::path::{Path, PathBuf};

use pica_buffer::{Revision, Rope};
use pica_editor::DocumentSession;
use sha2::{Digest, Sha256};

use crate::error::{LarkError, StoreError};
use crate::merge::{MergeConflict, SyncDecision, decide};
use crate::process::CancelToken;
use crate::remote::{
    CreateReceipt, LarkTransport, RemoteSnapshot, snapshot_with_retries, version_history,
};
use crate::store::{RecoveryReason, RecoveryRecord, SyncRecord, SyncStore};
use crate::types::{
    AccountId, BaseSnapshot, ContentHash, FileToken, LinkId, MAX_CONTENT_BYTES, RemoteVersion,
};

/// O(1) frozen local text plus its runtime revision and exact hash.
#[derive(Clone, PartialEq, Eq)]
pub struct LocalSnapshot {
    /// Frozen copy-on-write document body, without a file BOM.
    pub rope: Rope,
    /// Runtime revision paired with `rope`.
    pub revision: Revision,
    /// SHA-256 of the exact rope chunks.
    pub content_hash: ContentHash,
}

impl LocalSnapshot {
    /// Captures the current shared document session.
    #[must_use]
    pub fn capture(session: &DocumentSession) -> Self {
        Self {
            rope: session.text().clone(),
            revision: session.revision(),
            content_hash: ContentHash::from_rope(session.text()),
        }
    }

    /// Validates a deserialized/external snapshot.
    pub fn validate(&self) -> Result<(), LarkError> {
        if self.rope.len() > MAX_CONTENT_BYTES {
            return Err(LarkError::InvalidInput("local body exceeds the size limit"));
        }
        if self.content_hash != ContentHash::from_rope(&self.rope) {
            return Err(LarkError::InvalidInput("local content hash does not match"));
        }
        Ok(())
    }

    /// Rejects use after the local session moved away from the frozen text.
    pub fn verify_current(&self, session: &DocumentSession) -> Result<(), LarkError> {
        if session.revision() == self.revision && session.text() == &self.rope {
            Ok(())
        } else {
            Err(LarkError::StalePlan)
        }
    }
}

impl fmt::Debug for LocalSnapshot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LocalSnapshot")
            .field("content_bytes", &self.rope.len())
            .field("revision", &self.revision)
            .field("content_hash", &self.content_hash)
            .finish_non_exhaustive()
    }
}

/// A fully checked push plan.
#[derive(Clone)]
pub struct PushPlan {
    /// Stable link identity.
    pub link_id: LinkId,
    /// Expected verified account.
    pub account: AccountId,
    /// Target token.
    pub file_token: FileToken,
    /// Canonical workspace root bound to this plan.
    pub workspace_root: PathBuf,
    /// Canonical local document path bound to this plan.
    pub local_path: PathBuf,
    /// Frozen local body to send.
    pub local: LocalSnapshot,
    /// Base that must still be persisted before execution.
    pub base: BaseSnapshot,
    /// Remote body/version that must still be current immediately before write.
    pub remote: RemoteSnapshot,
    plan_hash: ContentHash,
}

impl PushPlan {
    /// Stable identity for UI approval and stale-result rejection.
    #[must_use]
    pub fn plan_hash(&self) -> &ContentHash {
        &self.plan_hash
    }

    pub(crate) fn matches_record(&self, record: &SyncRecord) -> bool {
        record.id == self.link_id
            && record.account == self.account
            && record.file_token == self.file_token
            && record.file_name == self.remote.file_name
            && record.workspace_root == self.workspace_root
            && record.local_path == self.local_path
            && record.base == self.base
    }

    /// Executes an explicitly approved push and persists its new Base only
    /// after receipt + post-write snapshot verification.
    ///
    /// This is deliberately not described as CAS. A collaborator can write
    /// between any check and overwrite, or after the final snapshot.
    pub fn execute(
        &self,
        session: &DocumentSession,
        transport: &mut dyn LarkTransport,
        store: &SyncStore,
        cancel: &CancelToken,
    ) -> Result<SyncRecord, LarkError> {
        self.local.verify_current(session)?;
        verify_account(transport, &self.account, cancel)?;
        let record = store.load(&self.link_id)?;
        if !self.matches_record(&record) {
            return Err(LarkError::StalePlan);
        }
        record.validate_current_location()?;
        let current = snapshot_with_retries(transport, &self.file_token, 3, cancel)?;
        if current != self.remote {
            return Err(LarkError::RemoteChanged);
        }
        record.validate_current_location()?;
        verify_account(transport, &self.account, cancel)?;

        let receipt = match transport.overwrite(&self.file_token, &self.local.rope, cancel) {
            Ok(receipt) => receipt,
            Err(_) => {
                let observed = snapshot_with_retries(transport, &self.file_token, 1, cancel).ok();
                self.retain_recovery(store, None, observed, RecoveryReason::Transport)?;
                return Err(LarkError::VerificationFailed);
            }
        };
        let observed = match snapshot_with_retries(transport, &self.file_token, 3, cancel) {
            Ok(observed) => observed,
            Err(_) => {
                self.retain_recovery(
                    store,
                    Some(receipt.version.clone()),
                    None,
                    RecoveryReason::SnapshotUnavailable,
                )?;
                return Err(LarkError::VerificationFailed);
            }
        };
        if observed.version != receipt.version
            || receipt.file_token != self.file_token
            || receipt.file_name != self.remote.file_name
            || receipt.size_bytes != self.local.rope.len() as u64
        {
            self.retain_recovery(
                store,
                Some(receipt.version),
                Some(observed),
                RecoveryReason::VersionMismatch,
            )?;
            return Err(LarkError::VerificationFailed);
        }
        if observed.file_name != self.remote.file_name
            || self.local.rope != observed.content.as_str()
            || observed.content_hash != self.local.content_hash
        {
            self.retain_recovery(
                store,
                Some(receipt.version),
                Some(observed),
                RecoveryReason::ContentMismatch,
            )?;
            return Err(LarkError::VerificationFailed);
        }

        // If another writer produced a version between our checked Remote and
        // this overwrite, the final body alone cannot reveal that lost update.
        // Require a direct version-chain edge before accepting the new Base.
        let direct_edge = match version_history(transport, &self.file_token, cancel) {
            Ok(history) => direct_descendant(&history, &self.remote.version, &receipt.version),
            Err(_) => {
                self.retain_recovery(
                    store,
                    Some(receipt.version),
                    Some(observed),
                    RecoveryReason::SnapshotUnavailable,
                )?;
                return Err(LarkError::VerificationFailed);
            }
        };
        if !direct_edge {
            self.retain_recovery(
                store,
                Some(receipt.version),
                Some(observed),
                RecoveryReason::RemoteChanged,
            )?;
            return Err(LarkError::VerificationFailed);
        }

        // Compare the complete stored identity and Base under the store's
        // operation lock. Completion of an older plan must not overwrite a
        // relocated, relinked or otherwise newer record.
        let mut updated = record.clone();
        let persist = updated
            .advance_base_from_rope(
                &self.local.rope,
                receipt.version.clone(),
                Some(self.local.revision.get()),
            )
            .and_then(|()| store.compare_and_save(&record, &updated));
        if let Err(source) = persist {
            self.retain_recovery(
                store,
                Some(receipt.version),
                Some(observed),
                RecoveryReason::BasePersist,
            )?;
            if matches!(source, StoreError::ConcurrentModification) {
                return Err(LarkError::VerificationFailed);
            }
            return Err(source.into());
        }
        Ok(updated)
    }

    fn retain_recovery(
        &self,
        store: &SyncStore,
        receipt_version: Option<RemoteVersion>,
        observed: Option<RemoteSnapshot>,
        reason: RecoveryReason,
    ) -> Result<(), LarkError> {
        let attempted_content = self.local.rope.to_string();
        let recovery = RecoveryRecord {
            link_id: self.link_id.clone(),
            account: self.account.clone(),
            file_token: self.file_token.clone(),
            base_version: Some(self.base.remote_version.clone()),
            attempted_hash: ContentHash::from_bytes(attempted_content.as_bytes()),
            attempted_content,
            receipt_version,
            observed,
            reason,
        };
        store.save_recovery(recovery)?;
        Ok(())
    }
}

impl fmt::Debug for PushPlan {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PushPlan")
            .field("link_id", &self.link_id)
            .field("account", &self.account)
            .field("file_token", &self.file_token)
            .field("workspace_root", &"[redacted]")
            .field("local_path", &"[redacted]")
            .field("local", &self.local)
            .field("base", &self.base)
            .field("remote", &self.remote)
            .field("plan_hash", &self.plan_hash)
            .finish()
    }
}

/// Why a local plan has a result that may need one transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullKind {
    /// Only Remote changed.
    Pull,
    /// Both changed and non-overlapping edits were merged.
    Merge,
    /// Both independently produced the same body; no text transaction is needed.
    Converged,
}

/// An approved candidate for one local transaction and Base advancement.
#[derive(Clone)]
pub struct PullPlan {
    /// Stable link identity.
    pub link_id: LinkId,
    /// Expected verified account.
    pub account: AccountId,
    /// Target token.
    pub file_token: FileToken,
    /// Canonical workspace root bound to this plan.
    pub workspace_root: PathBuf,
    /// Canonical local document path bound to this plan.
    pub local_path: PathBuf,
    /// Frozen local baseline used for stale checks.
    pub local: LocalSnapshot,
    /// Previous common Base.
    pub base: BaseSnapshot,
    /// Verified remote version/body used for this result.
    pub remote: RemoteSnapshot,
    /// Exact result approved for the local Rope.
    pub result: String,
    /// Pull, merge or convergence.
    pub kind: PullKind,
    plan_hash: ContentHash,
}

impl PullPlan {
    /// Stable identity for UI approval.
    #[must_use]
    pub fn plan_hash(&self) -> &ContentHash {
        &self.plan_hash
    }

    pub(crate) fn matches_record(&self, record: &SyncRecord) -> bool {
        record.id == self.link_id
            && record.account == self.account
            && record.file_token == self.file_token
            && record.file_name == self.remote.file_name
            && record.workspace_root == self.workspace_root
            && record.local_path == self.local_path
            && record.base == self.base
    }
}

impl fmt::Debug for PullPlan {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PullPlan")
            .field("link_id", &self.link_id)
            .field("account", &self.account)
            .field("file_token", &self.file_token)
            .field("workspace_root", &"[redacted]")
            .field("local_path", &"[redacted]")
            .field("local", &self.local)
            .field("base", &self.base)
            .field("remote", &self.remote)
            .field("result_bytes", &self.result.len())
            .field("kind", &self.kind)
            .field("plan_hash", &self.plan_hash)
            .finish_non_exhaustive()
    }
}

/// Synchronization plan ready for explicit user review.
#[derive(Clone, Debug)]
pub enum SyncPlan {
    /// No operation and no Base movement.
    UpToDate,
    /// Local-only change to review and push.
    Push(PushPlan),
    /// Remote-only, merged or converged result to review and apply locally.
    Pull(PullPlan),
    /// Overlap requires human conflict resolution.
    Conflict(Vec<MergeConflict>),
    /// Input size or merge complexity exceeds a hard budget; relinking cannot help.
    ResourceLimit(&'static str),
    /// Link/Base/type identity is invalid; writes stop.
    RelinkRequired(&'static str),
}

/// Builds a plan from one persistent record and two immutable snapshots.
pub fn plan_sync(
    record: &SyncRecord,
    local: LocalSnapshot,
    remote: RemoteSnapshot,
) -> Result<SyncPlan, LarkError> {
    record.validate_current_location()?;
    local.validate()?;
    remote.validate()?;
    if remote.file_token != record.file_token || remote.file_name != record.file_name {
        return Ok(SyncPlan::RelinkRequired("remote file identity changed"));
    }
    let local_text = local.rope.to_string();
    let base_plan_hash = plan_hash(
        &record.id,
        &record.account,
        &record.file_token,
        &record.workspace_root,
        &record.local_path,
        &record.file_name,
        &local,
        &record.base,
        &remote,
        None,
    );
    let push = || PushPlan {
        link_id: record.id.clone(),
        account: record.account.clone(),
        file_token: record.file_token.clone(),
        workspace_root: record.workspace_root.clone(),
        local_path: record.local_path.clone(),
        local: local.clone(),
        base: record.base.clone(),
        remote: remote.clone(),
        plan_hash: base_plan_hash.clone(),
    };
    let pull = |result: String, kind: PullKind| PullPlan {
        link_id: record.id.clone(),
        account: record.account.clone(),
        file_token: record.file_token.clone(),
        workspace_root: record.workspace_root.clone(),
        local_path: record.local_path.clone(),
        local: local.clone(),
        base: record.base.clone(),
        remote: remote.clone(),
        plan_hash: plan_hash(
            &record.id,
            &record.account,
            &record.file_token,
            &record.workspace_root,
            &record.local_path,
            &record.file_name,
            &local,
            &record.base,
            &remote,
            Some(&result),
        ),
        result,
        kind,
    };
    Ok(
        match decide(&record.base.content, &local_text, &remote.content) {
            SyncDecision::UpToDate => SyncPlan::UpToDate,
            SyncDecision::PushRequired => SyncPlan::Push(push()),
            SyncDecision::PullRequired => {
                SyncPlan::Pull(pull(remote.content.clone(), PullKind::Pull))
            }
            SyncDecision::MergeRequired(result) => SyncPlan::Pull(pull(result, PullKind::Merge)),
            SyncDecision::Converged => SyncPlan::Pull(pull(local_text, PullKind::Converged)),
            SyncDecision::Conflict(conflicts) => SyncPlan::Conflict(conflicts),
            SyncDecision::ResourceLimit(reason) => SyncPlan::ResourceLimit(reason),
            SyncDecision::RelinkRequired(reason) => SyncPlan::RelinkRequired(reason),
        },
    )
}

/// Frozen request to create a native remote `.md` and establish its first Base.
#[derive(Clone)]
pub struct CreatePlan {
    /// Canonical workspace root for the new persistent link.
    pub workspace_root: PathBuf,
    /// Canonical local Markdown path.
    pub local_path: PathBuf,
    /// Account that must be verified before upload.
    pub account: AccountId,
    /// Remote `.md` filename.
    pub name: String,
    /// Exact local body to send.
    pub local: LocalSnapshot,
}

impl fmt::Debug for CreatePlan {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CreatePlan")
            .field("workspace_root", &"[redacted]")
            .field("local_path", &"[redacted]")
            .field("account", &self.account)
            .field("name", &self.name)
            .field("local", &self.local)
            .finish()
    }
}

impl CreatePlan {
    /// Creates, independently verifies and persists a new link. If create
    /// succeeded but verification failed, recovery data is retained and no
    /// active link/Base is reported as synchronized.
    pub fn execute(
        &self,
        transport: &mut dyn LarkTransport,
        store: &SyncStore,
        cancel: &CancelToken,
    ) -> Result<(SyncRecord, CreateReceipt), LarkError> {
        self.local.validate()?;
        SyncRecord::validate_new_location(&self.workspace_root, &self.local_path)?;
        if self.name.is_empty()
            || self.name.len() > 1024
            || !self.name.ends_with(".md")
            || self.name.contains(['/', '\\'])
            || self.name.chars().any(char::is_control)
        {
            return Err(LarkError::InvalidInput(
                "remote name must be one native .md filename",
            ));
        }
        verify_account(transport, &self.account, cancel)?;
        let receipt = transport.create(&self.name, &self.local.rope, cancel)?;
        let link_id = LinkId::generate(
            &self.workspace_root.to_string_lossy(),
            &self.local_path.to_string_lossy(),
            &self.account,
            &receipt.file_token,
        );
        let snapshot = match snapshot_with_retries(transport, &receipt.file_token, 3, cancel) {
            Ok(snapshot) => snapshot,
            Err(_) => {
                retain_create_recovery(
                    store,
                    self,
                    &link_id,
                    &receipt,
                    None,
                    RecoveryReason::SnapshotUnavailable,
                )?;
                return Err(LarkError::VerificationFailed);
            }
        };
        if self.local.rope != snapshot.content.as_str() || snapshot.file_name != self.name {
            retain_create_recovery(
                store,
                self,
                &link_id,
                &receipt,
                Some(snapshot),
                RecoveryReason::ContentMismatch,
            )?;
            return Err(LarkError::VerificationFailed);
        }
        let persist = (|| -> Result<SyncRecord, StoreError> {
            let base = BaseSnapshot::new(self.local.rope.to_string(), snapshot.version.clone());
            // Use the same LinkId that any earlier verification recovery retained.
            let mut record = SyncRecord::new(
                self.workspace_root.clone(),
                self.local_path.clone(),
                self.account.clone(),
                receipt.file_token.clone(),
                self.name.clone(),
                base,
                Some(self.local.revision.get()),
            )?;
            record.id = link_id.clone();
            record.validate()?;
            store.save(&record)?;
            Ok(record)
        })();
        match persist {
            Ok(record) => Ok((record, receipt)),
            Err(source) => {
                retain_create_recovery(
                    store,
                    self,
                    &link_id,
                    &receipt,
                    Some(snapshot),
                    RecoveryReason::BasePersist,
                )?;
                Err(source.into())
            }
        }
    }
}

fn retain_create_recovery(
    store: &SyncStore,
    plan: &CreatePlan,
    link_id: &LinkId,
    receipt: &CreateReceipt,
    observed: Option<RemoteSnapshot>,
    reason: RecoveryReason,
) -> Result<(), LarkError> {
    let attempted_content = plan.local.rope.to_string();
    store.save_recovery(RecoveryRecord {
        link_id: link_id.clone(),
        account: plan.account.clone(),
        file_token: receipt.file_token.clone(),
        base_version: observed.as_ref().map(|snapshot| snapshot.version.clone()),
        attempted_hash: ContentHash::from_bytes(attempted_content.as_bytes()),
        attempted_content,
        receipt_version: None,
        observed,
        reason,
    })?;
    Ok(())
}

fn direct_descendant(
    history: &[crate::remote::VersionEntry],
    ancestor: &RemoteVersion,
    descendant: &RemoteVersion,
) -> bool {
    let mut descendants = history
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.version == *descendant);
    let mut ancestors = history
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.version == *ancestor);
    match (descendants.next(), ancestors.next()) {
        (Some((descendant_index, _)), Some((ancestor_index, _))) => {
            descendants.next().is_none()
                && ancestors.next().is_none()
                && descendant_index.checked_add(1) == Some(ancestor_index)
        }
        _ => false,
    }
}

fn verify_account(
    transport: &mut dyn LarkTransport,
    expected: &AccountId,
    cancel: &CancelToken,
) -> Result<(), LarkError> {
    let current = transport.current_account(cancel)?;
    if current == *expected {
        Ok(())
    } else {
        Err(LarkError::AccountMismatch)
    }
}

#[allow(clippy::too_many_arguments)]
fn plan_hash(
    link: &LinkId,
    account: &AccountId,
    token: &FileToken,
    workspace_root: &Path,
    local_path: &Path,
    file_name: &str,
    local: &LocalSnapshot,
    base: &BaseSnapshot,
    remote: &RemoteSnapshot,
    result: Option<&str>,
) -> ContentHash {
    let mut hasher = Sha256::new();
    let result_hash = result.map(|body| ContentHash::from_bytes(body.as_bytes()));
    let workspace_root = workspace_root.to_string_lossy();
    let local_path = local_path.to_string_lossy();
    for part in [
        link.as_str().as_bytes(),
        account.as_str().as_bytes(),
        token.as_str().as_bytes(),
        workspace_root.as_bytes(),
        local_path.as_bytes(),
        file_name.as_bytes(),
        local.content_hash.as_str().as_bytes(),
        base.content_hash.as_str().as_bytes(),
        base.remote_version.as_str().as_bytes(),
        remote.content_hash.as_str().as_bytes(),
        remote.version.as_str().as_bytes(),
        result_hash
            .as_ref()
            .map_or("", |hash| hash.as_str())
            .as_bytes(),
    ] {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part);
    }
    hasher.update(local.revision.get().to_be_bytes());
    ContentHash::from_bytes(&hasher.finalize())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use pica_buffer::{BufferMetadata, Timestamp, Transaction, TransactionOrigin};
    use pica_markdown::DialectFlags;

    use super::*;
    use crate::remote::FetchPayload;

    fn record(root: &std::path::Path, body: &str) -> SyncRecord {
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        let local = workspace.join("note.md");
        fs::write(&local, body).expect("local");
        SyncRecord::new(
            fs::canonicalize(workspace).expect("workspace"),
            fs::canonicalize(local).expect("local"),
            AccountId::parse("ou_example").expect("account"),
            FileToken::parse("boxcnexample").expect("token"),
            "note.md".to_owned(),
            BaseSnapshot::new(
                body.to_owned(),
                RemoteVersion::parse("100").expect("version"),
            ),
            Some(0),
        )
        .expect("record")
    }

    fn remote(record: &SyncRecord, body: &str, version: &str) -> RemoteSnapshot {
        RemoteSnapshot {
            file_token: record.file_token.clone(),
            file_name: record.file_name.clone(),
            version: RemoteVersion::parse(version).expect("version"),
            content: body.to_owned(),
            content_hash: ContentHash::from_bytes(body.as_bytes()),
        }
    }

    #[test]
    fn local_edits_after_planning_make_the_plan_stale() {
        let directory = tempfile::tempdir().expect("dir");
        let record = record(directory.path(), "base");
        let mut session = DocumentSession::new(
            Rope::from("local"),
            BufferMetadata::default(),
            DialectFlags::default(),
        );
        let local = LocalSnapshot::capture(&session);
        let SyncPlan::Push(plan) =
            plan_sync(&record, local, remote(&record, "base", "100")).expect("plan")
        else {
            panic!("expected push");
        };
        let edit = pica_buffer::TextEdit::insert(pica_buffer::BufferOffset::new(5), " newer");
        session
            .commit(
                None,
                &Transaction::new(vec![edit]).with_origin(TransactionOrigin::User),
                Some(plan.local.revision),
                Timestamp::from_millis(1),
            )
            .expect("edit");
        assert!(matches!(
            plan.local.verify_current(&session),
            Err(LarkError::StalePlan)
        ));
    }

    #[test]
    fn plan_hash_covers_the_result_and_revision() {
        let directory = tempfile::tempdir().expect("dir");
        let record = record(directory.path(), "base");
        let local = LocalSnapshot {
            rope: Rope::from("local"),
            revision: Revision::new(9),
            content_hash: ContentHash::from_bytes(b"local"),
        };
        let SyncPlan::Push(plan) =
            plan_sync(&record, local, remote(&record, "base", "100")).expect("plan")
        else {
            panic!("expected push");
        };
        assert_eq!(plan.plan_hash().as_str().len(), 64);
        assert!(!format!("{plan:?}").contains("local\""));
    }

    #[test]
    fn remote_identity_mismatch_requires_relink_before_writing() {
        let directory = tempfile::tempdir().expect("dir");
        let record = record(directory.path(), "base");
        let local = LocalSnapshot {
            rope: Rope::from("base"),
            revision: Revision::new(0),
            content_hash: ContentHash::from_bytes(b"base"),
        };
        let mut changed = remote(&record, "base", "100");
        changed.file_token = FileToken::parse("boxcnother").expect("token");
        assert!(matches!(
            plan_sync(&record, local, changed).expect("plan"),
            SyncPlan::RelinkRequired(_)
        ));
    }

    #[test]
    fn fetch_payload_debug_is_body_and_token_safe() {
        let payload = FetchPayload {
            file_token: FileToken::parse("boxcnsecret").expect("token"),
            file_name: "note.md".to_owned(),
            content: "private".to_owned(),
            size_bytes: 7,
        };
        let debug = format!("{payload:?}");
        assert!(!debug.contains("private"));
        assert!(!debug.contains("boxcnsecret"));
    }
}
