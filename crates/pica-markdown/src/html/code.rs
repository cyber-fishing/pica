//! Code blocks: the `<pre><code>` wrapping around the body that
//! [`code_block_text`] extracts.

use pica_buffer::TextSource;

use super::Renderer;
use crate::cst::{child_of_kind, code_block_text, text_without_prefixes};
use crate::inline::unescape;
use crate::red::RedNode;
use crate::syntax_kind::SyntaxKind;

impl<S: TextSource + ?Sized> Renderer<'_, S> {
    /// Renders an indented code block.
    pub(super) fn indented_code(&mut self, node: &RedNode) {
        self.code_block(None, &code_block_text(self.source, node));
    }

    /// Renders a fenced code block.
    pub(super) fn fenced_code(&mut self, node: &RedNode) {
        let info = child_of_kind(node, SyntaxKind::InfoString)
            .map(|info| unescape(text_without_prefixes(self.source, &info).trim()))
            .unwrap_or_default();
        let language = info.split(char::is_whitespace).next().unwrap_or_default();
        self.code_block(
            (!language.is_empty()).then_some(language),
            &code_block_text(self.source, node),
        );
    }
}
