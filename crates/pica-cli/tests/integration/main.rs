//! Consolidated integration test binary for faster linking and smaller target/.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../common/mod.rs"]
mod common;

mod artifact_prompt;
mod askpass;
mod backup;
mod block_ref_and_attribution;
mod check;
mod cli;
mod comment;
mod control;
mod export;
mod export_site;
mod format;
mod glossary;
#[cfg(unix)]
mod hardening;
mod issue_420;
mod issue_506;
mod issue_595_agent_gate;
mod plugins;
mod search;
#[cfg(feature = "dev-tools")]
mod state_graph;
