//! The pages Pica writes itself (folder pages, 404) and the files around them
//! (sitemap), built as Pandoc AST nodes or plain text. There is no Markdown
//! here: the site's own pages never go through a Markdown parser either.

use serde_json::Value;

use super::base::BaseUrl;
use super::cards;
use super::paths::href;
use super::summary::Paper;
use super::tree::{Folder, SiteTree};
use crate::assets::ExportTheme;
use crate::ast::PandocDocument;
use crate::ast::node;

fn text(text: &str) -> Vec<Value> {
    vec![node::str_(text)]
}

/// A document of `blocks` with no metadata.
pub(super) fn document(blocks: Vec<Value>) -> PandocDocument {
    PandocDocument::from_value(node::document(serde_json::Map::new(), blocks))
}

/// A folder page's heading: its name and how many entries it holds.
pub(super) fn folder_head(name: &str, count: &str) -> Value {
    node::div(
        node::attr("", &["pica-folder-head"], &[]),
        vec![
            node::header(1, node::null_attr(), text(name)),
            node::div(
                node::attr("", &["pica-folder-meta"], &[]),
                vec![node::plain(text(count))],
            ),
        ],
    )
}

/// The papers of `pages` with their images as linked from the page at
/// `from`.
pub(super) fn papers_for(from: &str, pages: &[&Paper]) -> Vec<(Paper, Option<String>)> {
    pages
        .iter()
        .map(|paper| {
            let image = paper.image.as_deref().map(|path| href(from, path));
            ((*paper).clone(), image)
        })
        .collect()
}

/// A card for every folder, then every page, directly in `folder`, as shown
/// on the folder's page at `from`.
pub(super) fn folder_cards(tree: &SiteTree, folder: &Folder, from: &str) -> Vec<Value> {
    let mut out = Vec::with_capacity(folder.items());
    for child in &folder.folders {
        let pages: Vec<&Paper> = tree
            .papers_in(child, 3)
            .into_iter()
            .map(|page| &page.paper)
            .collect();
        out.push(cards::folder(
            &child.name,
            &cards::count_label(child.items(), "item", "items"),
            &href(from, &child.index()),
            &papers_for(from, &pages),
        ));
    }
    for &index in &folder.pages {
        let page = &tree.pages[index];
        let image = page.paper.image.as_deref().map(|path| href(from, path));
        out.push(cards::note(
            &page.paper,
            image.as_deref(),
            &href(from, &page.output),
        ));
    }
    out
}

/// The 404 page. It is served from any depth, so its link is rooted at the
/// base path.
pub(super) fn not_found_document(
    site_title: &str,
    base_path: &str,
    theme: ExportTheme,
) -> PandocDocument {
    let theme_class = match theme {
        ExportTheme::Light => "pica-theme-light",
        ExportTheme::Dark => "pica-theme-dark",
    };
    document(vec![node::div(
        node::attr("", &["pica-missing", theme_class], &[]),
        vec![
            node::header(1, node::null_attr(), text("Page not found")),
            node::para(vec![node::link(
                node::null_attr(),
                text(site_title),
                &format!("{base_path}index.html"),
                "",
            )]),
        ],
    )])
}

/// `sitemap.xml` of the pages, in the order given.
pub(super) fn sitemap(base: &BaseUrl, outputs: &[&str]) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
    );
    for output in std::iter::once(&super::paths::HOME_OUTPUT).chain(outputs) {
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
mod tests {
    use super::super::tree::PageInfo;
    use super::*;

    fn tree() -> SiteTree {
        let page = |output: &str, title: &str, image: Option<&str>| PageInfo {
            output: output.to_owned(),
            paper: Paper {
                title: title.to_owned(),
                excerpt: String::new(),
                image: image.map(str::to_owned),
            },
        };
        SiteTree::new(vec![
            page("首页.html", "首页", Some("assets/a.png")),
            page("笔记/周报.html", "周报", Some("assets/图 片.png")),
            page("笔记/深/页.html", "深页", None),
        ])
    }

    #[test]
    fn the_root_page_has_a_folder_card_then_a_note_card() {
        let tree = tree();
        let cards = folder_cards(&tree, &tree.root, "index.html");
        assert_eq!(cards.len(), 2);
        let folder = cards[0].to_string();
        assert!(folder.contains("pica-card-folder"), "{folder}");
        assert!(
            folder.contains("\"%E7%AC%94%E8%AE%B0/index.html\""),
            "{folder}"
        );
        assert!(
            folder.contains("assets/%E5%9B%BE%20%E7%89%87.png"),
            "{folder}"
        );
        assert!(folder.contains("2 items"), "{folder}");
        assert!(cards[1].to_string().contains("pica-card-note"));
    }

    #[test]
    fn images_are_linked_relative_to_a_nested_folder_page() {
        let tree = tree();
        let notes = &tree.root.folders[0];
        let cards = folder_cards(&tree, notes, "笔记/index.html");
        let all: String = cards.iter().map(Value::to_string).collect();
        assert!(
            all.contains("\"../assets/%E5%9B%BE%20%E7%89%87.png\""),
            "{all}"
        );
        assert!(all.contains("\"%E6%B7%B1/index.html\""), "{all}");
    }

    #[test]
    fn the_sitemap_lists_absolute_escaped_urls() {
        let base = BaseUrl::parse("https://example.org/a&b/").expect("base");
        let xml = sitemap(&base, &["x y.html"]);
        assert!(
            xml.contains("<loc>https://example.org/a&amp;b/index.html</loc>"),
            "{xml}"
        );
        assert!(xml.contains("x%20y.html"), "{xml}");
    }

    #[test]
    fn the_404_link_is_rooted_at_the_base_path() {
        let document = not_found_document("站点", "/docs/nav/", ExportTheme::Light);
        assert!(
            document
                .as_value()
                .to_string()
                .contains("\"/docs/nav/index.html\"")
        );
    }
}
