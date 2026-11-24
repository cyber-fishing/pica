//! Folder workspace engine for Pica.
//!
//! Owns the single-instance `DocumentRegistry`, the `.gitignore`-aware file tree,
//! cross-file search, the workspace index and file I/O.
//! See `docs/mcp-server.zh-CN.md` §2. This crate must never depend on `gpui`.
