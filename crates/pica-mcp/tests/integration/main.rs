//! Consolidated integration test binary for faster linking and smaller target/.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

mod activity;
mod doc_edits;
mod dual_tool_and_fingerprints;
mod export;
mod files;
mod fixes;
mod gate;
mod limits;
mod metadata;
mod modes;
mod multimodal_and_search;
mod outline;
mod proposal_history;
mod reading;
mod rename_partial;
mod review;
mod revisions;
mod sandbox;
mod section_edit;
mod tables;
mod workspace_diagnostics;
