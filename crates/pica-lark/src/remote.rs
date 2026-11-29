//! Typed remote data and a bounded, verified history→fetch→history snapshot.

use std::collections::HashSet;
use std::fmt;

use pica_buffer::Rope;
use serde::{Deserialize, Serialize};

use crate::error::LarkError;
use crate::process::CancelToken;
use crate::types::{AccountId, ContentHash, FileToken, MAX_CONTENT_BYTES, RemoteVersion};

const MAX_HISTORY_PAGES: usize = 64;
const MAX_HISTORY_VERSIONS: usize = 4096;

/// Transport operations required by the sync core.
///
/// The real CLI intentionally uses the default `current_account` failure until
/// an official stable account probe is wired. High-level writes must verify it.
pub trait LarkTransport {
    /// Returns the currently authorized stable account, not merely `identity=user`.
    fn current_account(&mut self, _cancel: &CancelToken) -> Result<AccountId, LarkError> {
        Err(LarkError::AccountUnavailable)
    }

    /// Creates a native `.md` file from frozen rope chunks on stdin.
    fn create(
        &mut self,
        name: &str,
        content: &Rope,
        cancel: &CancelToken,
    ) -> Result<CreateReceipt, LarkError>;

    /// Fetches current content. The response deliberately has no version.
    fn fetch(&mut self, token: &FileToken, cancel: &CancelToken)
    -> Result<FetchPayload, LarkError>;

    /// Overwrites current content. This is not compare-and-swap.
    fn overwrite(
        &mut self,
        token: &FileToken,
        content: &Rope,
        cancel: &CancelToken,
    ) -> Result<WriteReceipt, LarkError>;

    /// Reads one version-history page.
    fn version_history_page(
        &mut self,
        token: &FileToken,
        cursor: Option<&str>,
        cancel: &CancelToken,
    ) -> Result<VersionHistoryPage, LarkError>;
}

/// Successful `markdown +create` data; a separate verified snapshot is required.
#[derive(Clone, PartialEq, Eq)]
pub struct CreateReceipt {
    /// Created file token.
    pub file_token: FileToken,
    /// Created `.md` name.
    pub file_name: String,
    /// Exact body bytes reported by the CLI.
    pub size_bytes: u64,
}

impl fmt::Debug for CreateReceipt {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CreateReceipt")
            .field("file_token", &self.file_token)
            .field("file_name", &self.file_name)
            .field("size_bytes", &self.size_bytes)
            .finish()
    }
}

/// Successful `markdown +fetch` data, without a version.
#[derive(Clone, PartialEq, Eq)]
pub struct FetchPayload {
    /// Fetched token, checked against the request.
    pub file_token: FileToken,
    /// Native `.md` name.
    pub file_name: String,
    /// Strict UTF-8 Markdown body.
    pub content: String,
    /// Exact body bytes reported by the CLI.
    pub size_bytes: u64,
}

impl fmt::Debug for FetchPayload {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FetchPayload")
            .field("file_token", &self.file_token)
            .field("file_name", &self.file_name)
            .field("content_bytes", &self.content.len())
            .field("size_bytes", &self.size_bytes)
            .finish_non_exhaustive()
    }
}

/// Successful `markdown +overwrite` receipt, before independent verification.
#[derive(Clone, PartialEq, Eq)]
pub struct WriteReceipt {
    /// Overwritten token.
    pub file_token: FileToken,
    /// Native `.md` name.
    pub file_name: String,
    /// New remote version returned by the write.
    pub version: RemoteVersion,
    /// Exact body bytes reported by the CLI.
    pub size_bytes: u64,
}

impl fmt::Debug for WriteReceipt {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WriteReceipt")
            .field("file_token", &self.file_token)
            .field("file_name", &self.file_name)
            .field("version", &self.version)
            .field("size_bytes", &self.size_bytes)
            .finish()
    }
}

