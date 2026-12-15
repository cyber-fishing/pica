//! Consolidated integration test binary for faster linking and smaller target/.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod site_support;
mod support;

mod assets;
mod ast_blocks;
mod ast_inlines;
mod ast_meta;
mod ast_props;
mod ast_safety;
mod batch;
mod custom_syntax_export;
#[cfg(unix)]
mod decoys;
mod differential;
mod environment_job;
mod glossary_export;
mod media_embeds;
mod portable;
mod real_pandoc;
#[cfg(unix)]
mod runner;
#[cfg(unix)]
mod runtime_status;
mod site;
mod site_hidden;
