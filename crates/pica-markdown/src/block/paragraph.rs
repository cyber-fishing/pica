//! Paragraphs and everything decided when a paragraph closes: link reference
//! definitions at its start, setext headings, callout headers and task list
//! checkboxes (CommonMark §4.3, §4.7, §4.8; GFM §5.3).

use std::borrow::Cow;
use std::sync::Arc;

use pica_buffer::TextSource;

use super::build::{node, push_role, push_tokens, skip_spaces, trim_end_spaces};
use super::leaf::setext_underline;
use super::link_def::{Definition, may_start_definition, parse_definitions};
use super::open::{OpenKind, ParaLine, Paragraph};
use super::{Parser, Step};
use crate::green::{GreenChild, GreenNode, NodeFlags};
use crate::refs::BlockReferences;
use crate::syntax_kind::SyntaxKind;
use crate::text::{Cursor, slice, sub};

/// A position inside the lines of a paragraph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Pos {
    line: usize,
    byte: usize,
}

/// The source text of a paragraph's lines.
struct Lines<'a> {
    lines: &'a [ParaLine],
    /// Each line's text after its prefix, including its line ending.
    texts: Vec<Cow<'a, str>>,
}

impl<'a> Lines<'a> {
    fn load<S: TextSource + ?Sized>(source: &'a S, lines: &'a [ParaLine]) -> Self {
        let texts = lines
            .iter()
            .map(|line| slice(source, line.start..line.eol_end))
            .collect();
        Self { lines, texts }
    }

    fn text(&self, line: usize) -> &str {
        self.texts.get(line).map_or("", |text| text)
    }

    fn content_len(&self, line: usize) -> usize {
        self.lines.get(line).map_or(0, |line| line.end - line.start)
    }

    fn content(&self, line: usize) -> &str {
        sub(self.text(line), 0, self.content_len(line))
    }

    fn last(&self) -> usize {
        self.lines.len().saturating_sub(1)
    }

    /// Emits the text between two positions. A line's prefix is emitted by
    /// the range that crosses into the line, or by a range starting at the
    /// line's first byte when `with_lead` is set.
    fn emit(&self, out: &mut Vec<GreenChild>, from: Pos, to: Pos, with_lead: bool) {
        for line in from.line..=to.line {
            let start = if line == from.line { from.byte } else { 0 };
            let end = if line == to.line {
                to.byte
            } else {
                self.text(line).len()
            };
            let lead = if line == from.line {
                with_lead && from.byte == 0
            } else {
                true
            };
            if lead {
                if let Some(para_line) = self.lines.get(line) {
                    out.extend(para_line.lead.iter().cloned());
                }
            }
            if end > start {
                push_tokens(out, sub(self.text(line), start, end));
            }
        }
    }

    /// The end of a line, after its line ending.
    fn line_end(&self, line: usize) -> Pos {
        Pos {
            line,
            byte: self.text(line).len(),
        }
    }

    /// Flattens the lines for the definition parser and returns the start
    /// of each line in the flattened text.
    fn flatten(&self) -> (String, Vec<usize>) {
        let mut flat = String::new();
        let mut starts = Vec::with_capacity(self.lines.len());
        for line in 0..self.lines.len() {
            starts.push(flat.len());
            flat.push_str(self.content(line));
            flat.push('\n');
        }
        (flat, starts)
    }

    /// Parses the link reference definitions at the start of the lines.
    fn definitions(&self) -> (Vec<Definition>, Vec<usize>) {
        if !may_start_definition(self.content(0)) {
            return (Vec::new(), Vec::new());
        }
        let (flat, starts) = self.flatten();
        (parse_definitions(&flat), starts)
    }

    /// Builds the children of a paragraph (or the content part of a setext
    /// heading) spanning `from` to the end of the last line.
    fn paragraph_children(&self, from: Pos, with_lead: bool) -> Vec<GreenChild> {
        let mut children = Vec::new();
        let content_start = Pos {
            line: from.line,
            byte: skip_spaces(self.content(from.line), from.byte),
        };
        let last = self.last();
        let floor = if last == from.line {
            content_start.byte
        } else {
            0
        };
        let content_end = Pos {
            line: last,
            byte: trim_end_spaces(self.content(last), floor, self.content_len(last)),
        };
        self.emit(&mut children, from, content_start, with_lead);
        let mut inline = Vec::new();
        self.emit(&mut inline, content_start, content_end, false);
        children.push(GreenChild::Node(node(SyntaxKind::InlineContent, inline)));
        self.emit(&mut children, content_end, self.line_end(last), false);
        children
    }
}

/// Maps a flattened offset back to a line position.
fn position(starts: &[usize], flat: usize) -> Pos {
    let line = starts
        .partition_point(|&start| start <= flat)
        .saturating_sub(1);
    Pos {
        line,
        byte: flat - starts.get(line).copied().unwrap_or(0),
    }
}

