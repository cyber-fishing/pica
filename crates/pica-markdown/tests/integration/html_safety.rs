//! The raw HTML safety policy: scanning, sanitising and their invariants.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::borrow::Cow;

use pica_buffer::BufferOffset;
use pica_markdown::{HtmlIssueKind, sanitize_html, scan_html};
use proptest::prelude::*;

type Kinds = Vec<(HtmlIssueKind, String)>;

fn issues(fragment: &str) -> Kinds {
    scan_html(fragment, BufferOffset::ZERO)
        .into_iter()
        .map(|issue| (issue.kind, issue.name))
        .collect()
}

fn forbidden(name: &str) -> (HtmlIssueKind, String) {
    (HtmlIssueKind::ForbiddenTag, name.to_owned())
}

fn event(name: &str) -> (HtmlIssueKind, String) {
    (HtmlIssueKind::EventHandlerAttribute, name.to_owned())
}

fn forbidden_attribute(name: &str) -> (HtmlIssueKind, String) {
    (HtmlIssueKind::ForbiddenAttribute, name.to_owned())
}

fn url(name: &str) -> (HtmlIssueKind, String) {
    (HtmlIssueKind::UnsafeUrl, name.to_owned())
}

#[test]
fn forbidden_tags_are_reported_and_shown_as_text() {
    for name in [
        "script", "iframe", "object", "embed", "style", "link", "meta", "base", "form", "input",
        "button", "textarea", "select", "svg", "math", "title", "noscript", "frameset",
    ] {
        let open = format!("<{name} a=\"b\">");
        assert_eq!(issues(&open), [forbidden(name)], "{open}");
        let upper = format!("<{}>", name.to_uppercase());
        assert_eq!(issues(&upper), [forbidden(name)], "{upper}");
        let close = format!("</{name}>");
        assert_eq!(issues(&close), [forbidden(name)], "{close}");
        let self_closing = format!("<{name}/>");
        assert_eq!(issues(&self_closing), [forbidden(name)], "{self_closing}");
        assert_eq!(
            sanitize_html(&open),
            format!("&lt;{name} a=\"b\"&gt;"),
            "{open}"
        );
    }
}

#[test]
fn script_and_style_are_escaped_through_their_end_tag() {
    assert_eq!(
        sanitize_html("a<script>if (x<y) f('<b>')</script>b"),
        "a&lt;script&gt;if (x&lt;y) f('&lt;b&gt;')&lt;/script&gt;b"
    );
    assert_eq!(
        sanitize_html("<STYLE>p{}</Style >ok"),
        "&lt;STYLE&gt;p{}&lt;/Style &gt;ok"
    );
    // Without an end tag everything after the opener is text.
    assert_eq!(sanitize_html("<script>x<b>y"), "&lt;script&gt;x&lt;b&gt;y");
    assert_eq!(
        issues("<script>x</script>"),
        [forbidden("script"), forbidden("script")]
    );
    assert_eq!(
        issues("<script><b onclick=1></script>"),
        [forbidden("script"), forbidden("script")]
    );
}

#[test]
fn event_handler_attribute_forms() {
    for tag in [
        "<img src=x onerror=alert(1)>",
        "<img src=x ONERROR=alert(1)>",
        "<img src=x onerror='alert(1)'>",
        "<img src=x onerror=\"alert(1)\">",
        "<img src=x\tonerror\n=\n'alert(1)'>",
        "<img src=x onerror>",
        "<img/onerror=alert(1)>",
        "<img src=\"x\"onerror=alert(1)>",
        "<img src=x OnLoad=1 onerror=2>",
    ] {
        let found = issues(tag);
        assert!(
            found
                .iter()
                .all(|(kind, _)| *kind == HtmlIssueKind::EventHandlerAttribute),
            "{tag}: {found:?}"
        );
        assert!(!found.is_empty(), "{tag}");
        // The tag stays a tag: it is not shown as text.
        assert!(sanitize_html(tag).starts_with("<img"), "{tag}");
        assert!(
            !sanitize_html(tag).to_lowercase().contains("onerror"),
            "{tag}"
        );
    }
    assert_eq!(
        issues("<b onclick=1 onmouseover=2>"),
        [event("onclick"), event("onmouseover")]
    );
    assert_eq!(sanitize_html("<img src=x onerror=y>"), "<img src=x>");
    assert_eq!(
        sanitize_html("<b title='1' onclick='2' lang=3>"),
        "<b title='1' lang=3>"
    );
    // Names that merely contain "on" are fine.
    assert!(issues("<a data-on=1 title=\"onclick\">x</a>").is_empty());
}

