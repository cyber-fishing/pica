//! Footnotes inside the page frame. Pandoc's HTML writer puts a page's notes
//! after the last block of `<body>`, which on a site page is after the frame;
//! here every `Note` of the article becomes a numbered reference and the
//! notes become an ordered list at the end of the article, still as AST.

use serde_json::Value;

use crate::ast::node;

/// Replaces the notes in `article` by references and appends the list of
/// notes, each with a link back. Returns the article unchanged when it has
/// no notes.
pub(super) fn inline_footnotes(mut article: Vec<Value>) -> Vec<Value> {
    let mut notes = Vec::new();
    for block in &mut article {
        take_notes(block, &mut notes);
    }
    if notes.is_empty() {
        return article;
    }
    let items = notes
        .into_iter()
        .enumerate()
        .map(|(index, mut blocks)| {
            let number = index + 1;
            let back = node::link(
                node::attr("", &["footnote-back"], &[("role", "doc-backlink")]),
                vec![node::str_("↩︎")],
                &format!("#fnref-{number}"),
                "",
            );
            match blocks.last_mut() {
                Some(last) if is_text_block(last) => {
                    append_inline(last, vec![node::space(), back]);
                }
                _ => blocks.push(node::plain(vec![back])),
            }
            vec![node::div(
                node::attr(&format!("fn-{number}"), &[], &[]),
                blocks,
            )]
        })
        .collect();
    article.push(node::div(
        node::attr("", &["footnotes"], &[("role", "doc-endnotes")]),
        vec![node::horizontal_rule(), node::ordered_list(1, false, items)],
    ));
    article
}

/// Walks `value`, replacing every `Note` inline with a reference numbered
/// after the notes already taken.
fn take_notes(value: &mut Value, notes: &mut Vec<Vec<Value>>) {
    match value {
        Value::Array(items) => {
            for item in items.iter_mut() {
                if node::tag_of(item) == Some("Note") {
                    let blocks = item
                        .get_mut("c")
                        .and_then(Value::as_array_mut)
                        .map(std::mem::take)
                        .unwrap_or_default();
                    notes.push(blocks);
                    *item = reference(notes.len());
                } else {
                    take_notes(item, notes);
                }
            }
        }
        Value::Object(map) => {
            if let Some(content) = map.get_mut("c") {
                take_notes(content, notes);
            }
        }
        _ => {}
    }
}

fn reference(number: usize) -> Value {
    node::span(
        node::attr(&format!("fnref-{number}"), &["footnote-ref-wrap"], &[]),
        vec![node::link(
            node::attr("", &["footnote-ref"], &[("role", "doc-noteref")]),
            vec![node::superscript(vec![node::str_(&number.to_string())])],
            &format!("#fn-{number}"),
            "",
        )],
    )
}

fn is_text_block(block: &Value) -> bool {
    matches!(node::tag_of(block), Some("Para" | "Plain"))
}

fn append_inline(block: &mut Value, inlines: Vec<Value>) {
    if let Some(Value::Array(existing)) = block.get_mut("c") {
        existing.extend(inlines);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_become_references_and_a_list_at_the_end() {
        let article = vec![
            node::para(vec![
                node::str_("正文"),
                node::note(vec![node::para(vec![node::str_("第一条 🙂")])]),
                node::emph(vec![node::note(vec![node::code_block(
                    node::null_attr(),
                    "x",
                )])]),
            ]),
            node::para(vec![node::str_("后文")]),
        ];
        let out = inline_footnotes(article);
        assert_eq!(out.len(), 3);
        let text = Value::Array(out.clone()).to_string();
        assert!(!text.contains("\"Note\""), "{text}");
        assert!(
            text.contains("\"#fn-1\"") && text.contains("\"#fn-2\""),
            "{text}"
        );
        let list = out[2].to_string();
        assert!(list.contains("\"footnotes\""), "{list}");
        assert!(list.contains("第一条 🙂"), "{list}");
        assert!(
            list.contains("\"#fnref-1\"") && list.contains("\"#fnref-2\""),
            "{list}"
        );
        assert!(list.contains("\"fn-2\""), "{list}");
    }

    #[test]
    fn an_article_without_notes_is_unchanged() {
        let article = vec![node::para(vec![node::str_("没有脚注")])];
        assert_eq!(inline_footnotes(article.clone()), article);
    }
}
