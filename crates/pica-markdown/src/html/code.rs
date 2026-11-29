//! Code blocks: the `<pre><code>` wrapping around the body that
//! [`code_block_text`] extracts.

use pica_buffer::TextSource;

use super::Renderer;
use crate::cst::{code_block_text, fenced_code_language};
use crate::red::RedNode;

impl<S: TextSource + ?Sized> Renderer<'_, S> {
    /// Renders an indented code block.
    pub(super) fn indented_code(&mut self, node: &RedNode) {
        self.code_block(None, &code_block_text(self.source, node));
    }

    /// Renders a fenced code block.
    pub(super) fn fenced_code(&mut self, node: &RedNode) {
        let language = fenced_code_language(self.source, node);
        self.code_block(language.as_deref(), &code_block_text(self.source, node));
    }
}
