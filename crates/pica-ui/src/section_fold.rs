//! Endogenous collapsible heading sections (`#`..`######` and `### Title <!-- fold -->`).
//!
//! Pure `L2` domain module: computes section spans over `pica-markdown`'s CST,
//! resolves per-frame active collapsed regions (with Find / caret auto-peek),
//! and renders calm `#583` editorial disclosure controls without mutating `.md`
//! bytes or breaking standard CommonMark / GFM compatibility.

use std::collections::BTreeMap;
use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource};
use pica_markdown::cst::{child_of_kind, first_token};
use pica_markdown::{SyntaxKind, SyntaxTree, TokenKind};
use rune::{Cursor, El, Tx, row, text};

use crate::i18n::{tr, tr_fmt};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::button_base;

/// Returns `true` when `heading_raw` contains an inline HTML fold directive
/// comment (`<!-- fold -->`, `<!-- collapse -->`, `<!-- collapsed -->`, or
/// `<!-- pica:fold -->`, case-insensitive and whitespace-tolerant).
#[must_use]
pub(crate) fn has_fold_directive_comment(heading_raw: &str) -> bool {
    let mut rest = heading_raw;
    while let Some(start) = rest.find("<!--") {
        let after = &rest[start + 4..];
        let Some(end) = after.find("-->") else {
            break;
        };
        let payload = after[..end].trim();
        if payload.eq_ignore_ascii_case("fold")
            || payload.eq_ignore_ascii_case("collapse")
            || payload.eq_ignore_ascii_case("collapsed")
            || payload.eq_ignore_ascii_case("pica:fold")
        {
            return true;
        }
        rest = &after[end + 3..];
    }
    false
}

/// Logical section scoped by one top-level ATX or Setext heading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HeadingSection {
    /// Top-level block index of the heading itself.
    pub(crate) heading_block_index: usize,
    /// Last top-level block index belonging to this section (inclusive).
    pub(crate) end_block_index: usize,
    /// Number of non-`BlankLines` blocks strictly inside `(heading_block_index + 1)..=end_block_index`.
    pub(crate) content_block_count: usize,
    /// Heading level (`1..=6`).
    pub(crate) level: u8,
    /// Whether the heading carries an explicit `<!-- fold -->` default-collapsed directive.
    pub(crate) default_collapsed: bool,
    /// UTF-8 byte range of the heading block itself.
    pub(crate) heading_byte_range: Range<usize>,
    /// UTF-8 byte range of the collapsible body (`first_body_start..end_block_end`),
    /// or empty `heading_end..heading_end` when the section has no body blocks.
    pub(crate) body_byte_range: Range<usize>,
}

impl HeadingSection {
    /// Whether this heading has a foldable body (either at least one content block
    /// or an explicit `<!-- fold -->` marker with trailing blocks).
    #[must_use]
    pub(crate) const fn is_foldable(&self) -> bool {
        self.end_block_index > self.heading_block_index
            && (self.content_block_count > 0 || self.default_collapsed)
    }

    /// Full section UTF-8 byte range (heading + body).
    #[must_use]
    pub(crate) fn full_byte_range(&self) -> Range<usize> {
        self.heading_byte_range.start..self.body_byte_range.end.max(self.heading_byte_range.end)
    }
}

