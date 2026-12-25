//! Consolidated integration test binary for faster linking and smaller target/.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

mod content_invariants_props;
mod disk;
mod dry_run;
mod embedded;
mod files;
mod glossary_walker;
mod handoff_media_walker;
#[cfg(unix)]
mod hardening;
mod inbox_handoff;
mod index;
mod lint;
mod listing;
mod media;
mod recovery;
mod registry;
mod rename_partial;
mod rename_references;
mod resource;
mod resources;
mod sandbox;
mod save;
mod search;
mod sidecar;
mod simulation_walker;
mod site_visibility_safety;
mod staged_open;
mod tree;
mod watch;
