//! Changing the site name in pages that were already exported, without the
//! notes they came from.
//!
//! Only the frame Pica wrote is touched: the brand link, the first breadcrumb,
//! and the heading and title of pages Pica generated. The article is not.

use sha2::{Digest as _, Sha256};

use super::appearance::{DEFAULT_STYLE, SITE_STYLE_PATH};
use super::paths::HOME_OUTPUT;
use super::summary::SITE_SUMMARY;

/// Gives one exported file of a site its chosen name (`None` keeps the one it
/// has) and theme. `path` is site-relative. `None` when nothing changes.
#[must_use]
pub fn dress_file(path: &str, text: &str, title: Option<&str>, css: &str) -> Option<String> {
    if path == SITE_STYLE_PATH {
        return (text != css).then(|| css.to_owned());
    }
    if path == SITE_SUMMARY {
        return retitle_summary(text, title?);
    }
    if !path.ends_with(".html") {
        return None;
    }
    let renamed = title.and_then(|title| retitle_page(path, text, title));
    let page = renamed.as_deref().unwrap_or(text);
    link_style(page, css).or(renamed)
}

/// Marks the page's link to its theme with the theme's fingerprint. Browsers
/// keep a stylesheet for minutes; a new address makes them load the new theme
/// with the page. `None` when the link is missing or already right.
#[must_use]
pub fn link_style(page: &str, css: &str) -> Option<String> {
    let start = page.find(SITE_STYLE_PATH)? + SITE_STYLE_PATH.len();
    let end = start + page[start..].find('"')?;
    let version = if css == DEFAULT_STYLE {
        String::new()
    } else {
        let hash = Sha256::digest(css.as_bytes());
        let hex: String = hash[..6].iter().map(|byte| format!("{byte:02x}")).collect();
        format!("?v={hex}")
    };
    (page[start..end] != version).then(|| format!("{}{version}{}", &page[..start], &page[end..]))
}

const TITLE_MAX: usize = 200;

/// `html` with the site name in its frame replaced by `title`, or `None` when
/// it is not a site page or already says so. `path` is site-relative.
fn retitle_page(path: &str, html: &str, title: &str) -> Option<String> {
    let title = escape(title);
    let mut page = html.to_owned();
    let missing = path == "404.html" && page.contains("class=\"pica-missing");
    if missing {
        let from = page.find("class=\"pica-missing")?;
        let from = from + page[from..].find("</h1>")?;
        set_text(&mut page, from, "<a", &title)?;
    } else {
        let brand = set_text(&mut page, 0, "class=\"pica-brand-link\"", &title)?;
        let crumbs = brand + page[brand..].find("class=\"pica-crumbs\"")?;
        let after = crumbs + "class=\"pica-crumbs\"".len();
        let crumb = set_text(&mut page, after, "class=\"pica-crumb", &title)?;
        let generated = path == HOME_OUTPUT
            && page[crumb..]
                .trim_start_matches(|c: char| c != '\n')
                .trim_start()
                .starts_with("</div>\n<section class=\"pica-folder-head\">");
        if !generated {
            return (page != html).then_some(page);
        }
        set_text(&mut page, crumb, "<h1", &title)?;
    }
    set_text(&mut page, 0, "<title", &title)?;
    (page != html).then_some(page)
}

/// `site.json` with another title, or `None` when it cannot be changed or
/// already says so.
fn retitle_summary(text: &str, title: &str) -> Option<String> {
    let mut summary = super::summary::SiteSummary::parse(text)?;
    summary.title = title.chars().take(TITLE_MAX).collect();
    let next = summary.to_json();
    (next != text).then_some(next)
}