/// Scans every top-level heading in `tree` in `O(blocks)` time and computes its
/// logical collapsible section boundaries.
#[must_use]
pub(crate) fn scan_heading_sections(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
) -> Vec<HeadingSection> {
    let total = tree.top_level_count();
    if total == 0 {
        return Vec::new();
    }
    let mut kinds_and_ranges: Vec<(SyntaxKind, Range<usize>)> = Vec::with_capacity(total);
    let mut non_blank_prefix: Vec<usize> = Vec::with_capacity(total + 1);
    non_blank_prefix.push(0);
    let mut acc = 0_usize;
    for (kind, range) in tree.top_level_spans_from(0) {
        if kind != SyntaxKind::BlankLines {
            acc += 1;
        }
        non_blank_prefix.push(acc);
        kinds_and_ranges.push((kind, range.start.get()..range.end.get()));
    }

    let mut sections: Vec<HeadingSection> = Vec::new();
    let mut open_stack: Vec<usize> = Vec::new();

    for (idx, (kind, range)) in kinds_and_ranges.iter().enumerate() {
        if *kind != SyntaxKind::Heading {
            continue;
        }
        let level = tree
            .top_level_block(idx)
            .and_then(|node| child_of_kind(&node, SyntaxKind::HeadingMarker))
            .and_then(|marker| first_token(&marker))
            .map_or(1_u8, |token| match token.kind() {
                TokenKind::HashRun => {
                    u8::try_from(token.range().end.get() - token.range().start.get())
                        .map_or(6, |h| h.min(6))
                }
                TokenKind::EqualsRun => 1,
                _ => 2,
            });
        while let Some(&open_pos) = open_stack.last() {
            if sections[open_pos].level >= level {
                sections[open_pos].end_block_index = idx.saturating_sub(1);
                open_stack.pop();
            } else {
                break;
            }
        }
        let raw_heading =
            source.slice(BufferOffset::new(range.start)..BufferOffset::new(range.end));
        let default_collapsed = has_fold_directive_comment(&raw_heading);
        let pos = sections.len();
        sections.push(HeadingSection {
            heading_block_index: idx,
            end_block_index: total.saturating_sub(1),
            content_block_count: 0,
            level,
            default_collapsed,
            heading_byte_range: range.clone(),
            body_byte_range: range.end..range.end,
        });
        open_stack.push(pos);
    }

    for sec in &mut sections {
        if sec.end_block_index > sec.heading_block_index {
            sec.content_block_count = non_blank_prefix[sec.end_block_index + 1]
                .saturating_sub(non_blank_prefix[sec.heading_block_index + 1]);
            let body_start = kinds_and_ranges[sec.heading_block_index + 1].1.start;
            let body_end = kinds_and_ranges[sec.end_block_index].1.end;
            sec.body_byte_range = body_start..body_end.max(body_start);
        }
    }

    sections
}

/// Visual state attached to one visible heading block on the current frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HeadingFoldVisual {
    /// Whether this heading's section is actively collapsed right now.
    pub(crate) is_collapsed: bool,
    /// Whether the heading source carries `<!-- fold -->`.
    pub(crate) default_collapsed: bool,
    /// Number of non-blank content blocks governed by this heading.
    pub(crate) content_block_count: usize,
    /// Optional `.pica-meta` sidecar fold key (`fold:heading_section:...#n`).
    pub(crate) fold_key: Option<String>,
    /// Byte range of the heading itself.
    pub(crate) heading_byte_range: Range<usize>,
    /// Byte range of the collapsible body.
    pub(crate) body_byte_range: Range<usize>,
}

/// Per-frame resolved heading fold state for a rendered document.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ActiveSectionFolds {
    /// Sorted, non-overlapping hidden block-index ranges `(heading + 1)..(end + 1)`.
    hidden_block_ranges: Vec<Range<usize>>,
    /// Sorted hidden body byte ranges `(body_bytes, heading_block_index, end_block_index)`.
    hidden_body_spans: Vec<(Range<usize>, usize, usize)>,
    /// Visible foldable headings keyed by `heading_block_index`.
    headings: BTreeMap<usize, HeadingFoldVisual>,
    /// Deterministic signature of active fold state for virtual row estimation invalidation.
    pub(crate) sig: u64,
}

