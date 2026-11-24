//! Every inline extension on and off: switched off it must leave the strict
//! CommonMark reading untouched.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod inline_support;

use inline_support::html;
use pica_markdown::DialectFlags;

fn with(change: impl FnOnce(&mut DialectFlags)) -> DialectFlags {
    let mut flags = DialectFlags::commonmark();
    change(&mut flags);
    flags
}

fn cm(text: &str) -> String {
    html(text, DialectFlags::commonmark())
}

#[test]
fn strikethrough() {
    let on = with(|f| f.strikethrough = true);
    assert_eq!(html("~~del~~ x\n", on), "<p><del>del</del> x</p>\n");
    assert_eq!(html("~one~ x\n", on), "<p><del>one</del> x</p>\n");
    assert_eq!(html("a ~~~three~~~\n", on), "<p>a ~~~three~~~</p>\n");
    assert_eq!(html("~~a~ b\n", on), "<p>~~a~ b</p>\n");
    assert_eq!(html("a ~~ b ~~\n", on), "<p>a ~~ b ~~</p>\n");
    assert_eq!(html("~~*a*~~\n", on), "<p><del><em>a</em></del></p>\n");
    assert_eq!(cm("~~del~~ and ~x~\n"), "<p>~~del~~ and ~x~</p>\n");
}

#[test]
fn subscript_does_not_steal_strikethrough() {
    let both = DialectFlags::pica();
    assert_eq!(html("~~del~~\n", both), "<p><del>del</del></p>\n");
    assert_eq!(html("H~2~O\n", both), "<p>H<sub>2</sub>O</p>\n");
    assert_eq!(
        html("~a~ and ~~b~~\n", both),
        "<p><sub>a</sub> and <del>b</del></p>\n"
    );
    assert_eq!(html("~two words~\n", both), "<p>~two words~</p>\n");
    // Subscript without strikethrough: `~~` stays text.
    let sub_only = with(|f| f.superscript_subscript = true);
    assert_eq!(html("~~a~~ ~b~\n", sub_only), "<p>~~a~~ <sub>b</sub></p>\n");
}

#[test]
fn superscript() {
    let on = with(|f| f.superscript_subscript = true);
    assert_eq!(html("x^2^ y\n", on), "<p>x<sup>2</sup> y</p>\n");
    assert_eq!(html("a ^b c^\n", on), "<p>a ^b c^</p>\n");
    assert_eq!(html("a^b\n", on), "<p>a^b</p>\n");
    assert_eq!(html("\\^a\\^\n", on), "<p>^a^</p>\n");
    assert_eq!(cm("x^2^\n"), "<p>x^2^</p>\n");
}

#[test]
fn inline_math() {
    let on = with(|f| f.math = true);
    assert_eq!(
        html("$a+b$\n", on),
        "<p><span class=\"math inline\">a+b</span></p>\n"
    );
    assert_eq!(
        html("$x<y$ and \\(z\\)\n", on),
        "<p><span class=\"math inline\">x&lt;y</span> and <span class=\"math inline\">z</span></p>\n"
    );
    assert_eq!(html("$100 and $200\n", on), "<p>$100 and $200</p>\n");
    assert_eq!(html("cost $5.\n", on), "<p>cost $5.</p>\n");
    assert_eq!(html("$ a $\n", on), "<p>$ a $</p>\n");
    assert_eq!(html("\\$a$ b\n", on), "<p>$a$ b</p>\n");
    assert_eq!(
        html("$a\\$b$\n", on),
        "<p><span class=\"math inline\">a\\$b</span></p>\n"
    );
    assert_eq!(
        html("$$a$$ x\n", on),
        "<p><span class=\"math inline\">a</span> x</p>\n"
    );
    assert_eq!(
        html("`$a$` $b$\n", on),
        "<p><code>$a$</code> <span class=\"math inline\">b</span></p>\n"
    );
    assert_eq!(cm("$a+b$ \\(z\\)\n"), "<p>$a+b$ (z)</p>\n");
}

#[test]
fn footnote_references() {
    let on = with(|f| f.footnotes = true);
    let text = "a[^1] b[^missing]\n\n[^1]: note\n";
    let rendered = html(text, on);
    assert!(rendered.starts_with(
        "<p>a<sup class=\"footnote-ref\"><a href=\"#fn-1\" id=\"fnref-1\">1</a></sup> b[^missing]</p>\n"
    ));
    assert!(rendered.contains("<section class=\"footnotes\">"));
    assert!(rendered.contains("<li id=\"fn-1\">\n<p>note <a href=\"#fnref-1\""));
    // Off: `[^1]: note` is an ordinary link reference definition.
    assert_eq!(
        cm("a[^1]\n\n[^1]: note\n"),
        "<p>a<a href=\"note\">^1</a></p>\n"
    );
    // Repeated references get distinct ids.
    let twice = html("[^1] [^1]\n\n[^1]: n\n", on);
    assert!(twice.contains("id=\"fnref-1\"") && twice.contains("id=\"fnref-1-2\""));
}

