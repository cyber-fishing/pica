//! CommonMark inline parsing over the token ranges owned by block nodes.

use std::collections::{BTreeMap, HashSet};

use unicode_casefold::UnicodeCaseFold;

use super::super::syntax::{LexToken, LexTokenKind, SourceSpan, SyntaxClass};
use super::{
    CommonMarkLinkData, CommonMarkNode, CommonMarkNodeKind, CommonMarkReference,
    DelimiterCharacterClass, delimiter_flanking,
};

pub(super) fn parse_blocks(
    source: &str,
    tokens: &[LexToken],
    classes: &mut [SyntaxClass],
    nodes: &mut [CommonMarkNode],
) {
    let mut references = BTreeMap::new();
    collect_references(source, nodes, &mut references);
    parse_blocks_with_references(source, tokens, classes, nodes, &references);
}

fn collect_references(
    source: &str,
    nodes: &[CommonMarkNode],
    references: &mut BTreeMap<String, CommonMarkReference>,
) {
    for node in nodes {
        if let CommonMarkNodeKind::LinkReferenceDefinition {
            label,
            destination,
            title,
        } = node.kind
        {
            references
                .entry(normalize_reference_label(source, label))
                .or_insert(CommonMarkReference { destination, title });
        }
        collect_references(source, &node.children, references);
    }
}

fn normalize_reference_label(source: &str, label: SourceSpan) -> String {
    source[label.range()]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .case_fold()
        .collect()
}

fn parse_blocks_with_references(
    source: &str,
    tokens: &[LexToken],
    classes: &mut [SyntaxClass],
    nodes: &mut [CommonMarkNode],
    references: &BTreeMap<String, CommonMarkReference>,
) {
    for node in nodes {
        if matches!(
            node.kind,
            CommonMarkNodeKind::Paragraph | CommonMarkNodeKind::Heading { .. }
        ) {
            let children = std::mem::take(&mut node.children);
            node.children = parse_children(source, tokens, classes, &children, references);
        } else {
            parse_blocks_with_references(source, tokens, classes, &mut node.children, references);
        }
    }
}

fn parse_children(
    source: &str,
    tokens: &[LexToken],
    classes: &mut [SyntaxClass],
    children: &[CommonMarkNode],
    references: &BTreeMap<String, CommonMarkReference>,
) -> Vec<CommonMarkNode> {
    let mut input = Vec::new();
    for child in children {
        if matches!(
            child.kind,
            CommonMarkNodeKind::Text | CommonMarkNodeKind::SoftBreak
        ) {
            let start = tokens.partition_point(|token| token.span.start < child.span.start);
            let end = tokens.partition_point(|token| token.span.start < child.span.end);
            input.extend(start..end);
        }
    }
    InlineParser {
        source,
        tokens,
        classes,
        references,
        allow_links: true,
        input,
        events: BTreeMap::new(),
        delimiters: Vec::new(),
        pairs: Vec::new(),
        matched_delimiters: HashSet::new(),
    }
    .parse()
}

fn is_commonmark_whitespace(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\u{0b}' | '\u{0c}' | '\r')
}

fn is_email_autolink(text: &str) -> bool {
    let mut parts = text.split('@');
    let Some(local) = parts.next() else {
        return false;
    };
    let Some(domain) = parts.next() else {
        return false;
    };
    if parts.next().is_some()
        || local.is_empty()
        || !local.chars().all(|ch| {
            ch.is_ascii_alphanumeric()
                || matches!(
                    ch,
                    '.' | '!'
                        | '#'
                        | '$'
                        | '%'
                        | '&'
                        | '\''
                        | '*'
                        | '+'
                        | '/'
                        | '='
                        | '?'
                        | '^'
                        | '_'
                        | '`'
                        | '{'
                        | '|'
                        | '}'
                        | '~'
                        | '-'
                )
        })
    {
        return false;
    }
    !domain.is_empty()
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
                && label
                    .chars()
                    .next()
                    .is_some_and(|ch| ch.is_ascii_alphanumeric())
                && label
                    .chars()
                    .last()
                    .is_some_and(|ch| ch.is_ascii_alphanumeric())
        })
}