/// One remote history entry. `tag` is retained for identity checks only.
#[derive(Clone, PartialEq, Eq)]
pub struct VersionEntry {
    /// Long numeric remote version.
    pub version: RemoteVersion,
    /// Name at this version.
    pub name: String,
    /// Server edit timestamp in the CLI's opaque decimal representation.
    pub edited_at: String,
    /// Server editor identity; never written into a sync Base.
    pub edited_by: String,
    /// Exact version body size.
    pub size_bytes: u64,
    /// Remote action classification.
    pub action_type: String,
    /// Whether this version represents deletion.
    pub is_deleted: bool,
    /// Human-facing sequence number; never a sync version.
    pub tag: u64,
}

impl fmt::Debug for VersionEntry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("VersionEntry")
            .field("version", &self.version)
            .field("name", &self.name)
            .field("edited_at", &self.edited_at)
            .field("edited_by", &"[redacted]")
            .field("size_bytes", &self.size_bytes)
            .field("action_type", &self.action_type)
            .field("is_deleted", &self.is_deleted)
            .field("tag", &self.tag)
            .finish()
    }
}

/// One bounded version-history response page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionHistoryPage {
    /// Entries in server order, newest first.
    pub versions: Vec<VersionEntry>,
    /// Whether another page exists.
    pub has_more: bool,
    /// Opaque continuation cursor.
    pub next_cursor: Option<String>,
}

/// A content snapshot tied to one checked remote version.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteSnapshot {
    /// Verified file token.
    pub file_token: FileToken,
    /// Verified native `.md` name.
    pub file_name: String,
    /// Version immediately checked before and after content reading.
    pub version: RemoteVersion,
    /// Exact body bytes as strict UTF-8.
    pub content: String,
    /// SHA-256 of `content`.
    pub content_hash: ContentHash,
}

impl RemoteSnapshot {
    /// Checks all persisted/external snapshot invariants.
    pub fn validate(&self) -> Result<(), LarkError> {
        validate_name(&self.file_name)?;
        if self.content.len() > MAX_CONTENT_BYTES {
            return Err(LarkError::InvalidInput(
                "remote body exceeds the size limit",
            ));
        }
        if self.content_hash != ContentHash::from_bytes(self.content.as_bytes()) {
            return Err(LarkError::InvalidOutput(
                "remote content hash does not match",
            ));
        }
        RemoteVersion::parse(self.version.as_str().to_owned()).map_err(LarkError::InvalidInput)?;
        Ok(())
    }
}

impl fmt::Debug for RemoteSnapshot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RemoteSnapshot")
            .field("file_token", &self.file_token)
            .field("file_name", &self.file_name)
            .field("version", &self.version)
            .field("content_bytes", &self.content.len())
            .field("content_hash", &self.content_hash)
            .finish_non_exhaustive()
    }
}

/// Reads all history pages with loop and allocation bounds.
pub fn version_history<T: LarkTransport + ?Sized>(
    transport: &mut T,
    token: &FileToken,
    cancel: &CancelToken,
) -> Result<Vec<VersionEntry>, LarkError> {
    let mut cursor = None;
    let mut seen = HashSet::new();
    let mut versions = Vec::new();
    for _ in 0..MAX_HISTORY_PAGES {
        let page = transport.version_history_page(token, cursor.as_deref(), cancel)?;
        if versions.len().saturating_add(page.versions.len()) > MAX_HISTORY_VERSIONS {
            return Err(LarkError::PaginationLimit);
        }
        for entry in &page.versions {
            RemoteVersion::parse(entry.version.as_str().to_owned())
                .map_err(LarkError::InvalidInput)?;
        }
        versions.extend(page.versions);
        if !page.has_more {
            return Ok(versions);
        }
        let next = page
            .next_cursor
            .filter(|cursor| !cursor.is_empty())
            .ok_or(LarkError::PaginationLimit)?;
        if next.len() > 4096 || !seen.insert(next.clone()) {
            return Err(LarkError::PaginationLimit);
        }
        cursor = Some(next);
    }
    Err(LarkError::PaginationLimit)
}