/// Builds the node of one link reference definition.
fn definition_node(lines: &Lines<'_>, starts: &[usize], definition: &Definition) -> Arc<GreenNode> {
    let at = |flat| position(starts, flat);
    let first = at(definition.start).line;
    let last = at(definition.end.saturating_sub(1)).line;
    let mut children = Vec::new();
    lines.emit(
        &mut children,
        Pos {
            line: first,
            byte: 0,
        },
        at(definition.label.start),
        true,
    );
    let mut label = Vec::new();
    lines.emit(
        &mut label,
        at(definition.label.start),
        at(definition.label.end),
        false,
    );
    children.push(GreenChild::Node(node(SyntaxKind::RefLabel, label)));
    lines.emit(
        &mut children,
        at(definition.label.end),
        at(definition.destination.start),
        false,
    );
    let mut destination = Vec::new();
    let destination_range = (
        at(definition.destination.start),
        at(definition.destination.end),
    );
    lines.emit(
        &mut destination,
        destination_range.0,
        destination_range.1,
        false,
    );
    children.push(GreenChild::Node(node(SyntaxKind::Destination, destination)));
    let mut after = destination_range.1;
    if let Some(range) = &definition.title {
        lines.emit(&mut children, after, at(range.start), false);
        let mut title = Vec::new();
        lines.emit(&mut title, at(range.start), at(range.end), false);
        children.push(GreenChild::Node(node(SyntaxKind::Title, title)));
        after = at(range.end);
    }
    lines.emit(&mut children, after, lines.line_end(last), false);
    GreenNode::new(
        SyntaxKind::LinkReferenceDefinition,
        NodeFlags::HAS_REFERENCES,
        children,
    )
}

/// Parses a callout header `[!TYPE]` (optionally followed by `+`/`-` and a
/// title) at `from`; returns the end of the marker.
fn parse_callout(content: &str, from: usize) -> Option<usize> {
    let rest = content.get(from..)?.strip_prefix("[!")?;
    let name = rest
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
        .count();
    if name == 0 || rest.as_bytes().get(name) != Some(&b']') {
        return None;
    }
    let mut end = from + 2 + name + 1;
    if matches!(content.as_bytes().get(end), Some(b'+' | b'-')) {
        end += 1;
    }
    matches!(content.as_bytes().get(end), None | Some(b' ' | b'\t')).then_some(end)
}

/// Parses a task checkbox `[ ]`, `[x]` or `[X]` at `from`, which must be
/// followed by spaces or tabs and then content; returns its end.
fn parse_task(content: &str, from: usize) -> Option<usize> {
    let bytes = content.as_bytes();
    let checked = matches!(bytes.get(from + 1), Some(b' ' | b'\t' | b'x' | b'X'));
    if bytes.get(from) != Some(&b'[') || !checked || bytes.get(from + 2) != Some(&b']') {
        return None;
    }
    let end = from + 3;
    let content_start = skip_spaces(content, end);
    (content_start > end && content_start < content.len()).then_some(end)
}

