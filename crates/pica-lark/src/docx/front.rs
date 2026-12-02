//! The tiny slice of YAML front matter the Docx link needs: writing a quoted
//! `title` on import and reading it back (plus the body's start) on push.

/// Front matter writer for imported notes.
pub(super) fn compose(title: Option<&str>, body: &str) -> String {
    let mut text = match title {
        Some(title) => format!("---\ntitle: {}\n---\n\n", quote(title)),
        None => String::new(),
    };
    text.push_str(body);
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

fn quote(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for ch in value.chars() {
        match ch {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            ch if ch.is_control() => quoted.push_str(&format!("\\u{:04X}", u32::from(ch))),
            ch => quoted.push(ch),
        }
    }
    quoted.push('"');
    quoted
}

/// A document split into its optional `title` and the text after the front
/// matter block.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Split<'a> {
    pub title: Option<String>,
    pub body: &'a str,
}

/// Splits a leading `---` block off `text`. Without a closed block the whole
/// text is the body.
pub(super) fn split(text: &str) -> Split<'_> {
    let Some(opening) = ["---\n", "---\r\n"]
        .into_iter()
        .find_map(|prefix| text.strip_prefix(prefix))
    else {
        return Split {
            title: None,
            body: text,
        };
    };
    let mut title = None;
    let mut offset = text.len() - opening.len();
    for line in opening.split_inclusive('\n') {
        offset += line.len();
        let content = line.trim_end_matches(['\r', '\n']);
        if content == "---" {
            return Split {
                title,
                body: text[offset..].trim_start_matches(['\r', '\n']),
            };
        }
        if let Some(value) = content.strip_prefix("title:") {
            title = parse_scalar(value.trim());
        }
    }
    Split {
        title: None,
        body: text,
    }
}

fn parse_scalar(value: &str) -> Option<String> {
    let parsed = if let Some(inner) = value.strip_prefix('"') {
        unquote_double(inner)?
    } else if let Some(inner) = value.strip_prefix('\'') {
        inner.strip_suffix('\'')?.replace("''", "'")
    } else {
        value
            .split(" #")
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    (!parsed.is_empty()).then_some(parsed)
}

fn unquote_double(inner: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                'n' => out.push('\n'),
                't' => out.push('\t'),
                escaped => out.push(escaped),
            },
            ch => out.push(ch),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_round_trips_through_quoting() {
        for title in [
            "简单",
            "带\"引号\"和\\反斜杠",
            "emoji 🙂 and: colon # hash",
            "tab\there",
        ] {
            let text = compose(Some(title), "# H\n");
            assert_eq!(split(&text).title.as_deref(), Some(title), "{text}");
            assert_eq!(split(&text).body, "# H\n");
        }
    }

    #[test]
    fn compose_ends_with_one_newline_and_allows_no_title() {
        assert_eq!(compose(None, "body"), "body\n");
        assert_eq!(compose(Some("T"), "x\n"), "---\ntitle: \"T\"\n---\n\nx\n");
    }

    #[test]
    fn split_reads_plain_single_quoted_and_crlf_titles() {
        assert_eq!(
            split("---\ntitle: Plain # note\nauthor: x\n---\nbody")
                .title
                .as_deref(),
            Some("Plain")
        );
        assert_eq!(
            split("---\ntitle: 'It''s'\n---\nb").title.as_deref(),
            Some("It's")
        );
        let crlf = split("---\r\ntitle: \"A\"\r\n---\r\n\r\nbody\r\n");
        assert_eq!((crlf.title.as_deref(), crlf.body), (Some("A"), "body\r\n"));
    }

    #[test]
    fn unclosed_or_absent_front_matter_leaves_the_whole_text() {
        for text in ["no front matter", "---\ntitle: x\nstill open"] {
            assert_eq!(
                split(text),
                Split {
                    title: None,
                    body: text
                }
            );
        }
        assert_eq!(split("---\ntitle: \"unterminated\n---\nb").title, None);
        assert_eq!(split("---\ntitle: \"bad\\u12\"\n---\nb").title, None);
    }
}
