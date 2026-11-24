//! The single Markdown front end of Pica.
//!
//! Every consumer in the product — live rendering, source mode, structural
//! commands, diagnostics, workspace indexes, export and the MCP server — reads
//! the same incremental lossless Green/Red concrete syntax tree built here.
//! See `docs/markdown-frontend.zh-CN.md`.
//!
//! This crate performs no file or network I/O and must never depend on `gpui`.

mod dialect;
mod green;
mod syntax_kind;

pub use dialect::DialectFlags;
pub use green::{GreenChild, GreenNode, GreenToken, NodeFlags};
pub use syntax_kind::{SyntaxKind, TokenKind};
