//! `render_html` is safe by default: URL policy and raw HTML sanitising.

use pica_markdown::{DialectFlags, HtmlOptions, RawHtml, SyntaxTree, UrlPolicy, render_html};

fn render(markdown: &str, raw_html: RawHtml, urls: UrlPolicy) -> String {
    let tree = SyntaxTree::parse(markdown, DialectFlags::commonmark());
    render_html(&tree, markdown, HtmlOptions { raw_html, urls })
}

fn safe(markdown: &str) -> String {
    render(markdown, RawHtml::Escape, UrlPolicy::SafeOnly)
}

fn as_written(markdown: &str) -> String {
    render(markdown, RawHtml::Escape, UrlPolicy::AsWritten)
}

#[test]
fn defaults_are_fully_safe() {
    assert_eq!(
        HtmlOptions::default(),
        HtmlOptions {
            raw_html: RawHtml::Escape,
            urls: UrlPolicy::SafeOnly,
        }
    );
    let markdown = "[a](javascript:alert(1)) <b>x</b>\n";
    let tree = SyntaxTree::parse(markdown, DialectFlags::commonmark());
    assert_eq!(
        render_html(&tree, markdown, HtmlOptions::default()),
        "<p><a href=\"\">a</a> &lt;b&gt;x&lt;/b&gt;</p>\n"
    );
}

/// Destinations refused under `SafeOnly`, with the percent-encoded form
/// `AsWritten` produces for them.
const HOSTILE: &[(&str, &str)] = &[
    ("javascript:alert(1)", "javascript:alert(1)"),
    ("JaVaScRiPt:alert(1)", "JaVaScRiPt:alert(1)"),
    ("vbscript:msgbox(1)", "vbscript:msgbox(1)"),
    ("data:text/html,x", "data:text/html,x"),
    ("&#106;avascript:alert(1)", "javascript:alert(1)"),
    ("javascript&colon;alert(1)", "javascript:alert(1)"),
    ("java&Tab;script:alert(1)", "java%09script:alert(1)"),
];

#[test]
fn inline_links_refuse_hostile_destinations() {
    for (written, encoded) in HOSTILE {
        let markdown = format!("[t](<{written}> \"ti\")\n");
        assert_eq!(
            safe(&markdown),
            "<p><a href=\"\" title=\"ti\">t</a></p>\n",
            "{written}"
        );
        assert_eq!(
            as_written(&markdown),
            format!("<p><a href=\"{encoded}\" title=\"ti\">t</a></p>\n"),
            "{written}"
        );
    }
}

#[test]
fn inline_links_refuse_padded_destinations() {
    assert_eq!(
        safe("[t](< javascript:alert(1)>)\n"),
        "<p><a href=\"\">t</a></p>\n"
    );
    assert_eq!(
        safe("[t](<\u{1}java\u{2}script:alert(1)>)\n"),
        "<p><a href=\"\">t</a></p>\n"
    );
    assert_eq!(
        as_written("[t](< javascript:alert(1)>)\n"),
        "<p><a href=\"%20javascript:alert(1)\">t</a></p>\n"
    );
}

#[test]
fn reference_links_refuse_hostile_destinations() {
    for (written, encoded) in HOSTILE {
        let markdown = format!("[t][r]\n\n[r]: <{written}> \"ti\"\n");
        assert_eq!(
            safe(&markdown),
            "<p><a href=\"\" title=\"ti\">t</a></p>\n",
            "{written}"
        );
        assert_eq!(
            as_written(&markdown),
            format!("<p><a href=\"{encoded}\" title=\"ti\">t</a></p>\n"),
            "{written}"
        );
    }
}

#[test]
fn images_refuse_hostile_destinations() {
    for (written, encoded) in HOSTILE {
        let markdown = format!("![alt](<{written}> \"ti\")\n\n![alt][r]\n\n[r]: <{written}>\n");
        assert_eq!(
            safe(&markdown),
            "<p><img src=\"\" alt=\"alt\" title=\"ti\" /></p>\n<p><img src=\"\" alt=\"alt\" /></p>\n",
            "{written}"
        );
        // `data:text/html` is not an image, so `AsWritten` is the only
        // difference between the two.
        assert_eq!(
            as_written(&markdown),
            format!(
                "<p><img src=\"{encoded}\" alt=\"alt\" title=\"ti\" /></p>\n<p><img src=\"{encoded}\" alt=\"alt\" /></p>\n"
            ),
            "{written}"
        );
    }
}

