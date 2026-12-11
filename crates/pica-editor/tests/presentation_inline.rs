//! Block presentation: inline styles, links, breaks and multi-byte text.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod presentation_common;

use presentation_common::check;

#[test]
fn every_inline_style() {
    check(
        "***a*** `c` ~~s~~ ^up^ ~sub~ $m$ <b> &amp;",
        &[
            "- | Paragraph | STRONG|EMPHASIS:\"a\" _:\" \" CODE:\"c\" _:\" \" STRIKETHROUGH:\"s\" _:\" \" SUPERSCRIPT:\"up\" _:\" \" SUBSCRIPT:\"sub\" _:\" \" MATH|SYNTAX:\"$\" MATH:\"m\" MATH|SYNTAX:\"$\" _:\" \" HTML:\"<b>\" _:\" &amp;\"",
        ],
        &[
            "- | Paragraph | EMPHASIS|SYNTAX:\"*\" STRONG|EMPHASIS|SYNTAX:\"**\" STRONG|EMPHASIS:\"a\" STRONG|EMPHASIS|SYNTAX:\"**\" EMPHASIS|SYNTAX:\"*\" _:\" \" CODE|SYNTAX:\"`\" CODE:\"c\" CODE|SYNTAX:\"`\" _:\" \" STRIKETHROUGH|SYNTAX:\"~~\" STRIKETHROUGH:\"s\" STRIKETHROUGH|SYNTAX:\"~~\" _:\" \" SUPERSCRIPT|SYNTAX:\"^\" SUPERSCRIPT:\"up\" SUPERSCRIPT|SYNTAX:\"^\" _:\" \" SUBSCRIPT|SYNTAX:\"~\" SUBSCRIPT:\"sub\" SUBSCRIPT|SYNTAX:\"~\" _:\" \" MATH|SYNTAX:\"$\" MATH:\"m\" MATH|SYNTAX:\"$\" _:\" \" HTML:\"<b>\" _:\" &amp;\"",
        ],
    );
}

#[test]
fn nested_emphasis_in_strong() {
    check(
        "a **b _c_ d** e",
        &["- | Paragraph | _:\"a \" STRONG:\"b \" STRONG|EMPHASIS:\"c\" STRONG:\" d\" _:\" e\""],
        &[
            "- | Paragraph | _:\"a \" STRONG|SYNTAX:\"**\" STRONG:\"b \" STRONG|EMPHASIS|SYNTAX:\"_\" STRONG|EMPHASIS:\"c\" STRONG|EMPHASIS|SYNTAX:\"_\" STRONG:\" d\" STRONG|SYNTAX:\"**\" _:\" e\"",
        ],
    );
}

#[test]
fn links_images_and_references() {
    check(
        "[l](/u\\)x \"t\") ![i **b**](</p q>) [r][a] [c][] [s] [u][nope]\n\n[a]: /ref\\_x\n[c]: /cc\n[s]: <> \"t\"",
        &[
            "- | Paragraph | LINK:\"l\"->/u)x _:\" \" IMAGE:\"i \"->/p q STRONG|IMAGE:\"b\"->/p q _:\" \" LINK:\"r\"->/ref_x _:\" \" LINK:\"c\"->/cc _:\" \" LINK:\"s\"-> _:\" [u][nope]\"",
            "- | Blank",
            "- | Definition | _:\"[a]: \" _:\"/ref\\\\_x\"",
            "- | Definition | _:\"[c]: \" _:\"/cc\"",
            "- | Definition | _:\"[s]: \" _:\"<>\" _:\" \" _:\"\\\"t\\\"\"",
        ],
        &[
            "- | Paragraph | LINK|SYNTAX:\"[\"->/u)x LINK:\"l\"->/u)x LINK|SYNTAX:\"](\"->/u)x LINK|SYNTAX:\"/u\\\\)x\"->/u)x LINK|SYNTAX:\" \"->/u)x LINK|SYNTAX:\"\\\"t\\\"\"->/u)x LINK|SYNTAX:\")\"->/u)x _:\" \" IMAGE|SYNTAX:\"![\"->/p q IMAGE:\"i \"->/p q STRONG|IMAGE|SYNTAX:\"**\"->/p q STRONG|IMAGE:\"b\"->/p q STRONG|IMAGE|SYNTAX:\"**\"->/p q IMAGE|SYNTAX:\"](\"->/p q IMAGE|SYNTAX:\"</p q>\"->/p q IMAGE|SYNTAX:\")\"->/p q _:\" \" LINK|SYNTAX:\"[\"->/ref_x LINK:\"r\"->/ref_x LINK|SYNTAX:\"][a]\"->/ref_x _:\" \" LINK|SYNTAX:\"[\"->/cc LINK:\"c\"->/cc LINK|SYNTAX:\"][]\"->/cc _:\" \" LINK|SYNTAX:\"[\"-> LINK:\"s\"-> LINK|SYNTAX:\"]\"-> _:\" [u][nope]\"",
            "- | Blank",
            "- | Definition | _:\"[a]: \" _:\"/ref\\\\_x\"",
            "- | Definition | _:\"[c]: \" _:\"/cc\"",
            "- | Definition | _:\"[s]: \" _:\"<>\" _:\" \" _:\"\\\"t\\\"\"",
        ],
    );
}

