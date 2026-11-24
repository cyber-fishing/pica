//! Line-oriented CommonMark block parsing over lossless lexer tokens.

use super::super::syntax::{LexToken, LexTokenKind, SourceSpan, SyntaxClass, SyntaxToken};
use super::{CommonMarkDocument, CommonMarkNode, CommonMarkNodeKind};

#[derive(Clone, Copy, Debug)]
struct Line {
    start: usize,
    end: usize,
    terminator_start: usize,
    full_end: usize,
    column: usize,
    lazy: bool,
}

struct BlockParser<'a> {
    source: &'a str,
    tokens: &'a [LexToken],
    columns: Vec<usize>,
    classes: Vec<SyntaxClass>,
}

pub(super) fn parse_document(source: &str, tokens: &[LexToken]) -> CommonMarkDocument {
    let lines = lines(tokens);
    let classes = tokens
        .iter()
        .map(|token| match token.kind {
            LexTokenKind::Whitespace => SyntaxClass::Whitespace,
            _ => SyntaxClass::Text,
        })
        .collect();
    let mut parser = BlockParser {
        source,
        tokens,
        columns: token_columns(source, tokens),
        classes,
    };
    for line in &lines {
        parser.mark(
            line.terminator_start,
            line.full_end,
            SyntaxClass::LineEnding,
        );
    }
    let mut children = parser.parse_sequence(&lines);
    super::inline::parse_blocks(source, tokens, &mut parser.classes, &mut children);
    let root = CommonMarkNode {
        kind: CommonMarkNodeKind::Document,
        span: SourceSpan::new(0, source.len()),
        children,
        info: None,
    };
    let analysis = super::super::syntax::SyntaxAnalysis {
        tokens: parser
            .tokens
            .iter()
            .zip(parser.classes)
            .map(|(token, class)| SyntaxToken {
                span: token.span,
                class,
            })
            .collect(),
        diagnostics: Vec::new(),
    };
    CommonMarkDocument { root, analysis }
}