fn merge_text_nodes(nodes: Vec<CommonMarkNode>) -> Vec<CommonMarkNode> {
    let mut merged: Vec<CommonMarkNode> = Vec::with_capacity(nodes.len());
    for node in nodes {
        if node.kind == CommonMarkNodeKind::Text
            && let Some(previous) = merged.last_mut()
            && previous.kind == CommonMarkNodeKind::Text
            && previous.span.end == node.span.start
        {
            previous.span.end = node.span.end;
        } else {
            merged.push(node);
        }
    }
    merged
}

struct InlineParser<'a> {
    source: &'a str,
    tokens: &'a [LexToken],
    classes: &'a mut [SyntaxClass],
    references: &'a BTreeMap<String, CommonMarkReference>,
    allow_links: bool,
    input: Vec<usize>,
    events: BTreeMap<usize, CommonMarkNode>,
    delimiters: Vec<Delimiter>,
    pairs: Vec<DelimiterPair>,
    matched_delimiters: HashSet<usize>,
}

#[derive(Clone, Copy)]
struct Delimiter {
    marker: LexTokenKind,
    position: usize,
    remaining: usize,
    consumed: usize,
    can_open: bool,
    can_close: bool,
    active: bool,
}

#[derive(Clone, Copy)]
struct DelimiterPair {
    open: usize,
    close: usize,
    length: usize,
}

