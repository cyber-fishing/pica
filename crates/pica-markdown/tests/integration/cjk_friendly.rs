//! The CJK-friendly emphasis amendments as an opt-in dialect switch
//! (<https://github.com/tats-u/markdown-cjk-friendly>, CommonMark issue #650).
//!
//! The expected HTML is the reference implementations' own snapshot output
//! (see `cjk_friendly/README.md`); this is what keeps Pica's reading of CJK
//! text identical to the ecosystem's instead of merely plausible.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::inline_support;

use crate::common::spec_examples;
use crate::inline_support::{assert_inline_lossless, html};
use pica_markdown::{DialectFlags, SyntaxKind, SyntaxTree};

/// The strict dialect with the amendments switched on.
fn cjk_friendly() -> DialectFlags {
    let mut dialect = DialectFlags::commonmark();
    dialect.cjk_friendly_emphasis = true;
    dialect
}

/// The GFM layer with the amendments switched on, for `~~`.
fn gfm_cjk_friendly() -> DialectFlags {
    let mut dialect = DialectFlags::gfm();
    dialect.cjk_friendly_emphasis = true;
    dialect
}

struct Fixture {
    name: String,
    markdown: String,
    html: String,
}

fn fixtures() -> Vec<Fixture> {
    let json = include_str!("../cjk_friendly/fixtures.json");
    let value: serde_json::Value = serde_json::from_str(json).expect("fixtures parse");
    value
        .as_array()
        .expect("fixtures are an array")
        .iter()
        .map(|case| Fixture {
            name: case["name"].as_str().expect("name").to_owned(),
            markdown: case["markdown"].as_str().expect("markdown").to_owned(),
            html: case["html"].as_str().expect("html").to_owned(),
        })
        .collect()
}

#[test]
fn the_amendment_fixtures_render_like_the_reference_implementations() {
    let fixtures = fixtures();
    assert_eq!(fixtures.len(), 7);
    for fixture in &fixtures {
        let dialect = if fixture.name == "gfm-strikethrough" {
            gfm_cjk_friendly()
        } else {
            cjk_friendly()
        };
        assert_eq!(
            html(&fixture.markdown, dialect),
            fixture.html,
            "{} with the amendments on",
            fixture.name
        );
        assert_inline_lossless(&fixture.markdown, dialect);
    }
}

#[test]
fn the_amendments_change_the_reading_of_cjk_text() {
    // Every fixture except `non-bmp`, whose punctuation is neither CJK nor
    // followed by CJK text, renders differently under strict CommonMark.
    for fixture in fixtures() {
        let strict = html(&fixture.markdown, DialectFlags::commonmark());
        if fixture.name == "non-bmp" {
            assert_eq!(strict, fixture.html, "{}", fixture.name);
        } else {
            assert_ne!(strict, fixture.html, "{}", fixture.name);
        }
    }
}

#[test]
fn the_reported_case_reads_as_written() {
    // The bug this switch exists for: strong emphasis whose content ends in
    // a parenthesis, directly followed by CJK text.
    let dialect = cjk_friendly();
    assert_eq!(
        html("这是**内容（括号）**后面\n", dialect),
        "<p>这是<strong>内容（括号）</strong>后面</p>\n"
    );
    assert_eq!(
        html("这是**内容(括号)**后面\n", dialect),
        "<p>这是<strong>内容(括号)</strong>后面</p>\n"
    );
    // Next to a non-CJK letter the amended rule (2bβ) still applies: the run
    // is preceded by a non-CJK punctuation sequence (`）` is CJK punctuation,
    // so it is `after` that is non-CJK punctuation) and followed by a
    // non-CJK, non-punctuation character, so it closes.
    assert_eq!(
        html("a**内容（括号）**b\n", dialect),
        "<p>a<strong>内容（括号）</strong>b</p>\n"
    );
    // Only an ASCII `)` after the run keeps the strict reading, because the
    // run is then followed by punctuation with nothing CJK about it.
    assert_eq!(html("a**内容)**b\n", dialect), "<p>a**内容)**b</p>\n");
}

#[test]
fn delimiters_no_longer_pair_across_cjk_text() {
    // Under strict CommonMark the first `**` cannot close, so the second and
    // third pair up instead and the text in between is emphasised wrongly.
    let text = "后面**（内容）**结尾**更多**\n";
    assert_eq!(
        html(text, DialectFlags::commonmark()),
        "<p>后面**（内容）<strong>结尾</strong>更多**</p>\n"
    );
    assert_eq!(
        html(text, cjk_friendly()),
        "<p>后面<strong>（内容）</strong>结尾<strong>更多</strong></p>\n"
    );
}

