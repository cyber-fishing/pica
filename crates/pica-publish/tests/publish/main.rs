//! Headless tests of the publish adapter layer: the generic steps through a fake
//! blog target, and the Git remote adapter against local bare repositories.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;
mod flow;
mod git_remote;
mod state;