impl BlockParser<'_> {
    fn parse_sequence(&mut self, lines: &[Line]) -> Vec<CommonMarkNode> {
        let mut nodes = Vec::new();
        let mut index = 0;
        while index < lines.len() {
            let line = lines[index];
            if self.is_blank(line) {
                self.mark(line.start, line.full_end, SyntaxClass::BlankLine);
                nodes.push(CommonMarkNode {
                    kind: CommonMarkNodeKind::BlankLine,
                    span: self.full_line_span(line),
                    children: Vec::new(),
                    info: None,
                });
                index += 1;
                continue;
            }

            if self.blockquote_marker(line).is_some() {
                let (blockquote, next) = self.parse_blockquote(lines, index);
                nodes.push(blockquote);
                index = next;
                continue;
            }

            if let Some(heading) = self.atx_heading(line) {
                self.mark(
                    heading.marker_start,
                    heading.marker_start + heading.level,
                    SyntaxClass::BlockMarker,
                );
                if let Some(closing) = heading.closing {
                    self.mark(closing.0, closing.1, SyntaxClass::BlockMarker);
                }
                let mut children = Vec::new();
                if let Some(content) = heading.content {
                    children.push(CommonMarkNode {
                        kind: CommonMarkNodeKind::Text,
                        span: content,
                        children: Vec::new(),
                        info: None,
                    });
                }
                nodes.push(CommonMarkNode {
                    kind: CommonMarkNodeKind::Heading {
                        level: heading.level as u8,
                    },
                    span: self.full_line_span(line),
                    children,
                    info: None,
                });
                index += 1;
                continue;
            }

            if let Some(fence) = self.opening_fence(line) {
                self.mark(
                    fence.start,
                    fence.start + fence.len,
                    SyntaxClass::CodeDelimiter,
                );
                let mut end = index + 1;
                let mut closing = None;
                while end < lines.len() {
                    if let Some((start, run_end)) = self.closing_fence(lines[end], &fence) {
                        closing = Some((end, start, run_end));
                        break;
                    }
                    end += 1;
                }
                let content_end = closing.map_or(end, |value| value.0);
                let children = lines[index + 1..content_end]
                    .iter()
                    .filter_map(|content_line| {
                        let start =
                            self.strip_spaces(content_line.start, content_line.end, fence.indent);
                        self.optional_span(start, content_line.full_end)
                            .map(|span| CommonMarkNode {
                                kind: CommonMarkNodeKind::Text,
                                span,
                                children: Vec::new(),
                                info: None,
                            })
                    })
                    .collect();
                if let Some((_, start, run_end)) = closing {
                    self.mark(start, run_end, SyntaxClass::CodeDelimiter);
                }
                let last = closing.map_or(content_end - 1, |value| value.0);
                nodes.push(CommonMarkNode {
                    kind: CommonMarkNodeKind::FencedCodeBlock,
                    span: self.full_lines_span(lines, index, last + 1),
                    children,
                    info: fence.info,
                });
                index = last + 1;
                continue;
            }

            if let Some(html) = self.html_block_start(line) {
                let end = match html.end {
                    HtmlBlockEnd::BlankLine => {
                        let mut end = index + 1;
                        while end < lines.len() && !self.is_blank(lines[end]) {
                            end += 1;
                        }
                        end
                    }
                    HtmlBlockEnd::Pattern(pattern) | HtmlBlockEnd::ClosingTag(pattern) => {
                        let mut end = index;
                        while end < lines.len() {
                            let contains_end = self
                                .line_text(lines[end])
                                .to_ascii_lowercase()
                                .contains(pattern);
                            end += 1;
                            if contains_end {
                                break;
                            }
                        }
                        end
                    }
                };
                let children = lines[index..end]
                    .iter()
                    .map(|html_line| CommonMarkNode {
                        kind: CommonMarkNodeKind::Text,
                        span: self.full_line_span(*html_line),
                        children: Vec::new(),
                        info: None,
                    })
                    .collect();
                nodes.push(CommonMarkNode {
                    kind: CommonMarkNodeKind::HtmlBlock,
                    span: self.full_lines_span(lines, index, end),
                    children,
                    info: None,
                });
                index = end;
                continue;
            }

            if let Some(markers) = self.thematic_break(line) {
                for marker in markers {
                    self.mark(marker, marker + 1, SyntaxClass::BlockMarker);
                }
                nodes.push(CommonMarkNode {
                    kind: CommonMarkNodeKind::ThematicBreak,
                    span: self.full_line_span(line),
                    children: Vec::new(),
                    info: None,
                });
                index += 1;
                continue;
            }

            if let Some(marker) = self.list_marker(line) {
                let (list, next) = self.parse_list(lines, index, marker);
                nodes.push(list);
                index = next;
                continue;
            }

            let (_, indentation) = self.leading_indentation(line);
            if indentation >= 4 {
                let mut end = index + 1;
                let mut last_nonblank = index + 1;
                while end < lines.len() {
                    if self.is_blank(lines[end]) {
                        end += 1;
                    } else if self.leading_indentation(lines[end]).1 >= 4 {
                        end += 1;
                        last_nonblank = end;
                    } else {
                        break;
                    }
                }
                let mut children = Vec::new();
                for code_line in &lines[index..last_nonblank] {
                    let code_line = self.strip_columns(*code_line, 4);
                    self.push_content_line(&mut children, code_line);
                }
                nodes.push(CommonMarkNode {
                    kind: CommonMarkNodeKind::IndentedCodeBlock,
                    span: self.full_lines_span(lines, index, last_nonblank),
                    children,
                    info: None,
                });
                index = last_nonblank;
                continue;
            }

            if let Some((kind, next)) = self.link_reference_definition(lines, index) {
                self.mark(
                    lines[index].start,
                    self.skip_space_tabs(lines[index].start, lines[index].end),
                    SyntaxClass::Whitespace,
                );
                nodes.push(CommonMarkNode {
                    kind,
                    span: self.full_lines_span(lines, index, next),
                    children: Vec::new(),
                    info: None,
                });
                index = next;
                continue;
            }

            let mut end = index + 1;
            let mut setext = None;
            while end < lines.len() && !self.is_blank(lines[end]) {
                if !lines[end].lazy
                    && let Some(level) = self.setext_underline(lines[end])
                {
                    setext = Some((end, level));
                    break;
                }
                if self.is_interrupting_block(lines[end]) {
                    break;
                }
                end += 1;
            }
            if let Some((underline, level)) = setext {
                let children = self.paragraph_children(&lines[index..underline]);
                if level == 2 {
                    for marker in self.non_whitespace_tokens(lines[underline]) {
                        self.mark(marker, marker + 1, SyntaxClass::BlockMarker);
                    }
                } else {
                    for marker in self.non_whitespace_tokens(lines[underline]) {
                        self.mark(marker, marker + 1, SyntaxClass::BlockMarker);
                    }
                }
                nodes.push(CommonMarkNode {
                    kind: CommonMarkNodeKind::Heading { level },
                    span: self.full_lines_span(lines, index, underline + 1),
                    children,
                    info: None,
                });
                index = underline + 1;
            } else {
                nodes.push(CommonMarkNode {
                    kind: CommonMarkNodeKind::Paragraph,
                    span: self.full_lines_span(lines, index, end),
                    children: self.paragraph_children(&lines[index..end]),
                    info: None,
                });
                index = end;
            }
        }
        nodes
    }

    fn parse_list(
        &mut self,
        lines: &[Line],
        start: usize,
        first: ListMarker,
    ) -> (CommonMarkNode, usize) {
        let mut items = Vec::new();
        let mut end = start;
        let mut tight = true;
        while end < lines.len() {
            if self.thematic_break(lines[end]).is_some() {
                break;
            }
            let Some(marker) = self.list_marker(lines[end]) else {
                break;
            };
            if !marker.kind.same_list(&first.kind) {
                break;
            }
            let (item, next, item_loose) = self.parse_list_item(lines, end, marker);
            items.push(item);
            tight &= !item_loose;
            end = next;
        }
        let (ordered, start_number) = match first.kind {
            ListMarkerKind::Bullet(_) => (false, 1),
            ListMarkerKind::Ordered { number, .. } => (true, number),
        };
        let node = CommonMarkNode {
            kind: CommonMarkNodeKind::List {
                ordered,
                start: start_number,
                tight,
            },
            span: self.full_lines_span(lines, start, end),
            children: items,
            info: None,
        };
        (node, end)
    }

    fn parse_list_item(
        &mut self,
        lines: &[Line],
        start: usize,
        marker: ListMarker,
    ) -> (CommonMarkNode, usize, bool) {
        self.mark(
            marker.marker_start,
            marker.marker_end,
            SyntaxClass::BlockMarker,
        );
        let first_content = Line {
            start: marker.content_start,
            column: marker.content_column,
            ..lines[start]
        };
        let mut content_lines = Vec::new();
        let mut lazy_allowed = false;
        if !self.is_blank(first_content) {
            lazy_allowed = self.quote_line_can_lazy(first_content);
            content_lines.push(first_content);
        }
        let mut end = start + 1;
        let mut after_blank = false;
        let mut loose = false;
        while end < lines.len() {
            let line = lines[end];
            if self.is_blank(line) {
                let blank_start = end;
                while end < lines.len() && self.is_blank(lines[end]) {
                    end += 1;
                }
                let next_is_sibling = end < lines.len()
                    && self.list_marker(lines[end]).is_some_and(|next_marker| {
                        next_marker.indent < marker.content_indent
                            && next_marker.kind.same_list(&marker.kind)
                    });
                if next_is_sibling {
                    loose = true;
                    after_blank = true;
                    lazy_allowed = false;
                    continue;
                }
                let next_is_indented_content = end < lines.len()
                    && self.leading_indentation(lines[end]).1 >= marker.content_indent;
                if content_lines.is_empty() || !next_is_indented_content {
                    end = blank_start;
                    break;
                }
                content_lines.extend(
                    lines[blank_start..end]
                        .iter()
                        .map(|line| self.strip_columns(*line, marker.content_indent)),
                );
                after_blank = true;
                lazy_allowed = false;
                continue;
            }
            if let Some(next_marker) = self.list_marker(line)
                && next_marker.indent < marker.content_indent
            {
                if after_blank && next_marker.kind.same_list(&marker.kind) {
                    loose = true;
                }
                break;
            }
            let indentation = self.leading_indentation(line).1;
            if indentation >= marker.content_indent {
                let content = self.strip_columns(line, marker.content_indent);
                lazy_allowed = self.quote_line_can_lazy(content);
                content_lines.push(content);
                after_blank = false;
                end += 1;
            } else if !after_blank && lazy_allowed && !self.is_interrupting_block(line) {
                content_lines.push(Line { lazy: true, ..line });
                end += 1;
            } else {
                break;
            }
        }
        let children = self.parse_sequence(&content_lines);
        let mut saw_block = false;
        let mut blank_after_block = false;
        for child in &children {
            if child.kind == CommonMarkNodeKind::BlankLine {
                blank_after_block = saw_block;
            } else {
                loose |= blank_after_block;
                saw_block = true;
                blank_after_block = false;
            }
        }
        let node = CommonMarkNode {
            kind: CommonMarkNodeKind::ListItem,
            span: self.full_lines_span(lines, start, end),
            children,
            info: None,
        };
        (node, end, loose)
    }

    fn list_marker(&self, line: Line) -> Option<ListMarker> {
        let (start, indentation) = self.leading_indentation(line);
        if indentation > 3 || start == line.end {
            return None;
        }
        let (kind, marker_end) = match self.tokens[start].kind {
            marker @ (LexTokenKind::Asterisk | LexTokenKind::Hyphen | LexTokenKind::Plus) => {
                (ListMarkerKind::Bullet(marker), start + 1)
            }
            _ => {
                let mut digits_end = start;
                while digits_end < line.end
                    && self
                        .text(digits_end)
                        .starts_with(|ch: char| ch.is_ascii_digit())
                {
                    digits_end += 1;
                }
                let digits = digits_end - start;
                if digits == 0 || digits > 9 {
                    return None;
                }
                let Some(delimiter) = self.kind_at(digits_end, line.end) else {
                    return None;
                };
                if !matches!(delimiter, LexTokenKind::Period | LexTokenKind::CloseParen) {
                    return None;
                }
                let number = self.source
                    [self.tokens[start].span.start..self.tokens[digits_end - 1].span.end]
                    .parse()
                    .ok()?;
                (
                    ListMarkerKind::Ordered { number, delimiter },
                    digits_end + 1,
                )
            }
        };
        if marker_end < line.end && !matches!(self.text(marker_end), " " | "\t") {
            return None;
        }
        let after_marker = self.token_end_column(marker_end - 1);
        let mut content_start = marker_end;
        while content_start < line.end && matches!(self.text(content_start), " " | "\t") {
            content_start += 1;
        }
        let expanded_content_column = if content_start < self.tokens.len() {
            self.columns[content_start]
        } else {
            self.token_end_column(self.tokens.len() - 1)
        };
        let padding = expanded_content_column - after_marker;
        let (content_start, content_column) = if content_start == line.end {
            (line.end, after_marker + 1)
        } else if (1..=4).contains(&padding) {
            (content_start, expanded_content_column)
        } else {
            let content = self.strip_columns(
                Line {
                    start: marker_end,
                    column: after_marker,
                    ..line
                },
                1,
            );
            (content.start, content.column)
        };
        let content_indent = content_column.saturating_sub(line.column);
        Some(ListMarker {
            kind,
            marker_start: start,
            marker_end,
            content_start,
            content_column,
            indent: indentation,
            content_indent,
        })
    }

    fn parse_blockquote(&mut self, lines: &[Line], start: usize) -> (CommonMarkNode, usize) {
        let mut content_lines = Vec::new();
        let mut end = start;
        let mut lazy_allowed = false;
        while end < lines.len() {
            let line = lines[end];
            if let Some(marker) = self.blockquote_marker(line) {
                self.mark(marker.marker, marker.marker + 1, SyntaxClass::BlockMarker);
                let content = Line {
                    start: marker.content_start,
                    column: marker.content_column,
                    ..line
                };
                lazy_allowed = self.quote_line_can_lazy(content);
                content_lines.push(content);
                end += 1;
            } else if lazy_allowed && !self.is_blank(line) && !self.is_interrupting_block(line) {
                content_lines.push(Line { lazy: true, ..line });
                end += 1;
            } else {
                break;
            }
        }
        let node = CommonMarkNode {
            kind: CommonMarkNodeKind::BlockQuote,
            span: self.full_lines_span(lines, start, end),
            children: self.parse_sequence(&content_lines),
            info: None,
        };
        (node, end)
    }

    fn quote_line_can_lazy(&self, line: Line) -> bool {
        !self.is_blank(line)
            && self.leading_indentation(line).1 < 4
            && self.atx_heading(line).is_none()
            && self.opening_fence(line).is_none()
            && self.html_block_start(line).is_none()
            && self.thematic_break(line).is_none()
    }

    fn blockquote_marker(&self, line: Line) -> Option<BlockquoteMarker> {
        let (start, indentation) = self.leading_indentation(line);
        if indentation > 3 || self.kind_at(start, line.end) != Some(LexTokenKind::GreaterThan) {
            return None;
        }
        let after_marker = self.token_end_column(start);
        let content = self.strip_columns(
            Line {
                start: start + 1,
                column: after_marker,
                ..line
            },
            usize::from(start + 1 < line.end && matches!(self.text(start + 1), " " | "\t")),
        );
        Some(BlockquoteMarker {
            marker: start,
            content_start: content.start,
            content_column: content.column,
        })
    }

    fn link_reference_definition(
        &self,
        lines: &[Line],
        start: usize,
    ) -> Option<(CommonMarkNodeKind, usize)> {
        let (first, indentation) = self.leading_indentation(lines[start]);
        if indentation > 3
            || self.kind_at(first, lines[start].end) != Some(LexTokenKind::OpenBracket)
        {
            return None;
        }
        ReferenceDefinitionParser::new(self.source, self.tokens, lines, start).parse()
    }

    fn paragraph_children(&self, lines: &[Line]) -> Vec<CommonMarkNode> {
        let mut children = Vec::new();
        for (position, line) in lines.iter().enumerate() {
            let start = self.leading_indentation(*line).0;
            if let Some(span) = self.optional_span(start, line.end) {
                children.push(CommonMarkNode {
                    kind: CommonMarkNodeKind::Text,
                    span,
                    children: Vec::new(),
                    info: None,
                });
            }
            if position + 1 < lines.len() && line.terminator_start < line.full_end {
                children.push(CommonMarkNode {
                    kind: CommonMarkNodeKind::SoftBreak,
                    span: self.span(line.terminator_start, line.full_end),
                    children: Vec::new(),
                    info: None,
                });
            }
        }
        children
    }

    fn atx_heading(&self, line: Line) -> Option<AtxHeading> {
        let (start, indentation) = self.leading_indentation(line);
        if indentation > 3 || self.kind_at(start, line.end) != Some(LexTokenKind::Hash) {
            return None;
        }
        let level = self.run(start, line.end, LexTokenKind::Hash);
        if level > 6
            || (start + level < line.end && !matches!(self.text(start + level), " " | "\t"))
        {
            return None;
        }
        let content_start = self.skip_space_tabs(start + level, line.end);
        let content_end = self.trim_space_tabs_end(content_start, line.end);
        let mut closing = None;
        let mut final_end = content_end;
        let hashes = self.run_backwards(content_start, content_end, LexTokenKind::Hash);
        if hashes > 0 {
            let hash_start = content_end - hashes;
            if hash_start == content_start || matches!(self.text(hash_start - 1), " " | "\t") {
                closing = Some((hash_start, content_end));
                final_end = self.trim_space_tabs_end(content_start, hash_start);
            }
        }
        Some(AtxHeading {
            marker_start: start,
            level,
            content: self.optional_span(content_start, final_end),
            closing,
        })
    }

    fn setext_underline(&self, line: Line) -> Option<u8> {
        let (start, indentation) = self.leading_indentation(line);
        if indentation > 3 || start >= line.end {
            return None;
        }
        let kind = self.tokens[start].kind;
        if !matches!(kind, LexTokenKind::Hyphen | LexTokenKind::Equals) {
            return None;
        }
        let count = self.run(start, line.end, kind);
        (count > 0 && self.skip_space_tabs(start + count, line.end) == line.end)
            .then_some(if kind == LexTokenKind::Equals { 1 } else { 2 })
    }

    fn thematic_break(&self, line: Line) -> Option<Vec<usize>> {
        let (start, indentation) = self.leading_indentation(line);
        if indentation > 3 {
            return None;
        }
        let first = self.kind_at(start, line.end)?;
        if !matches!(
            first,
            LexTokenKind::Hyphen | LexTokenKind::Underscore | LexTokenKind::Asterisk
        ) {
            return None;
        }
        let mut markers = Vec::new();
        for index in start..line.end {
            if self.tokens[index].kind == first {
                markers.push(index);
            } else if !matches!(self.text(index), " " | "\t") {
                return None;
            }
        }
        (markers.len() >= 3).then_some(markers)
    }

    fn opening_fence(&self, line: Line) -> Option<FenceOpening> {
        let (start, indentation) = self.leading_indentation(line);
        if indentation > 3 {
            return None;
        }
        let marker = self.kind_at(start, line.end)?;
        if !matches!(marker, LexTokenKind::Backtick | LexTokenKind::Tilde) {
            return None;
        }
        let len = self.run(start, line.end, marker);
        if len < 3 {
            return None;
        }
        let info_start = self.skip_space_tabs(start + len, line.end);
        if marker == LexTokenKind::Backtick
            && (start + len..line.end)
                .any(|index| self.tokens[index].kind == LexTokenKind::Backtick)
        {
            return None;
        }
        let info_end = self.trim_space_tabs_end(info_start, line.end);
        Some(FenceOpening {
            start,
            len,
            marker,
            indent: indentation,
            info: self.optional_span(info_start, info_end),
        })
    }

    fn closing_fence(&self, line: Line, open: &FenceOpening) -> Option<(usize, usize)> {
        let (start, indentation) = self.leading_indentation(line);
        if indentation > 3 || self.kind_at(start, line.end) != Some(open.marker) {
            return None;
        }
        let len = self.run(start, line.end, open.marker);
        if len < open.len || self.skip_space_tabs(start + len, line.end) != line.end {
            return None;
        }
        Some((start, start + len))
    }

    fn html_block_start(&self, line: Line) -> Option<HtmlBlockStart> {
        let (start, indentation) = self.leading_indentation(line);
        if indentation > 3 || start >= line.end {
            return None;
        }
        let text = &self.source[self.tokens[start].span.start..self.tokens[line.end - 1].span.end];
        let lowercase = text.to_ascii_lowercase();
        for (tag, pattern) in [
            ("<pre", "</pre>"),
            ("<script", "</script>"),
            ("<style", "</style>"),
            ("<textarea", "</textarea>"),
        ] {
            if lowercase.starts_with(tag)
                && lowercase[tag.len()..]
                    .chars()
                    .next()
                    .is_none_or(|ch| is_definition_whitespace(ch) || ch == '>')
            {
                return Some(HtmlBlockStart {
                    end: HtmlBlockEnd::ClosingTag(pattern),
                    can_interrupt: true,
                });
            }
        }
        if text.starts_with("<!--") {
            return Some(HtmlBlockStart {
                end: HtmlBlockEnd::Pattern("-->"),
                can_interrupt: true,
            });
        }
        if text.starts_with("<?") {
            return Some(HtmlBlockStart {
                end: HtmlBlockEnd::Pattern("?>"),
                can_interrupt: true,
            });
        }
        if text.starts_with("<![CDATA[") {
            return Some(HtmlBlockStart {
                end: HtmlBlockEnd::Pattern("]]>"),
                can_interrupt: true,
            });
        }
        if text
            .strip_prefix("<!")
            .and_then(|rest| rest.chars().next())
            .is_some_and(|ch| ch.is_ascii_alphabetic())
        {
            return Some(HtmlBlockStart {
                end: HtmlBlockEnd::Pattern(">"),
                can_interrupt: true,
            });
        }
        if is_block_html_tag(&lowercase) {
            return Some(HtmlBlockStart {
                end: HtmlBlockEnd::BlankLine,
                can_interrupt: true,
            });
        }
        complete_html_tag(text).then_some(HtmlBlockStart {
            end: HtmlBlockEnd::BlankLine,
            can_interrupt: false,
        })
    }

    fn line_text(&self, line: Line) -> &str {
        if line.start >= line.end {
            return "";
        }
        &self.source[self.tokens[line.start].span.start..self.tokens[line.end - 1].span.end]
    }

    fn is_interrupting_block(&self, line: Line) -> bool {
        self.blockquote_marker(line).is_some()
            || self.atx_heading(line).is_some()
            || self.opening_fence(line).is_some()
            || self
                .html_block_start(line)
                .is_some_and(|html| html.can_interrupt)
            || self.thematic_break(line).is_some()
            || self.list_interrupts_paragraph(line)
    }

    fn list_interrupts_paragraph(&self, line: Line) -> bool {
        let Some(marker) = self.list_marker(line) else {
            return false;
        };
        let content = Line {
            start: marker.content_start,
            column: marker.content_column,
            ..line
        };
        !self.is_blank(content)
            && match marker.kind {
                ListMarkerKind::Bullet(_) => true,
                ListMarkerKind::Ordered { number, .. } => number == 1,
            }
    }

    fn is_blank(&self, line: Line) -> bool {
        (line.start..line.end).all(|index| matches!(self.text(index), " " | "\t"))
    }

    fn leading_indentation(&self, line: Line) -> (usize, usize) {
        let mut index = line.start;
        while index < line.end && matches!(self.text(index), " " | "\t") {
            index += 1;
        }
        let end_column = if index < self.tokens.len() {
            self.columns[index]
        } else {
            self.tokens.last().map_or(0, |token| {
                self.columns[self.tokens.len() - 1] + token.span.range().count()
            })
        };
        (index, end_column.saturating_sub(line.column))
    }

    /// Returns a line slice at an expanded source column. If the boundary
    /// bisects a tab, the unconsumed columns remain implicit before `start`.
    fn strip_columns(&self, line: Line, target: usize) -> Line {
        let target_column = line.column + target;
        let mut index = line.start;
        while index < line.end && matches!(self.text(index), " " | "\t") {
            let start = self.columns[index];
            if start >= target_column {
                break;
            }
            let end = self.token_end_column(index);
            index += 1;
            if end > target_column {
                break;
            }
        }
        Line {
            start: index,
            column: target_column,
            ..line
        }
    }

    fn token_end_column(&self, index: usize) -> usize {
        if self.tokens[index].kind == LexTokenKind::CarriageReturn {
            return self.columns[index] + 1;
        }
        if self.text(index) == "\t" {
            self.columns[index] + 4 - self.columns[index] % 4
        } else {
            self.columns[index] + 1
        }
    }

    fn virtual_spaces(&self, line: Line) -> usize {
        self.columns
            .get(line.start)
            .map_or(0, |column| column.saturating_sub(line.column))
    }

    fn push_content_line(&self, nodes: &mut Vec<CommonMarkNode>, line: Line) {
        let spaces = self.virtual_spaces(line);
        if spaces > 0 {
            let byte = self
                .tokens
                .get(line.start)
                .map_or(self.source.len(), |token| token.span.start);
            nodes.push(CommonMarkNode {
                kind: CommonMarkNodeKind::VirtualSpaces(spaces),
                span: SourceSpan::new(byte, byte),
                children: Vec::new(),
                info: None,
            });
        }
        if let Some(span) = self.optional_span(line.start, line.full_end) {
            nodes.push(CommonMarkNode {
                kind: CommonMarkNodeKind::Text,
                span,
                children: Vec::new(),
                info: None,
            });
        }
    }

    fn strip_spaces(&self, mut start: usize, end: usize, count: usize) -> usize {
        let mut remaining = count;
        while start < end && remaining > 0 && self.text(start) == " " {
            start += 1;
            remaining -= 1;
        }
        start
    }

    fn skip_space_tabs(&self, mut start: usize, end: usize) -> usize {
        while start < end && matches!(self.text(start), " " | "\t") {
            start += 1;
        }
        start
    }

    fn trim_space_tabs_end(&self, start: usize, mut end: usize) -> usize {
        while end > start && matches!(self.text(end - 1), " " | "\t") {
            end -= 1;
        }
        end
    }

    fn non_whitespace_tokens(&self, line: Line) -> Vec<usize> {
        (line.start..line.end)
            .filter(|index| !matches!(self.text(*index), " " | "\t"))
            .collect()
    }

    fn run(&self, start: usize, end: usize, kind: LexTokenKind) -> usize {
        let mut cursor = start;
        while cursor < end && self.tokens[cursor].kind == kind {
            cursor += 1;
        }
        cursor - start
    }

    fn run_backwards(&self, start: usize, end: usize, kind: LexTokenKind) -> usize {
        let mut cursor = end;
        while cursor > start && self.tokens[cursor - 1].kind == kind {
            cursor -= 1;
        }
        end - cursor
    }

    fn kind_at(&self, index: usize, end: usize) -> Option<LexTokenKind> {
        (index < end).then(|| self.tokens[index].kind)
    }

    fn text(&self, index: usize) -> &str {
        let span = self.tokens[index].span;
        &self.source[span.start..span.end]
    }

    fn span(&self, start: usize, end: usize) -> SourceSpan {
        if start == end {
            let offset = self
                .tokens
                .get(start)
                .map_or(self.source.len(), |token| token.span.start);
            return SourceSpan::new(offset, offset);
        }
        SourceSpan::new(self.tokens[start].span.start, self.tokens[end - 1].span.end)
    }

    fn optional_span(&self, start: usize, end: usize) -> Option<SourceSpan> {
        (start < end).then(|| self.span(start, end))
    }

    fn full_line_span(&self, line: Line) -> SourceSpan {
        self.span(line.start, line.full_end)
    }

    fn full_lines_span(&self, lines: &[Line], start: usize, end: usize) -> SourceSpan {
        SourceSpan::new(
            self.tokens[lines[start].start].span.start,
            self.tokens[lines[end - 1].full_end - 1].span.end,
        )
    }

    fn mark(&mut self, start: usize, end: usize, class: SyntaxClass) {
        for slot in &mut self.classes[start..end] {
            *slot = class;
        }
    }
}

