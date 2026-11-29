//! Folder and note cards as Pandoc AST nodes. A folder card is a back plate
//! with a tab, up to three papers peeking out and a frosted front with the
//! name; a note card is one paper with its title below. `site.css` draws the
//! shapes — the nodes only carry classes, text and image URLs.
//!
//! The folder look follows quiet-md's folder cards (MIT, © 2026 s1dashu): the
//! tab on the back plate's top left, papers rising out of the folder and a
//! milky front that is nearly opaque where the name sits.

use serde_json::Value;

use super::summary::Paper;
use crate::ast::node;

fn div(classes: &[&str], blocks: Vec<Value>) -> Value {
    node::div(node::attr("", classes, &[]), blocks)
}

fn text(text: &str) -> Vec<Value> {
    vec![node::str_(text)]
}

/// "1 item", "N items".
pub(super) fn count_label(count: usize, one: &str, many: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {many}")
    }
}

/// One paper: title, excerpt and image. `image` is the URL as written in the
/// page that shows the card.
pub(super) fn paper(paper: &Paper, image: Option<&str>, classes: &[&str]) -> Value {
    let mut all = vec!["pica-paper"];
    all.extend_from_slice(classes);
    let mut blocks = vec![div(
        &["pica-paper-title"],
        vec![node::plain(text(&paper.title))],
    )];
    if !paper.excerpt.is_empty() {
        blocks.push(div(
            &["pica-paper-excerpt"],
            vec![node::plain(text(&paper.excerpt))],
        ));
    }
    if let Some(url) = image {
        let attr = node::attr(
            "",
            &["pica-paper-image"],
            &[("loading", "lazy"), ("decoding", "async")],
        );
        blocks.push(div(
            &["pica-paper-figure"],
            vec![node::plain(vec![node::image(attr, Vec::new(), url, "")])],
        ));
    }
    div(&all, blocks)
}

/// The card's link: the first child of the card, not positioned itself, so
/// `site.css` can stretch it over the whole card. Its text is the name, for
/// screen readers; the visible name is the label.
fn hit(name: &str, url: &str) -> Value {
    div(
        &["pica-card-hit"],
        vec![node::plain(vec![node::link(
            node::attr("", &["pica-card-link"], &[]),
            text(name),
            url,
            "",
        )])],
    )
}

/// The name and count under or on a card.
fn label(name: &str, count: Option<&str>) -> Value {
    let mut blocks = vec![div(&["pica-card-name"], vec![node::plain(text(name))])];
    if let Some(count) = count {
        blocks.push(div(&["pica-card-count"], vec![node::plain(text(count))]));
    }
    div(&["pica-card-label"], blocks)
}

/// A folder card: `papers` are the papers with their image URLs, at most three.
pub(super) fn folder(
    name: &str,
    count: &str,
    url: &str,
    papers: &[(Paper, Option<String>)],
) -> Value {
    let stack: Vec<Value> = papers
        .iter()
        .take(3)
        .enumerate()
        .map(|(position, (sheet, image))| {
            let class = ["pica-paper-1", "pica-paper-2", "pica-paper-3"][position];
            paper(sheet, image.as_deref(), &[class])
        })
        .collect();
    let mut classes = vec!["pica-card", "pica-card-folder"];
    if stack.is_empty() {
        classes.push("is-empty");
    }
    div(
        &classes,
        vec![
            hit(name, url),
            div(&["pica-folder-back"], Vec::new()),
            div(&["pica-papers"], stack),
            div(&["pica-folder-front"], vec![label(name, Some(count))]),
        ],
    )
}

/// A note card: the page's paper with its title as the link below.
pub(super) fn note(sheet: &Paper, image: Option<&str>, url: &str) -> Value {
    div(
        &["pica-card", "pica-card-note"],
        vec![
            hit(&sheet.title, url),
            div(&["pica-note-sheet"], vec![paper(sheet, image, &[])]),
            label(&sheet.title, None),
        ],
    )
}

/// The card grid.
pub(super) fn grid(cards: Vec<Value>) -> Value {
    div(&["pica-grid"], cards)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether `value` holds a `Str` node whose text is `text`, whatever order
    /// the JSON keys come in.
    fn has_str(value: &Value, text: &str) -> bool {
        match value {
            Value::Object(map) => {
                (map.get("t").and_then(Value::as_str) == Some("Str")
                    && map.get("c").and_then(Value::as_str) == Some(text))
                    || map.values().any(|child| has_str(child, text))
            }
            Value::Array(items) => items.iter().any(|child| has_str(child, text)),
            _ => false,
        }
    }

    fn sheet(title: &str) -> Paper {
        Paper {
            title: title.to_owned(),
            excerpt: "摘要 <b>不是标签</b>".to_owned(),
            image: None,
        }
    }

    #[test]
    fn a_folder_card_stacks_at_most_three_papers() {
        let papers: Vec<(Paper, Option<String>)> = (0..5)
            .map(|n| {
                (
                    sheet(&format!("页 {n}")),
                    Some(format!("../assets/{n}.png")),
                )
            })
            .collect();
        let card = folder("笔记 🙂", "5 items", "笔记/index.html", &papers).to_string();
        assert_eq!(card.matches("\"pica-paper\"").count(), 3);
        assert!(card.contains("pica-paper-3"));
        assert!(!card.contains("页 3"));
        assert!(card.contains("\"loading\",\"lazy\""));
        let value = folder("笔记 🙂", "5 items", "笔记/index.html", &papers);
        assert!(
            has_str(&value, "摘要 <b>不是标签</b>"),
            "text stays a Str: {card}"
        );
        assert_eq!(
            value.pointer("/c/0/1/0").and_then(Value::as_str),
            Some("pica-card")
        );
        assert_eq!(
            value.pointer("/c/1/0/c/0/1/0").and_then(Value::as_str),
            Some("pica-card-hit"),
            "the link comes first: {card}"
        );
    }

    #[test]
    fn an_empty_folder_card_is_marked_and_a_note_card_links_its_title() {
        let empty = folder("空", "0 items", "空/index.html", &[]).to_string();
        assert!(empty.contains("is-empty"));
        let card = note(&sheet("标题"), None, "a%20b.html").to_string();
        assert!(card.contains("pica-card-note"));
        assert!(card.contains("\"a%20b.html\""));
        assert!(!card.contains("pica-paper-figure"));
    }

    #[test]
    fn counts_are_singular_or_plural() {
        assert_eq!(count_label(1, "item", "items"), "1 item");
        assert_eq!(count_label(0, "item", "items"), "0 items");
        assert_eq!(count_label(7, "page", "pages"), "7 pages");
    }
}
