//! The note's `title` front matter, through the product's one front matter
//! implementation: `pica-markdown` finds and reads the block, `pica-editor`
//! writes it.

use pica_editor::{frontmatter_metadata, frontmatter_rewrite};
use pica_markdown::frontmatter::Frontmatter;
use pica_markdown::{DialectFlags, SyntaxKind, SyntaxTree};
use serde_json::{Map, Value};

use crate::error::LarkError;

/// Note text for an imported body: a `title` front matter block (when there
/// is a title) and exactly one trailing newline.
pub(super) fn compose(title: Option<&str>, body: &str) -> Result<String, LarkError> {
    let mut text = match title {
        Some(title) => {
            let empty = SyntaxTree::parse("", DialectFlags::pica());
            let patch = Map::from_iter([("title".to_owned(), Value::String(title.to_owned()))]);
            let block = frontmatter_rewrite(&empty, "", &patch, &[])
                .ok()
                .flatten()
                .ok_or(LarkError::InvalidOutput("the title cannot be front matter"))?;
            format!("{}{body}", block.replacement)
        }
        None => body.to_owned(),
    };
    if !text.ends_with('\n') {
        text.push('\n');
    }
    Ok(text)
}

/// A note split into its front matter `title` and the text after the block.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Split<'a> {
    pub title: Option<String>,
    pub body: &'a str,
}

/// Splits a leading closed front matter block off `text`; without one the
/// whole text is the body.
pub(super) fn split(text: &str) -> Split<'_> {
    let tree = SyntaxTree::parse(text, DialectFlags::pica());
    let block = tree
        .top_level_block(0)
        .filter(|block| block.kind() == SyntaxKind::Frontmatter)
        .filter(|block| Frontmatter::read(text, block).is_some());
    let Some(block) = block else {
        return Split {
            title: None,
            body: text,
        };
    };
    let title = frontmatter_metadata(&tree, text)
        .and_then(|metadata| {
            metadata
                .get("title")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .filter(|title| !title.trim().is_empty());
    Split {
        title,
        body: text[block.range().end.get()..].trim_start_matches(['\r', '\n']),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_round_trips_through_the_shared_front_matter() {
        for title in [
            "简单",
            "带\"引号\"和\\反斜杠",
            "emoji 🙂 and: colon # hash",
            "tab\there",
            "---",
            "123",
        ] {
            let text = compose(Some(title), "# H\n").expect("compose");
            assert_eq!(split(&text).title.as_deref(), Some(title), "{text}");
            assert_eq!(split(&text).body, "# H\n");
        }
    }

    #[test]
    fn compose_ends_with_one_newline_and_allows_no_title() {
        assert_eq!(compose(None, "body").expect("compose"), "body\n");
        let text = compose(Some("T"), "x\n").expect("compose");
        assert!(
            text.starts_with("---\n") && text.ends_with("---\n\nx\n"),
            "{text}"
        );
    }

    #[test]
    fn split_reads_plain_single_quoted_and_crlf_titles() {
        let plain = split("---\ntitle: Plain # note\nauthor: x\n---\nbody");
        assert_eq!(
            (plain.title.as_deref(), plain.body),
            (Some("Plain"), "body")
        );
        assert_eq!(
            split("---\ntitle: 'It''s'\n---\nb").title.as_deref(),
            Some("It's")
        );
        let crlf = split("---\r\ntitle: \"A\"\r\n---\r\n\r\nbody\r\n");
        assert_eq!((crlf.title.as_deref(), crlf.body), (Some("A"), "body\r\n"));
    }

    #[test]
    fn unclosed_absent_or_invalid_front_matter_keeps_the_text() {
        for text in [
            "no front matter",
            "---\ntitle: x\nstill open",
            "a\n---\ntitle: x\n---\n",
        ] {
            assert_eq!(
                split(text),
                Split {
                    title: None,
                    body: text
                }
            );
        }
        assert_eq!(split("---\ntitle: \"unterminated\n---\nb").title, None);
        assert_eq!(split("---\ntitle: \"  \"\n---\nb").body, "b");
    }
}
