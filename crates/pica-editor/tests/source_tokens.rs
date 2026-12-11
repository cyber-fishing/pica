//! Semantic Markdown tokens exposed by the shared presentation CST.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{Rope, TextSource};
use pica_editor::{ProjectionPolicy, Run, TokenClass, ViewportProjection, present_block};
use pica_markdown::{DialectFlags, SyntaxTree};

fn runs(source: &str) -> Vec<Run> {
    let text = Rope::from(source);
    let tree = SyntaxTree::parse(&text, DialectFlags::pica());
    let map = ViewportProjection::new(&text, &tree, ProjectionPolicy::RawSource, &[], None);
    (0..tree.top_level_count())
        .flat_map(|index| {
            present_block(&text, &tree, &map, index)
                .expect("top-level block")
                .leaves
                .into_iter()
                .flat_map(|leaf| leaf.runs)
                .collect::<Vec<_>>()
        })
        .collect()
}

fn assert_token(runs: &[Run], source: &str, expected: &str, class: TokenClass) {
    assert!(
        runs.iter().any(|run| {
            run.class == class && source.slice(run.range.clone()).contains(expected)
        }),
        "missing {class:?} token {expected:?} in {runs:#?}"
    );
}

#[test]
fn source_tokens_cover_block_inline_link_table_code_and_crlf_roles() {
    let source = concat!(
        "---\r\n",
        "title: \"文档 😀\"\r\n",
        "---\r\n",
        "# 标题 **粗体**\r\n",
        "> - [x] 引用\r\n",
        "[链接](https://example.com/路径 \"题\") `code` $x^2$ <b>raw</b>\r\n",
        "\r\n",
        "| 表 | 值 |\r\n",
        "| --- | ---: |\r\n",
        "| 甲 | 乙 |\r\n",
        "\r\n",
        "```rs\r\n",
        "fn main() {}\r\n",
        "```\r\n",
    );
    let runs = runs(source);
    for (text, class) in [
        ("title:", TokenClass::Frontmatter),
        ("标题 ", TokenClass::Heading),
        ("**", TokenClass::Delimiter),
        ("- [x]", TokenClass::Marker),
        ("链接", TokenClass::Link),
        ("https://example.com/路径", TokenClass::LinkTarget),
        ("code", TokenClass::Code),
        ("x^2", TokenClass::Math),
        ("<b>", TokenClass::Html),
        ("表", TokenClass::Table),
        ("fn main()", TokenClass::Code),
        ("rs", TokenClass::Marker),
    ] {
        assert_token(&runs, source, text, class);
    }
    assert_token(&runs, source, "#", TokenClass::Marker);
    assert_token(&runs, source, ">", TokenClass::Marker);
    assert_token(&runs, source, "|", TokenClass::Delimiter);
}

#[test]
fn adjacent_runs_with_different_token_classes_never_merge() {
    let source = "# **bold** [label](/target)\n";
    let runs = runs(source);
    for pair in runs.windows(2) {
        if pair[0].range.end == pair[1].range.start
            && pair[0].style == pair[1].style
            && pair[0].link == pair[1].link
        {
            assert_ne!(pair[0].class, pair[1].class, "{pair:#?}");
        }
    }
    assert_token(&runs, source, "bold", TokenClass::Heading);
    assert_token(&runs, source, "label", TokenClass::Link);
    assert_token(&runs, source, "/target", TokenClass::LinkTarget);
}
