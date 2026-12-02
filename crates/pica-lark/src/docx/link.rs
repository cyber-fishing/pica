//! Persistent link records of online documents.

use std::path::{Path, PathBuf};

use crate::error::{LarkError, StoreError};
use crate::store::{DocxLink, SyncRecord, path_text};
use crate::types::{AccountId, BaseSnapshot, ContentHash, FileToken, LinkId, RemoteKind};

use super::transport::DocSource;

const RECORD_VERSION: u32 = 1;

impl SyncRecord {
    /// Creates a validated link to an online document. `base` is the text that
    /// is currently common to the note and the document at its revision.
    pub fn new_docx(
        workspace_root: PathBuf,
        local_path: PathBuf,
        account: AccountId,
        link: (&FileToken, &DocSource, &str),
        base: BaseSnapshot,
        runtime_revision: Option<u64>,
    ) -> Result<Self, StoreError> {
        let (document, source, title) = link;
        let id = LinkId::generate(
            &path_text(&workspace_root)?,
            &path_text(&local_path)?,
            &account,
            document,
        );
        let record = Self {
            version: RECORD_VERSION,
            id,
            workspace_root,
            local_path,
            account,
            file_token: document.clone(),
            file_name: title.to_owned(),
            remote_kind: RemoteKind::Docx,
            last_local_hash: ContentHash::from_bytes(base.content.as_bytes()),
            base,
            last_runtime_revision: runtime_revision,
            docx: Some(DocxLink {
                source_url: source.as_str().to_owned(),
            }),
        };
        record.validate()?;
        Ok(record)
    }

    /// The linked document's URL or token, for an online-document record.
    pub fn docx_source(&self) -> Result<DocSource, LarkError> {
        match (&self.remote_kind, &self.docx) {
            (RemoteKind::Docx, Some(docx)) => DocSource::parse(&docx.source_url),
            _ => Err(LarkError::UnsupportedRemoteType),
        }
    }
}

/// The note's directory relative to the workspace root, `/`-separated and
/// empty for the root. `None` when the note is outside the root or not UTF-8.
#[must_use]
pub fn note_directory(workspace_root: &Path, note: &Path) -> Option<String> {
    let relative = note.strip_prefix(workspace_root).ok()?.parent()?;
    let parts: Option<Vec<&str>> = relative.iter().map(|part| part.to_str()).collect();
    Some(parts?.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_directories_are_workspace_relative() {
        let root = Path::new("/ws");
        assert_eq!(
            note_directory(root, Path::new("/ws/a.md")).as_deref(),
            Some("")
        );
        assert_eq!(
            note_directory(root, Path::new("/ws/笔记 本/🙂/a.md")).as_deref(),
            Some("笔记 本/🙂")
        );
        assert_eq!(note_directory(root, Path::new("/other/a.md")), None);
    }
}
