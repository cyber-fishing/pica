//! Headless editor core for Pica.
//!
//! Owns the document-level shared truth (`DocumentSession`), per-pane view state
//! (`PaneState`), the `DisplayMap` projection and the pure structural commands.
//! See `docs/architecture.zh-CN.md` §3, §6, §7 and §8.3. This crate must never
//! depend on `gpui`.
