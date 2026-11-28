//! CST-based reference edits for file and directory renames.

use pica_buffer::{Revision, Rope, TextEdit};
use pica_editor::SessionError;

use crate::error::WorkspaceError;
use crate::index::index_document;
use crate::path::WorkspacePath;
use crate::session::{DocumentId, WorkspaceSession, shown};
use crate::snapshot::WorkspaceSnapshot;

mod apply;

pub use apply::{ReferenceResult, RenameReport};

/// The edits needed in one referencing document.
#[derive(Clone, Debug)]
pub struct ReferenceUpdate {
    /// Document path before the rename.
    pub path: WorkspacePath,
    /// Non-overlapping edits in pre-rename buffer coordinates.
    pub edits: Vec<TextEdit>,
    /// Open-document revision captured by the plan.
    pub revision: Option<Revision>,
    pub(crate) id: Option<DocumentId>,
    pub(crate) original_bytes: Option<Vec<u8>>,
    pub(crate) updated_bytes: Vec<u8>,
    original_text: Rope,
}

impl ReferenceUpdate {
    /// Exact immutable source text captured with the plan, for both open and
    /// disk-only documents. Cloning the returned rope shares its storage.
    #[must_use]
    pub fn original_text(&self) -> &Rope {
        &self.original_text
    }
}

impl PartialEq for ReferenceUpdate {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
            && self.edits == other.edits
            && self.revision == other.revision
            && self.id == other.id
            && self.original_bytes == other.original_bytes
            && self.updated_bytes == other.updated_bytes
            && self.original_text.len() == other.original_text.len()
            && self
                .original_text
                .chunks()
                .flat_map(str::bytes)
                .eq(other.original_text.chunks().flat_map(str::bytes))
    }
}

impl Eq for ReferenceUpdate {}

/// A complete, revision-pinned reference-update plan for one rename.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenameReferences {
    /// Entry before the rename.
    pub from: WorkspacePath,
    /// Entry after the rename.
    pub to: WorkspacePath,
    updates: Vec<ReferenceUpdate>,
    moved_documents: Vec<DocumentId>,
    skipped: Vec<WorkspacePath>,
    incomplete_allowed: bool,
    /// Set only on the remainder of a partially applied plan: the entry has
    /// already been renamed and only these updates are left.
    resumed: bool,
}

impl RenameReferences {
    /// Documents whose destinations change.
    #[must_use]
    pub fn updates(&self) -> &[ReferenceUpdate] {
        &self.updates
    }

    /// Whether no indexed destination needs changing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.updates.is_empty()
    }

    /// Visible Markdown files the planning scan could not read or decode.
    /// Their references, if any, are not part of this plan.
    #[must_use]
    pub fn skipped(&self) -> &[WorkspacePath] {
        &self.skipped
    }

    /// Whether every visible Markdown file was scanned.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.skipped.is_empty()
    }

    /// Whether applying an incomplete plan was explicitly accepted.
    #[must_use]
    pub fn incomplete_allowed(&self) -> bool {
        self.incomplete_allowed
    }

    /// Explicitly accepts applying this plan although [`Self::skipped`] files
    /// could not be scanned; without it an incomplete plan is refused.
    #[must_use]
    pub fn allow_incomplete(mut self) -> Self {
        self.incomplete_allowed = true;
        self
    }

    /// Whether this is the remainder of a partially applied plan.
    #[must_use]
    pub fn is_resumed(&self) -> bool {
        self.resumed
    }

    /// Builds a plan while streaming a fresh snapshot; unaffected source text
    /// is dropped immediately instead of being retained by the public index.
    pub(crate) fn plan(
        from: &WorkspacePath,
        to: &WorkspacePath,
        snapshot: &WorkspaceSnapshot,
    ) -> Result<Self, WorkspaceError> {
        let mut updates = Vec::new();
        let mut failure = None;
        let skipped = snapshot.scan(|source| {
            let document = index_document(snapshot, &source);
            let new_source = document
                .path()
                .rebase(from, to)
                .unwrap_or_else(|| document.path().clone());
            let mut edits = Vec::new();
            for link in document.links() {
                let new_target = match (&link.target, link.status) {
                    (Some(old_target), _) => Some(
                        old_target
                            .rebase(from, to)
                            .unwrap_or_else(|| old_target.clone()),
                    ),
                    // `WorkspacePath` is never empty, so a valid `None` target
                    // denotes the workspace root directory. It stays put even
                    // when the source document moves.
                    (None, crate::LinkStatus::Valid) => None,
                    (None, _) => continue,
                };
                if new_source == *document.path() && new_target == link.target {
                    continue;
                }
                let relative = relative_path(new_source.parent().as_ref(), new_target.as_ref());
                let replacement = format!("{}{}", encode_path(&relative), link.raw_suffix);
                if replacement != link.raw {
                    edits.push(TextEdit::replace(link.edit_span.clone(), replacement));
                }
            }
            if edits.is_empty() {
                return true;
            }
            edits.sort_by_key(|edit| edit.range.start);
            let mut updated = source.text.clone();
            // Validate edit ordering and UTF-8 boundaries before any rename or
            // write; a malformed plan is an error, never a skipped fallback.
            if let Err(error) = updated.apply_edits(&edits) {
                failure = Some(WorkspaceError::Edit {
                    path: shown(document.path()),
                    reason: error.to_string(),
                });
                return false;
            }
            let updated_bytes = if source.id.is_some() {
                Vec::new()
            } else {
                source.metadata.encode(&updated)
            };
            updates.push(ReferenceUpdate {
                path: document.path().clone(),
                edits,
                revision: document.revision(),
                id: source.id,
                original_bytes: source.original_bytes,
                updated_bytes,
                original_text: source.text.clone(),
            });
            true
        });
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(Self {
            from: from.clone(),
            to: to.clone(),
            updates,
            moved_documents: Vec::new(),
            skipped,
            incomplete_allowed: false,
            resumed: false,
        })
    }
}