#[test]
fn autolinks() {
    check(
        "<http://x.y> http://z.com www.w.org <me@e.org>",
        &[
            "- | Paragraph | LINK|SYNTAX:\"<\"->http://x.y LINK:\"http://x.y\"->http://x.y LINK|SYNTAX:\">\"->http://x.y _:\" \" LINK:\"http://z.com\"->http://z.com _:\" \" LINK:\"www.w.org\"->http://www.w.org _:\" \" LINK|SYNTAX:\"<\"->mailto:me@e.org LINK:\"me@e.org\"->mailto:me@e.org LINK|SYNTAX:\">\"->mailto:me@e.org",
        ],
        &[
            "- | Paragraph | LINK|SYNTAX:\"<\"->http://x.y LINK:\"http://x.y\"->http://x.y LINK|SYNTAX:\">\"->http://x.y _:\" \" LINK:\"http://z.com\"->http://z.com _:\" \" LINK:\"www.w.org\"->http://www.w.org _:\" \" LINK|SYNTAX:\"<\"->mailto:me@e.org LINK:\"me@e.org\"->mailto:me@e.org LINK|SYNTAX:\">\"->mailto:me@e.org",
        ],
    );
}

#[test]
fn footnote_reference() {
    check(
        "a[^1] b\n\n[^1]: x",
        &[
            "- | Paragraph | _:\"a\" FOOTNOTE_REF:\"[^1]\" _:\" b\"",
            "- | Blank",
            "F:1^ | Paragraph | SYNTAX:\"[^1]: \" _:\"x\"",
        ],
        &[
            "- | Paragraph | _:\"a\" FOOTNOTE_REF:\"[^1]\" _:\" b\"",
            "- | Blank",
            "F:1^ | Paragraph | SYNTAX:\"[^1]: \" _:\"x\"",
        ],
    );
}

#[test]
fn adjacent_footnote_references_stay_separate_runs() {
    check(
        "正文[^a][^b][^a]尾\r\n\r\n[^a]: 一 😀\r\n[^b]: 二",
        &[
            "- | Paragraph | _:\"正文\" FOOTNOTE_REF:\"[^a]\" FOOTNOTE_REF:\"[^b]\" FOOTNOTE_REF:\"[^a]\" _:\"尾\"",
            "- | Blank",
            "F:a^ | Paragraph | SYNTAX:\"[^a]: \" _:\"一 😀\"",
            "F:b^ | Paragraph | SYNTAX:\"[^b]: \" _:\"二\"",
        ],
        &[
            "- | Paragraph | _:\"正文\" FOOTNOTE_REF:\"[^a]\" FOOTNOTE_REF:\"[^b]\" FOOTNOTE_REF:\"[^a]\" _:\"尾\"",
            "- | Blank",
            "F:a^ | Paragraph | SYNTAX:\"[^a]: \" _:\"一 😀\"",
            "F:b^ | Paragraph | SYNTAX:\"[^b]: \" _:\"二\"",
        ],
    );
}