#[test]
fn unsafe_url_forms() {
    for value in [
        "javascript:alert(1)",
        "JaVaScRiPt:alert(1)",
        " javascript:alert(1)",
        "\u{1}javascript:alert(1)",
        "java&#x73;cript:alert(1)",
        "java&#115;cript:alert(1)",
        "java&#115cript:alert(1)",
        "&#x6A;avascript:alert(1)",
        "&#0000106avascript:alert(1)",
        "java\tscript:alert(1)",
        "java\nscript:alert(1)",
        "java&Tab;script:alert(1)",
        "java&NewLine;script:alert(1)",
        "javascript&colon;alert(1)",
        "javascript&#58;alert(1)",
        "vbscript:x",
        "data:text/html,<script>alert(1)</script>",
        "file:///etc/passwd",
        "ftp://x.y/z",
    ] {
        for form in [
            format!("<a href=\"{value}\">x</a>"),
            format!("<a href='{value}'>x</a>"),
            format!("<A HREF=\"{value}\">x</A>"),
        ] {
            let found = issues(&form);
            assert_eq!(found, [url("href")], "{form:?}");
            let clean = sanitize_html(&form);
            assert_eq!(clean.to_lowercase(), "<a>x</a>", "{form:?}");
        }
    }
    // Unquoted values cannot hold spaces or `>`, so test those separately.
    assert_eq!(issues("<a href=javascript:alert(1)>x</a>"), [url("href")]);
    assert_eq!(issues("<img SRC=JAVASCRIPT:alert(1)>"), [url("src")]);
    // A forbidden tag is reported as a whole, not attribute by attribute.
    assert_eq!(
        issues("<form action=\"javascript:x\">"),
        [forbidden("form")]
    );
    assert_eq!(
        issues("<video poster=\"javascript:x\">"),
        [forbidden("video")]
    );
    assert_eq!(
        issues("<a xlink:href=\"javascript:x\">x</a>"),
        [forbidden_attribute("xlink:href")]
    );
    assert_eq!(
        issues("<img srcset=\"a.png 1x, javascript:x 2x\">"),
        [url("srcset")]
    );
    assert_eq!(
        issues("<img src=\"x.png\" srcset=\"a.png 1x, b.png 2x\">"),
        []
    );
    assert_eq!(
        issues("<td data=\"javascript:x\">"),
        [forbidden_attribute("data")]
    );
}

#[test]
fn safe_urls() {
    for value in [
        "http://x.y/z",
        "HTTPS://x.y",
        "mailto:a@b.c",
        "tel:+123",
        "relative/path.html",
        "/absolute",
        "//host/path",
        "#fragment",
        "?q=a:b",
        "a/b:c",
        "",
        "./a:b",
        "my file.png",
        "a&amp;b",
        "?q=a&unknown;b:c",
        "a/caf&eacute;:x",
        "1:2",
        ":x",
    ] {
        let tag = format!("<a href=\"{value}\">x</a>");
        assert_eq!(issues(&tag), [], "{tag}");
        assert!(matches!(sanitize_html(&tag), Cow::Borrowed(_)), "{tag}");
    }
}

#[test]
fn data_urls_only_on_img_src() {
    for ok in [
        "<img src=\"data:image/png;base64,AAAA\">",
        "<img src=\"data:image/gif;base64,AAAA\">",
        "<img src=\"DATA:image/JPEG;base64,AAAA\">",
        "<img src=\"data:image/webp;base64,AAAA\">",
    ] {
        assert_eq!(issues(ok), [], "{ok}");
    }
    for bad in [
        "<img src=\"data:image/svg+xml;base64,AAAA\">",
        "<img src=\"data:image/png,AAAA\">",
        "<img src=\"data:text/html;base64,AAAA\">",
        "<img srcset=\"data:image/png;base64,AAAA\">",
        "<a href=\"data:image/png;base64,AAAA\">x</a>",
        "<img src=\"da&#116a:image/svg+xml;base64,AAAA\">",
    ] {
        assert_eq!(issues(bad).len(), 1, "{bad}");
    }
}

