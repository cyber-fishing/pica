//! O(1) top-level CST block box lookup and CSS-style vertical margin collapsing.

use pica_buffer::TextSource;

use super::{DocumentStyleSheet, ResolvedBlockBox};

impl DocumentStyleSheet {
    /// Returns the resolved block box for a top-level CST block index (used by the
    /// outer left-margin rail to compute first-line midline alignment in O(1)).
    #[must_use]
    pub(crate) fn block_box_for_syntax(
        &self,
        syntax: &pica_markdown::SyntaxTree,
        text: &pica_buffer::Rope,
        block_index: usize,
    ) -> (ResolvedBlockBox, Option<u8>) {
        use pica_markdown::SyntaxKind;
        match syntax.top_level_kind(block_index) {
            Some(SyntaxKind::Heading) => {
                let lvl = heading_level_for_block(syntax, text, block_index);
                (self.heading(lvl), Some(lvl))
            }
            Some(SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock) => {
                (self.code_block, None)
            }
            Some(SyntaxKind::Table) => (self.table, None),
            Some(SyntaxKind::MathBlock) => (self.math_block, None),
            Some(SyntaxKind::ThematicBreak) => (self.thematic_break, None),
            Some(SyntaxKind::Callout) => (self.callout, None),
            Some(SyntaxKind::BlockQuote) => {
                if block_looks_like_callout(syntax, text, block_index) {
                    (self.callout, None)
                } else {
                    (self.quote, None)
                }
            }
            _ => (self.paragraph, None),
        }
    }

    /// Effective bottom margin emitted by top-level block `block_index` in
    /// rendered (`LiveWysiwyg` / `Reading`) mode, mirroring `render_semantic_block`
    /// in O(1) without building the block's element tree.
    #[must_use]
    pub(crate) fn effective_top_level_margin_bottom(
        &self,
        syntax: &pica_markdown::SyntaxTree,
        text: &pica_buffer::Rope,
        block_index: usize,
        policy: pica_editor::ProjectionPolicy,
        frontmatter_card_shown: bool,
    ) -> f32 {
        use pica_markdown::SyntaxKind;
        if !policy.is_rendered() {
            return 0.0;
        }
        let Some(kind) = syntax.top_level_kind(block_index) else {
            return 0.0;
        };
        match kind {
            SyntaxKind::BlankLines => 0.0,
            SyntaxKind::Frontmatter => {
                if frontmatter_card_shown {
                    0.0
                } else {
                    self.code_block.margin_bottom
                }
            }
            SyntaxKind::Heading => {
                let level = heading_level_for_block(syntax, text, block_index);
                self.heading(level).margin_bottom
            }
            SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock => {
                self.code_block.margin_bottom
            }
            SyntaxKind::HtmlBlock => {
                if crate::view::is_non_visual_folded_block(syntax, text, block_index) {
                    0.0
                } else {
                    self.code_block.margin_bottom
                }
            }
            SyntaxKind::LinkReferenceDefinition => 0.0,
            SyntaxKind::Table => self.table.margin_bottom,
            SyntaxKind::MathBlock => self.math_block.margin_bottom,
            SyntaxKind::ThematicBreak => self.thematic_break.margin_bottom,
            SyntaxKind::Callout => self.callout.margin_bottom,
            SyntaxKind::BlockQuote => {
                if block_looks_like_callout(syntax, text, block_index) {
                    self.callout.margin_bottom
                } else {
                    self.quote.margin_bottom
                }
            }
            SyntaxKind::Paragraph => {
                let plain_live_paragraph = !policy.is_read_only()
                    && !self.paragraph_margin_bottom_explicit
                    && self.paragraph.background.is_none()
                    && self.paragraph.border_left == 0.0;
                if plain_live_paragraph {
                    0.0
                } else {
                    self.paragraph.margin_bottom
                }
            }
            _ => self.paragraph.margin_bottom,
        }
    }

    /// Returns `(is_first_visible, prev_margin_bottom)` for CSS-style vertical
    /// margin collapsing before `block_index`.
    #[must_use]
    pub(crate) fn preceding_block_margin_bottom(
        &self,
        syntax: &pica_markdown::SyntaxTree,
        text: &pica_buffer::Rope,
        block_index: usize,
        policy: pica_editor::ProjectionPolicy,
        frontmatter_card_shown: bool,
        frontmatter_gap: f32,
    ) -> (bool, f32) {
        use pica_markdown::SyntaxKind;
        if !policy.is_rendered() || block_index == 0 {
            return (block_index == 0, 0.0);
        }
        let mut prev = block_index - 1;
        loop {
            if syntax.top_level_kind(prev) == Some(SyntaxKind::BlankLines) {
                let newlines = syntax.top_level_range(prev).map_or(0, |r| {
                    text.slice(r)
                        .as_bytes()
                        .iter()
                        .filter(|&&b| b == b'\n')
                        .count()
                });
                if newlines > 1 {
                    return (false, 0.0);
                }
                if prev == 0 {
                    return (true, 0.0);
                }
                prev -= 1;
                continue;
            }
            if crate::view::is_non_visual_folded_block(syntax, text, prev) {
                if prev == 0 {
                    return (true, 0.0);
                }
                prev -= 1;
                continue;
            }
            break;
        }
        if syntax.top_level_kind(prev) == Some(SyntaxKind::Frontmatter) && frontmatter_card_shown {
            return (false, frontmatter_gap.max(0.0));
        }
        let mb = self.effective_top_level_margin_bottom(
            syntax,
            text,
            prev,
            policy,
            frontmatter_card_shown,
        );
        (false, mb)
    }
}

fn heading_level_for_block(
    syntax: &pica_markdown::SyntaxTree,
    text: &pica_buffer::Rope,
    block_index: usize,
) -> u8 {
    let Some(range) = syntax.top_level_range(block_index) else {
        return 1;
    };
    let raw = text.slice(range);
    let trimmed = raw.trim_start_matches(' ');
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        return hashes as u8;
    }
    if let Some(last) = raw.lines().rev().find(|l| !l.trim().is_empty())
        && last.trim_start().as_bytes().first().copied() == Some(b'-')
    {
        return 2;
    }
    1
}

fn block_looks_like_callout(
    syntax: &pica_markdown::SyntaxTree,
    text: &pica_buffer::Rope,
    block_index: usize,
) -> bool {
    let Some(range) = syntax.top_level_range(block_index) else {
        return false;
    };
    let raw = text.slice(range);
    let Some(first_line) = raw.lines().next() else {
        return false;
    };
    let after_gt = first_line
        .trim_start()
        .strip_prefix('>')
        .map(str::trim_start)
        .unwrap_or("");
    after_gt.starts_with("[!")
}