impl WorkspaceSession {
    /// Plans exact CST `Destination` updates without changing the file system.
    /// Only real entries are indexed for reference updates; moving a symlink
    /// does not move its target and therefore produces no reference edits.
    ///
    /// # Errors
    ///
    /// Returns the side-effect-free [`WorkspaceSession::check_rename`] errors.
    pub fn plan_rename_references(
        &self,
        from: &WorkspacePath,
        to: &WorkspacePath,
    ) -> Result<RenameReferences, WorkspaceError> {
        self.check_rename(from, to)?;
        let mut plan = RenameReferences::plan(from, to, &self.snapshot())?;
        if std::fs::symlink_metadata(self.absolute(from))
            .is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            plan.updates.clear();
            plan.skipped.clear();
        }
        plan.moved_documents = self
            .registry
            .iter()
            .filter_map(|(id, document)| document.path.rebase(from, to).map(|_| id))
            .collect();
        Ok(plan)
    }
}

fn session_error(path: &WorkspacePath, error: SessionError) -> WorkspaceError {
    match error {
        SessionError::RevisionConflict { expected, current } => WorkspaceError::RevisionConflict {
            path: shown(path),
            expected,
            current,
        },
        other => WorkspaceError::Edit {
            path: shown(path),
            reason: other.to_string(),
        },
    }
}

pub(crate) fn relative_path(
    source_parent: Option<&WorkspacePath>,
    target: Option<&WorkspacePath>,
) -> String {
    let parent: Vec<&str> = source_parent
        .map(WorkspacePath::components)
        .into_iter()
        .flatten()
        .collect();
    let target: Vec<&str> = target
        .map(WorkspacePath::components)
        .into_iter()
        .flatten()
        .collect();
    let common = parent
        .iter()
        .zip(&target)
        .take_while(|(left, right)| left == right)
        .count();
    let mut parts = vec![".."; parent.len() - common];
    parts.extend_from_slice(&target[common..]);
    parts.join("/")
}

/// Percent-encode destination path delimiters and whitespace while retaining
/// readable UTF-8 names. The index percent-decodes paths before comparison, so
/// this encoding does not change the file identity.
pub(crate) fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for character in path.chars() {
        if !character.is_ascii()
            || character.is_ascii_alphanumeric()
            || matches!(character, '/' | '-' | '.' | '_' | '~')
        {
            out.push(character);
        } else {
            push_percent(&mut out, character);
        }
    }
    out
}

fn push_percent(out: &mut String, character: char) {
    let mut bytes = [0; 4];
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for byte in character.encode_utf8(&mut bytes).as_bytes() {
        out.push('%');
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0xf)]));
    }
}

#[cfg(test)]
mod tests {
    use super::encode_path;

    #[test]
    fn destination_encoding_preserves_unicode_and_escapes_path_delimiters() {
        assert_eq!(encode_path("../新 目录/a#b.md"), "../新%20目录/a%23b.md");
    }
}
