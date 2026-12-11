//! Fenced code blocks (CommonMark §4.5), `$$` math blocks and frontmatter.
//!
//! All three share one shape: an opening fence line, verbatim body lines and
//! an optional closing fence line. A block that reaches the end of its
//! container or of the document without a closing fence is kept exactly as
//! the specification parses it and flagged `MISSING_CLOSE`.

use pica_buffer::TextSource;

use super::build::{node, push_role, push_tokens, skip_spaces, trim_end_spaces};
use super::open::{Fence, FenceKind, OpenKind};
use super::{Parser, Step};
use crate::green::{GreenChild, GreenNode, NodeFlags};
use crate::refs::BlockReferences;
use crate::syntax_kind::SyntaxKind;
use crate::text::{Cursor, is_blank, is_space_or_tab, line_bounds, slice, sub};

/// The minimum length of a code fence.
const MIN_CODE_FENCE: usize = 3;
/// The length of a math fence (`$$`).
const MATH_FENCE: usize = 2;
/// The length of a frontmatter fence (`---` or `+++`).
const FRONTMATTER_FENCE: usize = 3;

/// Returns the node kind of a fenced block.
pub(super) fn syntax_kind(kind: FenceKind) -> SyntaxKind {
    match kind {
        FenceKind::Code => SyntaxKind::FencedCodeBlock,
        FenceKind::Math => SyntaxKind::MathBlock,
        FenceKind::Frontmatter => SyntaxKind::Frontmatter,
    }
}

/// Returns the opening fence, body and closing fence role kinds.
fn roles(kind: FenceKind) -> (SyntaxKind, SyntaxKind, SyntaxKind) {
    match kind {
        FenceKind::Code => (
            SyntaxKind::OpenFence,
            SyntaxKind::CodeBody,
            SyntaxKind::CloseFence,
        ),
        FenceKind::Math => (
            SyntaxKind::OpenMathFence,
            SyntaxKind::MathBody,
            SyntaxKind::CloseMathFence,
        ),
        FenceKind::Frontmatter => (
            SyntaxKind::OpenFence,
            SyntaxKind::FrontmatterBody,
            SyntaxKind::CloseFence,
        ),
    }
}

/// Appends the body lines, wrapped in their role node, unless empty.
pub(super) fn push_body(children: &mut Vec<GreenChild>, kind: FenceKind, body: Vec<GreenChild>) {
    if !body.is_empty() {
        children.push(GreenChild::Node(node(roles(kind).1, body)));
    }
}

/// Returns the length of the run of `ch` at the start of `text`.
fn run_len(text: &str, ch: u8) -> usize {
    text.bytes().take_while(|&b| b == ch).count()
}

/// Scans from `from` (the start of line 2) to check whether a matching
/// column-0 closing frontmatter fence (`---` or `+++`) exists in `source`.
fn has_closing_frontmatter_fence<S: TextSource + ?Sized>(source: &S, from: usize, ch: u8) -> bool {
    let len = source.len();
    let mut pos = from;
    while pos < len {
        let (content_end, eol_end) = line_bounds(source, pos);
        if eol_end <= pos {
            break;
        }
        let line = slice(source, pos..content_end);
        if run_len(&line, ch) == FRONTMATTER_FENCE
            && is_blank(sub(&line, FRONTMATTER_FENCE, line.len()))
        {
            return true;
        }
        pos = eol_end;
    }
    false
}

/// Returns `true` when `line` matches a YAML/TOML metadata header line that an
/// unclosed leading frontmatter fence may consume without swallowing Markdown
/// body blocks such as headings, paragraphs, lists, quotes, or code fences.
fn is_unclosed_frontmatter_line(line: &str, ch: u8, has_body: bool) -> bool {
    let Some(&first) = line.as_bytes().first() else {
        return false;
    };
    // Indented continuation lines (e.g. `  - tag`, `  nested: 1`) belong to the
    // header only after at least one top-level metadata line was already seen.
    if first == b' ' || first == b'\t' {
        return has_body;
    }
    // TOML section headers `[table]` / `[[array]]` for `+++` fences.
    if ch == b'+' && first == b'[' {
        let trimmed = line.trim_end_matches([' ', '\t']);
        if trimmed.ends_with(']') && trimmed.len() >= 3 {
            let inner = trimmed.trim_matches(['[', ']']);
            if !inner.is_empty()
                && inner
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ' '))
            {
                return true;
            }
        }
        return false;
    }
    let is_key_char = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.');
    let mut chars = line.char_indices().peekable();
    let Some((_, first_char)) = chars.peek().copied() else {
        return false;
    };
    if !(first_char.is_alphanumeric() || first_char == '_') {
        return false;
    }
    let mut key_end = 0;
    while let Some(&(idx, c)) = chars.peek() {
        if is_key_char(c) {
            key_end = idx + c.len_utf8();
            chars.next();
        } else {
            break;
        }
    }
    if key_end == 0 {
        return false;
    }
    let rest = sub(line, key_end, line.len());
    // YAML `key:` / `key: value` (also accepted for `+++` while editing).
    if let Some(after_colon) = rest.strip_prefix(':') {
        return after_colon.is_empty()
            || matches!(after_colon.as_bytes().first(), Some(b' ' | b'\t'));
    }
    // TOML `key = value` (excluding `==`).
    if ch == b'+' {
        let after_ws = rest.trim_start_matches([' ', '\t']);
        if let Some(after_eq) = after_ws.strip_prefix('=') {
            return !after_eq.starts_with('=');
        }
    }
    false
}

