use std::sync::Arc;

use pica_lark::docx::{
    ConflictBlock, DocxConflict, DocxPull, DocxPush, FirstLink, ImportProgress, ImportedDoc, Keep,
    NewDocument, Upload,
};
use pica_lark::{LarkError, LocalSnapshot, SyncRecord};
use pica_workbench::actions::{
    FEISHU_CREATE_ID, FEISHU_DIFF_ID, FEISHU_IMPORT_ID, FEISHU_LINK_ID, FEISHU_SYNC_ID,
    FEISHU_UNLINK_ID,
};
use pica_workspace::{DocumentId, MediaFiles, WorkspacePath};

// ---------------------------------------------------------------------------
// 1. Commands, Status Badge & Host Actions
// ---------------------------------------------------------------------------

/// The six registered official Feishu plugin commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum FeishuCommand {
    /// `feishu.import` — Import a Feishu online document as a local note.
    Import,
    /// `feishu.link` — Link an existing local note to a Feishu document.
    Link,
    /// `feishu.create` — Create a Feishu document from an existing local note.
    Create,
    /// `feishu.sync` — Check and synchronize a linked note with Feishu.
    Sync,
    /// `feishu.diff` — Show a strictly read-only diff against Feishu.
    Diff,
    /// `feishu.unlink` — Remove local sync metadata without touching files.
    Unlink,
}

impl FeishuCommand {
    /// All six registered Feishu commands in display order.
    pub(crate) const ALL: [Self; 6] = [
        Self::Import,
        Self::Link,
        Self::Create,
        Self::Sync,
        Self::Diff,
        Self::Unlink,
    ];

    /// Stable product action ID from `pica-workbench`.
    #[must_use]
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::Import => FEISHU_IMPORT_ID,
            Self::Link => FEISHU_LINK_ID,
            Self::Create => FEISHU_CREATE_ID,
            Self::Sync => FEISHU_SYNC_ID,
            Self::Diff => FEISHU_DIFF_ID,
            Self::Unlink => FEISHU_UNLINK_ID,
        }
    }

    /// Resolves a registered Feishu command ID.
    #[must_use]
    pub(crate) fn from_id(id: &str) -> Option<Self> {
        let trimmed = id.trim();
        Self::ALL
            .into_iter()
            .find(|cmd| cmd.id().eq_ignore_ascii_case(trimmed))
    }
}

/// Last known remote state learned from an explicit sync check (never polled).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum RemoteState {
    /// The remote Feishu document moved past Base.
    Updated,
    /// Both the local note and remote Feishu document edited overlapping lines.
    Conflict,
}

/// Status-bar synchronization state for the active note.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum FeishuLinkStatus {
    /// Note is not linked to any Feishu document.
    #[default]
    Unlinked,
    /// Note matches Base and no remote update is known.
    Synced,
    /// Local note differs from Base.
    LocalChanges,
    /// Last explicit check found remote changes.
    RemoteUpdated,
    /// Last explicit check found overlapping conflicts.
    Conflict,
}

/// Host actions emitted by [`FeishuHostState`] for the workbench shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FeishuHostAction {
    /// Open or focus the workspace-relative Markdown note path.
    OpenNote(String),
    /// Signals that approved pulled/merged text was committed to `path` via a
    /// single undoable `DocumentSession` transaction so the shell can refresh
    /// editor projections, outline, and status.
    ApplyPulledText {
        /// Workspace-relative path of the updated Markdown note.
        path: String,
        /// Approved pulled or merged Markdown text.
        text: String,
    },
    /// Ephemeral user-facing toast message.
    Toast(String),
    /// Persistent workbench notice (for example skipped media warnings).
    Notice(String),
}

// ---------------------------------------------------------------------------
// 3. Background FeishuConnectionProbe (Settings → Plugins → Feishu)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// 4. Modal Definitions & Interactive Block-by-Block Conflict Resolver
// ---------------------------------------------------------------------------

/// Purpose of the validated URL / token input dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UrlPurpose {
    /// Import a Feishu document into `directory` (`None` is workspace root).
    Import {
        /// Optional target workspace directory.
        directory: Option<WorkspacePath>,
    },
    /// Link an existing local note to a Feishu document.
    Link {
        /// Target workspace-relative note path.
        path: WorkspacePath,
    },
}

/// Destination option when creating a new Feishu document from a local note.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CreateDestination {
    /// User's personal space root (`CreateParent::Root`).
    #[default]
    MySpace,
    /// User's personal Wiki library (`CreateParent::Position("my_library")`).
    MyLibrary,
    /// Explicit Drive folder or Wiki node URL/token (`CreateParent::Token`).
    FolderOrWiki,
}

impl CreateDestination {
    #[must_use]
    pub(super) const fn index(self) -> usize {
        match self {
            Self::MySpace => 0,
            Self::MyLibrary => 1,
            Self::FolderOrWiki => 2,
        }
    }

    #[must_use]
    pub(super) const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::MyLibrary,
            2 => Self::FolderOrWiki,
            _ => Self::MySpace,
        }
    }
}