#[test]
fn the_official_corpus_is_untouched_by_the_amendments() {
    // The amendment's own guarantee: no CommonMark example contains CJK text,
    // so every one of the 652 examples renders identically either way.
    let options = pica_markdown::HtmlOptions {
        raw_html: pica_markdown::RawHtml::Passthrough,
        urls: pica_markdown::UrlPolicy::AsWritten,
    };
    let examples = spec_examples();
    assert_eq!(examples.len(), 652);
    for example in &examples {
        let strict = SyntaxTree::parse(example.markdown.as_str(), DialectFlags::commonmark());
        let friendly = SyntaxTree::parse(example.markdown.as_str(), cjk_friendly());
        assert_eq!(
            pica_markdown::render_html(&strict, example.markdown.as_str(), options),
            pica_markdown::render_html(&friendly, example.markdown.as_str(), options),
            "example {}",
            example.number
        );
    }
}

#[test]
fn non_cjk_gfm_text_reads_the_same_either_way() {
    // `testcases/gfm-non-cjk.md` of the amendment: none of it is CJK, so the
    // strikethrough and emphasis rules must not move.
    let text = "~~Hi~~ Hello, ~there~ world!\n\n\
        This ~~has a\n\nnew paragraph~~.\n\n\
        This will ~~~not~~~ strike.\n\n\
        A proper ~strikethrough~.\n\n\
        These are ~not strikethroughs.\n\n\
        No, they are not~\n\n\
        This ~is ~ legit~ isn't ~ legit.\n\n\
        This is not ~~~~~one~~~~~ huge strikethrough.\n\n\
        ~one~ ~~two~~ ~~~three~~~\n\n\
        No ~mismatch~~\n\n\
        ~~**_`this`_**~~  \n~~***`this`***~~  \n~~___`this`___~~\n\n\
        ~~**_this_**~~  \n~~***this***~~  \n~~___this___~~\n\n\
        ~Hi~ Hello, world!\n\n\
        This ~text~ ~~is~~ ~~~curious~~~.\n\n\
        [^~~is~~1]\n\n\
        a~~()a~~a\n\n\
        a~~a()~~a\n\n\
        ~~()~~\n\n\
        (~~()~~)\n\n\
        | A |\n| - |\n| https://example.com/ |\n";
    assert_eq!(
        html(text, gfm_cjk_friendly()),
        html(text, DialectFlags::gfm())
    );
    // The edge case the strikethrough extension calls out: `*` and `~~`
    // together must still resolve the way plain GFM resolves them.
    assert_eq!(
        html("a***~~b~~***c\n", gfm_cjk_friendly()),
        html("a***~~b~~***c\n", DialectFlags::gfm())
    );
    assert!(html("a***~~b~~***c\n", gfm_cjk_friendly()).contains("<del>"));
}

#[test]
fn core_attention_markers_keep_their_strict_flanking_around_other_markers() {
    // From the amendment's micromark tests: a `*` or `_` next to another
    // delimiter is never loosened, so these stay literal.
    let dialect = cjk_friendly();
    for text in ["a*_*\n", "*x_*a\n", "a**_**\n", "**x_**a\n"] {
        let rendered = html(text, dialect);
        assert!(
            !rendered.contains("<em>") && !rendered.contains("<strong>"),
            "{text:?}: {rendered}"
        );
        assert_eq!(rendered, html(text, DialectFlags::commonmark()), "{text:?}");
    }
}

#[test]
fn the_underscore_rules_follow_punctuation_sequences() {
    let dialect = cjk_friendly();
    // A CJK punctuation sequence (`。` + U+FE00) before `_` makes the run
    // left-flanking, so `。︀_Traditional._` is emphasis.
    assert_eq!(
        html("正體字。\u{fe00}_Traditional._\n", dialect),
        "<p>正體字。\u{fe00}<em>Traditional.</em></p>\n"
    );
    // A CJK punctuation character is a Unicode punctuation sequence too, so
    // the run opens after a bare `。` as well; the amendments do not change
    // this case, because strict CommonMark already allows it.
    assert_eq!(
        html("正體字。_Traditional._\n", dialect),
        "<p>正體字。<em>Traditional.</em></p>\n"
    );
    assert_eq!(
        html("正體字。_Traditional._\n", DialectFlags::commonmark()),
        "<p>正體字。<em>Traditional.</em></p>\n"
    );
    // Between two CJK letters the run is intraword and stays literal either
    // way: `左` and `右` are CJK, not punctuation.
    assert_eq!(html("左_中_右\n", dialect), "<p>左_中_右</p>\n");
    assert_eq!(
        html("左_中_右\n", DialectFlags::commonmark()),
        "<p>左_中_右</p>\n"
    );
}

