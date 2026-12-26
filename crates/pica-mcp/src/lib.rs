//! Pure headless CLI and Desktop semantic command engine for Pica.
//!
//! Executes workspace read/write commands in-process through
//! [`McpServer::execute_command`] and transactional [`McpServer::execute_batch`]
//! over a single canonical `WorkspaceSession` / `Rope` and lossless CST (with no
//! MCP JSON-RPC or stdio server layer).
//!
//! Every write passes one gate that enforces [`WriteMode`], optimistic
//! `expected_revision` and CST block-fingerprint (`#path~4char` / `STALE_REF`)
//! checks, multi-agent collision tracking ([`AgentActivityTracker`]), and
//! human-in-the-loop review proposals ([`ProposalManifest`],
//! [`ProposalPreviewPage`], [`McpServer::accept_proposal`],
//! [`McpServer::reject_proposal`]).
//!
//! This crate must never depend on `gpui` or `rune`.

mod activity;
mod cache;
mod clock;
mod command_docs;
mod convert;
mod cow;
mod cow_types;
mod error;
mod gate;
mod history;
mod identity;
mod live;
mod merge;
mod methods;
mod policy;
mod preview;
mod proposal;
mod revision;
mod sections;
mod server;
mod splice;
mod tools;
pub mod verify_support;
mod views;
mod warm_workspace;

pub use activity::{
    AgentActivityTracker, AgentChange, AgentEditRange, AgentTouch, ConcurrentAgentWarning,
    DEFAULT_COLLISION_WINDOW_MS,
};
pub use command_docs::command_catalog_json;
pub use cow::{
    CowBaseHistory, CowBranch, CowBranchId, CowBranchSummary, CowDocumentReplica, CowMergeReport,
    CowMergedFileReport, CowSessionStore, PendingMergeConflict,
};
pub use error::{ErrorCode, McpError, ToolFailure};
pub use history::{DecisionActor, ProposalState, ReviewDecision};
pub use identity::{
    AGENT_ENV_FINGERPRINTS, LiveAgent, agent_from_env, agent_from_env_lookup,
    resolve_client_identity, resolve_client_identity_with,
};
pub use live::{ExportApprovalJob, ExportApprovalResult, RevealRequest};
pub use merge::{
    AgentBranchInput, ConflictVariant, MergeChoice, MergeConflict, MergedHunk, MultiMergeResult,
    ThreeWayOutcome, apply_conflict_resolution, multi_branch_merge, resolve_conflict_text,
    three_way_merge,
};
pub use methods::BatchOperation;
pub use preview::{PreviewHunk, PreviewStatus, ProposalManifest, ProposalPreviewPage};
pub use proposal::{
    ExportAction, PendingAgentProposal, ProposalAction, ProposalId, ProposalOutcome,
    RenameUpdateOutcome,
};
pub use revision::RevisionToken;
pub use sections::{Section, sections};
pub use server::{DEFAULT_MAX_RESPONSE_CHARS, McpServer, ServerConfig, WriteMode};
pub use tools::workspace_search_structured::{ParsedSearchDoc, search_structured_in_memory};
pub use warm_workspace::{
    MAX_WARM_BYTES, MAX_WARM_DOCS, WarmWorkspace, WarmWorkspaceEvent, is_write_command,
};
