//! The frame around every page of a site, as Pandoc AST nodes: a sidebar with
//! the folder tree, a breadcrumb trail, and previous/next links. All text goes
//! in as `Str` nodes, so Pandoc escapes it; the look is `site.css`.

use serde_json::Value;

use super::paths::href;
use super::tree::{Folder, SiteTree};
use crate::assets::ExportTheme;
use crate::ast::node;

fn text(text: &str) -> Vec<Value> {
    vec![node::str_(text)]
}

fn link(classes: &[&str], label: &str, url: &str) -> Value {
    node::link(node::attr("", classes, &[]), text(label), url, "")
}

/// Where the page being framed sits.
pub(super) struct Here<'a> {
    /// The site title.
    pub site_title: &'a str,
    /// The page's site-relative output path.
    pub output: &'a str,
}

/// The page frame: the sidebar beside `main`.
pub(super) fn shell(
    tree: &SiteTree,
    here: &Here<'_>,
    theme: ExportTheme,
    main: Vec<Value>,
) -> Vec<Value> {
    let theme_class = match theme {
        ExportTheme::Light => "pica-theme-light",
        ExportTheme::Dark => "pica-theme-dark",
    };
    vec![node::div(
        node::attr("", &["pica-shell", theme_class], &[]),
        vec![
            sidebar(tree, here),
            node::div(node::attr("", &["pica-main"], &[]), main),
        ],
    )]
}

/// The site title over the folder tree. Folders on the way to the page are
/// marked open, the page itself current.
fn sidebar(tree: &SiteTree, here: &Here<'_>) -> Value {
    let brand = node::div(
        node::attr("", &["pica-brand"], &[]),
        vec![node::plain(vec![link(
            &["pica-brand-link"],
            here.site_title,
            &href(here.output, "index.html"),
        )])],
    );
    let mut blocks = vec![brand];
    if let Some(list) = folder_list(tree, &tree.root, here) {
        blocks.push(node::div(node::attr("", &["pica-tree"], &[]), vec![list]));
    }
    node::div(node::attr("", &["pica-sidebar"], &[]), blocks)
}

fn folder_list(tree: &SiteTree, folder: &Folder, here: &Here<'_>) -> Option<Value> {
    let mut items = Vec::new();
    for child in &folder.folders {
        let index = child.index();
        let mut classes = vec!["pica-tree-folder"];
        if child.holds(here.output) {
            classes.push("is-open");
        }
        if here.output == index {
            classes.push("is-current");
        }
        let mut item = vec![node::plain(vec![link(
            &classes,
            &child.name,
            &href(here.output, &index),
        )])];
        item.extend(folder_list(tree, child, here));
        items.push(item);
    }
    for &index in &folder.pages {
        let page = &tree.pages[index];
        let mut classes = vec!["pica-tree-page"];
        if here.output == page.output {
            classes.push("is-current");
        }
        items.push(vec![node::plain(vec![link(
            &classes,
            &page.paper.title,
            &href(here.output, &page.output),
        )])]);
    }
    (!items.is_empty()).then(|| node::bullet_list(items))
}

/// The trail from the site home through the folders of `folder_path` to
/// `leaf` (the page title, or `None` on a folder's own page).
pub(super) fn crumbs(
    tree: &SiteTree,
    here: &Here<'_>,
    folder_path: &str,
    leaf: Option<&str>,
) -> Value {
    let chain = tree.chain(folder_path);
    let mut inlines = Vec::new();
    let last = chain.len() - 1;
    for (position, folder) in chain.iter().enumerate() {
        if position > 0 {
            inlines.push(node::span(
                node::attr("", &["pica-crumb-sep"], &[]),
                text("/"),
            ));
        }
        let label = if folder.path.is_empty() {
            here.site_title
        } else {
            folder.name.as_str()
        };
        if position == last && leaf.is_none() {
            inlines.push(node::span(
                node::attr("", &["pica-crumb-current"], &[]),
                text(label),
            ));
        } else {
            inlines.push(link(
                &["pica-crumb"],
                label,
                &href(here.output, &folder.index()),
            ));
        }
    }
    if let Some(leaf) = leaf {
        inlines.push(node::span(
            node::attr("", &["pica-crumb-sep"], &[]),
            text("/"),
        ));
        inlines.push(node::span(
            node::attr("", &["pica-crumb-current"], &[]),
            text(leaf),
        ));
    }
    node::div(
        node::attr("", &["pica-crumbs"], &[]),
        vec![node::plain(inlines)],
    )
}