#[test]
fn variation_selectors_and_line_edges_classify_as_the_amendment_says() {
    let dialect = cjk_friendly();
    // A CJK sequence before the closing run: `葛󠄀` is U+845B U+E0100.
    assert_eq!(
        html("葛\u{e0100}**(こちらが正式表記)**城市\n", dialect),
        "<p>葛\u{e0100}<strong>(こちらが正式表記)</strong>城市</p>\n"
    );
    // A CJK ambiguous punctuation sequence: `“︁` is U+201C U+FE01.
    assert_eq!(
        html("**\u{201c}\u{fe01}Git\u{201d}\u{fe01}**Hub\n", dialect),
        "<p><strong>\u{201c}\u{fe01}Git\u{201d}\u{fe01}</strong>Hub</p>\n"
    );
    // An ideographic variation selector after a run is not itself a CJK
    // character for right flanking; only the left-flanking rule names IVS.
    assert_eq!(html("*a)*\u{e0100}b\n", dialect), "<p>*a)*\u{e0100}b</p>\n");
    // The end of the line counts as whitespace.
    assert_eq!(
        html("**中文。**\n", dialect),
        "<p><strong>中文。</strong></p>\n"
    );
    assert_eq!(
        html("**中文。**\r\n", dialect),
        "<p><strong>中文。</strong></p>\n"
    );
    // Emoji are punctuation and not CJK: nothing is loosened next to them.
    assert_eq!(html("**🙂**x\n", dialect), "<p>**🙂**x</p>\n");
}

#[test]
fn pica_superscript_and_subscript_follow_cjk_friendly_flanking() {
    let dialect = DialectFlags::pica();
    assert_eq!(html("x^2^ y\n", dialect), "<p>x<sup>2</sup> y</p>\n");
    assert_eq!(html("H~2~O\n", dialect), "<p>H<sub>2</sub>O</p>\n");
    // CJK punctuation directly adjoining `^` (superscript) and single `~` (subscript).
    assert_eq!(html("水^（1）^\n", dialect), "<p>水<sup>（1）</sup></p>\n");
    assert_eq!(html("H~（2）~O\n", dialect), "<p>H<sub>（2）</sub>O</p>\n");
    assert_eq!(
        html("参考^「注」^正文\n", dialect),
        "<p>参考<sup>「注」</sup>正文</p>\n"
    );
    assert_eq!(
        html("甲~（乙）~丙\n", dialect),
        "<p>甲<sub>（乙）</sub>丙</p>\n"
    );
    // Double `~~` remains GFM strikethrough alongside CJK punctuation.
    assert_eq!(
        html("甲~~（乙）~~丙\n", dialect),
        "<p>甲<del>（乙）</del>丙</p>\n"
    );
    // Whitespace inside super/subscript is still rejected.
    assert_eq!(html("水^（1 2）^\n", dialect), "<p>水^（1 2）^</p>\n");
    assert_eq!(html("H~（2 3）~O\n", dialect), "<p>H~（2 3）~O</p>\n");
    // Turning off `cjk_friendly_emphasis` restores strict flanking for `^` and `~`.
    let mut strict_pica = DialectFlags::pica();
    strict_pica.cjk_friendly_emphasis = false;
    assert_eq!(html("甲~（乙）~丙\n", strict_pica), "<p>甲~（乙）~丙</p>\n");
    assert_eq!(html("水^（1）^\n", strict_pica), "<p>水^（1）^</p>\n");
    // Without Pica's subscript extension, single tildes remain GFM strikethrough.
    assert_eq!(
        html("甲~（乙）~丙\n", gfm_cjk_friendly()),
        "<p>甲<del>（乙）</del>丙</p>\n"
    );
}