/// Replaces the text of the element whose opening tag contains `marker`, the
/// first one at or after `from`. Returns the end of the new text.
fn set_text(page: &mut String, from: usize, marker: &str, text: &str) -> Option<usize> {
    let tag = from + page.get(from..)?.find(marker)?;
    let start = tag + page[tag..].find('>')? + 1;
    let end = start + page[start..].find("</")?;
    page.replace_range(start..end, text);
    Some(start + text.len())
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "<title>nav</title>\n<body>\n<div class=\"pica-brand\">\n\
        <a href=\"index.html\" class=\"pica-brand-link\">nav</a>\n</div>\n\
        <div class=\"pica-crumbs\">\n<span class=\"pica-crumb-current\">nav</span>\n</div>\n\
        <section class=\"pica-folder-head\">\n<h1>nav</h1>\n";

    #[test]
    fn a_generated_home_is_renamed_everywhere_it_names_the_site() {
        let page = retitle_page("index.html", HOME, "山海 & <笔记> 😀").expect("renamed");
        assert_eq!(page.matches("山海 &amp; &lt;笔记&gt; 😀").count(), 4);
        assert!(!page.contains("nav<"));
        assert_eq!(retitle_page("index.html", &page, "山海 & <笔记> 😀"), None);
        assert_eq!(
            retitle_page("index.html", &page, "nav").as_deref(),
            Some(HOME)
        );
    }

    #[test]
    fn an_article_keeps_its_own_title_and_text() {
        let note = "<title>nav</title>\n<a\nhref=\"../index.html\" class=\"pica-brand-link\">nav</a>\n\
            <div class=\"pica-crumbs\">\n<a href=\"../index.html\" class=\"pica-crumb\">nav</a><span\n\
            class=\"pica-crumb-sep\">/</span><span\nclass=\"pica-crumb-current\">nav</span>\n</div>\n\
            <section id=\"nav\" class=\"pica-article\">\n<h1>nav</h1>\r\n<p>nav</p>";
        let page = retitle_page("a/nav.html", note, "新").expect("renamed");
        assert_eq!(page.matches('新').count(), 2);
        assert!(page.contains("<title>nav</title>") && page.contains("<h1>nav</h1>\r\n<p>nav</p>"));
        assert!(page.contains("class=\"pica-crumb-current\">nav<"));
    }

    #[test]
    fn the_404_page_and_foreign_pages() {
        let missing = "<title>nav</title><section class=\"pica-missing pica-theme-light\">\n\
            <h1>Page not found</h1>\n<p><a href=\"/index.html\">nav</a></p>";
        let page = retitle_page("404.html", missing, "新").expect("renamed");
        assert_eq!(page.matches('新').count(), 2);
        assert!(page.contains("Page not found"));
        assert_eq!(retitle_page("index.html", "<h1>nav</h1>", "新"), None);
    }

    #[test]
    fn a_new_theme_gets_a_new_address_so_browsers_load_it() {
        let link =
            |v: &str| format!("<link href=\"../assets/pica-style.css{v}\" />\r\n<p>文 😀</p>");
        let plain = link("");
        let ink = dress_file("a/b.html", &plain, None, "ink").expect("linked");
        assert!(ink.contains("pica-style.css?v=") && ink.ends_with("\" />\r\n<p>文 😀</p>"));
        assert_eq!(dress_file("a/b.html", &ink, None, "ink"), None);
        let neon = dress_file("a/b.html", &ink, None, "neon").expect("changed");
        assert_ne!(neon, ink);
        assert_eq!(
            dress_file("a/b.html", &neon, None, DEFAULT_STYLE),
            Some(plain)
        );
        assert_eq!(dress_file("a/b.html", "<p>x</p>", None, "ink"), None);
    }

    #[test]
    fn a_summary_keeps_everything_but_the_title() {
        let text = r#"{"schema":1,"generator":"Pica","title":"nav","pages":3,"folders":1}"#;
        let next = retitle_summary(text, "导航").expect("renamed");
        assert!(next.contains("导航") && next.contains("\"pages\": 3"));
        assert_eq!(retitle_summary(&next, "导航"), None);
        assert_eq!(retitle_summary("{}", "导航"), None);
    }
}
