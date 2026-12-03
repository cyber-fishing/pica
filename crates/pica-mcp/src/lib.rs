//! Built-in Model Context Protocol server for Pica.
//!
//! Exposes workspace resources and semantic read/write tools to external agents
//! over newline-delimited JSON-RPC on stdio. Every write passes one gate that
//! applies the workspace's [`WriteMode`]. The desktop and registered Live
//! Reviewers resolve pending proposals through the same commit gate.
//! See `docs/mcp-server.zh-CN.md` §3–§6. This crate must never depend on `gpui`.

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
mod resources;
mod revision;
mod sections;
mod server;
mod splice;
pub mod stdio;
mod tools;
mod views;

pub use activity::{AgentChange, AgentEditRange};
pub use error::{ErrorCode, McpError, ToolFailure};
pub use history::{DecisionActor, ProposalState, ReviewDecision};
pub use identity::LiveAgent;
pub use live::{
    ExportApprovalJob, ExportApprovalResult, LiveDiagnosticsReport, LiveExport, LiveExportResult,
    LiveFixBatch, LiveFixFile, LiveFixJob, LiveMessage, LivePreparedFix, LiveReadResponse,
    LiveRename, LiveRenameResult, LiveSearch, RevealRequest,
};
pub use preview::{PreviewHunk, PreviewStatus, ProposalManifest, ProposalPreviewPage};
pub use proposal::{
    ExportAction, PendingAgentProposal, ProposalAction, ProposalId, ProposalOutcome,
    RenameUpdateOutcome,
};
pub use revision::RevisionToken;
pub use server::{McpServer, ServerConfig, WriteMode};