impl ActiveSectionFolds {
    /// Resolves active heading section folds for the current frame.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub(crate) fn resolve(
        sections: &[HeadingSection],
        is_live: bool,
        is_read_only: bool,
        caret_buffer: BufferOffset,
        selection_buffer: &Range<BufferOffset>,
        active_find: Option<&Range<BufferOffset>>,
        mut lookup_stored: impl FnMut(&HeadingSection) -> (Option<String>, Option<bool>),
        mut is_ephemerally_toggled: impl FnMut(usize) -> bool,
    ) -> Self {
        if !is_live || sections.is_empty() {
            return Self::default();
        }
        let mut hidden_block_ranges: Vec<Range<usize>> = Vec::new();
        let mut hidden_body_spans: Vec<(Range<usize>, usize, usize)> = Vec::new();
        let mut headings: BTreeMap<usize, HeadingFoldVisual> = BTreeMap::new();
        let mut sig: u64 = 0xcbf2_9ce4_8422_2325;
        let mut hidden_until_block: usize = 0;

        for sec in sections {
            if sec.heading_block_index < hidden_until_block {
                continue;
            }
            if !sec.is_foldable() {
                continue;
            }
            let (fold_key, persisted) = lookup_stored(sec);
            let toggled = is_ephemerally_toggled(sec.heading_block_index);
            let stored_collapsed = persisted.unwrap_or(sec.default_collapsed) ^ toggled;

            let body = &sec.body_byte_range;
            let find_in_body = active_find
                .is_some_and(|hit| hit.start.get() < body.end && body.start < hit.end.get());
            let caret_in_body = !is_read_only
                && !body.is_empty()
                && ((caret_buffer.get() >= body.start && caret_buffer.get() < body.end)
                    || (!selection_buffer.is_empty()
                        && selection_buffer.start.get() < body.end
                        && selection_buffer.end.get() > body.start));
            let is_collapsed = stored_collapsed && !find_in_body && !caret_in_body;

            headings.insert(
                sec.heading_block_index,
                HeadingFoldVisual {
                    is_collapsed,
                    default_collapsed: sec.default_collapsed,
                    content_block_count: sec.content_block_count,
                    fold_key,
                    heading_byte_range: sec.heading_byte_range.clone(),
                    body_byte_range: sec.body_byte_range.clone(),
                },
            );

            if is_collapsed {
                let hide_start = sec.heading_block_index + 1;
                let hide_end = sec.end_block_index + 1;
                hidden_block_ranges.push(hide_start..hide_end);
                hidden_body_spans.push((
                    sec.body_byte_range.clone(),
                    sec.heading_block_index,
                    sec.end_block_index,
                ));
                hidden_until_block = hide_end;
                sig ^= ((sec.heading_block_index as u64) << 16)
                    ^ (sec.end_block_index as u64)
                    ^ 0x9e37_79b9_7f4a_7c15;
                sig = sig.wrapping_mul(0x0100_0000_01b3);
            }
        }

        Self {
            hidden_block_ranges,
            hidden_body_spans,
            headings,
            sig,
        }
    }

    /// Returns `true` when `block_index` is hidden inside an actively collapsed section.
    #[must_use]
    pub(crate) fn is_block_hidden(&self, block_index: usize) -> bool {
        let idx = self
            .hidden_block_ranges
            .partition_point(|r| r.end <= block_index);
        self.hidden_block_ranges
            .get(idx)
            .is_some_and(|r| block_index >= r.start && block_index < r.end)
    }

    /// Returns the fold visual descriptor for a visible heading block, if foldable.
    #[must_use]
    pub(crate) fn heading_visual(&self, block_index: usize) -> Option<&HeadingFoldVisual> {
        self.headings.get(&block_index)
    }

    /// Compact memoization key for `block_index` (`(is_collapsed, default_collapsed, content_blocks)`).
    #[must_use]
    pub(crate) fn heading_memo_sig(&self, block_index: usize) -> Option<(bool, bool, usize)> {
        self.headings
            .get(&block_index)
            .map(|v| (v.is_collapsed, v.default_collapsed, v.content_block_count))
    }

    /// Returns `(heading_block_index, end_block_index)` when `byte_offset` lies
    /// inside a hidden collapsed section body.
    #[must_use]
    pub(crate) fn hidden_section_covering_offset(
        &self,
        byte_offset: usize,
    ) -> Option<(usize, usize)> {
        let idx = self
            .hidden_body_spans
            .partition_point(|(r, _, _)| r.end <= byte_offset);
        self.hidden_body_spans
            .get(idx)
            .filter(|(r, _, _)| byte_offset >= r.start && byte_offset < r.end)
            .map(|(_, h, e)| (*h, *e))
    }
}

/// Finds the innermost foldable [`HeadingSection`] containing `offset` (either on
/// its heading line or inside its body), used by the `ToggleSectionFold` action.
#[must_use]
pub(crate) fn enclosing_foldable_section(
    sections: &[HeadingSection],
    offset: usize,
) -> Option<&HeadingSection> {
    sections.iter().rev().find(|sec| {
        sec.is_foldable() && {
            let full = sec.full_byte_range();
            offset >= full.start && offset <= full.end
        }
    })
}

/// Leading `▸` disclosure toggle rendered ONLY when a heading section is collapsed,
/// keeping expanded headings 100% flush with the document body text column.
pub(crate) fn heading_fold_leading_chevron<S: 'static>(
    key: String,
    theme: WorkbenchTheme,
    on_toggle: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let tip = tr("editor.section_expand");
    button_base(key, tip.clone(), theme)
        .help(tip)
        .size(18.0, 18.0)
        .center()
        .radius(4.0)
        .cursor(Cursor::Pointer)
        .hover(theme.hover)
        .on_press(on_toggle)
        .child(
            text("▸")
                .font(theme.label_sm)
                .color(theme.accent)
                .a11y_hidden(),
        )
}