#[test]
fn only_the_pica_preset_enables_the_switch_and_trees_keep_their_dialect() {
    assert!(!DialectFlags::commonmark().cjk_friendly_emphasis);
    assert!(!DialectFlags::gfm().cjk_friendly_emphasis);
    assert!(DialectFlags::pica().cjk_friendly_emphasis);
    assert!(DialectFlags::default().cjk_friendly_emphasis);
    let text = "这是**内容（括号）**后面\n";
    assert_eq!(
        html(text, DialectFlags::pica()),
        "<p>这是<strong>内容（括号）</strong>后面</p>\n"
    );
    let strict = SyntaxTree::parse(text, DialectFlags::commonmark());
    let friendly = SyntaxTree::parse(text, cjk_friendly());
    assert_eq!(strict.dialect(), DialectFlags::commonmark());
    assert_eq!(friendly.dialect(), cjk_friendly());
    // Two trees of the same text with different dialects resolve
    // independently: the inline cache is shared only through `reparse`.
    let strict_content = inline_support::inline_contents(&strict.root()).remove(0);
    let friendly_content = inline_support::inline_contents(&friendly.root()).remove(0);
    assert!(
        strict
            .inline(text, &strict_content)
            .child_nodes()
            .all(|n| n.kind() != SyntaxKind::Strong)
    );
    assert!(
        friendly
            .inline(text, &friendly_content)
            .child_nodes()
            .any(|n| n.kind() == SyntaxKind::Strong)
    );
}

#[test]
fn reparsing_with_the_switch_keeps_incremental_equivalence() {
    // Exercise both resolved emphasis and VMD006's cached diagnostics. Every
    // edit is based on the text and tree produced by the preceding iteration.
    for friendly in [false, true] {
        let dialect = if friendly {
            cjk_friendly()
        } else {
            DialectFlags::commonmark()
        };
        let mut text = "这是**内容（括号）**后面\n\n第二段 **（甲）**乙\n".to_owned();
        let mut tree = SyntaxTree::parse(text.as_str(), dialect);
        let initial = pica_markdown::diagnostics(&tree, text.as_str());
        assert_eq!(
            initial
                .iter()
                .any(|d| d.code == pica_markdown::DiagnosticCode::Vmd006),
            !friendly
        );
        for at_start in [true, false] {
            let (position, insert) = if at_start {
                (0, "甲")
            } else {
                (text.len(), "丙")
            };
            let new_text = format!("{}{insert}{}", &text[..position], &text[position..]);
            let edit =
                pica_buffer::TextEdit::insert(pica_buffer::BufferOffset::new(position), insert);
            let input = pica_markdown::InputEdit::covering(std::slice::from_ref(&edit)).unwrap();
            let hits = tree.diagnostic_cache_stats().hits;
            let incremental = tree.reparse(new_text.as_str(), input);
            let full = SyntaxTree::parse(new_text.as_str(), dialect);
            assert_eq!(incremental.green(), full.green());
            assert_eq!(incremental.references(), full.references());
            assert_eq!(
                pica_markdown::diagnostics(&incremental, new_text.as_str()),
                pica_markdown::diagnostics(&full, new_text.as_str())
            );
            assert_eq!(
                pica_markdown::render_html(
                    &incremental,
                    new_text.as_str(),
                    pica_markdown::HtmlOptions::default()
                ),
                pica_markdown::render_html(
                    &full,
                    new_text.as_str(),
                    pica_markdown::HtmlOptions::default()
                )
            );
            if at_start {
                assert!(
                    incremental.diagnostic_cache_stats().hits > hits,
                    "the untouched second block must reuse and rebase its diagnostics"
                );
            }
            text = new_text;
            tree = incremental;
        }
    }
}

#[test]
fn every_fixture_line_is_free_of_literal_delimiters_after_resolution() {
    // The amendment's own assertion on its fixtures: with the amendments on,
    // no `**` or `_` survives in the output of the CJK cases.
    for fixture in fixtures() {
        if fixture.name == "non-bmp" || fixture.name == "gfm-strikethrough" {
            continue;
        }
        for line in fixture.html.lines() {
            assert!(!line.contains("**"), "{}: {line}", fixture.name);
        }
        if fixture.name == "underscore-cjk-punct" {
            for line in fixture.html.lines() {
                assert!(!line.contains('_'), "{}: {line}", fixture.name);
            }
        }
    }
    // The amendments introduce no node kind: every formatting node the
    // fixtures produce is one of the kinds strict CommonMark already builds.
    let allowed = [
        SyntaxKind::Emphasis,
        SyntaxKind::Strong,
        SyntaxKind::Link,
        SyntaxKind::Image,
        SyntaxKind::CodeSpan,
        SyntaxKind::InlineHtml,
        SyntaxKind::CharacterReference,
    ];
    for fixture in fixtures() {
        let tree = SyntaxTree::parse(&fixture.markdown, cjk_friendly());
        for content in inline_support::inline_contents(&tree.root()) {
            for node in tree.inline(&fixture.markdown, &content).child_nodes() {
                assert!(
                    allowed.contains(&node.kind()),
                    "{}: unexpected {:?}",
                    fixture.name,
                    node.kind()
                );
            }
        }
    }
}