/// Obtains a version/content snapshot, retrying only consistency mismatches.
pub fn snapshot_with_retries<T: LarkTransport + ?Sized>(
    transport: &mut T,
    token: &FileToken,
    attempts: usize,
    cancel: &CancelToken,
) -> Result<RemoteSnapshot, LarkError> {
    if attempts == 0 || attempts > 8 {
        return Err(LarkError::InvalidInput(
            "snapshot attempts must be in 1..=8",
        ));
    }
    for _ in 0..attempts {
        match snapshot_once(transport, token, cancel) {
            Err(LarkError::RemoteChanged) => continue,
            result => return result,
        }
    }
    Err(LarkError::SnapshotRetriesExhausted)
}

fn snapshot_once<T: LarkTransport + ?Sized>(
    transport: &mut T,
    token: &FileToken,
    cancel: &CancelToken,
) -> Result<RemoteSnapshot, LarkError> {
    let before = latest(transport, token, cancel)?;
    let fetched = transport.fetch(token, cancel)?;
    let after = latest(transport, token, cancel)?;
    if before != after {
        return Err(LarkError::RemoteChanged);
    }
    if before.is_deleted {
        return Err(LarkError::RemoteNotFound);
    }
    if fetched.file_token != *token || fetched.file_name != before.name {
        return Err(LarkError::RemoteChanged);
    }
    validate_name(&fetched.file_name)?;
    if fetched.content.len() > MAX_CONTENT_BYTES {
        return Err(LarkError::InvalidOutput(
            "remote body exceeds the size limit",
        ));
    }
    let actual_size = u64::try_from(fetched.content.len()).unwrap_or(u64::MAX);
    if fetched.size_bytes != actual_size || before.size_bytes != actual_size {
        return Err(LarkError::RemoteChanged);
    }
    let content_hash = ContentHash::from_bytes(fetched.content.as_bytes());
    Ok(RemoteSnapshot {
        file_token: fetched.file_token,
        file_name: fetched.file_name,
        version: before.version,
        content: fetched.content,
        content_hash,
    })
}

fn latest<T: LarkTransport + ?Sized>(
    transport: &mut T,
    token: &FileToken,
    cancel: &CancelToken,
) -> Result<VersionEntry, LarkError> {
    transport
        .version_history_page(token, None, cancel)?
        .versions
        .into_iter()
        .next()
        .ok_or(LarkError::InvalidOutput(
            "version history has no latest entry",
        ))
}

