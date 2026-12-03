//! The document gate: the one way a tool or resource reaches a document.
//!
//! Every doc tool and doc resource goes through [`DocGate::open`] (or
//! [`DocGate::open_expecting`] for writes), so the rules cannot be forgotten:
//! the path must be a Markdown file the file tree lists, the document is
//! opened and reconciled with the file on disk, and the client's revision is
//! a server-wide token (see [`crate::revision`]).

use pica_buffer::TextEdit;
use pica_editor::DocumentSession;
use pica_markdown::DiagnosticSet;
use pica_workspace::{DiskState, DocumentId, WorkspacePath, WorkspaceSession};

use crate::cache::DocumentCache;
use pica_export::ExportEnvironment;

use crate::error::{ErrorCode, ToolFailure};
use crate::proposal::ProposalAction;
use crate::revision::{RevisionLedger, RevisionToken};

/// What a tool or resource may use to reach documents.
pub(crate) struct DocGate<'a> {
    pub(crate) workspace: &'a mut WorkspaceSession,
    pub(crate) ledger: &'a mut RevisionLedger,
    pub(crate) cache: &'a mut DocumentCache,
    /// The bundled export runtime `doc_export` runs on.
    pub(crate) export: &'a dyn ExportEnvironment,
}

/// A document that passed the gate.
#[derive(Debug)]
pub(crate) struct Opened {
    /// The resolved path.
    pub(crate) path: WorkspacePath,
    /// The open document.
    pub(crate) id: DocumentId,
    /// Its current revision token.
    pub(crate) revision: RevisionToken,
}

