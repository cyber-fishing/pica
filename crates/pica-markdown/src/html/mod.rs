//! A minimal HTML fragment renderer for the CST.
//!
//! It exists for the CommonMark conformance suite and for clipboard
//! fragments. It only reads the concrete syntax tree (resolving inline
//! content through [`SyntaxTree::inline`]); it contains no parsing logic.
//! For the CommonMark constructs its output is byte-identical to the
//! reference implementation, commonmark.js.

mod blocks;
mod code;
mod escape;
mod extensions;
mod inlines;

use std::collections::HashMap;

use pica_buffer::TextSource;

use self::escape::Output;
use crate::red::RedNode;
use crate::tree::SyntaxTree;

/// What to do with raw HTML in the document.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RawHtml {
    /// Emit HTML blocks and inline HTML unchanged.
    Passthrough,
    /// Emit them as escaped text.
    #[default]
    Escape,
}

/// Options for [`render_html`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HtmlOptions {
    /// How raw HTML is rendered.
    pub raw_html: RawHtml,
}

/// Renders the whole document as an HTML fragment.
#[must_use]
pub fn render_html(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    options: HtmlOptions,
) -> String {
    let mut renderer = Renderer {
        tree,
        source,
        options,
        out: Output::default(),
        footnotes: Vec::new(),
        footnote_refs: HashMap::new(),
        in_cell: false,
    };
    renderer.render_blocks(&tree.root(), false);
    renderer.render_footnote_section();
    renderer.out.finish()
}

/// The state of one rendering run.
struct Renderer<'a, S: TextSource + ?Sized> {
    tree: &'a SyntaxTree,
    source: &'a S,
    options: HtmlOptions,
    out: Output,
    /// Footnote definitions met while walking blocks, rendered at the end.
    footnotes: Vec<RedNode>,
    /// How many references to each footnote number were rendered so far.
    footnote_refs: HashMap<u32, u32>,
    /// `true` while rendering the content of a table cell.
    in_cell: bool,
}