fn validate_name(name: &str) -> Result<(), LarkError> {
    if name.is_empty()
        || name.len() > 1024
        || !name.ends_with(".md")
        || name.chars().any(char::is_control)
        || name.contains(['/', '\\'])
    {
        Err(LarkError::UnsupportedRemoteType)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;
    use crate::types::RemoteVersion;

    #[derive(Default)]
    struct Fake {
        history: VecDeque<VersionHistoryPage>,
        fetched: VecDeque<FetchPayload>,
        cursors: Vec<Option<String>>,
    }

    impl LarkTransport for Fake {
        fn create(
            &mut self,
            _name: &str,
            _content: &Rope,
            _cancel: &CancelToken,
        ) -> Result<CreateReceipt, LarkError> {
            Err(LarkError::WrongPlan)
        }

        fn fetch(
            &mut self,
            token: &FileToken,
            _cancel: &CancelToken,
        ) -> Result<FetchPayload, LarkError> {
            let mut value = self.fetched.pop_front().expect("fetch");
            value.file_token = token.clone();
            Ok(value)
        }

        fn overwrite(
            &mut self,
            _token: &FileToken,
            _content: &Rope,
            _cancel: &CancelToken,
        ) -> Result<WriteReceipt, LarkError> {
            Err(LarkError::WrongPlan)
        }

        fn version_history_page(
            &mut self,
            _token: &FileToken,
            cursor: Option<&str>,
            _cancel: &CancelToken,
        ) -> Result<VersionHistoryPage, LarkError> {
            self.cursors.push(cursor.map(str::to_owned));
            Ok(self.history.pop_front().expect("history"))
        }
    }

    fn entry(version: &str, size: u64) -> VersionEntry {
        VersionEntry {
            version: RemoteVersion::parse(version).expect("version"),
            name: "笔记.md".to_owned(),
            edited_at: "1777013761763".to_owned(),
            edited_by: "ou_example".to_owned(),
            size_bytes: size,
            action_type: "upload".to_owned(),
            is_deleted: false,
            tag: 7,
        }
    }

    fn page(entry: VersionEntry) -> VersionHistoryPage {
        VersionHistoryPage {
            versions: vec![entry],
            has_more: false,
            next_cursor: None,
        }
    }

    fn fetch(content: &str) -> FetchPayload {
        FetchPayload {
            file_token: FileToken::parse("placeholder").expect("token"),
            file_name: "笔记.md".to_owned(),
            content: content.to_owned(),
            size_bytes: content.len() as u64,
        }
    }

    #[test]
    fn a_changed_version_is_never_paired_with_the_old_fetch() {
        let token = FileToken::parse("boxcnexample").expect("token");
        let mut fake = Fake {
            history: VecDeque::from([page(entry("100", 9)), page(entry("101", 9))]),
            fetched: VecDeque::from([fetch("中文 🙂\n")]),
            ..Fake::default()
        };
        let error = snapshot_with_retries(&mut fake, &token, 1, &CancelToken::new());
        assert!(
            matches!(error, Err(LarkError::SnapshotRetriesExhausted)),
            "{error:?}"
        );
    }

    #[test]
    fn a_stable_snapshot_uses_version_not_tag_and_checks_utf8_bytes() {
        let token = FileToken::parse("boxcnexample").expect("token");
        let body = "中文 🙂\r\n";
        let mut fake = Fake {
            history: VecDeque::from([
                page(entry("7633658129540910621", body.len() as u64)),
                page(entry("7633658129540910621", body.len() as u64)),
            ]),
            fetched: VecDeque::from([fetch(body)]),
            ..Fake::default()
        };
        let snapshot = snapshot_with_retries(&mut fake, &token, 3, &CancelToken::new())
            .expect("stable snapshot");
        assert_eq!(snapshot.version.as_str(), "7633658129540910621");
        assert_eq!(snapshot.content, body);
        assert_eq!(snapshot.content.len(), 13);
    }

    #[test]
    fn pagination_is_bounded_and_rejects_a_cursor_cycle() {
        let token = FileToken::parse("boxcnexample").expect("token");
        let mut fake = Fake {
            history: VecDeque::from([
                VersionHistoryPage {
                    versions: vec![entry("2", 1)],
                    has_more: true,
                    next_cursor: Some("same".to_owned()),
                },
                VersionHistoryPage {
                    versions: vec![entry("1", 1)],
                    has_more: true,
                    next_cursor: Some("same".to_owned()),
                },
            ]),
            ..Fake::default()
        };
        let error = version_history(&mut fake, &token, &CancelToken::new());
        assert!(
            matches!(error, Err(LarkError::PaginationLimit)),
            "{error:?}"
        );
        assert_eq!(fake.cursors, vec![None, Some("same".to_owned())]);
    }

    #[test]
    fn snapshot_debug_does_not_contain_the_body_or_token() {
        let snapshot = RemoteSnapshot {
            file_token: FileToken::parse("boxcnsecret").expect("token"),
            file_name: "笔记.md".to_owned(),
            version: RemoteVersion::parse("42").expect("version"),
            content: "private body".to_owned(),
            content_hash: ContentHash::from_bytes(b"private body"),
        };
        let debug = format!("{snapshot:?}");
        assert!(!debug.contains("private body"));
        assert!(!debug.contains("boxcnsecret"));
    }
}
