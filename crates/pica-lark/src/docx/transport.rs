//! Online-document transport: validated sources, typed results and the trait
//! the official CLI (and tests) implement.

use std::path::PathBuf;

use crate::error::LarkError;
use crate::process::CancelToken;
use crate::types::{AccountId, FileToken, RemoteVersion};

/// A validated Docx or Wiki URL, or a bare document token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocSource(String);

impl DocSource {
    /// Accepts `https://*.feishu.cn/docx/<token>`, `…/wiki/<token>` (query and
    /// fragment dropped) or a bare token.
    pub fn parse(input: &str) -> Result<Self, LarkError> {
        let input = input.trim();
        let Some(rest) = input.strip_prefix("https://") else {
            let token = FileToken::parse(input).map_err(LarkError::InvalidInput)?;
            return Ok(Self(token.as_str().to_owned()));
        };
        let path_start = rest
            .find('/')
            .ok_or(LarkError::InvalidInput("document URL has no path"))?;
        let (host, path) = rest.split_at(path_start);
        let path = path.split(['?', '#']).next().unwrap_or_default();
        let mut segments = path.split('/').filter(|segment| !segment.is_empty());
        let (kind, token) = (segments.next(), segments.next());
        let host_ok = host == "feishu.cn" || host.ends_with(".feishu.cn");
        match (host_ok, kind, token) {
            (true, Some("docx" | "wiki"), Some(token)) if segments.next().is_none() => {
                FileToken::parse(token).map_err(LarkError::InvalidInput)?;
                Ok(Self(format!(
                    "https://{host}/{}/{token}",
                    kind.unwrap_or_default()
                )))
            }
            _ => Err(LarkError::InvalidInput(
                "only https://*.feishu.cn/docx/… or /wiki/… URLs are accepted",
            )),
        }
    }

    /// The validated URL or token passed as `--doc`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A fetched document: raw Markdown plus identity and revision.
#[derive(Clone, PartialEq, Eq)]
pub struct RawDoc {
    /// Canonical document id (the Docx token).
    pub document_id: FileToken,
    /// Revision the content belongs to.
    pub revision: RemoteVersion,
    /// Markdown exactly as the CLI printed it.
    pub content: String,
    /// Number of comments the sidecar carried.
    pub comment_groups: usize,
    /// Number of entries in the sidecar's other reference groups: structured
    /// data the Markdown text only points to.
    pub references: usize,
}

impl std::fmt::Debug for RawDoc {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RawDoc")
            .field("document_id", &self.document_id)
            .field("revision", &self.revision)
            .field("content_bytes", &self.content.len())
            .finish_non_exhaustive()
    }
}

/// Result of a create or overwrite.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocReceipt {
    /// Document written.
    pub document_id: FileToken,
    /// Revision after the write.
    pub revision: RemoteVersion,
    /// Browser URL, when the CLI reported it.
    pub url: Option<String>,
}

/// One downloaded media file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Downloaded {
    /// Extension the CLI detected for an extension-less output name.
    pub extension: Option<String>,
    /// File bytes, at most the requested limit.
    pub bytes: Vec<u8>,
}

/// A local file copied into the CLI's private directory for upload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedMedia {
    /// Directory-relative path the Markdown refers to as `@./<stage_path>`.
    pub stage_path: String,
    /// The local file name, shown in the confirmation.
    pub name: String,
    /// Validated local source file.
    pub source: PathBuf,
}

/// Where a new document is created.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CreateParent {
    /// The user's personal space root.
    Root,
    /// A folder or Wiki node token.
    Token(FileToken),
    /// A named position such as `my_library`.
    Position(String),
}

