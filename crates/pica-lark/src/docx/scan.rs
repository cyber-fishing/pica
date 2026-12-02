//! Line- and token-level scanning of CLI Markdown text. This is deliberately
//! not a Markdown parser: it only finds the few Feishu-specific constructs the
//! import normalizer rewrites (escaped list markers, token images and
//! `<figure>` attachments) and skips fenced code so code is never touched.

use std::ops::Range;

/// Byte ranges of `text` outside fenced code blocks, one per line.
pub(super) fn prose_lines(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let range = start..start + line.len();
        start = range.end;
        let marker = fence_marker(line);
        match (fence, marker) {
            (None, Some(open)) => fence = Some(open),
            (Some((ch, len)), Some((close_ch, close_len)))
                if ch == close_ch && close_len >= len =>
            {
                fence = None;
            }
            (None, None) => ranges.push(range),
            _ => {}
        }
    }
    ranges
}

fn fence_marker(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let ch = trimmed
        .chars()
        .next()
        .filter(|ch| matches!(ch, '`' | '~'))?;
    let count = trimmed.chars().take_while(|&c| c == ch).count();
    (count >= 3).then_some((ch, count))
}

/// One `![alt](destination)` occurrence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ImageSyntax {
    /// Whole `![…](…)` span.
    pub range: Range<usize>,
    /// Raw text between the brackets, escapes preserved.
    pub alt: String,
    /// Destination without optional angle brackets.
    pub dest: String,
}

/// Finds images inside `range` of `text`.
pub(super) fn find_images(text: &str, range: Range<usize>) -> Vec<ImageSyntax> {
    let mut found = Vec::new();
    let mut cursor = range.start;
    while let Some(offset) = text[cursor..range.end].find("![") {
        let start = cursor + offset;
        match parse_image(text, start, range.end) {
            Some(image) => {
                cursor = image.range.end;
                found.push(image);
            }
            None => cursor = start + 2,
        }
    }
    found
}

fn parse_image(text: &str, start: usize, limit: usize) -> Option<ImageSyntax> {
    let bytes = text.as_bytes();
    let alt_start = start + 2;
    let mut index = alt_start;
    let mut depth = 0_usize;
    while index < limit {
        match bytes[index] {
            b'\\' => index += 1,
            b'\n' => return None,
            b'[' => depth += 1,
            b']' if depth == 0 => break,
            b']' => depth -= 1,
            _ => {}
        }
        index += 1;
    }
    if index >= limit || bytes.get(index + 1) != Some(&b'(') {
        return None;
    }
    let alt = text[alt_start..index].to_owned();
    let (dest, end) = parse_destination(text, index + 2, limit)?;
    Some(ImageSyntax {
        range: start..end,
        alt,
        dest,
    })
}

fn parse_destination(text: &str, start: usize, limit: usize) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    let (dest, mut index) = if bytes.get(start) == Some(&b'<') {
        let close = text[start + 1..limit].find(['>', '\n'])?;
        if bytes[start + 1 + close] != b'>' {
            return None;
        }
        (&text[start + 1..start + 1 + close], start + close + 2)
    } else {
        let mut index = start;
        let mut depth = 0_usize;
        while index < limit {
            match bytes[index] {
                b'(' => depth += 1,
                b')' if depth == 0 => break,
                b')' => depth -= 1,
                b' ' | b'\t' | b'\n' => break,
                _ => {}
            }
            index += 1;
        }
        (&text[start..index], index)
    };
    while bytes.get(index).is_some_and(|b| matches!(b, b' ' | b'\t')) {
        index += 1;
    }
    if bytes.get(index) == Some(&b'"') {
        index += 1 + text[index + 1..limit].find('"')? + 1;
    }
    (bytes.get(index) == Some(&b')')).then(|| (dest.to_owned(), index + 1))
}

/// One `<figure …>…</figure>` block with the attributes of its `<source>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FigureSyntax {
    /// Whole `<figure>…</figure>` span.
    pub range: Range<usize>,
    /// Attributes of the first `<source …/>` inside.
    pub attributes: Vec<(String, String)>,
}

/// Finds `<figure>` blocks that contain a `<source>` inside `range`.
pub(super) fn find_figures(text: &str, range: Range<usize>) -> Vec<FigureSyntax> {
    let mut found = Vec::new();
    let mut cursor = range.start;
    while let Some(offset) = text[cursor..range.end].find("<figure") {
        let start = cursor + offset;
        let Some(length) = text[start..range.end].find("</figure>") else {
            break;
        };
        let end = start + length + "</figure>".len();
        cursor = end;
        if let Some(attributes) = source_attributes(&text[start..end]) {
            found.push(FigureSyntax {
                range: start..end,
                attributes,
            });
        }
    }
    found
}

fn source_attributes(figure: &str) -> Option<Vec<(String, String)>> {
    let tag_start = figure.find("<source")? + "<source".len();
    let rest = &figure[tag_start..];
    let mut attributes = Vec::new();
    let mut index = 0;
    let bytes = rest.as_bytes();
    loop {
        while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
            index += 1;
        }
        match bytes.get(index)? {
            b'/' | b'>' => return Some(attributes),
            _ => {}
        }
        let key_len = rest[index..].find(['=', ' ', '/', '>'])?;
        let key = rest[index..index + key_len].to_owned();
        index += key_len;
        if bytes.get(index) != Some(&b'=') || bytes.get(index + 1) != Some(&b'"') {
            attributes.push((key, String::new()));
            index += usize::from(bytes.get(index) == Some(&b'='));
            continue;
        }
        let value_start = index + 2;
        let value_len = rest[value_start..].find('"')?;
        attributes.push((key, rest[value_start..value_start + value_len].to_owned()));
        index = value_start + value_len + 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fenced_code_is_not_prose() {
        let text = "a\n```\n![x](y)\n```\nb\n~~~~\n~~~\nstill code\n~~~~\nc";
        let kept: Vec<&str> = prose_lines(text).into_iter().map(|r| &text[r]).collect();
        assert_eq!(kept, ["a\n", "b\n", "c"]);
        let unterminated = "a\n```\ncode";
        assert_eq!(prose_lines(unterminated).len(), 1);
    }

    #[test]
    fn images_parse_nested_brackets_angles_and_titles() {
        let text = "x ![a \\] [b] c](https://h/p \"t\") ![](<a b.png>) ![bad](x";
        let images = find_images(text, 0..text.len());
        assert_eq!(images.len(), 2);
        assert_eq!(images[0].alt, "a \\] [b] c");
        assert_eq!(images[0].dest, "https://h/p");
        assert_eq!(images[1].dest, "a b.png");
        assert_eq!(&text[images[1].range.clone()], "![](<a b.png>)");
    }

    #[test]
    fn figures_expose_source_attributes_with_cjk_and_gt() {
        let text = "<td><figure view-type=\"Preview\"><source name=\"演示 🙂 a>b.mp4\" mime=\"video/mp4\" size=\"12\" token=\"tok1\"/></figure></td>";
        let figures = find_figures(text, 0..text.len());
        assert_eq!(figures.len(), 1);
        let get = |key: &str| {
            figures[0]
                .attributes
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("name"), Some("演示 🙂 a>b.mp4"));
        assert_eq!(get("token"), Some("tok1"));
        assert!(find_figures("<figure><p>no source</p></figure>", 0..33).is_empty());
        assert!(find_figures("<figure><source", 0..15).is_empty());
    }
}