#[derive(Clone, Copy)]
struct HtmlBlockStart {
    end: HtmlBlockEnd,
    can_interrupt: bool,
}

#[derive(Clone, Copy)]
enum HtmlBlockEnd {
    BlankLine,
    Pattern(&'static str),
    ClosingTag(&'static str),
}

fn is_block_html_tag(text: &str) -> bool {
    const NAMES: &[&str] = &[
        "address",
        "article",
        "aside",
        "base",
        "basefont",
        "blockquote",
        "body",
        "caption",
        "center",
        "col",
        "colgroup",
        "dd",
        "details",
        "dialog",
        "dir",
        "div",
        "dl",
        "dt",
        "fieldset",
        "figcaption",
        "figure",
        "footer",
        "form",
        "frame",
        "frameset",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "head",
        "header",
        "hr",
        "html",
        "iframe",
        "legend",
        "li",
        "link",
        "main",
        "menu",
        "menuitem",
        "nav",
        "noframes",
        "ol",
        "optgroup",
        "option",
        "p",
        "param",
        "search",
        "section",
        "summary",
        "table",
        "tbody",
        "td",
        "tfoot",
        "th",
        "thead",
        "title",
        "tr",
        "track",
        "ul",
    ];
    let Some(rest) = text.strip_prefix('<') else {
        return false;
    };
    let rest = rest.strip_prefix('/').unwrap_or(rest);
    let name_len = rest
        .bytes()
        .take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
        .count();
    if name_len == 0 || !NAMES.contains(&&rest[..name_len]) {
        return false;
    }
    let boundary = &rest[name_len..];
    boundary.is_empty()
        || boundary.starts_with('>')
        || boundary.starts_with("/>")
        || boundary
            .chars()
            .next()
            .is_some_and(is_definition_whitespace)
}

fn complete_html_tag(text: &str) -> bool {
    let text = text.trim_end_matches(is_definition_whitespace);
    let bytes = text.as_bytes();
    if !text.starts_with('<') {
        return false;
    }
    let mut cursor = 1;
    let closing = bytes.get(cursor) == Some(&b'/');
    if closing {
        cursor += 1;
    }
    if !bytes
        .get(cursor)
        .is_some_and(|byte| byte.is_ascii_alphabetic())
    {
        return false;
    }
    cursor += 1;
    while bytes
        .get(cursor)
        .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
    {
        cursor += 1;
    }
    if closing {
        skip_html_whitespace(bytes, &mut cursor);
        return bytes.get(cursor) == Some(&b'>') && cursor + 1 == bytes.len();
    }
    loop {
        let before_whitespace = cursor;
        skip_html_whitespace(bytes, &mut cursor);
        if bytes.get(cursor) == Some(&b'>') {
            return cursor + 1 == bytes.len();
        }
        if bytes.get(cursor) == Some(&b'/') && bytes.get(cursor + 1) == Some(&b'>') {
            return cursor + 2 == bytes.len();
        }
        if cursor == before_whitespace
            || !bytes
                .get(cursor)
                .is_some_and(|byte| byte.is_ascii_alphabetic() || matches!(*byte, b'_' | b':'))
        {
            return false;
        }
        cursor += 1;
        while bytes.get(cursor).is_some_and(|byte| {
            byte.is_ascii_alphanumeric() || matches!(*byte, b'_' | b'.' | b':' | b'-')
        }) {
            cursor += 1;
        }
        let after_name = cursor;
        skip_html_whitespace(bytes, &mut cursor);
        if bytes.get(cursor) == Some(&b'=') {
            cursor += 1;
            skip_html_whitespace(bytes, &mut cursor);
            if matches!(bytes.get(cursor), Some(b'\'' | b'"')) {
                let quote = bytes[cursor];
                cursor += 1;
                while bytes.get(cursor).is_some_and(|byte| *byte != quote) {
                    cursor += 1;
                }
                if cursor >= bytes.len() {
                    return false;
                }
                cursor += 1;
            } else {
                let start = cursor;
                while bytes.get(cursor).is_some_and(|byte| {
                    !byte.is_ascii_whitespace()
                        && !matches!(*byte, b'"' | b'\'' | b'=' | b'<' | b'>' | b'`')
                }) {
                    cursor += 1;
                }
                if cursor == start {
                    return false;
                }
            }
        } else {
            cursor = after_name;
        }
    }
}

fn skip_html_whitespace(bytes: &[u8], cursor: &mut usize) {
    while bytes.get(*cursor).is_some_and(u8::is_ascii_whitespace) {
        *cursor += 1;
    }
}

struct ReferenceDefinitionParser<'a> {
    source: &'a str,
    tokens: &'a [LexToken],
    lines: &'a [Line],
    start_line: usize,
    input: Vec<usize>,
    line_for_position: Vec<usize>,
}

impl<'a> ReferenceDefinitionParser<'a> {
    fn new(source: &'a str, tokens: &'a [LexToken], lines: &'a [Line], start_line: usize) -> Self {
        let mut input = Vec::new();
        let mut line_for_position = Vec::new();
        for (line_index, line) in lines.iter().enumerate().skip(start_line) {
            for token in line.start..line.full_end {
                input.push(token);
                line_for_position.push(line_index);
            }
        }
        Self {
            source,
            tokens,
            lines,
            start_line,
            input,
            line_for_position,
        }
    }