impl InlineParser<'_> {
    fn parse(mut self) -> Vec<CommonMarkNode> {
        let mut position = 0;
        while position < self.input.len() {
            match self.tokens[self.input[position]].kind {
                LexTokenKind::CarriageReturn | LexTokenKind::Newline => {
                    position = self.line_break(position);
                }
                LexTokenKind::Backslash => position = self.backslash(position),
                LexTokenKind::Backtick => position = self.code_span(position),
                LexTokenKind::LessThan => position = self.angle_construct(position),
                LexTokenKind::OpenBracket => position = self.link_or_image(position, false),
                LexTokenKind::Bang
                    if position + 1 < self.input.len()
                        && self.tokens[self.input[position + 1]].kind
                            == LexTokenKind::OpenBracket =>
                {
                    position = self.link_or_image(position, true);
                }
                LexTokenKind::Asterisk | LexTokenKind::Underscore => {
                    position = self.delimiter_run(position);
                }
                _ if self.text(position) == "&" => {
                    if let Some((end, decoded)) = self.entity(position) {
                        self.mark_positions(position, end, SyntaxClass::Delimiter);
                        self.insert_node(position, end, CommonMarkNodeKind::Entity(decoded));
                        position = end;
                    } else {
                        self.text_event(position);
                        position += 1;
                    }
                }
                _ => {
                    self.text_event(position);
                    position += 1;
                }
            }
        }
        self.trim_terminal_whitespace();
        self.process_emphasis();
        let pairs = self
            .pairs
            .iter()
            .map(|pair| (pair.open, *pair))
            .collect::<BTreeMap<_, _>>();
        self.build_range(0, self.input.len(), &pairs)
    }

    fn text_event(&mut self, position: usize) {
        self.insert_node(position, position + 1, CommonMarkNodeKind::Text);
    }

    fn backslash(&mut self, position: usize) -> usize {
        let next = position + 1;
        if next >= self.input.len() {
            self.text_event(position);
            return next;
        }
        if matches!(
            self.tokens[self.input[next]].kind,
            LexTokenKind::CarriageReturn | LexTokenKind::Newline
        ) {
            let end = self.newline_end(next);
            self.mark_positions(position, end, SyntaxClass::Escape);
            self.insert_node(position, end, CommonMarkNodeKind::HardBreak);
            return end;
        }
        if self
            .text(next)
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_punctuation())
        {
            self.mark_positions(position, next + 1, SyntaxClass::Escape);
            self.insert_node(next, next + 1, CommonMarkNodeKind::Text);
            return next + 1;
        }
        self.text_event(position);
        next
    }

    fn line_break(&mut self, position: usize) -> usize {
        let end = self.newline_end(position);
        let mut spaces_start = position;
        while spaces_start > 0 && self.text(spaces_start - 1) == " " {
            spaces_start -= 1;
        }
        for space in spaces_start..position {
            self.events.remove(&space);
        }
        let hard = position - spaces_start >= 2;
        let start = if hard { spaces_start } else { position };
        self.insert_node(
            start,
            end,
            if hard {
                CommonMarkNodeKind::HardBreak
            } else {
                CommonMarkNodeKind::SoftBreak
            },
        );
        end
    }

    fn newline_end(&self, position: usize) -> usize {
        if self.tokens[self.input[position]].kind == LexTokenKind::CarriageReturn
            && position + 1 < self.input.len()
            && self.tokens[self.input[position + 1]].kind == LexTokenKind::Newline
        {
            position + 2
        } else {
            position + 1
        }
    }

    fn link_or_image(&mut self, position: usize, image: bool) -> usize {
        if !image && !self.allow_links {
            self.text_event(position);
            return position + 1;
        }
        let bracket = position + usize::from(image);
        let Some(label_close) = self.matching_bracket(bracket) else {
            self.text_event(position);
            return position + 1;
        };
        let label_start = bracket + 1;
        let after_label = label_close + 1;
        let inline = if after_label < self.input.len() && self.text(after_label) == "(" {
            self.inline_link_suffix(after_label)
        } else {
            None
        };
        let reference = inline
            .is_none()
            .then(|| self.reference_link_suffix(after_label, label_start, label_close))
            .flatten();
        let has_following_reference_label = after_label < self.input.len()
            && self.text(after_label) == "["
            && self.matching_bracket(after_label).is_some();
        let shortcut = if inline.is_none() && reference.is_none() && !has_following_reference_label
        {
            let label = self.span(label_start, label_close);
            let normalized = normalize_reference_label(self.source, label);
            self.references.get(&normalized).map(|definition| {
                (
                    label_close + 1,
                    CommonMarkLinkData {
                        destination: definition.destination,
                        title: definition.title,
                        reference: Some(label),
                    },
                )
            })
        } else {
            None
        };
        let Some((end, data)) = inline.or(reference).or(shortcut) else {
            self.text_event(position);
            return position + 1;
        };
        if !image && self.range_contains_link(label_start, label_close) {
            self.text_event(position);
            return position + 1;
        }
        let children = self.parse_label(label_start, label_close, image);
        self.mark_positions(position, bracket + 1, SyntaxClass::LinkDelimiter);
        self.mark_positions(label_close, label_close + 1, SyntaxClass::LinkDelimiter);
        if end > label_close + 1 {
            self.mark_positions(after_label, after_label + 1, SyntaxClass::LinkDelimiter);
            self.mark_positions(end - 1, end, SyntaxClass::LinkDelimiter);
        }
        let kind = if image {
            CommonMarkNodeKind::Image(data)
        } else {
            CommonMarkNodeKind::Link(data)
        };
        self.insert_node_with_children(position, end, kind, children);
        end
    }

    fn matching_bracket(&self, open: usize) -> Option<usize> {
        let mut depth = 0;
        let mut cursor = open;
        while cursor < self.input.len() {
            match self.tokens[self.input[cursor]].kind {
                LexTokenKind::Backslash => cursor = (cursor + 2).min(self.input.len()),
                LexTokenKind::Backtick => {
                    let length = self.run(cursor, LexTokenKind::Backtick);
                    cursor = self
                        .code_span_end(cursor, length)
                        .unwrap_or(cursor + length);
                }
                LexTokenKind::LessThan => {
                    cursor = self
                        .autolink(cursor)
                        .or_else(|| self.raw_html(cursor))
                        .unwrap_or(cursor + 1);
                }
                LexTokenKind::OpenBracket => {
                    depth += 1;
                    cursor += 1;
                }
                LexTokenKind::CloseBracket => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(cursor);
                    }
                    cursor += 1;
                }
                _ => cursor += 1,
            }
        }
        None
    }

    fn range_contains_link(&self, start: usize, end: usize) -> bool {
        let mut cursor = start;
        while cursor < end {
            if self.tokens[self.input[cursor]].kind == LexTokenKind::Backslash {
                cursor = (cursor + 2).min(end);
                continue;
            }
            if self.tokens[self.input[cursor]].kind == LexTokenKind::Bang
                && cursor + 1 < end
                && self.tokens[self.input[cursor + 1]].kind == LexTokenKind::OpenBracket
            {
                cursor += 2;
                continue;
            }
            if self.tokens[self.input[cursor]].kind != LexTokenKind::OpenBracket {
                cursor += 1;
                continue;
            }
            let Some(close) = self.matching_bracket(cursor) else {
                cursor += 1;
                continue;
            };
            if close >= end {
                cursor += 1;
                continue;
            }
            let after_label = close + 1;
            let inline = after_label < end
                && self.text(after_label) == "("
                && self
                    .inline_link_suffix(after_label)
                    .is_some_and(|(suffix_end, _)| suffix_end <= end);
            let reference = !inline
                && self
                    .reference_link_suffix(after_label, cursor + 1, close)
                    .is_some_and(|(suffix_end, _)| suffix_end <= end);
            let shortcut = !inline && !reference && {
                let label = self.span(cursor + 1, close);
                self.references
                    .contains_key(&normalize_reference_label(self.source, label))
            };
            if inline || reference || shortcut {
                return true;
            }
            cursor += 1;
        }
        false
    }

    fn code_span_end(&self, position: usize, length: usize) -> Option<usize> {
        let mut search = position + length;
        while search < self.input.len() {
            if self.tokens[self.input[search]].kind != LexTokenKind::Backtick {
                search += 1;
                continue;
            }
            let closing = self.run(search, LexTokenKind::Backtick);
            if closing == length {
                return Some(search + length);
            }
            search += closing;
        }
        None
    }

    fn inline_link_suffix(&self, open: usize) -> Option<(usize, CommonMarkLinkData)> {
        let mut cursor = self.skip_inline_whitespace(open + 1);
        let destination = if cursor < self.input.len() && self.text(cursor) == "<" {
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
                if self.tokens[self.input[cursor]].kind == LexTokenKind::Backslash {
                    cursor += 2;
                } else {
                    cursor += 1;
                }
            }
            if cursor >= self.input.len() {
                return None;
            }
            let destination = self.possibly_empty_span(start, cursor);
            cursor += 1;
            destination
        } else {
            let start = cursor;
            let mut parentheses = 0;
            while cursor < self.input.len() {
                if self.tokens[self.input[cursor]].kind == LexTokenKind::Backslash {
                    cursor = (cursor + 2).min(self.input.len());
                    continue;
                }
                let ch = self.text(cursor).chars().next()?;
                if is_commonmark_whitespace(ch) || (ch == ')' && parentheses == 0) {
                    break;
                }
                if ch.is_control() || matches!(ch, '<' | '>') {
                    return None;
                }
                if ch == '(' {
                    parentheses += 1;
                } else if ch == ')' {
                    parentheses -= 1;
                }
                cursor += 1;
            }
            self.possibly_empty_span(start, cursor)
        };
        let before_whitespace = cursor;
        cursor = self.skip_inline_whitespace(cursor);
        let mut title = None;
        if cursor > before_whitespace && cursor < self.input.len() {
            let delimiter = self.text(cursor);
            let closing = match delimiter {
                "\"" => Some("\""),
                "'" => Some("'"),
                "(" => Some(")"),
                _ => None,
            };
            if let Some(closing) = closing {
                let start = cursor + 1;
                cursor = start;
                while cursor < self.input.len() && self.text(cursor) != closing {
                    if self.tokens[self.input[cursor]].kind == LexTokenKind::Backslash {
                        cursor = (cursor + 2).min(self.input.len());
                    } else {
                        cursor += 1;
                    }
                }
                if cursor >= self.input.len() {
                    return None;
                }
                title = Some(self.possibly_empty_span(start, cursor));
                cursor += 1;
                cursor = self.skip_inline_whitespace(cursor);
            }
        }
        if cursor >= self.input.len() || self.text(cursor) != ")" {
            return None;
        }
        Some((
            cursor + 1,
            CommonMarkLinkData {
                destination,
                title,
                reference: None,
            },
        ))
    }

    fn reference_link_suffix(
        &self,
        after_label: usize,
        label_start: usize,
        label_close: usize,
    ) -> Option<(usize, CommonMarkLinkData)> {
        if after_label >= self.input.len() || self.text(after_label) != "[" {
            return None;
        }
        let close = self.matching_bracket(after_label)?;
        let original_label = self.span(label_start, label_close);
        let label = if close == after_label + 1 {
            original_label
        } else {
            self.span(after_label + 1, close)
        };
        let normalized = normalize_reference_label(self.source, label);
        let definition = self.references.get(&normalized)?;
        Some((
            close + 1,
            CommonMarkLinkData {
                destination: definition.destination,
                title: definition.title,
                reference: Some(label),
            },
        ))
    }

    fn parse_label(&mut self, start: usize, end: usize, image: bool) -> Vec<CommonMarkNode> {
        InlineParser {
            source: self.source,
            tokens: self.tokens,
            classes: self.classes,
            references: self.references,
            allow_links: image,
            input: self.input[start..end].to_vec(),
            events: BTreeMap::new(),
            delimiters: Vec::new(),
            pairs: Vec::new(),
            matched_delimiters: HashSet::new(),
        }
        .parse()
    }

    fn possibly_empty_span(&self, start: usize, end: usize) -> SourceSpan {
        if start < end {
            self.span(start, end)
        } else {
            let byte = if start < self.input.len() {
                self.tokens[self.input[start]].span.start
            } else if let Some(previous) =
                start.checked_sub(1).and_then(|index| self.input.get(index))
            {
                self.tokens[*previous].span.end
            } else {
                0
            };
            SourceSpan::new(byte, byte)
        }
    }

    fn angle_construct(&mut self, position: usize) -> usize {
        if let Some(end) = self.autolink(position) {
            self.mark_positions(position, position + 1, SyntaxClass::LinkDelimiter);
            self.mark_positions(end - 1, end, SyntaxClass::LinkDelimiter);
            let label = self.node(position + 1, end - 1, CommonMarkNodeKind::Text);
            let mut node =
                self.node_with_children(position, end, CommonMarkNodeKind::Autolink, vec![label]);
            node.info = Some(self.span(position + 1, end - 1));
            self.events.insert(position, node);
            return end;
        }
        if let Some(end) = self.raw_html(position) {
            self.mark_positions(position, position + 1, SyntaxClass::Delimiter);
            self.mark_positions(end - 1, end, SyntaxClass::Delimiter);
            self.insert_node(position, end, CommonMarkNodeKind::RawHtml);
            return end;
        }
        self.text_event(position);
        position + 1
    }

    fn autolink(&self, position: usize) -> Option<usize> {
        let mut close = position + 1;
        while close < self.input.len() && self.text(close) != ">" {
            if self.text(close) == "<" {
                return None;
            }
            close += 1;
        }
        if close >= self.input.len() || close == position + 1 {
            return None;
        }
        let content = &self.source[self.span(position + 1, close).range()];
        let uri = content.find(':').is_some_and(|colon| {
            let scheme = &content[..colon];
            (2..=32).contains(&scheme.len())
                && scheme
                    .chars()
                    .next()
                    .is_some_and(|ch| ch.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '.' | '-'))
                && content[colon + 1..]
                    .chars()
                    .all(|ch| !ch.is_ascii_control() && !matches!(ch, ' ' | '<' | '>'))
        });
        if uri || is_email_autolink(content) {
            Some(close + 1)
        } else {
            None
        }
    }

    fn raw_html(&self, position: usize) -> Option<usize> {
        if self.matches_pattern(position, "<!--") {
            if self.matches_pattern(position, "<!-->") {
                return Some(position + 5);
            }
            if self.matches_pattern(position, "<!--->") {
                return Some(position + 6);
            }
            return self.find_pattern(position + 4, "-->");
        }
        if self.matches_pattern(position, "<![CDATA[") {
            return self.find_pattern(position + 9, "]]>");
        }
        if self.matches_pattern(position, "<?") {
            return self.find_pattern(position + 2, "?>");
        }
        if self.matches_pattern(position, "<!") {
            let mut cursor = position + 2;
            let start = cursor;
            while cursor < self.input.len()
                && self
                    .text(cursor)
                    .chars()
                    .next()
                    .is_some_and(|ch| ch.is_ascii_uppercase())
            {
                cursor += 1;
            }
            if cursor > start {
                return self.find_pattern(cursor, ">");
            }
            return None;
        }
        self.raw_tag(position)
    }

    fn raw_tag(&self, position: usize) -> Option<usize> {
        let mut cursor = position + 1;
        let closing = self.matches_pattern(cursor, "/");
        if closing {
            cursor += 1;
        }
        if cursor >= self.input.len()
            || !self
                .text(cursor)
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphabetic())
        {
            return None;
        }
        cursor += 1;
        while cursor < self.input.len()
            && self
                .text(cursor)
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '-')
        {
            cursor += 1;
        }
        if closing {
            cursor = self.skip_inline_whitespace(cursor);
            return (cursor < self.input.len() && self.text(cursor) == ">").then_some(cursor + 1);
        }
        loop {
            let before_whitespace = cursor;
            cursor = self.skip_inline_whitespace(cursor);
            if cursor >= self.input.len() {
                return None;
            }
            if self.text(cursor) == ">" {
                return Some(cursor + 1);
            }
            if self.matches_pattern(cursor, "/>") {
                return Some(cursor + 2);
            }
            if cursor == before_whitespace {
                return None;
            }
            if !self
                .text(cursor)
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphabetic() || matches!(ch, '_' | ':'))
            {
                return None;
            }
            cursor += 1;
            while cursor < self.input.len()
                && self.text(cursor).chars().next().is_some_and(|ch| {
                    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | ':' | '-')
                })
            {
                cursor += 1;
            }
            let after_name = cursor;
            cursor = self.skip_inline_whitespace(cursor);
            if cursor < self.input.len() && self.text(cursor) == "=" {
                cursor = self.skip_inline_whitespace(cursor + 1);
                if cursor >= self.input.len() {
                    return None;
                }
                if matches!(self.text(cursor), "\"" | "'") {
                    let quote = self.text(cursor);
                    cursor += 1;
                    while cursor < self.input.len() && self.text(cursor) != quote {
                        cursor += 1;
                    }
                    if cursor >= self.input.len() {
                        return None;
                    }
                    cursor += 1;
                } else {
                    let value_start = cursor;
                    while cursor < self.input.len() {
                        let ch = self.text(cursor).chars().next()?;
                        if is_commonmark_whitespace(ch)
                            || matches!(ch, '"' | '\'' | '=' | '<' | '>' | '`')
                        {
                            break;
                        }
                        cursor += 1;
                    }
                    if cursor == value_start {
                        return None;
                    }
                }
            } else {
                cursor = after_name;
            }
        }
    }

    fn skip_inline_whitespace(&self, mut position: usize) -> usize {
        while position < self.input.len()
            && self
                .text(position)
                .chars()
                .next()
                .is_some_and(is_commonmark_whitespace)
        {
            position += 1;
        }
        position
    }

    fn matches_pattern(&self, position: usize, pattern: &str) -> bool {
        let mut cursor = position;
        for expected in pattern.chars() {
            if cursor >= self.input.len() || !self.text(cursor).starts_with(expected) {
                return false;
            }
            cursor += 1;
        }
        true
    }

    fn find_pattern(&self, position: usize, pattern: &str) -> Option<usize> {
        (position..self.input.len())
            .find(|cursor| self.matches_pattern(*cursor, pattern))
            .map(|cursor| cursor + pattern.chars().count())
    }

    fn code_span(&mut self, position: usize) -> usize {
        let opening_length = self.run(position, LexTokenKind::Backtick);
        let mut search = position + opening_length;
        while search < self.input.len() {
            if self.tokens[self.input[search]].kind != LexTokenKind::Backtick {
                search += 1;
                continue;
            }
            let closing_length = self.run(search, LexTokenKind::Backtick);
            if closing_length == opening_length {
                let end = search + opening_length;
                self.mark_positions(
                    position,
                    position + opening_length,
                    SyntaxClass::CodeDelimiter,
                );
                self.mark_positions(search, end, SyntaxClass::CodeDelimiter);
                let children = (position + opening_length..search)
                    .map(|content| self.node(content, content + 1, CommonMarkNodeKind::Text))
                    .collect();
                self.insert_node_with_children(
                    position,
                    end,
                    CommonMarkNodeKind::CodeSpan,
                    children,
                );
                return end;
            }
            search += closing_length;
        }
        for marker in position..position + opening_length {
            self.text_event(marker);
        }
        position + opening_length
    }

    fn delimiter_run(&mut self, position: usize) -> usize {
        let marker = self.tokens[self.input[position]].kind;
        let length = self.run(position, marker);
        let previous = self.previous_character_class(position);
        let next = self.next_character_class(position + length);
        let (left_flanking, right_flanking) = delimiter_flanking(previous, next);
        let (can_open, can_close) = if marker == LexTokenKind::Asterisk {
            (left_flanking, right_flanking)
        } else {
            (
                left_flanking
                    && (!right_flanking || previous == DelimiterCharacterClass::Punctuation),
                right_flanking && (!left_flanking || next == DelimiterCharacterClass::Punctuation),
            )
        };
        for marker_position in position..position + length {
            self.text_event(marker_position);
        }
        self.delimiters.push(Delimiter {
            marker,
            position,
            remaining: length,
            consumed: 0,
            can_open,
            can_close,
            active: can_open || can_close,
        });
        position + length
    }

    fn process_emphasis(&mut self) {
        for closer_index in 0..self.delimiters.len() {
            while self.delimiters[closer_index].active
                && self.delimiters[closer_index].can_close
                && self.delimiters[closer_index].remaining > 0
            {
                let closer = self.delimiters[closer_index];
                let opener_index = (0..closer_index).rev().find(|index| {
                    let opener = self.delimiters[*index];
                    if !opener.active
                        || !opener.can_open
                        || opener.remaining == 0
                        || opener.marker != closer.marker
                    {
                        return false;
                    }
                    !(closer.can_open || opener.can_close)
                        || (opener.remaining + closer.remaining) % 3 != 0
                        || (opener.remaining % 3 == 0 && closer.remaining % 3 == 0)
                });
                let Some(opener_index) = opener_index else {
                    break;
                };
                let opener = self.delimiters[opener_index];
                let length = if opener.remaining >= 2 && closer.remaining >= 2 {
                    2
                } else {
                    1
                };
                let open = opener.position + opener.remaining - length;
                let close = closer.position + closer.consumed;
                self.pairs.push(DelimiterPair {
                    open,
                    close,
                    length,
                });
                for used in open..open + length {
                    self.matched_delimiters.insert(used);
                    self.classes[self.input[used]] = SyntaxClass::Delimiter;
                }
                for used in close..close + length {
                    self.matched_delimiters.insert(used);
                    self.classes[self.input[used]] = SyntaxClass::Delimiter;
                }
                self.delimiters[opener_index].remaining -= length;
                self.delimiters[closer_index].remaining -= length;
                self.delimiters[closer_index].consumed += length;
                if self.delimiters[opener_index].remaining == 0 {
                    self.delimiters[opener_index].active = false;
                }
                for delimiter in &mut self.delimiters[opener_index + 1..closer_index] {
                    delimiter.active = false;
                }
            }
        }
    }

    fn build_range(
        &self,
        start: usize,
        end: usize,
        pairs: &BTreeMap<usize, DelimiterPair>,
    ) -> Vec<CommonMarkNode> {
        let mut children = Vec::new();
        let mut position = start;
        while position < end {
            if let Some(pair) = pairs.get(&position)
                && pair.close + pair.length <= end
            {
                let kind = if pair.length == 2 {
                    CommonMarkNodeKind::Strong
                } else {
                    CommonMarkNodeKind::Emphasis
                };
                let content = self.build_range(position + pair.length, pair.close, pairs);
                children.push(self.node_with_children(
                    position,
                    pair.close + pair.length,
                    kind,
                    content,
                ));
                position = pair.close + pair.length;
            } else if self.matched_delimiters.contains(&position) {
                position += 1;
            } else if let Some(event) = self.events.get(&position) {
                children.push(event.clone());
                position = self.event_end(event, position);
            } else {
                position += 1;
            }
        }
        merge_text_nodes(children)
    }

    fn event_end(&self, event: &CommonMarkNode, fallback: usize) -> usize {
        let end_byte = event.span.end;
        let mut end = fallback + 1;
        while end < self.input.len()
            && self.tokens[self.input[end]].span.start < end_byte
            && self.tokens[self.input[end]].span.end <= end_byte
        {
            end += 1;
        }
        end
    }

    fn entity(&self, position: usize) -> Option<(usize, String)> {
        let next = position + 1;
        if next >= self.input.len() || self.text(position) != "&" {
            return None;
        }
        if self.text(next) == "#" {
            return self.numeric_entity(position);
        }
        let mut end = next;
        while end < self.input.len()
            && self
                .text(end)
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphanumeric())
            && end - next < 64
        {
            end += 1;
        }
        if end == next || end >= self.input.len() || self.text(end) != ";" {
            return None;
        }
        let end = end + 1;
        let source = &self.source[self.span(position, end).range()];
        let decoded = super::entities::decode(source);
        (decoded != source).then(|| (end, decoded))
    }

    fn numeric_entity(&self, position: usize) -> Option<(usize, String)> {
        let mut digits = position + 2;
        let hexadecimal = digits < self.input.len() && matches!(self.text(digits), "x" | "X");
        if hexadecimal {
            digits += 1;
        }
        let digits_start = digits;
        while digits < self.input.len()
            && self.text(digits).chars().next().is_some_and(|ch| {
                if hexadecimal {
                    ch.is_ascii_hexdigit()
                } else {
                    ch.is_ascii_digit()
                }
            })
        {
            digits += 1;
        }
        let count = digits - digits_start;
        if count == 0
            || count > if hexadecimal { 6 } else { 7 }
            || digits >= self.input.len()
            || self.text(digits) != ";"
        {
            return None;
        }
        let digits_source = &self.source[self.span(digits_start, digits).range()];
        let value = u32::from_str_radix(digits_source, if hexadecimal { 16 } else { 10 }).ok()?;
        let decoded = if value == 0 {
            '\u{fffd}'
        } else {
            char::from_u32(value).unwrap_or('\u{fffd}')
        };
        Some((digits + 1, decoded.to_string()))
    }

    fn trim_terminal_whitespace(&mut self) {
        let mut position = self.input.len();
        while position > 0 && matches!(self.text(position - 1), " " | "\t") {
            position -= 1;
            self.events.remove(&position);
        }
    }

    fn previous_character_class(&self, position: usize) -> DelimiterCharacterClass {
        if position == 0 {
            return DelimiterCharacterClass::Whitespace;
        }
        self.text(position - 1)
            .chars()
            .next()
            .map(DelimiterCharacterClass::from_char)
            .unwrap_or(DelimiterCharacterClass::Whitespace)
    }

    fn next_character_class(&self, position: usize) -> DelimiterCharacterClass {
        if position >= self.input.len() {
            return DelimiterCharacterClass::Whitespace;
        }
        self.text(position)
            .chars()
            .next()
            .map(DelimiterCharacterClass::from_char)
            .unwrap_or(DelimiterCharacterClass::Whitespace)
    }

    fn run(&self, position: usize, kind: LexTokenKind) -> usize {
        let mut end = position;
        while end < self.input.len() && self.tokens[self.input[end]].kind == kind {
            end += 1;
        }
        end - position
    }

    fn text(&self, position: usize) -> &str {
        let span = self.tokens[self.input[position]].span;
        &self.source[span.start..span.end]
    }

    fn span(&self, start: usize, end: usize) -> SourceSpan {
        SourceSpan::new(
            self.tokens[self.input[start]].span.start,
            self.tokens[self.input[end - 1]].span.end,
        )
    }

    fn node(&self, start: usize, end: usize, kind: CommonMarkNodeKind) -> CommonMarkNode {
        self.node_with_children(start, end, kind, Vec::new())
    }

    fn node_with_children(
        &self,
        start: usize,
        end: usize,
        kind: CommonMarkNodeKind,
        children: Vec<CommonMarkNode>,
    ) -> CommonMarkNode {
        CommonMarkNode {
            kind,
            span: self.span(start, end),
            children,
            info: None,
        }
    }

    fn insert_node(&mut self, start: usize, end: usize, kind: CommonMarkNodeKind) {
        let node = self.node(start, end, kind);
        self.events.insert(start, node);
    }

    fn insert_node_with_children(
        &mut self,
        start: usize,
        end: usize,
        kind: CommonMarkNodeKind,
        children: Vec<CommonMarkNode>,
    ) {
        let node = self.node_with_children(start, end, kind, children);
        self.events.insert(start, node);
    }

    fn mark_positions(&mut self, start: usize, end: usize, class: SyntaxClass) {
        for position in start..end {
            self.classes[self.input[position]] = class;
        }
    }
}
