//! Consolidated integration test binary for faster linking and smaller target/.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

mod docx_create;
mod docx_import;
mod docx_link;
mod docx_push;
mod docx_sync;