impl CreateParent {
    /// A folder or Wiki node from its token or its `https://*.feishu.cn`
    /// `/drive/folder/<token>` or `/wiki/<token>` link.
    pub fn from_link(input: &str) -> Result<Self, LarkError> {
        let input = input.trim();
        let Some(rest) = input.strip_prefix("https://") else {
            return FileToken::parse(input)
                .map(Self::Token)
                .map_err(LarkError::InvalidInput);
        };
        let (host, path) = rest
            .split_once('/')
            .ok_or(LarkError::InvalidInput("folder link has no path"))?;
        let path = path.split(['?', '#']).next().unwrap_or_default();
        let segments: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        let host_ok = host == "feishu.cn" || host.ends_with(".feishu.cn");
        match (host_ok, segments.as_slice()) {
            (true, ["drive", "folder", token] | ["wiki", token]) => FileToken::parse(token)
                .map(Self::Token)
                .map_err(LarkError::InvalidInput),
            _ => Err(LarkError::InvalidInput(
                "only https://*.feishu.cn/drive/folder/… or /wiki/… links are accepted",
            )),
        }
    }
}

/// Online-document transport; the CLI implements it, tests fake it.
pub trait DocxTransport {
    /// Verified stable account, as for native Markdown sync.
    fn current_account(&mut self, cancel: &CancelToken) -> Result<AccountId, LarkError>;

    /// Fetches the latest (or a given) revision as Markdown.
    fn fetch_doc(
        &mut self,
        source: &DocSource,
        revision: Option<&RemoteVersion>,
        cancel: &CancelToken,
    ) -> Result<RawDoc, LarkError>;

    /// Downloads one media token, refusing files above `max_bytes`.
    fn download_media(
        &mut self,
        token: &FileToken,
        max_bytes: u64,
        cancel: &CancelToken,
    ) -> Result<Downloaded, LarkError>;

    /// Creates a document from Markdown; `staged` files are uploaded with it.
    fn create_doc(
        &mut self,
        title: &str,
        parent: &CreateParent,
        markdown: &str,
        staged: &[StagedMedia],
        cancel: &CancelToken,
    ) -> Result<DocReceipt, LarkError>;

    /// Overwrites a whole document, locked to `base_revision`.
    fn overwrite_doc(
        &mut self,
        document: &FileToken,
        base_revision: &RemoteVersion,
        markdown: &str,
        staged: &[StagedMedia],
        cancel: &CancelToken,
    ) -> Result<DocReceipt, LarkError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_accept_only_feishu_docx_and_wiki_urls_or_tokens() {
        let url = DocSource::parse("https://tenant.feishu.cn/wiki/wikcnAbc123?from=x#share-1")
            .expect("wiki");
        assert_eq!(url.as_str(), "https://tenant.feishu.cn/wiki/wikcnAbc123");
        assert_eq!(
            DocSource::parse(" doxcnToken_1 ").expect("token").as_str(),
            "doxcnToken_1"
        );
        for bad in [
            "http://tenant.feishu.cn/docx/abc",
            "https://example.com/docx/abc",
            "https://tenant.feishu.cn.evil.example/docx/abc",
            "https://tenant.feishu.cn/sheets/abc",
            "https://tenant.feishu.cn/docx/abc/extra",
            "https://tenant.feishu.cn/docx/",
            "https://tenant.feishu.cn",
            "tok;rm -rf",
            "",
        ] {
            assert!(DocSource::parse(bad).is_err(), "accepted {bad}");
        }
    }

    #[test]
    fn create_parents_accept_folder_and_wiki_links_or_tokens() {
        let token = |text: &str| CreateParent::Token(FileToken::parse(text).expect("token"));
        assert_eq!(
            CreateParent::from_link("https://t.feishu.cn/drive/folder/fldAbc?from=x")
                .expect("folder"),
            token("fldAbc")
        );
        assert_eq!(
            CreateParent::from_link(" https://t.feishu.cn/wiki/wikNode#h ").expect("wiki"),
            token("wikNode")
        );
        assert_eq!(
            CreateParent::from_link("fld_1").expect("bare"),
            token("fld_1")
        );
        for bad in [
            "https://evil.example/drive/folder/x",
            "https://t.feishu.cn/docx/x",
            "https://t.feishu.cn/drive/folder/",
            "-flag",
            "",
        ] {
            assert!(CreateParent::from_link(bad).is_err(), "accepted {bad}");
        }
    }
}