#[test]
fn style_policy() {
    for ok in [
        "<span style=\"color: red\">x</span>",
        "<span style=\"color:red;\">x</span>",
        "<span style=\"BACKGROUND-COLOR: #fff; font-weight: bold\">x</span>",
        "<p style=\"text-align:center; text-decoration: underline; font-style: italic\">x</p>",
        "<span style=\"\">x</span>",
        "<span style=\"color:red;;\">x</span>",
    ] {
        assert_eq!(issues(ok), [], "{ok}");
    }
    for bad in [
        "<span style=\"background: url(x)\">x</span>",
        "<span style=\"color:red; position: fixed\">x</span>",
        "<span style=\"background-color: url(x)\">x</span>",
        "<span style=\"color: expression(alert(1))\">x</span>",
        "<span style=\"color: red /* c */\">x</span>",
        "<span style=\"color: \\72ed\">x</span>",
        "<span style=\"@import 'x'\">x</span>",
        "<span style=\"background-color: ur&#x6c;(x)\">x</span>",
        "<span style=\"color: URL(x)\">x</span>",
        "<span style=\"color\">x</span>",
        "<span style=color:red;position:absolute>x</span>",
    ] {
        assert_eq!(
            issues(bad),
            [(HtmlIssueKind::UnsafeStyle, "style".to_owned())],
            "{bad}"
        );
        assert!(!sanitize_html(bad).contains("style"), "{bad}");
    }
}

#[test]
fn comments_pass_and_other_markup_is_forbidden() {
    for ok in [
        "<!-- <script> -->",
        "<!---->",
        "<!-->",
        "<!--->",
        "a<!-- x --!>b",
    ] {
        assert_eq!(issues(ok), [], "{ok}");
        assert!(matches!(sanitize_html(ok), Cow::Borrowed(_)), "{ok}");
    }
    assert_eq!(issues("<!-- a --!><script>"), [forbidden("script")]);
    assert_eq!(issues("<!-- a --><script>"), [forbidden("script")]);
    assert_eq!(issues("<![CDATA[x]]>"), [forbidden("![cdata[")]);
    assert_eq!(issues("<!DOCTYPE html>"), [forbidden("!doctype")]);
    assert_eq!(issues("<?php echo 1 ?>"), [forbidden("?")]);
    assert_eq!(issues("</ x>"), [forbidden("/")]);
    assert_eq!(issues("</>"), [forbidden("/")]);
    assert_eq!(sanitize_html("<?x?>"), "&lt;?x?&gt;");
    // An unterminated comment would hide the rest of the page, so its `<`
    // is escaped and the rest is read as markup again.
    assert_eq!(
        issues("<!-- <script>"),
        [forbidden("!--"), forbidden("script")]
    );
    assert_eq!(sanitize_html("<!--\n"), "&lt;!--\n");
    assert_eq!(sanitize_html("<!-- a <b>"), "&lt;!-- a <b>");
    assert_eq!(sanitize_html("<!----!>"), "<!----!>");
    assert_eq!(sanitize_html("<!-- a --!"), "&lt;!-- a --!");
    assert_eq!(sanitize_html("<!-- a -- >"), "&lt;!-- a -- >");
}

#[test]
fn text_that_is_not_markup_is_ignored() {
    for text in [
        "a < b", "1<2>3", "< a>", "<3", "x <- y", "a & b", "<\u{e9}>", "<< a",
    ] {
        assert_eq!(issues(text), [], "{text:?}");
        assert!(matches!(sanitize_html(text), Cow::Borrowed(_)), "{text:?}");
    }
}

#[test]
fn markup_the_text_ends_in_is_escaped() {
    // A trailing `<` or `</` would combine with whatever follows.
    for (text, name) in [("a <", "<"), ("<<", "<"), ("</", "/"), ("a</", "/")] {
        assert_eq!(issues(text), [forbidden(name)], "{text:?}");
    }
    assert_eq!(sanitize_html("a <"), "a &lt;");
    assert_eq!(sanitize_html("a </"), "a &lt;/");
    assert_eq!(sanitize_html("a <!"), "a &lt;!");
    assert_eq!(sanitize_html("a <?"), "a &lt;?");
}

#[test]
fn an_unterminated_tag_is_forbidden_to_the_end() {
    assert_eq!(issues("a <div class=\"x"), [forbidden("div")]);
    assert_eq!(issues("<img src=x"), [forbidden("img")]);
    assert_eq!(sanitize_html("a <b onclick="), "a &lt;b onclick=");
}

#[test]
fn quoted_values_may_contain_angle_brackets() {
    let tag = "<a title=\"<script>\" href=\"javascript:x\">";
    assert_eq!(issues(tag), [url("href")]);
    assert_eq!(sanitize_html(tag), "<a title=\"<script>\">");
}