/// Review confirmation payload for Pull, Rendering follow-up, Push, or Unlink.
#[derive(Clone, Debug)]
pub(crate) enum ReviewKind {
    /// Apply remote updates or a clean three-way merge to the local note.
    Pull {
        /// Planned pull/merge payload.
        pull: Arc<DocxPull>,
        /// Target note path.
        path: WorkspacePath,
        /// Open document handle.
        document: DocumentId,
        /// Whether local text differs from `pull.result`.
        has_diff: bool,
    },
    /// Offer to align the local note with Feishu's normalized rendering after write.
    Rendering {
        /// Planned rendering pull payload.
        pull: Arc<DocxPull>,
        /// Target note path.
        path: WorkspacePath,
        /// Open document handle.
        document: DocumentId,
        /// Whether local text differs from `pull.result`.
        has_diff: bool,
    },
    /// Overwrite the linked Feishu document after explicit loss acknowledgment.
    Push {
        /// Planned overwrite payload with fail-closed loss detection.
        push: Arc<DocxPush>,
        /// Target note path.
        path: WorkspacePath,
        /// Open document handle.
        document: DocumentId,
        /// User acknowledgment checkbox state (required when `!push.losses.is_empty()`).
        acknowledged: bool,
        /// Whether local text differs from Base.
        has_diff: bool,
    },
    /// Remove local sync metadata only; leaves both note and Feishu doc untouched.
    Unlink {
        /// Persisted link record to remove.
        record: Arc<SyncRecord>,
        /// Target note path.
        path: WorkspacePath,
    },
}

/// Interactive block-by-block three-way conflict resolver state.
///
/// Non-conflicting edits from either side are automatically preserved by
/// `pica-lark`; every conflicting region is decided explicitly by the user.
#[derive(Clone, Debug)]
pub(crate) struct ConflictResolver {
    /// Headless three-way conflict plan from `pica-lark`.
    pub conflict: Arc<DocxConflict>,
    /// Target note path.
    pub path: WorkspacePath,
    /// Open document handle.
    pub document: DocumentId,
    choices: Vec<Keep>,
}

impl ConflictResolver {
    /// Creates a resolver defaulting every conflict block to [`Keep::Local`].
    #[must_use]
    pub(crate) fn new(
        conflict: Arc<DocxConflict>,
        path: WorkspacePath,
        document: DocumentId,
    ) -> Self {
        let choices = vec![Keep::Local; conflict.blocks.len()];
        Self {
            conflict,
            path,
            document,
            choices,
        }
    }

    /// Conflicting regions in document order.
    #[must_use]
    pub(crate) fn blocks(&self) -> &[ConflictBlock] {
        &self.conflict.blocks
    }

    /// Current per-block choices.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn choices(&self) -> &[Keep] {
        &self.choices
    }

    /// Current choice for block `index`.
    #[must_use]
    pub(crate) fn choice(&self, index: usize) -> Option<Keep> {
        self.choices.get(index).copied()
    }

    /// Sets the kept side for block `index`.
    pub(crate) fn set_choice(&mut self, index: usize, keep: Keep) {
        if let Some(slot) = self.choices.get_mut(index) {
            *slot = keep;
        }
    }

    /// Toggles block `index` between [`Keep::Local`] and [`Keep::Remote`].
    #[cfg(test)]
    pub(crate) fn toggle_choice(&mut self, index: usize) {
        if let Some(slot) = self.choices.get_mut(index) {
            *slot = match *slot {
                Keep::Local => Keep::Remote,
                Keep::Remote => Keep::Local,
            };
        }
    }

    /// Sets every conflict block to `keep`.
    pub(crate) fn choose_all(&mut self, keep: Keep) {
        self.choices.fill(keep);
    }

    /// Builds the resolved [`DocxPull`] with all non-conflicting edits kept.
    pub(crate) fn resolve(&self) -> Result<DocxPull, LarkError> {
        self.conflict.resolve(&self.choices)
    }
}

/// Active Feishu modal covering all six registered commands.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub(crate) enum FeishuModal {
    /// Strict `feishu.cn` Docx/Wiki URL or bare token prompt.
    UrlInput {
        /// Import or Link workflow.
        purpose: UrlPurpose,
        /// Inline validation error, if any.
        error: Option<String>,
    },
    /// Cancellable background progress dialog.
    Working {
        /// Localization key describing the active operation.
        title_key: &'static str,
        /// Latest media localization progress, when known.
        progress: Option<ImportProgress>,
    },
    /// Preview of an imported Feishu document before writing note & link.
    ImportPreview {
        /// Fetched & media-localized document.
        imported: Arc<ImportedDoc>,
        /// Optional target workspace directory.
        directory: Option<WorkspacePath>,
        /// Sanitized `.md` file name proposed for the workspace.
        suggested_name: String,
    },
    /// First-link confirmation when no common Base exists (Local vs Remote).
    FirstLink {
        /// Fetched preview with held media (zero writes until confirmed).
        link: Arc<FirstLink>,
        /// Target note path.
        path: WorkspacePath,
        /// Open document handle.
        document: DocumentId,
    },
    /// Destination selector & upload preview for creating a new remote doc.
    Create {
        /// Target workspace/note metadata and chosen parent.
        request: NewDocument,
        /// Frozen note snapshot (re-checked before upload).
        local: LocalSnapshot,
        /// Sandboxed media resolver for staging local attachments.
        files: MediaFiles,
        /// Target note path.
        path: WorkspacePath,
        /// Open document handle.
        document: DocumentId,
        /// Selected destination tab.
        destination: CreateDestination,
        /// Prepared upload preview once the user clicked Next.
        upload: Option<Arc<Upload>>,
        /// Validation or stale-note error, if any.
        error: Option<String>,
    },
    /// Read-only `DiffView` comparing local note vs remote document.
    Diff {
        /// Target note path.
        path: WorkspacePath,
        /// Remote document title.
        remote_title: String,
        /// Added lines in remote relative to local.
        additions: usize,
        /// Removed lines in local relative to remote.
        deletions: usize,
    },
    /// Explicit confirmation for Pull, Rendering follow-up, Push, or Unlink.
    Review(ReviewKind),
    /// Interactive block-by-block three-way conflict resolver.
    Conflict(ConflictResolver),
}