impl<S: TextSource + ?Sized> Parser<'_, S> {
    /// Opens a paragraph at the tip with the current line.
    pub(super) fn open_paragraph(&mut self, cur: &Cursor<'_>) {
        self.add_child(OpenKind::Paragraph(Paragraph::default()));
        let depth = self.stack.len();
        let line_no = self.line_no;
        let (callout, task) = match self.stack.get(depth.saturating_sub(2)) {
            Some(parent) if depth >= 2 && parent.line == line_no && parent.blocks == 1 => (
                self.dialect.callouts && matches!(parent.kind, OpenKind::BlockQuote(_)),
                self.dialect.task_lists && matches!(parent.kind, OpenKind::Item(_)),
            ),
            _ => (false, false),
        };
        if let Some(OpenKind::Paragraph(paragraph)) = self.stack.last_mut().map(|tip| &mut tip.kind)
        {
            paragraph.callout_candidate = callout;
            paragraph.task_candidate = task;
        }
        self.add_paragraph_line(cur);
    }

    /// Adds the rest of the current line to the paragraph at the tip.
    pub(super) fn add_paragraph_line(&mut self, cur: &Cursor<'_>) {
        let lead = self.take_lead();
        let line = ParaLine {
            lead,
            start: cur.line_start + self.mark,
            end: cur.line_start + cur.text.len(),
            eol_end: cur.line_start + cur.text.len() + cur.eol.len(),
        };
        self.mark = cur.text.len();
        if let Some(OpenKind::Paragraph(paragraph)) = self.stack.last_mut().map(|tip| &mut tip.kind)
        {
            paragraph.lines.push(line);
        }
    }

    /// Appends the definition nodes and returns the first line after them.
    fn append_definitions(
        &mut self,
        lines: &Lines<'_>,
        definitions: &[Definition],
        starts: &[usize],
        clean: &mut bool,
    ) -> usize {
        let mut next_line = 0;
        for definition in definitions {
            let green = definition_node(lines, starts, definition);
            let refs = BlockReferences {
                links: vec![definition.value.clone()],
                footnotes: Vec::new(),
            };
            self.append(green, refs, std::mem::take(clean));
            next_line = position(starts, definition.end.saturating_sub(1)).line + 1;
        }
        next_line
    }

    /// Finishes a paragraph that has been popped from the stack.
    pub(super) fn finalize_paragraph(&mut self, paragraph: Paragraph, clean: bool) {
        let source = self.source;
        let lines = Lines::load(source, &paragraph.lines);
        let mut clean = clean;
        let (definitions, starts) = lines.definitions();
        let first = self.append_definitions(&lines, &definitions, &starts, &mut clean);
        if first >= paragraph.lines.len() {
            return;
        }
        let mut from = Pos {
            line: first,
            byte: 0,
        };
        let mut with_lead = true;
        if first == 0 && paragraph.callout_candidate {
            let content = lines.content(0);
            let header_start = skip_spaces(content, 0);
            if let Some(marker_end) = parse_callout(content, header_start) {
                let mut pieces = Vec::new();
                lines.emit(
                    &mut pieces,
                    from,
                    Pos {
                        line: 0,
                        byte: header_start,
                    },
                    true,
                );
                let title_start = skip_spaces(content, marker_end);
                let title_end = trim_end_spaces(content, title_start, content.len());
                let mut header = Vec::new();
                push_tokens(&mut header, sub(content, header_start, marker_end));
                let header_end = if title_end > title_start {
                    push_tokens(&mut header, sub(content, marker_end, title_start));
                    push_role(
                        &mut header,
                        SyntaxKind::InlineContent,
                        sub(content, title_start, title_end),
                    );
                    title_end
                } else {
                    marker_end
                };
                pieces.push(GreenChild::Node(node(SyntaxKind::CalloutHeader, header)));
                lines.emit(
                    &mut pieces,
                    Pos {
                        line: 0,
                        byte: header_end,
                    },
                    lines.line_end(0),
                    false,
                );
                if let Some(parent) = self.stack.last_mut() {
                    parent.kind = OpenKind::BlockQuote(true);
                    parent.children.extend(pieces);
                }
                from = Pos { line: 1, byte: 0 };
                if from.line >= paragraph.lines.len() {
                    return;
                }
            }
        }
        if first == 0 && paragraph.task_candidate {
            let content = lines.content(0);
            let box_start = skip_spaces(content, 0);
            if let Some(box_end) = parse_task(content, box_start) {
                let mut pieces = Vec::new();
                lines.emit(
                    &mut pieces,
                    from,
                    Pos {
                        line: 0,
                        byte: box_start,
                    },
                    true,
                );
                push_role(
                    &mut pieces,
                    SyntaxKind::TaskCheckbox,
                    sub(content, box_start, box_end),
                );
                if let Some(parent) = self.stack.last_mut() {
                    parent.children.extend(pieces);
                }
                from = Pos {
                    line: 0,
                    byte: box_end,
                };
                with_lead = false;
            }
        }
        let children = lines.paragraph_children(from, with_lead);
        self.append(
            node(SyntaxKind::Paragraph, children),
            BlockReferences::default(),
            clean,
        );
    }

    /// Turns the paragraph at the tip into a setext heading underlined by the
    /// current line, unless its content is only link reference definitions.
    pub(super) fn try_setext(&mut self, cur: &mut Cursor<'_>) -> Step {
        let rest = cur.rest_from(cur.next_nonspace);
        let Some(run) = setext_underline(rest) else {
            return Step::No;
        };
        let Some(block) = self.stack.pop() else {
            return Step::No;
        };
        let OpenKind::Paragraph(paragraph) = &block.kind else {
            self.stack.push(block);
            return Step::No;
        };
        let source = self.source;
        let lines = Lines::load(source, &paragraph.lines);
        let (definitions, starts) = lines.definitions();
        let consumed = definitions.last().map_or(0, |last| {
            position(&starts, last.end.saturating_sub(1)).line + 1
        });
        if consumed >= paragraph.lines.len() {
            self.stack.push(block);
            return Step::No;
        }
        let mut clean = block.clean;
        let first = self.append_definitions(&lines, &definitions, &starts, &mut clean);
        let mut children = lines.paragraph_children(
            Pos {
                line: first,
                byte: 0,
            },
            true,
        );
        children.extend(self.take_lead());
        push_tokens(&mut children, sub(cur.text, self.mark, cur.next_nonspace));
        push_role(&mut children, SyntaxKind::HeadingMarker, sub(rest, 0, run));
        push_tokens(&mut children, sub(rest, run, rest.len()));
        push_tokens(&mut children, cur.eol);
        cur.advance_to_end();
        self.append(
            node(SyntaxKind::Heading, children),
            BlockReferences::default(),
            clean,
        );
        Step::LineDone
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callout_and_task_markers() {
        assert_eq!(parse_callout("[!NOTE]", 0), Some(7));
        assert_eq!(parse_callout("[!tip]- Title", 0), Some(7));
        assert_eq!(parse_callout("[!NOTE]x", 0), None);
        assert_eq!(parse_callout("[!]", 0), None);
        assert_eq!(parse_task("[ ] a", 0), Some(3));
        assert_eq!(parse_task("[X]\tb", 0), Some(3));
        assert_eq!(parse_task("[x]", 0), None);
        assert_eq!(parse_task("[x]  ", 0), None);
        assert_eq!(parse_task("[y] a", 0), None);
    }
}
