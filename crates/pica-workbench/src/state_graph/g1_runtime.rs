//! Production runtime model for `G1` (Window Session Mode & Primary Surface).
//!
//! Enforces top-level data-scope invariants (e.g. `SingleFile` never writes
//! workspace sidecar/session stores; `ReadOnly` and non-document surfaces never
//! allow `Write(S1)`) and traces surface/projection transitions in [`TransitionTrace`].

use super::{StoreOp, SubgraphId, TransitionEntry, TransitionOutcome, TransitionTrace};

/// Canonical `G1` node mirroring `catalog::g1_window_surface_spec()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum G1Node {
    /// Compact keyboard-first Launcher (`560x500`).
    Launcher,
    /// Workspace Markdown Live WYSIWYG editing stage.
    WorkspaceDocLive,
    /// Workspace Markdown Raw Source editing stage.
    WorkspaceDocRaw,
    /// Workspace Markdown Read-Only viewing stage.
    WorkspaceDocReadOnly,
    /// Folder Gallery / List browser.
    WorkspaceFolderBrowser,
    /// Per-pane isolated read-only PDF viewer.
    WorkspacePdf,
    /// Read-only image / audio / video / binary resource viewer.
    WorkspaceResource,
    /// Workbench utility page (Problems / Review / Tasks / Artifacts).
    WorkspaceUtility,
    /// Single-section Settings page.
    WorkspaceSettings,
    /// Independent Syntax Studio surface.
    WorkspaceSyntaxStudio,
    /// Standalone Single-File editor window (no parent folder scan/pollution).
    SingleFileDoc,
    /// Standalone Quick Note Inbox notebook window.
    QuickNoteInbox,
}

impl G1Node {
    /// All 12 `G1` node variants.
    pub const ALL: [Self; 12] = [
        Self::Launcher,
        Self::WorkspaceDocLive,
        Self::WorkspaceDocRaw,
        Self::WorkspaceDocReadOnly,
        Self::WorkspaceFolderBrowser,
        Self::WorkspacePdf,
        Self::WorkspaceResource,
        Self::WorkspaceUtility,
        Self::WorkspaceSettings,
        Self::WorkspaceSyntaxStudio,
        Self::SingleFileDoc,
        Self::QuickNoteInbox,
    ];

    /// Matching node ID inside `catalog::g1_window_surface_spec()`.
    #[must_use]
    pub const fn g1_node_id(self) -> &'static str {
        match self {
            Self::Launcher => "Launcher",
            Self::WorkspaceDocLive => "WorkspaceDocLive",
            Self::WorkspaceDocRaw => "WorkspaceDocRaw",
            Self::WorkspaceDocReadOnly => "WorkspaceDocReadOnly",
            Self::WorkspaceFolderBrowser => "WorkspaceFolderBrowser",
            Self::WorkspacePdf => "WorkspacePdf",
            Self::WorkspaceResource => "WorkspaceResource",
            Self::WorkspaceUtility => "WorkspaceUtility",
            Self::WorkspaceSettings => "WorkspaceSettings",
            Self::WorkspaceSyntaxStudio => "WorkspaceSyntaxStudio",
            Self::SingleFileDoc => "SingleFileDoc",
            Self::QuickNoteInbox => "QuickNoteInbox",
        }
    }

    /// Returns `true` when this `G1` node permits mutating `S1` (`Rope`).
    #[must_use]
    pub const fn allows_doc_write(self) -> bool {
        matches!(
            self,
            Self::WorkspaceDocLive
                | Self::WorkspaceDocRaw
                | Self::SingleFileDoc
                | Self::QuickNoteInbox
        )
    }

    /// Returns `true` when this `G1` node may write workspace-scoped `S6` (`SessionState`).
    #[must_use]
    pub const fn allows_workspace_session_write(self) -> bool {
        matches!(
            self,
            Self::WorkspaceDocLive
                | Self::WorkspaceDocRaw
                | Self::WorkspaceSettings
                | Self::WorkspaceSyntaxStudio
        )
    }

    /// Returns `true` when this `G1` node may write workspace-scoped `S5` sidecars/assets.
    #[must_use]
    pub const fn allows_sidecar_write(self) -> bool {
        matches!(self, Self::WorkspaceDocLive | Self::WorkspaceSyntaxStudio)
    }
}

