//! Unified export pipeline for Pica.
//!
//! Serialises the `pica-markdown` CST into a Pandoc JSON AST and drives
//! `pandoc --from=json`. Pandoc never parses Markdown.
//! See `docs/architecture.zh-CN.md` §11.2. This crate must never depend on `gpui`.
