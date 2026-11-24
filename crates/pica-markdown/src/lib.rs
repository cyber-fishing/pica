//! The single Markdown front end of Pica.
//!
//! Every consumer in the product — live rendering, source mode, structural
//! commands, diagnostics, workspace indexes, export and the MCP server — reads
//! the same incremental lossless Green/Red concrete syntax tree built here.
//! See `docs/markdown-frontend.zh-CN.md`.
//!
//! This crate performs no file or network I/O and must never depend on `gpui`.

mod block;
mod debug;
mod dialect;
mod green;
mod lexer;
mod red;
mod refs;
mod syntax_kind;
mod text;
mod tree;

pub use debug::debug_tree;
pub use dialect::DialectFlags;
pub use green::{GreenChild, GreenNode, GreenToken, NodeFlags};
pub use lexer::{Tokens, token_text_matches, tokenize};
pub use red::{RedElement, RedNode, RedToken};
pub use refs::{FootnoteEntry, LinkDefinition, ReferenceIndex, normalize_label};
pub use syntax_kind::{SyntaxKind, TokenKind};
pub use tree::{InputEdit, SyntaxTree};