/// Zero-allocation edge check mirroring `catalog::g1_window_surface_spec()`.
#[must_use]
pub(crate) fn is_legal_g1_edge(from: G1Node, action: &str, to: G1Node) -> bool {
    matches!(
        (from, action, to),
        (G1Node::Launcher, "open_workspace", G1Node::WorkspaceDocLive)
            | (G1Node::Launcher, "open_single_file", G1Node::SingleFileDoc)
            | (G1Node::Launcher, "open_quick_note", G1Node::QuickNoteInbox)
            | (
                G1Node::WorkspaceDocLive,
                "edit_doc",
                G1Node::WorkspaceDocLive
            )
            | (G1Node::WorkspaceDocLive, "to_raw", G1Node::WorkspaceDocRaw)
            | (
                G1Node::WorkspaceDocLive,
                "to_readonly",
                G1Node::WorkspaceDocReadOnly
            )
            | (
                G1Node::WorkspaceDocLive,
                "open_folder_browser",
                G1Node::WorkspaceFolderBrowser
            )
            | (G1Node::WorkspaceDocLive, "open_pdf", G1Node::WorkspacePdf)
            | (
                G1Node::WorkspaceDocLive,
                "open_resource",
                G1Node::WorkspaceResource
            )
            | (
                G1Node::WorkspaceDocLive,
                "open_utility",
                G1Node::WorkspaceUtility
            )
            | (
                G1Node::WorkspaceDocLive,
                "open_settings",
                G1Node::WorkspaceSettings
            )
            | (
                G1Node::WorkspaceDocLive,
                "open_syntax_studio",
                G1Node::WorkspaceSyntaxStudio
            )
            | (
                G1Node::WorkspaceDocLive,
                "return_launcher",
                G1Node::Launcher
            )
            | (G1Node::WorkspaceDocRaw, "edit_doc", G1Node::WorkspaceDocRaw)
            | (G1Node::WorkspaceDocRaw, "to_live", G1Node::WorkspaceDocLive)
            | (
                G1Node::WorkspaceDocRaw,
                "to_readonly",
                G1Node::WorkspaceDocReadOnly
            )
            | (
                G1Node::WorkspaceDocReadOnly,
                "to_live",
                G1Node::WorkspaceDocLive
            )
            | (
                G1Node::WorkspaceDocReadOnly,
                "to_raw",
                G1Node::WorkspaceDocRaw
            )
            | (
                G1Node::WorkspaceFolderBrowser,
                "open_doc",
                G1Node::WorkspaceDocLive
            )
            | (
                G1Node::WorkspacePdf | G1Node::WorkspaceResource | G1Node::WorkspaceUtility,
                "return_doc",
                G1Node::WorkspaceDocLive
            )
            | (
                G1Node::WorkspaceSettings,
                "save_settings" | "close_settings",
                G1Node::WorkspaceDocLive
            )
            | (
                G1Node::WorkspaceSyntaxStudio,
                "apply_syntax" | "close_studio",
                G1Node::WorkspaceDocLive
            )
            | (G1Node::SingleFileDoc, "edit_single", G1Node::SingleFileDoc)
            | (
                G1Node::SingleFileDoc,
                "promote_workspace",
                G1Node::WorkspaceDocLive
            )
            | (G1Node::SingleFileDoc, "return_launcher", G1Node::Launcher)
            | (G1Node::QuickNoteInbox, "edit_inbox", G1Node::QuickNoteInbox)
            | (
                G1Node::QuickNoteInbox,
                "move_to_workspace",
                G1Node::WorkspaceDocLive
            )
            | (G1Node::QuickNoteInbox, "return_launcher", G1Node::Launcher)
    )
}