#[test]
fn autolinks_refuse_hostile_destinations() {
    for scheme in [
        "javascript:alert(1)",
        "JaVaScRiPt:alert(1)",
        "vbscript:msgbox(1)",
        "data:text/html,x",
    ] {
        let markdown = format!("<{scheme}>\n");
        assert_eq!(
            safe(&markdown),
            format!("<p><a href=\"\">{scheme}</a></p>\n"),
            "{scheme}"
        );
        assert_eq!(
            as_written(&markdown),
            format!("<p><a href=\"{scheme}\">{scheme}</a></p>\n"),
            "{scheme}"
        );
    }
}

#[test]
fn safe_destinations_are_unchanged() {
    assert_eq!(
        safe("[t](https://例え.jp/パス?q=1&x=2)\n"),
        "<p><a href=\"https://%E4%BE%8B%E3%81%88.jp/%E3%83%91%E3%82%B9?q=1&amp;x=2\">t</a></p>\n"
    );
    assert_eq!(
        safe("[t](mailto:a@b.c) [u](docs/a.md) [v](#frag) [w](../up?x=1)\n"),
        "<p><a href=\"mailto:a@b.c\">t</a> <a href=\"docs/a.md\">u</a> <a href=\"#frag\">v</a> <a href=\"../up?x=1\">w</a></p>\n"
    );
    assert_eq!(
        safe("<https://a.b/c> <a@b.c>\n"),
        "<p><a href=\"https://a.b/c\">https://a.b/c</a> <a href=\"mailto:a@b.c\">a@b.c</a></p>\n"
    );
    assert_eq!(
        safe("![i](img/a.png) ![j](https://a.b/c.png)\n"),
        "<p><img src=\"img/a.png\" alt=\"i\" /> <img src=\"https://a.b/c.png\" alt=\"j\" /></p>\n"
    );
}

#[test]
fn data_images_are_allowed_for_images_only() {
    assert_eq!(
        safe("![i](data:image/png;base64,AAAA)\n"),
        "<p><img src=\"data:image/png;base64,AAAA\" alt=\"i\" /></p>\n"
    );
    assert_eq!(
        safe("[t](data:image/png;base64,AAAA)\n"),
        "<p><a href=\"\">t</a></p>\n"
    );
    assert_eq!(
        as_written("[t](data:image/png;base64,AAAA)\n"),
        "<p><a href=\"data:image/png;base64,AAAA\">t</a></p>\n"
    );
}

#[test]
fn unresolved_references_stay_text() {
    assert_eq!(safe("[t][missing]\n"), "<p>[t][missing]</p>\n");
}

fn sanitized(markdown: &str) -> String {
    render(markdown, RawHtml::Sanitize, UrlPolicy::SafeOnly)
}

#[test]
fn sanitize_mode_neutralises_html_blocks() {
    let script = "<script>alert(1)</script>\n";
    assert_eq!(
        sanitized(script),
        format!(
            "{}\n",
            pica_markdown::sanitize_html("<script>alert(1)</script>")
        )
    );
    assert_eq!(sanitized(script), "&lt;script&gt;alert(1)&lt;/script&gt;\n");
    assert_eq!(sanitized("<img src=x onerror=alert(1)>\n"), "<img src=x>\n");
    assert_eq!(
        sanitized("<div>\n<a href=\"javascript:x\">t</a>\n</div>\n"),
        "<div>\n<a>t</a>\n</div>\n"
    );
    assert_eq!(
        sanitized("<div>\n<b>bold</b>\n</div>\n"),
        "<div>\n<b>bold</b>\n</div>\n"
    );
}

#[test]
fn sanitize_mode_neutralises_inline_html() {
    assert_eq!(
        sanitized("a <script>alert(1)</script> b\n"),
        "<p>a &lt;script&gt;alert(1)&lt;/script&gt; b</p>\n"
    );
    assert_eq!(
        sanitized("a <img src=x onerror=alert(1)> b\n"),
        "<p>a <img src=x> b</p>\n"
    );
    assert_eq!(
        sanitized("a <a href=\"javascript:x\">t</a> b\n"),
        "<p>a <a>t</a> b</p>\n"
    );
    assert_eq!(sanitized("a <b>bold</b> b\n"), "<p>a <b>bold</b> b</p>\n");
}

#[test]
fn sanitize_mode_matches_sanitize_html() {
    for raw in [
        "<img src=x onerror=alert(1)>",
        "<a href=\"javascript:x\">t</a>",
        "<b>bold</b>",
    ] {
        assert_eq!(
            sanitized(&format!("a {raw} b\n")),
            format!("<p>a {} b</p>\n", pica_markdown::sanitize_html(raw))
        );
    }
}