    fn parse(&self) -> Option<(CommonMarkNodeKind, usize)> {
        let open = self
            .input
            .iter()
            .position(|token| self.tokens[*token].kind == LexTokenKind::OpenBracket)?;
        if self.line_for_position[open] != self.start_line {
            return None;
        }
        let label_start = open + 1;
        let mut cursor = label_start;
        let close = loop {
            if cursor >= self.input.len() {
                return None;
            }
            match self.tokens[self.input[cursor]].kind {
                LexTokenKind::CloseBracket => break cursor,
                LexTokenKind::OpenBracket => return None,
                LexTokenKind::Backslash
                    if cursor + 1 < self.input.len()
                        && self
                            .text(cursor + 1)
                            .chars()
                            .next()
                            .is_some_and(|ch| ch.is_ascii_punctuation()) =>
                {
                    cursor += 2;
                }
                LexTokenKind::CarriageReturn | LexTokenKind::Newline => {
                    let line = self.line_for_position[cursor];
                    if line + 1 >= self.lines.len() || self.is_blank_line(line + 1) {
                        return None;
                    }
                    cursor = self.newline_end(cursor);
                }
                _ => cursor += 1,
            }
        };
        if close + 1 >= self.input.len()
            || self.tokens[self.input[close + 1]].kind != LexTokenKind::Colon
        {
            return None;
        }
        let label = self.possibly_empty_span(label_start, close);
        let label_source = &self.source[label.range()];
        if label_source.chars().count() > 999 || !label_source.chars().any(|ch| !ch.is_whitespace())
        {
            return None;
        }

        cursor = self.skip_definition_whitespace(close + 2, 1)?;
        if cursor >= self.input.len() || self.at_line_end(cursor) {
            return None;
        }
        let destination;
        if self.text(cursor) == "<" {
            let start = cursor + 1;
            cursor = start;
            while cursor < self.input.len() && self.text(cursor) != ">" {
                if self.text(cursor) == "<"
                    || matches!(
                        self.tokens[self.input[cursor]].kind,
                        LexTokenKind::CarriageReturn | LexTokenKind::Newline
                    )
                {
                    return None;
                }
                if self.tokens[self.input[cursor]].kind == LexTokenKind::Backslash
                    && cursor + 1 < self.input.len()
                    && self
                        .text(cursor + 1)
                        .chars()
                        .next()
                        .is_some_and(|ch| ch.is_ascii_punctuation())
                {
                    cursor += 2;
                } else {
                    cursor += 1;
                }
            }
            if cursor >= self.input.len() {
                return None;
            }
            destination = self.possibly_empty_span(start, cursor);
            cursor += 1;
        } else {
            let start = cursor;
            let mut parentheses = 0usize;
            while cursor < self.input.len() {
                let ch = self.text(cursor).chars().next()?;
                if is_definition_whitespace(ch) {
                    break;
                }
                if ch.is_ascii_control() || matches!(ch, '<' | '>') {
                    return None;
                }
                if self.tokens[self.input[cursor]].kind == LexTokenKind::Backslash
                    && cursor + 1 < self.input.len()
                    && self
                        .text(cursor + 1)
                        .chars()
                        .next()
                        .is_some_and(|next| next.is_ascii_punctuation())
                {
                    cursor += 2;
                    continue;
                }
                match ch {
                    '(' => parentheses += 1,
                    ')' if parentheses == 0 => return None,
                    ')' => parentheses -= 1,
                    _ => {}
                }
                cursor += 1;
            }
            if cursor == start || parentheses != 0 {
                return None;
            }
            destination = self.span_positions(start, cursor);
        }

        let destination_line = self.line_for_position[cursor - 1];
        let without_title = || {
            (
                CommonMarkNodeKind::LinkReferenceDefinition {
                    label,
                    destination,
                    title: None,
                },
                destination_line + 1,
            )
        };
        let after_destination = cursor;
        let mut line_endings = 0;
        while cursor < self.input.len() {
            if matches!(
                self.tokens[self.input[cursor]].kind,
                LexTokenKind::CarriageReturn | LexTokenKind::Newline
            ) {
                if line_endings == 1 {
                    break;
                }
                line_endings += 1;
                cursor = self.newline_end(cursor);
            } else if self
                .text(cursor)
                .chars()
                .next()
                .is_some_and(is_definition_whitespace)
            {
                cursor += 1;
            } else {
                break;
            }
        }
        if cursor == after_destination {
            return self.at_line_end(cursor).then(without_title);
        }
        if cursor >= self.input.len() || self.at_line_end(cursor) {
            return Some(without_title());
        }
        let title_line = self.line_for_position[cursor];
        let closing = match self.text(cursor) {
            "\"" => "\"",
            "'" => "'",
            "(" => ")",
            _ => return (title_line > destination_line).then(without_title),
        };
        let title_start = cursor + 1;
        cursor = title_start;
        let title_close = loop {
            if cursor >= self.input.len() {
                return (title_line > destination_line).then(without_title);
            }
            if self.text(cursor) == closing {
                break cursor;
            }
            match self.tokens[self.input[cursor]].kind {
                LexTokenKind::Backslash
                    if cursor + 1 < self.input.len()
                        && self
                            .text(cursor + 1)
                            .chars()
                            .next()
                            .is_some_and(|ch| ch.is_ascii_punctuation()) =>
                {
                    cursor += 2;
                }
                LexTokenKind::CarriageReturn | LexTokenKind::Newline => {
                    let line = self.line_for_position[cursor];
                    if line + 1 >= self.lines.len() || self.is_blank_line(line + 1) {
                        return (title_line > destination_line).then(without_title);
                    }
                    cursor = self.newline_end(cursor);
                }
                _ => cursor += 1,
            }
        };
        let title = self.possibly_empty_span(title_start, title_close);
        let title_end_line = self.line_for_position[title_close];
        cursor = self.skip_space_tabs(title_close + 1);
        if !self.at_line_end(cursor) {
            return (title_line > destination_line).then(without_title);
        }
        Some((
            CommonMarkNodeKind::LinkReferenceDefinition {
                label,
                destination,
                title: Some(title),
            },
            title_end_line + 1,
        ))
    }