impl DocGate<'_> {
    /// Opens the Markdown document at `input`.
    ///
    /// The path must resolve inside the workspace and name a Markdown file
    /// ([`ErrorCode::InvalidPath`] otherwise) that the file tree lists; a file
    /// the tree does not list (hidden, ignored) is [`ErrorCode::NotFound`], the
    /// same answer as for a missing file. The document is then opened and
    /// reconciled with its file: a changed file reloads a clean document in
    /// place (which gets a fresh revision token) and is an
    /// [`ErrorCode::DiskConflict`] for one with unsaved edits.
    ///
    /// # Errors
    ///
    /// Returns the failures above or the workspace's.
    pub(crate) fn open(&mut self, input: &str) -> Result<Opened, ToolFailure> {
        let path = self.workspace.resolve(input)?;
        if !path.is_markdown() {
            return Err(ToolFailure::new(
                ErrorCode::InvalidPath,
                format!("not a Markdown file (.md, .markdown): {path}"),
            ));
        }
        if !self.workspace.is_listed(&path)? {
            return Err(not_found(&path));
        }
        let already_open = self.workspace.find_open(&path).is_some();
        let opened = self.workspace.open_document(&path)?;
        let id = match self.workspace.reconcile_with_disk(opened)? {
            DiskState::Unchanged => opened,
            DiskState::Reloaded(fresh) => {
                self.cache.replace(opened, fresh);
                fresh
            }
            DiskState::Diverged => {
                return Err(ToolFailure::new(
                    ErrorCode::DiskConflict,
                    format!(
                        "{path} changed on disk while the editor holds unsaved changes; \
                         the user has to resolve this first"
                    ),
                ));
            }
        };
        if !already_open {
            self.cache.track(id);
        }
        self.cache.touch(id);
        let revision = self.current_token(id)?;
        Ok(Opened { path, id, revision })
    }

    /// Like [`DocGate::open`], and checks that the document is at the revision
    /// token the client expects.
    ///
    /// # Errors
    ///
    /// Returns [`ErrorCode::RevisionConflict`] carrying the current token, or
    /// the failures of [`DocGate::open`].
    pub(crate) fn open_expecting(
        &mut self,
        input: &str,
        expected: RevisionToken,
    ) -> Result<Opened, ToolFailure> {
        let opened = self.open(input)?;
        if opened.revision != expected {
            return Err(revision_conflict(opened.revision));
        }
        Ok(opened)
    }

    /// The session behind an id the gate returned.
    ///
    /// # Errors
    ///
    /// Returns [`ErrorCode::Internal`] if the document is gone.
    pub(crate) fn session(&self, id: DocumentId) -> Result<&DocumentSession, ToolFailure> {
        self.workspace.document(id).ok_or_else(missing_document)
    }

    /// Structural, semantic, embedded-language, resource and configured lint diagnostics.
    pub(crate) fn diagnostics(&self, id: DocumentId) -> Result<DiagnosticSet, ToolFailure> {
        self.session(id)?;
        Ok(self.workspace.diagnostics_with_resources(id))
    }

    /// The edits as a proposal action on `opened`, after checking that they
    /// are valid for its text.
    ///
    /// # Errors
    ///
    /// Returns [`ErrorCode::InvalidEdit`] for out-of-bounds, misplaced or
    /// overlapping edits.
    pub(crate) fn edits_action(
        &self,
        opened: &Opened,
        edits: Vec<TextEdit>,
    ) -> Result<ProposalAction, ToolFailure> {
        self.session(opened.id)?.text().validate_edits(&edits)?;
        Ok(ProposalAction::Edits {
            path: opened.path.clone(),
            base_revision: opened.revision,
            edits,
        })
    }

    /// Checks that a Markdown file may be created at, or renamed to, `path`:
    /// it must name a Markdown file and be one the file tree would list.
    ///
    /// # Errors
    ///
    /// Returns [`ErrorCode::InvalidArgument`] for a non-Markdown name and
    /// [`ErrorCode::InvalidPath`] for a hidden or ignored location.
    pub(crate) fn check_new_target(&self, path: &WorkspacePath) -> Result<(), ToolFailure> {
        if !path.is_markdown() {
            return Err(ToolFailure::new(
                ErrorCode::InvalidArgument,
                format!("only Markdown paths (.md, .markdown) are allowed: {path}"),
            ));
        }
        if !self.workspace.is_listed(path)? {
            return Err(ToolFailure::new(
                ErrorCode::InvalidPath,
                format!("{path} is hidden or ignored by the workspace and cannot be used"),
            ));
        }
        Ok(())
    }

    /// Checks that `path`, the source of a rename, is a listed Markdown file
    /// ([`ErrorCode::NotFound`] when it is not listed, like a missing file).
    ///
    /// # Errors
    ///
    /// Returns [`ErrorCode::InvalidArgument`] or [`ErrorCode::NotFound`].
    pub(crate) fn check_existing_source(&self, path: &WorkspacePath) -> Result<(), ToolFailure> {
        if !path.is_markdown() {
            return Err(ToolFailure::new(
                ErrorCode::InvalidArgument,
                format!("only Markdown paths (.md, .markdown) are allowed: {path}"),
            ));
        }
        if !self.workspace.is_listed(path)? {
            return Err(not_found(path));
        }
        Ok(())
    }

    fn current_token(&mut self, id: DocumentId) -> Result<RevisionToken, ToolFailure> {
        let revision = self.session(id)?.revision();
        Ok(self.ledger.token(id, revision))
    }
}

/// The failure of a document that does not exist or is not listed.
fn not_found(path: &WorkspacePath) -> ToolFailure {
    ToolFailure::new(ErrorCode::NotFound, format!("not found: {path}"))
}

/// The failure of a stale `expected_revision`.
pub(crate) fn revision_conflict(current: RevisionToken) -> ToolFailure {
    ToolFailure::new(
        ErrorCode::RevisionConflict,
        "the document changed since expected_revision; re-read it and retry",
    )
    .with("current_revision", current.get())
}

/// The failure of a document id that no longer resolves.
pub(crate) fn missing_document() -> ToolFailure {
    ToolFailure::new(ErrorCode::Internal, "an open document vanished")
}