#[test]
fn ranges_cover_the_offender_at_the_given_base() {
    let text = "ab <b onclick=\"x\" title=t>c</b> <script>";
    let found = scan_html(text, BufferOffset::new(100));
    let slices: Vec<&str> = found
        .iter()
        .map(|issue| &text[issue.range.start.get() - 100..issue.range.end.get() - 100])
        .collect();
    assert_eq!(slices, ["onclick=\"x\"", "<script>"]);
    assert_eq!(found[0].name, "onclick");
    assert_eq!(found[1].name, "script");
    assert_eq!(found[0].kind.as_str(), "event_handler_attribute");
    let value = serde_json::to_value(found[1].kind).unwrap();
    assert_eq!(value, "forbidden_tag");
}

#[test]
fn allowed_fragments_are_borrowed_unchanged() {
    for ok in [
        "plain text",
        "<b>bold</b> and <i>italic</i>",
        "<details><summary>s</summary>t</details>",
        "<kbd>Ctrl</kbd>+<kbd>C</kbd> <br> <br/> <wbr>",
        "<table><thead><tr><th>h</th></tr></thead><tbody><tr><td>c</td></tr></tbody></table>",
        "<ruby>漢<rp>(</rp><rt>kan</rt><rp>)</rp></ruby>",
        "<a href=\"https://example.com/?a=1&b=2\" title='t'>x</a>",
        "<img src=\"a.png\" alt=\"中文 🙂\" width=10>",
        "<h1>h</h1><h6>h</h6><hr><figure><figcaption>c</figcaption></figure>",
        "<abbr title=x>a</abbr><cite>c</cite><q>q</q><mark>m</mark><small>s</small>",
        "<!-- c -->中文🙂",
    ] {
        assert_eq!(issues(ok), [], "{ok}");
        assert!(
            matches!(sanitize_html(ok), Cow::Borrowed(s) if s == ok),
            "{ok}"
        );
    }
}

#[test]
fn style_with_a_character_reference_is_unsafe() {
    for value in [
        "color:red&semi;position:fixed",
        "background-color:url&lpar;x&rpar;",
        "color:red&sol;&ast;",
        "color:&bsol;72ed",
        "color:red&amp;",
        "color:&#114;ed",
        "a&b",
    ] {
        let tag = format!("<span style=\"{value}\">x</span>");
        assert_eq!(
            issues(&tag),
            [(HtmlIssueKind::UnsafeStyle, "style".to_owned())]
        );
        assert_eq!(sanitize_html(&tag), "<span>x</span>");
    }
}

#[test]
fn srcset_is_decoded_before_it_is_split() {
    for value in [
        "x 1x&#44;javascript:alert(1) 2x",
        "x 1x&comma;javascript:alert(1) 2x",
        "x&#32;1x,data:image/svg+xml,a",
        "a.png 1x,\n javascript:x",
        "a.png 1x (a,b), javascript:x",
        "  ,, javascript:x 1x",
        "a.png 1x&unknown;",
    ] {
        let tag = format!("<img srcset=\"{value}\">");
        assert_eq!(issues(&tag), [url("srcset")], "{value}");
    }
    for ok in [
        "a.png 1x, b.png 2x",
        "a.png",
        "a.png 1x,b.png 2x",
        " a.png 100w ,, b.png 200w ",
        "a.png 1x&#44; b.png 2x",
        "a.png,b.png",
        // One token without whitespace is one relative URL.
        "a.png,javascript:x",
        "a.png 1x (javascript:x, y)",
        "a.png 1x&amp;",
    ] {
        let tag = format!("<img srcset=\"{ok}\">");
        assert_eq!(issues(&tag), [], "{ok}");
    }
}

#[test]
fn named_references_before_the_scheme_make_a_url_unsafe() {
    for value in [
        "caf&eacute;.html",
        "x&unknown;y:z",
        "&sol;javascript:x",
        "&#x6A;&bsol;x",
    ] {
        let tag = format!("<a href=\"{value}\">x</a>");
        assert_eq!(issues(&tag), [url("href")], "{value}");
    }
}

