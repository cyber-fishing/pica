//! Semantic control-plane engine and minimal MCP protocol foundation for Pica.
//!
//! Executes workspace read/write commands through [`McpServer::execute_command`]
//! over a single canonical `WorkspaceSession` / `Rope` and CST. Every write
//! passes one gate that enforces [`WriteMode`], optimistic `expected_revision`
//! checks, and human review proposals ([`ProposalManifest`],
//! [`ProposalPreviewPage`], [`McpServer::accept_proposal`],
//! [`McpServer::reject_proposal`]).
//!
//! Also preserves the minimal newline-delimited JSON-RPC framing (`stdio`),
//! protocol parsing, and identity types (`LiveAgent`) used as the base for the
//! compact MCP facade. This crate must never depend on `gpui` or `rune`.

mod activity;
mod cache;
mod clock;
mod convert;
mod error;
mod gate;
mod history;
mod identity;
mod live;
mod methods;
mod policy;
mod preview;
mod proposal;
mod protocol;
mod revision;
mod sections;
mod server;
mod splice;
pub mod stdio;
mod tools;
mod views;

pub use activity::{
    AgentActivityTracker, AgentChange, AgentEditRange, AgentTouch, ConcurrentAgentWarning,
    DEFAULT_COLLISION_WINDOW_MS,
};
pub use error::{ErrorCode, McpError, ToolFailure};
pub use history::{DecisionActor, ProposalState, ReviewDecision};
pub use identity::{
    AGENT_ENV_FINGERPRINTS, LiveAgent, agent_from_env, agent_from_env_lookup,
    resolve_client_identity, resolve_client_identity_with,
};
pub use live::{ExportApprovalJob, ExportApprovalResult, RevealRequest};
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