    fn skip_definition_whitespace(&self, mut cursor: usize, limit: usize) -> Option<usize> {
        let mut line_endings = 0;
        while cursor < self.input.len() {
            if matches!(
                self.tokens[self.input[cursor]].kind,
                LexTokenKind::CarriageReturn | LexTokenKind::Newline
            ) {
                line_endings += 1;
                if line_endings > limit {
                    return None;
                }
                cursor = self.newline_end(cursor);
            } else if self
                .text(cursor)
                .chars()
                .next()
                .is_some_and(is_definition_whitespace)
            {
                cursor += 1;
            } else {
                break;
            }
        }
        Some(cursor)
    }

    fn skip_space_tabs(&self, mut cursor: usize) -> usize {
        while cursor < self.input.len() && matches!(self.text(cursor), " " | "\t") {
            cursor += 1;
        }
        cursor
    }

    fn at_line_end(&self, cursor: usize) -> bool {
        cursor >= self.input.len()
            || self.lines[self.line_for_position[cursor]].end == self.input[cursor]
    }

    fn newline_end(&self, cursor: usize) -> usize {
        if self.tokens[self.input[cursor]].kind == LexTokenKind::CarriageReturn
            && cursor + 1 < self.input.len()
            && self.tokens[self.input[cursor + 1]].kind == LexTokenKind::Newline
        {
            cursor + 2
        } else {
            cursor + 1
        }
    }

