use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use pica_buffer::{Revision, Rope};
use pica_editor::DocumentSession;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::LarkError;

/// Largest native Markdown body accepted by one sync operation (8 MiB).
pub const MAX_CONTENT_BYTES: usize = 8 * 1024 * 1024;

/// SHA-256 of exact UTF-8 body bytes.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ContentHash(String);

impl ContentHash {
    /// Hashes exact bytes.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        Self(hex(hasher.finalize().as_slice()))
    }

    /// Hashes rope chunks without first allocating a joined string.
    #[must_use]
    pub fn from_rope(rope: &Rope) -> Self {
        let mut hasher = Sha256::new();
        for chunk in rope.chunks() {
            hasher.update(chunk.as_bytes());
        }
        Self(hex(hasher.finalize().as_slice()))
    }

    /// Validates a persisted lowercase hexadecimal hash.
    pub fn parse(value: impl Into<String>) -> Result<Self, &'static str> {
        let value = value.into();
        if value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            Ok(Self(value))
        } else {
            Err("content hash must be 64 lowercase hexadecimal characters")
        }
    }

    /// Returns the lowercase hexadecimal representation.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ContentHash {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_tuple("ContentHash").field(&self.0).finish()
    }
}

/// A Feishu Drive file token. Its Debug representation is deliberately redacted.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FileToken(String);

impl FileToken {
    /// Validates a bare token or an HTTPS Feishu file URL.
    pub fn parse(input: &str) -> Result<Self, &'static str> {
        let candidate = if input.starts_with("https://") {
            token_from_url(input)?
        } else {
            input
        };
        if candidate.is_empty()
            || candidate.starts_with('-')
            || candidate.len() > 256
            || !candidate
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(
                "file token must contain only ASCII alphanumerics, '_' or '-' and not start with '-'",
            );
        }
        Ok(Self(candidate.to_owned()))
    }

    /// Returns the token for a fixed CLI argument or persistent link.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for FileToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("FileToken([redacted])")
    }
}

fn token_from_url(input: &str) -> Result<&str, &'static str> {
    let rest = input
        .strip_prefix("https://")
        .ok_or("only HTTPS Feishu URLs are accepted")?;
    let (authority, path) = rest.split_once('/').ok_or("file URL has no path")?;
    if authority.is_empty()
        || authority.contains('@')
        || authority.contains(':')
        || !(authority == "feishu.cn" || authority.ends_with(".feishu.cn"))
    {
        return Err("only HTTPS *.feishu.cn file URLs are accepted");
    }
    let path = path
        .split(['?', '#'])
        .next()
        .ok_or("file URL has no token")?;
    path.rsplit('/')
        .find(|segment| !segment.is_empty())
        .ok_or("file URL has no token")
}

/// A long numeric remote version, never the display `tag`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RemoteVersion(String);

impl RemoteVersion {
    /// Validates the long numeric version string.
    pub fn parse(value: impl Into<String>) -> Result<Self, &'static str> {
        let value = value.into();
        if value.is_empty() || value.len() > 64 || !value.bytes().all(|b| b.is_ascii_digit()) {
            Err("remote version must be a nonempty numeric string")
        } else {
            Ok(Self(value))
        }
    }

    /// Returns the exact decimal representation.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for RemoteVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("RemoteVersion")
            .field(&self.0)
            .finish()
    }
}

/// A verified, non-secret account identity supplied by an account probe.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AccountId(String);

impl AccountId {
    /// Validates a stable account identifier. Display labels are not sufficient.
    pub fn parse(value: impl Into<String>) -> Result<Self, &'static str> {
        let value = value.into();
        if value.is_empty()
            || value.len() > 256
            || value.chars().any(char::is_control)
            || value.trim() != value
        {
            Err("account id must be nonempty, bounded and free of control characters")
        } else {
            Ok(Self(value))
        }
    }

    /// Returns the stable identifier for equality checks and private storage.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for AccountId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("AccountId([redacted])")
    }
}

/// Stable identity of one persistent link.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LinkId(String);

