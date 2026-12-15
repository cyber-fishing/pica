//! Consolidated integration test binary for faster linking and smaller target/.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod bulk;
mod history;
mod input_edit;
mod metadata;
mod segmentation;
mod smoke;
mod transform;
