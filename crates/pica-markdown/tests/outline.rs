//! The document outline and heading slugs.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::BufferOffset;
use pica_markdown::{
    DialectFlags, HtmlOptions, OutlineItem, SyntaxTree, outline, render_html, slugify,
};

fn items(text: &str) -> Vec<OutlineItem> {
    outline(&SyntaxTree::parse(text, DialectFlags::pica()), text)
}

fn offsets(item: &OutlineItem) -> (usize, usize, usize, usize) {
    (
        item.range.start.get(),
        item.range.end.get(),
        item.title_range.start.get(),
        item.title_range.end.get(),
    )
}

#[test]
fn levels_ranges_and_titles() {
    let text = "# One\n\ntext\n\n## Two ##\n\n###### Six\n\nSetext\n===\n\nSub\n---\n";
    let outline = items(text);
    let summary: Vec<(u8, &str, &str)> = outline
        .iter()
        .map(|item| (item.level, item.title.as_str(), item.slug.as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            (1, "One", "one"),
            (2, "Two", "two"),
            (6, "Six", "six"),
            (1, "Setext", "setext"),
            (2, "Sub", "sub"),
        ]
    );
    // The whole heading node and the inline content inside it.
    assert_eq!(offsets(&outline[0]), (0, 6, 2, 5));
    assert_eq!(
        &text[outline[1].range.start.get()..outline[1].range.end.get()],
        "## Two ##\n"
    );
    assert_eq!(
        &text[outline[1].title_range.start.get()..outline[1].title_range.end.get()],
        "Two"
    );
    let setext = &outline[3];
    assert_eq!(
        &text[setext.title_range.start.get()..setext.title_range.end.get()],
        "Setext"
    );
    assert_eq!(
        &text[setext.range.start.get()..setext.range.end.get()],
        "Setext\n===\n"
    );
}

#[test]
fn only_top_level_headings_are_listed() {
    let outline = items("# Top\n\n> # Quoted\n\n- # Listed\n\n## Next\n");
    let titles: Vec<&str> = outline.iter().map(|item| item.title.as_str()).collect();
    assert_eq!(titles, ["Top", "Next"]);
}

#[test]
fn duplicate_slugs_are_numbered_in_document_order() {
    let outline = items("# A\n\n# A\n\n# a\n\n# A-1\n\n# A\n");
    let slugs: Vec<&str> = outline.iter().map(|item| item.slug.as_str()).collect();
    assert_eq!(slugs, ["a", "a-1", "a-2", "a-1-1", "a-3"]);
}

#[test]
fn cjk_and_emoji_titles() {
    let outline = items("# 中文 标题\n\n# 🙂 Party 🎉\n\n# 日本語のタイトル！\n\n# 🙂\n\n# ✨\n");
    let slugs: Vec<&str> = outline.iter().map(|item| item.slug.as_str()).collect();
    assert_eq!(
        slugs,
        [
            "中文-标题",
            "party",
            "日本語のタイトル",
            "section",
            "section-1"
        ]
    );
    assert_eq!(outline[1].title, "🙂 Party 🎉");
}

#[test]
fn titles_are_plain_text() {
    let outline = items(
        "# A *b* **c** `d e` [link *x*](/u) ![alt](/i) \\* &amp; &#35; <https://a.b> x<span>y</span>\n\n\
         Line one\nline two\n===\n",
    );
    assert_eq!(
        outline[0].title,
        "A b c d e link x alt * & # https://a.b xy"
    );
    assert_eq!(outline[0].slug, "a-b-c-d-e-link-x-alt-httpsab-xy");
    // Soft breaks inside a setext heading become spaces.
    assert_eq!(outline[1].title, "Line one line two");
}

#[test]
fn empty_and_marker_only_headings() {
    let text = "#\n\n## \n\n# ###\n";
    let outline = items(text);
    assert_eq!(outline.len(), 3);
    for item in &outline {
        assert_eq!(item.title, "");
        assert_eq!(item.slug.split('-').next(), Some("section"));
        assert_eq!(item.title_range.start, item.title_range.end);
        assert!(
            item.title_range.start >= item.range.start && item.title_range.end <= item.range.end
        );
    }
    let slugs: Vec<&str> = outline.iter().map(|item| item.slug.as_str()).collect();
    assert_eq!(slugs, ["section", "section-1", "section-2"]);
    assert_eq!(outline[0].title_range.start, BufferOffset::new(1));
}

#[test]
fn headings_inside_containers_with_crlf_and_math() {
    let text = "# A $x+1$ b\r\n\r\ntext\r\n\r\n## Two\r\nlines\r\n---\r\n";
    let outline = items(text);
    assert_eq!(outline[0].title, "A x+1 b");
    assert_eq!(outline[1].title, "Two");
    assert_eq!((outline[2].title.as_str(), outline[2].level), ("lines", 2));
}

#[test]
fn slugify_rules() {
    assert_eq!(slugify("Hello, World!"), "hello-world");
    assert_eq!(slugify("  a \t\n b  "), "a-b");
    assert_eq!(slugify("a - b"), "a---b");
    assert_eq!(slugify("snake_case"), "snake_case");
    assert_eq!(slugify("-trim-"), "trim");
    assert_eq!(slugify("ÄÖÜ ß"), "äöü-ß");
    assert_eq!(slugify("٣ Arabic ٤"), "٣-arabic-٤");
    assert_eq!(slugify("!!!"), "");
    assert_eq!(slugify(""), "");
}

#[test]
fn code_span_titles_match_the_html_rendering() {
    // A CRLF inside a code span is one space, as in the HTML output.
    let text = "a `x\r\ny` b\n===\n";
    assert_eq!(items(text)[0].title, "a x y b");
    let tree = SyntaxTree::parse(text, DialectFlags::pica());
    let rendered = render_html(&tree, text, HtmlOptions::default());
    assert!(rendered.contains("<code>x y</code>"), "{rendered}");
}
