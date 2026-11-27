//! CST-based reference edits for file and directory renames.

use std::collections::BTreeSet;

use pica_buffer::{Revision, Rope, TextEdit, Timestamp, Transaction, TransactionOrigin};
use pica_editor::SessionError;

use crate::atomic::write_atomic;
use crate::error::WorkspaceError;
use crate::index::index_document;
use crate::path::WorkspacePath;
use crate::registry::file_id;
use crate::session::{DocumentId, WorkspaceSession, shown};
use crate::snapshot::WorkspaceSnapshot;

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

    /// Builds a plan while streaming a fresh snapshot; unaffected source text
    /// is dropped immediately instead of being retained by the public index.
    pub(crate) fn plan(
        from: &WorkspacePath,
        to: &WorkspacePath,
        snapshot: &WorkspaceSnapshot,
    ) -> Result<Self, WorkspaceError> {
        let mut updates = Vec::new();
        let mut failure = None;
        snapshot.scan(|source| {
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
        }
        plan.moved_documents = self
            .registry
            .iter()
            .filter_map(|(id, document)| document.path.rebase(from, to).map(|_| id))
            .collect();
        Ok(plan)
    }

    /// Renames an entry and applies a previously computed reference plan.
    /// Open documents keep their ids and receive one undoable user
    /// `Transaction`; disk-only documents are atomically replaced with their
    /// original BOM and line endings. The returned ids include moved or edited
    /// open documents so UI hosts can invalidate their views.
    ///
    /// All known revisions and disk bytes are checked before the rename. This
    /// is not a cross-file transaction: an I/O failure after the rename can
    /// leave earlier updates applied and is returned rather than hidden.
    ///
    /// # Errors
    ///
    /// Returns rename, revision-conflict, external-disk-change, sandbox and I/O
    /// errors. A late error does not imply that earlier changes were rolled back.
    pub fn apply_rename_references(
        &mut self,
        plan: RenameReferences,
    ) -> Result<Vec<DocumentId>, WorkspaceError> {
        self.apply_rename_references_with_origin(plan, TransactionOrigin::User)
    }

    /// Applies a reference plan with an explicit transaction origin. MCP uses
    /// this to make every open-document edit an attributed, undoable agent step.
    ///
    /// # Errors
    ///
    /// Has the same preflight and non-transactional multi-file semantics as
    /// [`WorkspaceSession::apply_rename_references`].
    pub fn apply_rename_references_with_origin(
        &mut self,
        plan: RenameReferences,
        origin: TransactionOrigin,
    ) -> Result<Vec<DocumentId>, WorkspaceError> {
        self.check_rename(&plan.from, &plan.to)?;
        self.preflight_references(&plan)?;
        self.rename(&plan.from, &plan.to)?;

        let mut changed = BTreeSet::new();
        changed.extend(plan.moved_documents.iter().copied());
        for update in plan.updates {
            let path = update
                .path
                .rebase(&plan.from, &plan.to)
                .unwrap_or_else(|| update.path.clone());
            if let Some(id) = update.id {
                let document = self
                    .registry
                    .get_mut(id)
                    .ok_or(WorkspaceError::UnknownDocument(id))?;
                document
                    .session
                    .commit(
                        None,
                        &Transaction::new(update.edits).with_origin(origin.clone()),
                        update.revision,
                        Timestamp::default(),
                    )
                    .map_err(|error| session_error(&path, error))?;
                changed.insert(id);
            } else {
                let real = self.checked_real(&path)?;
                let bytes = std::fs::read(&real)
                    .map_err(|error| WorkspaceError::from_io(shown(&path), error))?;
                if update.original_bytes.as_deref() != Some(bytes.as_slice()) {
                    return Err(WorkspaceError::DiskChanged { path: shown(&path) });
                }
                write_atomic(&real, &update.updated_bytes)?;
            }
        }
        Ok(changed.into_iter().collect())
    }

    /// Plans and applies reference updates for a file or directory rename.
    ///
    /// # Errors
    ///
    /// See [`WorkspaceSession::plan_rename_references`] and
    /// [`WorkspaceSession::apply_rename_references`].
    pub fn rename_with_references(
        &mut self,
        from: &WorkspacePath,
        to: &WorkspacePath,
    ) -> Result<Vec<DocumentId>, WorkspaceError> {
        let plan = self.plan_rename_references(from, to)?;
        self.apply_rename_references(plan)
    }

    fn preflight_references(&self, plan: &RenameReferences) -> Result<(), WorkspaceError> {
        for update in &plan.updates {
            if let Some(id) = update.id {
                let document = self
                    .registry
                    .get(id)
                    .ok_or(WorkspaceError::UnknownDocument(id))?;
                let current = document.session.revision();
                if Some(current) != update.revision {
                    return Err(WorkspaceError::RevisionConflict {
                        path: shown(&update.path),
                        expected: update.revision.unwrap_or_default(),
                        current,
                    });
                }
            } else {
                let real = self.checked_real(&update.path)?;
                let metadata = std::fs::metadata(&real)
                    .map_err(|error| WorkspaceError::from_io(shown(&update.path), error))?;
                if self.registry.lookup(&real, file_id(&metadata)).is_some() {
                    return Err(WorkspaceError::DocumentOpen {
                        path: shown(&update.path),
                    });
                }
                if metadata.permissions().readonly() {
                    return Err(WorkspaceError::ReadOnly {
                        path: shown(&update.path),
                    });
                }
                let bytes = std::fs::read(&real)
                    .map_err(|error| WorkspaceError::from_io(shown(&update.path), error))?;
                if update.original_bytes.as_deref() != Some(bytes.as_slice()) {
                    return Err(WorkspaceError::DiskChanged {
                        path: shown(&update.path),
                    });
                }
            }
        }
        Ok(())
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