#[test]
fn attributes_are_allowlisted() {
    for (tag, name) in [
        ("<td background=\"javascript:x\">", "background"),
        ("<a ping=\"https://x.y\" href=\"https://x.y\">", "ping"),
        ("<blockquote cite=\"x\" longdesc=\"y\">", "longdesc"),
        ("<img usemap=\"#m\">", "usemap"),
        ("<a src=\"x\">", "src"),
        ("<p href=\"x\">", "href"),
        ("<img href=\"x\">", "href"),
        ("<a cite=\"x\">", "cite"),
        ("<a srcset=\"x\">", "srcset"),
        ("<a poster=x>", "poster"),
        ("<b nonce=x>", "nonce"),
        ("<b is=x>", "is"),
        ("<b DATA=x>", "data"),
        ("<b aria=x>", "aria"),
        ("</b slot=x>", "slot"),
    ] {
        assert_eq!(issues(tag), [forbidden_attribute(name)], "{tag}");
    }
    for ok in [
        "<a href=x title=t class=c id=i lang=l dir=ltr target=_blank rel=r>",
        "<img src=x srcset=\"a 1x\" alt=a width=1 height=2 loading=lazy>",
        "<td colspan=2 rowspan=1 align=left valign=top headers=h scope=col>",
        "<ol start=2 reversed type=a><li></li></ol>",
        "<del cite=x datetime=d></del><q cite=x></q><ins cite=x></ins>",
        "<details open><b aria-label=x data-a-b=1 role=note name=n span=1>",
        "<col span=2></col>",
    ] {
        assert_eq!(issues(ok), [], "{ok}");
    }
    assert_eq!(
        sanitize_html("<a background=x href=\"y\" ping=z>"),
        "<a href=\"y\">"
    );
}

#[test]
fn lots_of_markup_is_scanned_in_linear_time() {
    // Every one of these used to, or could, rescan the rest of the
    // fragment per occurrence.
    for fragment in [
        "<!--a-->".repeat(200_000),
        "<!--".repeat(200_000),
        "<script>".repeat(200_000),
        "<style>x</style>".repeat(100_000),
        "<!--a-- ".repeat(200_000),
        "<?x ".repeat(200_000),
        "<a b=\"".repeat(100_000),
    ] {
        let begun = std::time::Instant::now();
        let _ = sanitize_html(&fragment);
        let _ = scan_html(&fragment, BufferOffset::ZERO);
        // A linear scan takes well under a second; a per-occurrence rescan
        // takes minutes. The bound leaves room for a loaded machine.
        assert!(
            begun.elapsed() < std::time::Duration::from_secs(10),
            "{:?}: {:?}",
            fragment.chars().take(12).collect::<String>(),
            begun.elapsed()
        );
    }
}

const PIECES: &[&str] = &[
    "<",
    ">",
    "/",
    "=",
    "\"",
    "'",
    " ",
    "\t",
    "\n",
    "a",
    "b",
    "x",
    "img",
    "div",
    "span",
    "script",
    "style",
    "iframe",
    "a ",
    "href",
    "src",
    "srcset",
    "onclick",
    "ONERROR",
    "on",
    "style=",
    "data",
    "javascript:",
    "java&#x73;cript:",
    "&colon;",
    "&Tab;",
    "&#",
    "&",
    ";",
    "color:red",
    "url(",
    "background:",
    "\\",
    "/*",
    "<!--",
    "-->",
    "--!>",
    "<![CDATA[",
    "]]>",
    "<?",
    "?>",
    "<!",
    "</",
    "中",
    "🙂",
    "e\u{301}",
    "data:image/png;",
    "https://x.y/",
    "#",
    "?",
];

fn html_ish() -> impl Strategy<Value = String> {
    prop::collection::vec(0..PIECES.len(), 0..40)
        .prop_map(|picks| picks.into_iter().map(|i| PIECES[i]).collect())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2048))]

    #[test]
    fn sanitised_output_scans_clean_and_is_stable(fragment in html_ish()) {
        let clean = sanitize_html(&fragment).into_owned();
        let again = sanitize_html(&clean);
        prop_assert!(matches!(again, Cow::Borrowed(_)), "{:?} -> {:?}", fragment, clean);
    }

    #[test]
    fn clean_fragments_are_returned_borrowed(fragment in html_ish()) {
        let found = scan_html(&fragment, BufferOffset::ZERO);
        let sanitised = sanitize_html(&fragment);
        prop_assert_eq!(found.is_empty(), matches!(sanitised, Cow::Borrowed(_)));
    }

    #[test]
    fn issue_ranges_lie_on_char_boundaries(fragment in html_ish(), base in 0..1000usize) {
        for issue in scan_html(&fragment, BufferOffset::new(base)) {
            let (start, end) = (issue.range.start.get() - base, issue.range.end.get() - base);
            prop_assert!(start < end && end <= fragment.len());
            prop_assert!(fragment.is_char_boundary(start) && fragment.is_char_boundary(end));
        }
    }

    #[test]
    fn any_text_is_stable(text in any::<String>()) {
        let clean = sanitize_html(&text).into_owned();
        prop_assert!(matches!(sanitize_html(&clean), Cow::Borrowed(_)));
    }
}