/// Validates and records a `G1` window/surface/projection transition in `trace`.
///
/// Returns `true` when `(from, action, to)` matches a declared edge in
/// `catalog::g1_window_surface_spec()`.
pub fn record_g1_transition(
    trace: &mut TransitionTrace,
    from: G1Node,
    action: &str,
    to: G1Node,
    effects: Vec<StoreOp>,
) -> bool {
    let legal = is_legal_g1_edge(from, action, to);
    let outcome = if legal {
        TransitionOutcome::Allowed
    } else {
        TransitionOutcome::Denied(format!(
            "undeclared G1 edge {} --({})--> {}",
            from.g1_node_id(),
            action,
            to.g1_node_id()
        ))
    };
    trace.record(TransitionEntry {
        subgraph: SubgraphId::G1WindowSurface,
        actor: "user".to_owned(),
        from_node: from.g1_node_id().to_owned(),
        action: action.to_owned(),
        to_node: to.g1_node_id().to_owned(),
        outcome,
        effects: if legal { effects } else { Vec::new() },
    });
    legal
}

/// Resolves the canonical `G1` action slug when switching between document projections.
#[must_use]
pub const fn projection_switch_action(from: G1Node, to: G1Node) -> Option<&'static str> {
    match (from, to) {
        (G1Node::WorkspaceDocLive | G1Node::WorkspaceDocReadOnly, G1Node::WorkspaceDocRaw) => {
            Some("to_raw")
        }
        (G1Node::WorkspaceDocRaw | G1Node::WorkspaceDocReadOnly, G1Node::WorkspaceDocLive) => {
            Some("to_live")
        }
        (G1Node::WorkspaceDocLive | G1Node::WorkspaceDocRaw, G1Node::WorkspaceDocReadOnly) => {
            Some("to_readonly")
        }
        _ => None,
    }
}

/// Resolves the canonical `G1` action slug when switching primary workspace surfaces
/// or window session modes (matching `catalog::g1_window_surface_spec()`).
#[must_use]
pub const fn surface_switch_action(from: G1Node, to: G1Node) -> Option<&'static str> {
    match (from, to) {
        (G1Node::Launcher, G1Node::WorkspaceDocLive) => Some("open_workspace"),
        (G1Node::Launcher, G1Node::SingleFileDoc) => Some("open_single_file"),
        (G1Node::Launcher, G1Node::QuickNoteInbox) => Some("open_quick_note"),
        (G1Node::WorkspaceDocLive, G1Node::WorkspaceFolderBrowser) => Some("open_folder_browser"),
        (G1Node::WorkspaceDocLive, G1Node::WorkspacePdf) => Some("open_pdf"),
        (G1Node::WorkspaceDocLive, G1Node::WorkspaceResource) => Some("open_resource"),
        (G1Node::WorkspaceDocLive, G1Node::WorkspaceUtility) => Some("open_utility"),
        (G1Node::WorkspaceDocLive, G1Node::WorkspaceSettings) => Some("open_settings"),
        (G1Node::WorkspaceDocLive, G1Node::WorkspaceSyntaxStudio) => Some("open_syntax_studio"),
        (G1Node::WorkspaceFolderBrowser, G1Node::WorkspaceDocLive) => Some("open_doc"),
        (
            G1Node::WorkspacePdf | G1Node::WorkspaceResource | G1Node::WorkspaceUtility,
            G1Node::WorkspaceDocLive,
        ) => Some("return_doc"),
        (G1Node::WorkspaceSettings, G1Node::WorkspaceDocLive) => Some("close_settings"),
        (G1Node::WorkspaceSyntaxStudio, G1Node::WorkspaceDocLive) => Some("close_studio"),
        (G1Node::SingleFileDoc, G1Node::WorkspaceDocLive) => Some("promote_workspace"),
        (G1Node::QuickNoteInbox, G1Node::WorkspaceDocLive) => Some("move_to_workspace"),
        (
            G1Node::WorkspaceDocLive | G1Node::SingleFileDoc | G1Node::QuickNoteInbox,
            G1Node::Launcher,
        ) => Some("return_launcher"),
        _ => projection_switch_action(from, to),
    }
}