#[test]
fn gfm_autolinks() {
    let on = with(|f| f.gfm_autolinks = true);
    let link = |href: &str, text: &str| format!("<a href=\"{href}\">{text}</a>");
    assert_eq!(
        html("visit www.commonmark.org/help now\n", on),
        format!(
            "<p>visit {} now</p>\n",
            link("http://www.commonmark.org/help", "www.commonmark.org/help")
        )
    );
    assert_eq!(
        html("www.commonmark.org.\n", on),
        format!(
            "<p>{}.</p>\n",
            link("http://www.commonmark.org", "www.commonmark.org")
        )
    );
    assert_eq!(
        html("(see https://example.com/a_(b))\n", on),
        format!(
            "<p>(see {})</p>\n",
            link("https://example.com/a_(b)", "https://example.com/a_(b)")
        )
    );
    assert_eq!(
        html("https://example.com/a&amp;\n", on),
        format!(
            "<p>{}&amp;</p>\n",
            link("https://example.com/a", "https://example.com/a")
        )
    );
    assert_eq!(
        html("mail foo@bar.baz or a.b-c_d@a.b-\n", on),
        format!(
            "<p>mail {} or a.b-c_d@a.b-</p>\n",
            link("mailto:foo@bar.baz", "foo@bar.baz")
        )
    );
    assert_eq!(html("xwww.example.com\n", on), "<p>xwww.example.com</p>\n");
    assert_eq!(html("www.a_b.com\n", on), "<p>www.a_b.com</p>\n");
    assert_eq!(
        html("*www.a.com*\n", on),
        format!(
            "<p><em>{}</em></p>\n",
            link("http://www.a.com", "www.a.com")
        )
    );
    // No autolinks inside links, and `<...>` autolinks are untouched.
    assert_eq!(
        html("[www.a.com](/x)\n", on),
        "<p><a href=\"/x\">www.a.com</a></p>\n"
    );
    assert_eq!(
        html("<http://a.b/c>\n", on),
        format!("<p>{}</p>\n", link("http://a.b/c", "http://a.b/c"))
    );
    assert_eq!(
        cm("www.commonmark.org foo@bar.baz\n"),
        "<p>www.commonmark.org foo@bar.baz</p>\n"
    );
}

#[test]
fn tables_keep_escaped_pipes_literal_even_in_code() {
    let on = with(|f| f.tables = true);
    let rendered = html("| a | b |\n|---|:-:|\n| `x\\|y` | \\| z |\n", on);
    assert!(rendered.contains("<td><code>x|y</code></td>"), "{rendered}");
    assert!(
        rendered.contains("<td align=\"center\">| z</td>"),
        "{rendered}"
    );
    // Off: no table at all.
    assert!(cm("| a | b |\n|---|---|\n| 1 | 2 |\n").starts_with("<p>| a | b |"));
}

#[test]
fn task_items_and_callouts() {
    let on = DialectFlags::pica();
    assert_eq!(
        html("- [x] done\n- [ ] todo\n- [y] other\n", on),
        "<ul>\n<li><input type=\"checkbox\" checked=\"\" disabled=\"\" /> done</li>\n\
         <li><input type=\"checkbox\" disabled=\"\" /> todo</li>\n<li>[y] other</li>\n</ul>\n"
    );
    assert_eq!(
        html("> [!warning] Careful\n> text\n", on),
        "<blockquote class=\"callout callout-warning\">\n<p class=\"callout-title\">Careful</p>\n<p>text</p>\n</blockquote>\n"
    );
    assert_eq!(
        html("> [!NOTE]\n> text\n", on),
        "<blockquote class=\"callout callout-note\">\n<p class=\"callout-title\">Note</p>\n<p>text</p>\n</blockquote>\n"
    );
    assert_eq!(cm("- [x] a\n"), "<ul>\n<li>[x] a</li>\n</ul>\n");
    assert_eq!(
        cm("> [!NOTE]\n> t\n"),
        "<blockquote>\n<p>[!NOTE]\nt</p>\n</blockquote>\n"
    );
}

#[test]
fn math_blocks_and_frontmatter() {
    let on = DialectFlags::pica();
    assert_eq!(
        html("$$\na < b\n$$\n", on),
        "<div class=\"math display\">a &lt; b</div>\n"
    );
    assert_eq!(html("---\ntitle: x\n---\n\ntext\n", on), "<p>text</p>\n");
}

#[test]
fn raw_html_escape_mode() {
    use pica_markdown::{HtmlOptions, RawHtml, SyntaxTree, UrlPolicy, render_html};
    let text = "<div>\nx\n</div>\n\na <b>b</b>\n";
    let tree = SyntaxTree::parse(text, DialectFlags::commonmark());
    let escaped = render_html(&tree, text, HtmlOptions::default());
    assert_eq!(
        escaped,
        "&lt;div&gt;\nx\n&lt;/div&gt;\n<p>a &lt;b&gt;b&lt;/b&gt;</p>\n"
    );
    let raw = render_html(
        &tree,
        text,
        HtmlOptions {
            raw_html: RawHtml::Passthrough,
            urls: UrlPolicy::AsWritten,
        },
    );
    assert_eq!(raw, "<div>\nx\n</div>\n<p>a <b>b</b></p>\n");
}
