//! Unified `G1 + G2` document write gate shared by editor inputs and plugins.

use super::g2_runtime::ActiveOverlaySet;
use super::{
    StoreAccess, StoreId, StoreOp, SubgraphId, TransitionEntry, TransitionOutcome, TransitionTrace,
};

/// Snapshot of host `G1 + G2` state evaluated before allowing any `Write(S1Rope)`
/// mutation (shared by editor commands and external plugin commits).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostWriteContext {
    /// Whether the active `G1` surface is a Markdown document surface.
    pub surface_is_document: bool,
    /// Whether the active document pane is in `ReadOnly` projection.
    pub projection_read_only: bool,
    /// Active `G2` overlays mounted on the window.
    pub overlays: ActiveOverlaySet,
}

/// Checks whether `actor` may emit `Write(S1Rope)` under `ctx`, logging any
/// denial (or allowed write) to `trace` when provided.
///
/// # Errors
///
/// Returns a concise static reason string when `G1` or `G2` forbids document mutation.
pub fn check_doc_write_allowed(
    ctx: HostWriteContext,
    actor: &str,
    action: &str,
    trace: Option<&mut TransitionTrace>,
) -> Result<(), &'static str> {
    let denied = if !ctx.surface_is_document {
        Some((
            SubgraphId::G1WindowSurface,
            "NonDocumentSurface",
            "active surface is not a document",
        ))
    } else if ctx.projection_read_only {
        Some((
            SubgraphId::G1WindowSurface,
            "WorkspaceDocReadOnly",
            "document is in read-only mode",
        ))
    } else if ctx.overlays.blocks_editor_input() {
        Some((
            SubgraphId::G2OverlayFocus,
            ctx.overlays.active_g2_node(),
            "blocking overlay active",
        ))
    } else {
        None
    };

    if let Some((subgraph, node, reason)) = denied {
        if let Some(t) = trace {
            t.record(TransitionEntry {
                subgraph,
                actor: actor.to_owned(),
                from_node: node.to_owned(),
                action: action.to_owned(),
                to_node: node.to_owned(),
                outcome: TransitionOutcome::Denied(reason.to_owned()),
                effects: Vec::new(),
            });
        }
        return Err(reason);
    }

    if let Some(t) = trace {
        t.record(TransitionEntry {
            subgraph: SubgraphId::G1WindowSurface,
            actor: actor.to_owned(),
            from_node: "WorkspaceDocLive".to_owned(),
            action: action.to_owned(),
            to_node: "WorkspaceDocLive".to_owned(),
            outcome: TransitionOutcome::Allowed,
            effects: vec![StoreOp::new(StoreAccess::Write, StoreId::S1Rope)],
        });
    }
    Ok(())
}
