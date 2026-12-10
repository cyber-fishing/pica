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
use crate::glossary::GlossaryIndex;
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
    /// Emit them through [`sanitize_html`](crate::sanitize_html): allowlisted
    /// markup survives, everything else is neutralised.
    Sanitize,
}

/// What to do with the destination of links, images and autolinks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UrlPolicy {
    /// Emit destinations exactly as written (still percent-encoded).
    AsWritten,
    /// Refuse destinations a browser must not follow or load, using the same
    /// policy as the HTML sanitiser for `href` and `src`. A refused
    /// destination is emitted as an empty attribute; text, alt text and title
    /// are unaffected. `data:image/` is allowed for images only.
    #[default]
    SafeOnly,
}

/// Options for [`render_html`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HtmlOptions {
    /// How raw HTML is rendered.
    pub raw_html: RawHtml,
    /// How link, image and autolink destinations are rendered.
    pub urls: UrlPolicy,
}

/// Renders the whole document as an HTML fragment.
#[must_use]
pub fn render_html(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    options: HtmlOptions,
) -> String {
    let glossary = if tree.dialect().glossary {
        GlossaryIndex::extract(tree, source, &[])
    } else {
        GlossaryIndex::default()
    };
    let mut renderer = Renderer {
        tree,
        source,
        options,
        out: Output::default(),
        footnotes: Vec::new(),
        footnote_refs: HashMap::new(),
        glossary,
        in_cell: false,
        in_link: false,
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
    /// Extracted `*[Term]: Definition` glossary (empty when dialect disables glossary).
    glossary: GlossaryIndex,
    /// `true` while rendering the content of a table cell.
    in_cell: bool,
    /// `true` while inside a link or heading where `<abbr>` wrapping is suppressed.
    in_link: bool,
}
