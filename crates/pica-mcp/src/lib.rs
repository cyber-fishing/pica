//! Built-in Model Context Protocol server for Pica.
//!
//! Exposes workspace resources and semantic read/write tools to external agents
//! over newline-delimited JSON-RPC on stdio. Every write passes one gate that
//! applies the workspace's [`WriteMode`]; accepting a pending proposal is a
//! human action on [`McpServer`], never an MCP method.
//! See `docs/mcp-server.zh-CN.md` §3–§6. This crate must never depend on `gpui`.

mod clock;
mod convert;
mod error;
mod methods;
mod policy;
mod proposal;
mod protocol;
mod resources;
mod sections;
mod server;
mod splice;
mod tools;

pub use error::{ErrorCode, McpError, ToolFailure};
pub use proposal::{PendingAgentProposal, ProposalAction, ProposalId, ProposalOutcome};
pub use server::{McpServer, ServerConfig, WriteMode};