/// Links to the pages before and after page `index` in output order.
pub(super) fn pager(tree: &SiteTree, here: &Here<'_>, index: usize) -> Option<Value> {
    let previous = index.checked_sub(1).map(|i| &tree.pages[i]);
    let next = tree.pages.get(index + 1);
    if previous.is_none() && next.is_none() {
        return None;
    }
    let side = |page: Option<&super::tree::PageInfo>, class: &str, caption: &str| {
        let blocks = page
            .map(|page| {
                vec![node::plain(vec![node::link(
                    node::attr("", &["pica-pager-link"], &[]),
                    vec![
                        node::span(node::attr("", &["pica-pager-caption"], &[]), text(caption)),
                        node::span(
                            node::attr("", &["pica-pager-title"], &[]),
                            text(&page.paper.title),
                        ),
                    ],
                    &href(here.output, &page.output),
                    "",
                )])]
            })
            .unwrap_or_default();
        node::div(node::attr("", &[class], &[]), blocks)
    };
    Some(node::div(
        node::attr("", &["pica-pager"], &[]),
        vec![
            side(previous, "pica-pager-prev", "←"),
            side(next, "pica-pager-next", "→"),
        ],
    ))
}

#[cfg(test)]
mod tests {
    use super::super::summary::Paper;
    use super::super::tree::PageInfo;
    use super::*;

    fn tree() -> SiteTree {
        let page = |output: &str, title: &str| PageInfo {
            output: output.to_owned(),
            paper: Paper {
                title: title.to_owned(),
                ..Paper::default()
            },
        };
        SiteTree::new(vec![
            page("首页.html", "首页"),
            page("笔记/周 报.html", "周报 🙂"),
            page("笔记/深/页.html", "深页"),
            page("其他/x.html", "X"),
        ])
    }

    fn html(value: &Value) -> String {
        value.to_string()
    }

    #[test]
    fn the_sidebar_opens_the_path_and_marks_the_current_page() {
        let tree = tree();
        let here = Here {
            site_title: "站点",
            output: "笔记/深/页.html",
        };
        let frame = html(&shell(&tree, &here, ExportTheme::Light, Vec::new())[0]);
        assert!(
            frame.contains("\"pica-tree-folder\",\"is-open\""),
            "{frame}"
        );
        assert!(
            frame.contains("\"pica-tree-page\",\"is-current\""),
            "{frame}"
        );
        assert!(frame.contains("\"../index.html\""), "{frame}");
        assert!(frame.contains("\"../../index.html\""), "{frame}");
        assert!(
            frame.contains("%E5%91%A8%20%E6%8A%A5.html"),
            "spaces and CJK are encoded: {frame}"
        );
    }

    #[test]
    fn crumbs_link_every_folder_and_end_on_the_page() {
        let tree = tree();
        let here = Here {
            site_title: "站点",
            output: "笔记/深/页.html",
        };
        let trail = html(&crumbs(&tree, &here, "笔记/深", Some("深页")));
        assert!(trail.contains("\"../../index.html\""), "{trail}");
        assert!(trail.contains("\"../index.html\""), "{trail}");
        assert!(trail.contains("\"index.html\""), "{trail}");
        assert!(trail.contains("pica-crumb-current"), "{trail}");
        let folder_here = Here {
            site_title: "站点",
            output: "笔记/index.html",
        };
        let folder_trail = html(&crumbs(&tree, &folder_here, "笔记", None));
        assert!(folder_trail.contains("\"笔记\"") || folder_trail.contains("笔记"));
        assert_eq!(folder_trail.matches("pica-crumb-current").count(), 1);
    }

    #[test]
    fn the_pager_links_neighbours_in_output_order() {
        let tree = tree();
        let here = Here {
            site_title: "s",
            output: "笔记/周 报.html",
        };
        let pager = html(&pager(&tree, &here, 1).expect("neighbours"));
        assert!(pager.contains("首页") && pager.contains("深页"), "{pager}");
        let lonely = SiteTree::new(vec![tree.pages[0].clone()]);
        assert!(super::pager(&lonely, &here, 0).is_none());
    }
}