#[test]
fn hard_and_soft_breaks() {
    check(
        "a\\\nb  \nc\nd",
        &[
            "- | Paragraph | _:\"a\" SYNTAX|HARD_BREAK:\"\\\\\" HARD_BREAK:\"\\n\" _:\"b\" HARD_BREAK:\"  \" HARD_BREAK:\"\\n\" _:\"c\" _:\"\\n\" _:\"d\"",
        ],
        &[
            "- | Paragraph | _:\"a\" SYNTAX|HARD_BREAK:\"\\\\\" HARD_BREAK:\"\\n\" _:\"b\" HARD_BREAK:\"  \" HARD_BREAK:\"\\n\" _:\"c\" _:\"\\n\" _:\"d\"",
        ],
    );
}

#[test]
fn escapes_and_character_references() {
    check(
        "a \\* b \\\\ &#35; c",
        &["- | Paragraph | _:\"a \" _:\"* b \" _:\"\\\\ &#35; c\""],
        &["- | Paragraph | _:\"a \" SYNTAX:\"\\\\\" _:\"* b \" SYNTAX:\"\\\\\" _:\"\\\\ &#35; c\""],
    );
}

#[test]
fn cjk_and_emoji_inline() {
    check(
        "中文 **粗体 😀** `码😀` [链接😀](/中)",
        &[
            "- | Paragraph | _:\"中文 \" STRONG:\"粗体 😀\" _:\" \" CODE:\"码😀\" _:\" \" LINK:\"链接😀\"->/中",
        ],
        &[
            "- | Paragraph | _:\"中文 \" STRONG|SYNTAX:\"**\" STRONG:\"粗体 😀\" STRONG|SYNTAX:\"**\" _:\" \" CODE|SYNTAX:\"`\" CODE:\"码😀\" CODE|SYNTAX:\"`\" _:\" \" LINK|SYNTAX:\"[\"->/中 LINK:\"链接😀\"->/中 LINK|SYNTAX:\"](\"->/中 LINK|SYNTAX:\"/中\"->/中 LINK|SYNTAX:\")\"->/中",
        ],
    );
}

#[test]
fn crlf_breaks() {
    check(
        "a  \r\nb\r\nc",
        &[
            "- | Paragraph | _:\"a\" HARD_BREAK:\"  \" HARD_BREAK:\"\\r\\n\" _:\"b\" _:\"\\r\\n\" _:\"c\"",
        ],
        &[
            "- | Paragraph | _:\"a\" HARD_BREAK:\"  \" HARD_BREAK:\"\\r\\n\" _:\"b\" _:\"\\r\\n\" _:\"c\"",
        ],
    );
}

#[test]
fn adjacent_links() {
    check(
        "[l](/u) [m](/v)",
        &["- | Paragraph | LINK:\"l\"->/u _:\" \" LINK:\"m\"->/v"],
        &[
            "- | Paragraph | LINK|SYNTAX:\"[\"->/u LINK:\"l\"->/u LINK|SYNTAX:\"](\"->/u LINK|SYNTAX:\"/u\"->/u LINK|SYNTAX:\")\"->/u _:\" \" LINK|SYNTAX:\"[\"->/v LINK:\"m\"->/v LINK|SYNTAX:\"](\"->/v LINK|SYNTAX:\"/v\"->/v LINK|SYNTAX:\")\"->/v",
        ],
    );
}

#[test]
fn image_only() {
    check(
        "![alt](/img)",
        &["- | Paragraph | IMAGE:\"alt\"->/img"],
        &[
            "- | Paragraph | IMAGE|SYNTAX:\"![\"->/img IMAGE:\"alt\"->/img IMAGE|SYNTAX:\"](\"->/img IMAGE|SYNTAX:\"/img\"->/img IMAGE|SYNTAX:\")\"->/img",
        ],
    );
}

#[test]
fn unclosed_delimiters_stay_text() {
    check(
        "**a *b\n",
        &["- | Paragraph | _:\"**a *b\""],
        &["- | Paragraph | _:\"**a *b\""],
    );
}