/// Trailing quiet editorial fold toggle / folded block-count indicator for a heading.
pub(crate) fn heading_fold_trailing_controls<S: 'static>(
    key_prefix: &str,
    block_index: usize,
    visual: &HeadingFoldVisual,
    is_read_only: bool,
    theme: WorkbenchTheme,
    on_toggle: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    if visual.is_collapsed {
        let label = if visual.content_block_count > 0 {
            tr_fmt!("editor.section_folded_blocks", count => visual.content_block_count)
        } else {
            tr("editor.section_folded_empty")
        };
        let tip = tr("editor.section_expand");
        button_base(
            format!("{key_prefix}heading-folded-pill-b{block_index}"),
            label.clone(),
            theme,
        )
        .help(tip)
        .h(20.0)
        .px(6.0)
        .radius(4.0)
        .items_center()
        .min_w(0.0)
        .shrink()
        .cursor(Cursor::Pointer)
        .hover(theme.hover)
        .on_press(on_toggle)
        .child(
            text(label)
                .font(theme.detail)
                .color(theme.muted)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
    } else {
        let tip = tr("editor.section_collapse");
        let glyph = text("▾")
            .font(theme.label_sm)
            .color(theme.muted)
            .a11y_hidden();
        let inner = row().size(20.0, 18.0).center().child(glyph);
        // Attach `group_opacity` to the button itself because `.hover(...)`
        // shadows the enclosing heading's `hover_group` for child nodes.
        let btn = button_base(
            format!("{key_prefix}heading-fold-b{block_index}"),
            tip.clone(),
            theme,
        )
        .help(tip)
        .size(20.0, 18.0)
        .center()
        .radius(4.0)
        .shrink_by(0.0)
        .cursor(Cursor::Pointer)
        .hover(theme.hover)
        .on_press(on_toggle)
        .child(inner);
        if visual.default_collapsed || is_read_only {
            btn
        } else {
            btn.group_opacity(0.0, 1.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use pica_buffer::Rope;
    use pica_markdown::{DialectFlags, SyntaxTree};

    use super::*;

    #[test]
    fn detects_fold_directive_comments_case_insensitively() {
        assert!(has_fold_directive_comment("### Proof <!-- fold -->\n"));
        assert!(has_fold_directive_comment(
            "## 选读推导 <!--  COLLAPSED  -->"
        ));
        assert!(has_fold_directive_comment("### Lemma <!-- pica:fold -->"));
        assert!(!has_fold_directive_comment("### Normal Heading"));
        assert!(!has_fold_directive_comment("### Heading <!-- todo -->"));
    }

    #[test]
    fn scans_nested_heading_sections_and_auto_peeks_find_or_body_caret() {
        let src = "\
## Chapter 2

Intro paragraph.

### Proof: Policy Gradient <!-- fold -->

Step 1 of proof.

$$x = y$$

### 2.2 Results

Final paragraph.
";
        let rope = Rope::from(src);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let sections = scan_heading_sections(&tree, &rope);
        assert_eq!(sections.len(), 3);
        assert_eq!(sections[0].level, 2);
        assert!(!sections[0].default_collapsed);
        assert_eq!(sections[1].level, 3);
        assert!(sections[1].default_collapsed);
        assert_eq!(sections[1].content_block_count, 2);
        assert!(sections[1].end_block_index < sections[2].heading_block_index);

        let folds = ActiveSectionFolds::resolve(
            &sections,
            true,
            false,
            BufferOffset::ZERO,
            &(BufferOffset::ZERO..BufferOffset::ZERO),
            None,
            |_| (None, None),
            |_| false,
        );
        assert!(
            folds
                .heading_visual(sections[1].heading_block_index)
                .unwrap()
                .is_collapsed
        );
        assert!(folds.is_block_hidden(sections[1].heading_block_index + 1));
        assert!(!folds.is_block_hidden(sections[2].heading_block_index));

        // Caret on the collapsed heading line itself keeps the body collapsed.
        let heading_caret = BufferOffset::new(sections[1].heading_byte_range.start + 4);
        let on_heading = ActiveSectionFolds::resolve(
            &sections,
            true,
            false,
            heading_caret,
            &(heading_caret..heading_caret),
            None,
            |_| (None, None),
            |_| false,
        );
        assert!(on_heading.is_block_hidden(sections[1].heading_block_index + 1));

        // Active Find hit inside the proof body temporarily peeks it open.
        let hit = BufferOffset::new(sections[1].body_byte_range.start + 2)
            ..BufferOffset::new(sections[1].body_byte_range.start + 6);
        let peeked = ActiveSectionFolds::resolve(
            &sections,
            true,
            false,
            BufferOffset::ZERO,
            &(BufferOffset::ZERO..BufferOffset::ZERO),
            Some(&hit),
            |_| (None, None),
            |_| false,
        );
        assert!(!peeked.is_block_hidden(sections[1].heading_block_index + 1));
    }
}