impl<S: TextSource + ?Sized> Parser<'_, S> {
    /// Opens a fenced block whose opening fence is `rest[..run]`, followed on
    /// the same line by `rest[run..]`.
    fn open_fence(&mut self, cur: &mut Cursor<'_>, fence: Fence, info: bool) -> Step {
        let rest = cur.rest_from(cur.next_nonspace);
        let run = fence.len;
        let kind = fence.kind;
        self.close_unmatched();
        self.add_child(OpenKind::Fence(fence));
        let mut children = self.take_lead();
        push_tokens(&mut children, sub(cur.text, self.mark, cur.next_nonspace));
        push_role(&mut children, roles(kind).0, sub(rest, 0, run));
        let info_start = skip_spaces(rest, run);
        let info_end = trim_end_spaces(rest, info_start, rest.len());
        push_tokens(&mut children, sub(rest, run, info_start));
        if info {
            push_role(
                &mut children,
                SyntaxKind::InfoString,
                sub(rest, info_start, info_end),
            );
        } else {
            push_tokens(&mut children, sub(rest, info_start, info_end));
        }
        push_tokens(&mut children, sub(rest, info_end, rest.len()));
        push_tokens(&mut children, cur.eol);
        cur.advance_to_end();
        if let Some(tip) = self.stack.last_mut() {
            tip.children.extend(children);
        }
        Step::LineDone
    }

    pub(super) fn start_fenced_code(&mut self, _container: usize, cur: &mut Cursor<'_>) -> Step {
        if cur.indented {
            return Step::No;
        }
        let rest = cur.rest_from(cur.next_nonspace);
        let Some(&ch) = rest.as_bytes().first() else {
            return Step::No;
        };
        if ch != b'`' && ch != b'~' {
            return Step::No;
        }
        let run = run_len(rest, ch);
        if run < MIN_CODE_FENCE || (ch == b'`' && sub(rest, run, rest.len()).contains('`')) {
            return Step::No;
        }
        let fence = Fence {
            kind: FenceKind::Code,
            ch,
            len: run,
            indent: cur.indent,
            body: Vec::new(),
            frontmatter_closed: false,
            pending_blank: Vec::new(),
        };
        self.open_fence(cur, fence, true)
    }

    pub(super) fn start_math_block(&mut self, _container: usize, cur: &mut Cursor<'_>) -> Step {
        if !self.dialect.math || cur.indented {
            return Step::No;
        }
        let rest = cur.rest_from(cur.next_nonspace);
        if run_len(rest, b'$') == MATH_FENCE && is_blank(sub(rest, MATH_FENCE, rest.len())) {
            let fence = Fence {
                kind: FenceKind::Math,
                ch: b'$',
                len: MATH_FENCE,
                indent: cur.indent,
                body: Vec::new(),
                frontmatter_closed: false,
                pending_blank: Vec::new(),
            };
            return self.open_fence(cur, fence, false);
        }
        if rest.starts_with("\\[") {
            if is_blank(sub(rest, MATH_FENCE, rest.len())) {
                let fence = Fence {
                    kind: FenceKind::Math,
                    ch: b'[',
                    len: MATH_FENCE,
                    indent: cur.indent,
                    body: Vec::new(),
                    frontmatter_closed: false,
                    pending_blank: Vec::new(),
                };
                return self.open_fence(cur, fence, false);
            }
            // Single-line display math block `\[ E = mc^2 \]` on its own line.
            let trimmed_end = trim_end_spaces(rest, MATH_FENCE, rest.len());
            if trimmed_end >= MATH_FENCE + 2
                && rest.as_bytes().get(trimmed_end - 2..trimmed_end) == Some(b"\\]")
            {
                let body_str = sub(rest, MATH_FENCE, trimmed_end - 2);
                if !is_blank(body_str) && !body_str.contains("\\]") {
                    self.close_unmatched();
                    let clean = self.line_clean;
                    let mut children = self.take_lead();
                    push_tokens(&mut children, sub(cur.text, self.mark, cur.next_nonspace));
                    push_role(
                        &mut children,
                        SyntaxKind::OpenMathFence,
                        sub(rest, 0, MATH_FENCE),
                    );
                    let mut body = Vec::new();
                    push_tokens(&mut body, body_str);
                    push_body(&mut children, FenceKind::Math, body);
                    push_role(
                        &mut children,
                        SyntaxKind::CloseMathFence,
                        sub(rest, trimmed_end - 2, trimmed_end),
                    );
                    push_tokens(&mut children, sub(rest, trimmed_end, rest.len()));
                    push_tokens(&mut children, cur.eol);
                    cur.advance_to_end();
                    let green = GreenNode::new(SyntaxKind::MathBlock, NodeFlags::empty(), children);
                    self.append(green, BlockReferences::default(), clean);
                    return Step::LineDone;
                }
            }
        }
        Step::No
    }

    /// Opens a frontmatter block on the first line of the document.
    pub(super) fn try_frontmatter(&mut self, cur: &mut Cursor<'_>) -> bool {
        let rest = cur.rest_from(cur.offset);
        let Some(&ch) = rest.as_bytes().first() else {
            return false;
        };
        if (ch != b'-' && ch != b'+')
            || run_len(rest, ch) != FRONTMATTER_FENCE
            || !is_blank(sub(rest, FRONTMATTER_FENCE, rest.len()))
        {
            return false;
        }
        cur.advance_next_nonspace();
        let next_line = cur.line_start + cur.text.len() + cur.eol.len();
        let frontmatter_closed = has_closing_frontmatter_fence(self.source, next_line, ch);
        let fence = Fence {
            kind: FenceKind::Frontmatter,
            ch,
            len: FRONTMATTER_FENCE,
            indent: 0,
            body: Vec::new(),
            frontmatter_closed,
            pending_blank: Vec::new(),
        };
        self.open_fence(cur, fence, false);
        true
    }

    /// Phase 1 for an open fenced block: a closing fence ends the line.
    pub(super) fn continue_fence(&mut self, index: usize, cur: &mut Cursor<'_>) -> Step {
        let Some(OpenKind::Fence(fence)) = self.kind_at(index) else {
            return Step::No;
        };
        let (kind, ch, len, indent, frontmatter_closed, has_body) = (
            fence.kind,
            fence.ch,
            fence.len,
            fence.indent,
            fence.frontmatter_closed,
            !fence.body.is_empty(),
        );
        if kind == FenceKind::Frontmatter && !frontmatter_closed {
            if cur.blank || is_unclosed_frontmatter_line(cur.text, ch, has_body) {
                return Step::Container;
            }
            return Step::No;
        }
        let rest = cur.rest_from(cur.next_nonspace);
        let (run, closes) = if kind == FenceKind::Math && ch == b'[' {
            let matched = cur.indent <= 3
                && rest.starts_with("\\]")
                && is_blank(sub(rest, MATH_FENCE, rest.len()));
            (MATH_FENCE, matched)
        } else {
            let run = run_len(rest, ch);
            let closes = is_blank(sub(rest, run, rest.len()))
                && match kind {
                    FenceKind::Code => cur.indent <= 3 && run >= len,
                    FenceKind::Math => cur.indent <= 3 && run == len,
                    FenceKind::Frontmatter => cur.indent == 0 && run == len,
                };
            (run, closes)
        };
        if closes {
            // A fenced block is a leaf, so it is the tip of the stack.
            debug_assert_eq!(index + 1, self.stack.len());
            self.close_fence(cur, run);
            return Step::LineDone;
        }
        let mut remaining = indent;
        while remaining > 0 && is_space_or_tab(cur.byte(cur.offset)) {
            cur.advance_offset(1, true);
            remaining -= 1;
        }
        Step::Container
    }

    /// Adds a body line to the open fenced block.
    pub(super) fn add_fence_line(&mut self, cur: &Cursor<'_>, blank: bool) {
        let line = self.rest_of_line(cur);
        if let Some(tip) = self.stack.last_mut()
            && let OpenKind::Fence(fence) = &mut tip.kind
        {
            if fence.kind == FenceKind::Frontmatter && !fence.frontmatter_closed {
                if blank {
                    fence.pending_blank.extend(line);
                } else {
                    fence.body.append(&mut fence.pending_blank);
                    fence.body.extend(line);
                }
            } else {
                fence.body.extend(line);
            }
        }
    }

    /// Completes the fenced block at the tip with the closing fence line.
    fn close_fence(&mut self, cur: &mut Cursor<'_>, run: usize) {
        let lead = self.take_lead();
        let Some(mut block) = self.stack.pop() else {
            return;
        };
        let OpenKind::Fence(fence) = &mut block.kind else {
            self.stack.push(block);
            return;
        };
        let kind = fence.kind;
        let body = std::mem::take(&mut fence.body);
        push_body(&mut block.children, kind, body);
        let rest = cur.rest_from(cur.next_nonspace);
        block.children.extend(lead);
        push_tokens(
            &mut block.children,
            sub(cur.text, self.mark, cur.next_nonspace),
        );
        push_role(&mut block.children, roles(kind).2, sub(rest, 0, run));
        push_tokens(&mut block.children, sub(rest, run, rest.len()));
        push_tokens(&mut block.children, cur.eol);
        cur.advance_to_end();
        let green = GreenNode::new(syntax_kind(kind), NodeFlags::empty(), block.children);
        self.append(green, BlockReferences::default(), block.clean);
    }
}
