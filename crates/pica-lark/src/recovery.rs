//! Retaining a copy of text the user could otherwise lose: a write whose
//! outcome is uncertain, or a note about to be replaced by a pull. One helper
//! for native Markdown and online-document links.

use crate::error::LarkError;
use crate::remote::RemoteSnapshot;
use crate::store::{RecoveryReason, RecoveryRecord, SyncStore};
use crate::types::{AccountId, ContentHash, FileToken, LinkId, RemoteVersion};

/// The link a recovery copy belongs to.
pub(crate) struct RecoveryTarget<'a> {
    pub link_id: &'a LinkId,
    pub account: &'a AccountId,
    pub file_token: &'a FileToken,
    pub base_version: Option<&'a RemoteVersion>,
}

/// What happened besides the retained text.
pub(crate) struct Outcome {
    pub receipt_version: Option<RemoteVersion>,
    pub observed: Option<RemoteSnapshot>,
    pub reason: RecoveryReason,
}

impl Outcome {
    /// An outcome with only a reason.
    pub(crate) fn reason(reason: RecoveryReason) -> Self {
        Self {
            receipt_version: None,
            observed: None,
            reason,
        }
    }
}

impl RecoveryTarget<'_> {
    /// Stores `content` in the link's private recovery bundle.
    pub(crate) fn retain(
        &self,
        store: &SyncStore,
        content: String,
        outcome: Outcome,
    ) -> Result<(), LarkError> {
        store.save_recovery(RecoveryRecord {
            link_id: self.link_id.clone(),
            account: self.account.clone(),
            file_token: self.file_token.clone(),
            base_version: self.base_version.cloned(),
            attempted_hash: ContentHash::from_bytes(content.as_bytes()),
            attempted_content: content,
            receipt_version: outcome.receipt_version,
            observed: outcome.observed,
            reason: outcome.reason,
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_text_is_hashed_and_listed_under_its_link() {
        let directory = tempfile::tempdir().expect("dir");
        let store = SyncStore::new(directory.path()).expect("store");
        let account = AccountId::parse("feishu:cli_a:ou_b").expect("account");
        let token = FileToken::parse("doc1").expect("token");
        let link = LinkId::generate("/ws", "/ws/笔记 🙂.md", &account, &token);
        let version = RemoteVersion::parse("3").expect("version");
        let target = RecoveryTarget {
            link_id: &link,
            account: &account,
            file_token: &token,
            base_version: Some(&version),
        };
        target
            .retain(
                &store,
                "本地\r\n🙂".to_owned(),
                Outcome::reason(RecoveryReason::BeforePull),
            )
            .expect("retain");
        let kept = store.recoveries(&link).expect("list");
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].attempted_content, "本地\r\n🙂");
        assert_eq!(kept[0].reason, RecoveryReason::BeforePull);
        assert_eq!(kept[0].base_version, Some(version));
    }
}