    fn is_blank_line(&self, line: usize) -> bool {
        let range = self.lines[line].start..self.lines[line].end;
        range.into_iter().all(|token| {
            matches!(
                self.source[self.tokens[token].span.range()].chars().next(),
                Some(' ' | '\t')
            )
        })
    }

    fn text(&self, position: usize) -> &str {
        &self.source[self.tokens[self.input[position]].span.range()]
    }

    fn span_positions(&self, start: usize, end: usize) -> SourceSpan {
        SourceSpan::new(
            self.tokens[self.input[start]].span.start,
            self.tokens[self.input[end - 1]].span.end,
        )
    }

    fn possibly_empty_span(&self, start: usize, end: usize) -> SourceSpan {
        if start < end {
            self.span_positions(start, end)
        } else {
            let byte = if end < self.input.len() {
                self.tokens[self.input[end]].span.start
            } else {
                self.tokens[*self.input.last().expect("definition input is not empty")]
                    .span
                    .end
            };
            SourceSpan::new(byte, byte)
        }
    }
}

fn is_definition_whitespace(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\u{0b}' | '\u{0c}' | '\r')
}

#[derive(Clone, Copy)]
struct ListMarker {
    kind: ListMarkerKind,
    marker_start: usize,
    marker_end: usize,
    content_start: usize,
    content_column: usize,
    indent: usize,
    content_indent: usize,
}

#[derive(Clone, Copy)]
enum ListMarkerKind {
    Bullet(LexTokenKind),
    Ordered {
        number: u64,
        delimiter: LexTokenKind,
    },
}

impl ListMarkerKind {
    fn same_list(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Bullet(left), Self::Bullet(right)) => left == right,
            (
                Self::Ordered {
                    delimiter: left, ..
                },
                Self::Ordered {
                    delimiter: right, ..
                },
            ) => left == right,
            _ => false,
        }
    }
}