impl LinkId {
    /// Validates a persisted link id.
    pub fn parse(value: impl Into<String>) -> Result<Self, &'static str> {
        let value = value.into();
        ContentHash::parse(value).map(|hash| Self(hash.0))
    }

    /// Returns the filename-safe identifier.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Generates a process-unique, time- and identity-separated id.
    #[must_use]
    pub fn generate(workspace: &str, path: &str, account: &AccountId, token: &FileToken) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| {
                u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
            });
        let mut hasher = Sha256::new();
        for part in [
            workspace.as_bytes(),
            path.as_bytes(),
            account.as_str().as_bytes(),
            token.as_str().as_bytes(),
        ] {
            hasher.update((part.len() as u64).to_be_bytes());
            hasher.update(part);
        }
        hasher.update(nanos.to_be_bytes());
        hasher.update(std::process::id().to_be_bytes());
        hasher.update(NEXT.fetch_add(1, Ordering::Relaxed).to_be_bytes());
        Self(hex(hasher.finalize().as_slice()))
    }
}

impl fmt::Debug for LinkId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_tuple("LinkId").field(&self.0).finish()
    }
}

/// The only remote file kind supported by this crate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteKind {
    /// A plain `.md` file in Feishu Drive, not an online Docx document.
    #[default]
    NativeMarkdown,
    /// An online Docx / Wiki document imported as local Markdown.
    Docx,
}

/// Last common synchronized body and its remote version.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseSnapshot {
    /// Exact common Markdown body, without a local file BOM.
    pub content: String,
    /// SHA-256 of `content`.
    pub content_hash: ContentHash,
    /// Remote version from which `content` was verified.
    pub remote_version: RemoteVersion,
}

impl BaseSnapshot {
    /// Constructs a base and computes its exact content hash.
    #[must_use]
    pub fn new(content: String, remote_version: RemoteVersion) -> Self {
        let content_hash = ContentHash::from_bytes(content.as_bytes());
        Self {
            content,
            content_hash,
            remote_version,
        }
    }

    /// Checks persisted or externally constructed invariants.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.content.len() > MAX_CONTENT_BYTES {
            return Err("base content exceeds the body limit");
        }
        if ContentHash::from_bytes(self.content.as_bytes()) != self.content_hash {
            return Err("base content hash does not match its body");
        }
        RemoteVersion::parse(self.remote_version.as_str().to_owned())?;
        Ok(())
    }
}

impl fmt::Debug for BaseSnapshot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BaseSnapshot")
            .field("content_hash", &self.content_hash)
            .field("content_bytes", &self.content.len())
            .field("remote_version", &self.remote_version)
            .finish_non_exhaustive()
    }
}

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

pub(crate) fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(char::from(HEX[usize::from(byte >> 4)]));
        output.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_validated_and_redacted() {
        let bare = FileToken::parse("boxcnExample_123-x").expect("token");
        let url = FileToken::parse("https://tenant.feishu.cn/file/boxcnExample_123-x?from=test")
            .expect("URL");
        assert_eq!(bare, url);
        assert!(!format!("{bare:?}").contains("boxcnExample"));
        for invalid in [
            "http://tenant.feishu.cn/file/boxcnabc",
            "https://example.com/file/boxcnabc",
            "https://tenant.feishu.cn.evil.example/file/boxcnabc",
            "token;echo secret",
            "-rf",
            "--output=/tmp/x",
            "https://tenant.feishu.cn/file/-tok",
            "",
        ] {
            assert!(FileToken::parse(invalid).is_err(), "accepted {invalid}");
        }
    }

    #[test]
    fn hashes_cover_crlf_cjk_and_emoji_verbatim() {
        let hash = ContentHash::from_bytes("中文 🙂\r\n".as_bytes());
        assert_eq!(hash, ContentHash::from_rope(&Rope::from("中文 🙂\r\n")));
        assert_ne!(hash, ContentHash::from_bytes("中文 🙂\n".as_bytes()));
        assert!(ContentHash::parse(hash.as_str().to_owned()).is_ok());
    }

    #[test]
    fn base_rejects_a_body_hash_mismatch() {
        let mut base = BaseSnapshot::new(
            "base".to_owned(),
            RemoteVersion::parse("123").expect("version"),
        );
        base.content = "changed".to_owned();
        assert!(base.validate().is_err());
        assert!(!format!("{base:?}").contains("changed"));
    }
}
