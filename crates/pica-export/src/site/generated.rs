//! The pages Pica writes itself (index, 404) and the files around them
//! (sitemap), built as Pandoc AST nodes or plain text. There is no Markdown
//! here: the site's own pages never go through a Markdown parser either.

use std::collections::BTreeMap;

use serde_json::Value;

use super::base::BaseUrl;
use super::paths::href;
use crate::ast::PandocDocument;
use crate::ast::node;

/// One entry of the contents page.
pub(super) struct IndexEntry<'a> {
    /// The title shown for the page.
    pub title: &'a str,
    /// The site-relative output path.
    pub output: &'a str,
}

fn text(text: &str) -> Vec<Value> {
    vec![node::str_(text)]
}

fn document(blocks: Vec<Value>) -> PandocDocument {
    PandocDocument::from_value(node::document(serde_json::Map::new(), blocks))
}

/// The "home" strip at the top of every page.
pub(super) fn nav_block(site_title: &str, prefix: &str) -> Value {
    node::div(
        node::attr("", &["pica-site-nav"], &[]),
        vec![node::plain(vec![node::link(
            node::null_attr(),
            text(site_title),
            &format!("{prefix}index.html"),
            "",
        )])],
    )
}

enum Entry {
    Page { title: String, url: String },
    Folder(BTreeMap<String, Entry>),
}

/// The contents page: the folder tree of the site, pages as links.
pub(super) fn index_document(site_title: &str, entries: &[IndexEntry<'_>]) -> PandocDocument {
    let mut root = BTreeMap::new();
    for entry in entries {
        let parts: Vec<&str> = entry.output.split('/').collect();
        let (name, folders) = parts.split_last().unwrap_or((&"", &[]));
        let page = Entry::Page {
            title: entry.title.to_owned(),
            url: href("index.html", entry.output),
        };
        insert(&mut root, folders, name, page);
    }
    document(vec![
        node::header(1, node::null_attr(), text(site_title)),
        list(&root),
    ])
}

fn insert(level: &mut BTreeMap<String, Entry>, folders: &[&str], name: &str, page: Entry) {
    let Some((first, rest)) = folders.split_first() else {
        level.insert(name.to_owned(), page);
        return;
    };
    let slot = level
        .entry((*first).to_owned())
        .or_insert_with(|| Entry::Folder(BTreeMap::new()));
    if !matches!(slot, Entry::Folder(_)) {
        *slot = Entry::Folder(BTreeMap::new());
    }
    if let Entry::Folder(next) = slot {
        insert(next, rest, name, page);
    }
}

fn list(entries: &BTreeMap<String, Entry>) -> Value {
    node::bullet_list(
        entries
            .iter()
            .map(|(name, entry)| match entry {
                Entry::Page { title, url } => vec![node::plain(vec![node::link(
                    node::null_attr(),
                    text(title),
                    url,
                    "",
                )])],
                Entry::Folder(children) => {
                    vec![node::plain(text(name)), list(children)]
                }
            })
            .collect(),
    )
}

/// The 404 page. It is served from any depth, so its link is rooted at the
/// base path.
pub(super) fn not_found_document(site_title: &str, base_path: &str) -> PandocDocument {
    document(vec![
        node::header(1, node::null_attr(), text("Page not found")),
        node::plain(vec![node::link(
            node::null_attr(),
            text(site_title),
            &format!("{base_path}index.html"),
            "",
        )]),
    ])
}

/// `sitemap.xml` of the pages, in the order given.
pub(super) fn sitemap(base: &BaseUrl, outputs: &[&str]) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
    );
    for output in std::iter::once(&"index.html").chain(outputs) {
        xml.push_str(&format!(
            "  <url><loc>{}</loc></url>\n",
            escape_xml(&base.url_of(output))
        ));
    }
    xml.push_str("</urlset>\n");
    xml
}

fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
fn link_urls(document: &PandocDocument) -> Vec<String> {
    fn walk(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                if map.get("t").and_then(Value::as_str) == Some("Link")
                    && let Some(url) = map.get("c").and_then(|c| c.pointer("/2/0"))
                {
                    out.extend(url.as_str().map(str::to_owned));
                }
                map.values().for_each(|child| walk(child, out));
            }
            Value::Array(items) => items.iter().for_each(|child| walk(child, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(document.as_value(), &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_index_links_are_relative_and_nested_by_folder() {
        let document = index_document(
            "笔记",
            &[
                IndexEntry {
                    title: "A",
                    output: "a.html",
                },
                IndexEntry {
                    title: "B",
                    output: "sub/b c.html",
                },
            ],
        );
        assert_eq!(link_urls(&document), ["a.html", "sub/b%20c.html"]);
        let json = document.to_json();
        assert!(json.contains("\"sub\""), "folder name is listed: {json}");
    }

    #[test]
    fn the_sitemap_lists_absolute_escaped_urls() {
        let base = BaseUrl::parse("https://x.org/r/").expect("base");
        let xml = sitemap(&base, &["a&b.html"]);
        assert!(xml.contains("<loc>https://x.org/r/index.html</loc>"));
        assert!(xml.contains("<loc>https://x.org/r/a%26b.html</loc>"));
    }

    #[test]
    fn the_404_link_is_rooted_at_the_base_path() {
        let document = not_found_document("Notes", "/repository/");
        assert_eq!(link_urls(&document), ["/repository/index.html"]);
    }
}