#[derive(Clone, Copy)]
struct BlockquoteMarker {
    marker: usize,
    content_start: usize,
    content_column: usize,
}

struct AtxHeading {
    marker_start: usize,
    level: usize,
    content: Option<SourceSpan>,
    closing: Option<(usize, usize)>,
}

struct FenceOpening {
    start: usize,
    len: usize,
    marker: LexTokenKind,
    indent: usize,
    info: Option<SourceSpan>,
}

fn token_columns(source: &str, tokens: &[LexToken]) -> Vec<usize> {
    let mut columns = Vec::with_capacity(tokens.len());
    let mut column = 0;
    for token in tokens {
        columns.push(column);
        match token.kind {
            LexTokenKind::Newline => column = 0,
            _ if &source[token.span.range()] == "\t" => column += 4 - column % 4,
            LexTokenKind::CarriageReturn => {}
            _ => column += 1,
        }
    }
    columns
}

fn lines(tokens: &[LexToken]) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (index, token) in tokens.iter().enumerate() {
        if token.kind == LexTokenKind::Newline {
            let end = if index > start && tokens[index - 1].kind == LexTokenKind::CarriageReturn {
                index - 1
            } else {
                index
            };
            lines.push(Line {
                start,
                end,
                terminator_start: end,
                full_end: index + 1,
                column: 0,
                lazy: false,
            });
            start = index + 1;
        }
    }
    if start < tokens.len() {
        lines.push(Line {
            start,
            end: tokens.len(),
            terminator_start: tokens.len(),
            full_end: tokens.len(),
            column: 0,
            lazy: false,
        });
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::super::CommonMarkParser;
    use super::CommonMarkNodeKind;

    #[test]
    fn parses_atx_setext_paragraph_and_blank_lines() {
        let source = "# Head #\n\nparagraph\ncontinued\n---\n";
        let document = CommonMarkParser::parse(source);
        let kinds: Vec<_> = document
            .root
            .children
            .iter()
            .map(|node| node.kind.clone())
            .collect();
        assert_eq!(
            kinds,
            [
                CommonMarkNodeKind::Heading { level: 1 },
                CommonMarkNodeKind::BlankLine,
                CommonMarkNodeKind::Heading { level: 2 },
            ]
        );
        assert_eq!(
            &source[document.root.children[0].children[0].span.start
                ..document.root.children[0].children[0].span.end],
            "Head"
        );
        assert_eq!(document.root.children[2].children.len(), 3);
    }

    #[test]
    fn empty_blockquote_markers_at_eof_have_zero_width_content_spans() {
        for source in [">", "> ", ">\n", "> \n"] {
            let document = CommonMarkParser::parse(source);
            assert_eq!(document.root.children.len(), 1, "source: {source:?}");
            assert_eq!(
                document.root.children[0].kind,
                CommonMarkNodeKind::BlockQuote,
                "source: {source:?}"
            );
        }
    }

    #[test]
    fn fenced_and_indented_code_have_source_content_nodes() {
        let source = "```rust\nfn main() {}\n```\n\n    code\n";
        let document = CommonMarkParser::parse(source);
        assert_eq!(
            document.root.children[0].kind,
            CommonMarkNodeKind::FencedCodeBlock
        );
        assert_eq!(
            document.root.children[1].kind,
            CommonMarkNodeKind::BlankLine
        );
        assert_eq!(
            document.root.children[2].kind,
            CommonMarkNodeKind::IndentedCodeBlock
        );
        let content = &document.root.children[0].children[0];
        assert_eq!(
            &source[content.span.start..content.span.end],
            "fn main() {}\n"
        );
        let indented = &document.root.children[2].children[0];
        assert_eq!(&source[indented.span.start..indented.span.end], "code\n");
    }

    #[test]
    fn blockquotes_recurse_and_allow_lazy_paragraph_continuation() {
        let source = "> outer\ncontinued\n> > inner\n";
        let document = CommonMarkParser::parse(source);
        assert_eq!(document.root.children.len(), 1);
        let quote = &document.root.children[0];
        assert_eq!(quote.kind, CommonMarkNodeKind::BlockQuote);
        assert_eq!(&source[quote.span.start..quote.span.end], source);
        assert_eq!(quote.children[0].kind, CommonMarkNodeKind::Paragraph);
        assert_eq!(quote.children[1].kind, CommonMarkNodeKind::BlockQuote);
        assert_eq!(quote.children[0].children.len(), 3);
        assert_eq!(
            quote.children[1].children[0].kind,
            CommonMarkNodeKind::Paragraph
        );
    }

    #[test]
    fn an_unmarked_blank_line_ends_a_blockquote() {
        let document = CommonMarkParser::parse("> quoted\n\noutside\n");
        let kinds: Vec<_> = document
            .root
            .children
            .iter()
            .map(|node| node.kind.clone())
            .collect();
        assert_eq!(
            kinds,
            [
                CommonMarkNodeKind::BlockQuote,
                CommonMarkNodeKind::BlankLine,
                CommonMarkNodeKind::Paragraph,
            ]
        );
    }
}
