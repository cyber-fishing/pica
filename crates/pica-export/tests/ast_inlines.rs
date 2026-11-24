//! Inline mapping of the Pandoc AST export.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use pica_export::RawHtmlPolicy;
use serde_json::{Value, json};
use support::{attr0, blocks, convert_with, note, para, s, soft, sp};

/// The inlines of a single paragraph.
fn inlines(markdown: &str) -> Value {
    let got = blocks(markdown);
    assert_eq!(got.as_array().map(Vec::len), Some(1), "{got}");
    got[0]["c"].clone()
}

fn link(url: &str, title: &str, text: Vec<Value>) -> Value {
    json!({"t": "Link", "c": [attr0(), text, [url, title]]})
}

#[test]
fn text_is_split_into_str_and_space_with_unicode_intact() {
    assert_eq!(
        inlines("中文 🙂 e\u{301}  x\n"),
        json!([s("中文"), sp(), s("🙂"), sp(), s("e\u{301}"), sp(), s("x")])
    );
}

#[test]
fn breaks_emphasis_strong_strikeout_super_and_subscript() {
    assert_eq!(
        inlines("a  \nb\\\nc\n*e* **s** ~~d~~ x^2^ H~2~O\n"),
        json!([
            s("a"),
            {"t": "LineBreak"},
            s("b"),
            {"t": "LineBreak"},
            s("c"),
            soft(),
            {"t": "Emph", "c": [s("e")]},
            sp(),
            {"t": "Strong", "c": [s("s")]},
            sp(),
            {"t": "Strikeout", "c": [s("d")]},
            sp(),
            s("x"),
            {"t": "Superscript", "c": [s("2")]},
            sp(),
            s("H"),
            {"t": "Subscript", "c": [s("2")]},
            s("O"),
        ])
    );
}

#[test]
fn code_and_inline_math() {
    assert_eq!(
        inlines("`a  b` and $x_中$\n"),
        json!([
            {"t": "Code", "c": [attr0(), "a  b"]},
            sp(),
            s("and"),
            sp(),
            {"t": "Math", "c": [{"t": "InlineMath"}, "x_中"]},
        ])
    );
}

#[test]
fn inline_links_images_and_titles() {
    assert_eq!(
        inlines("[中](/u \"T 🙂\") ![alt *x*](i.png 'ti')\n"),
        json!([
            link("/u", "T 🙂", vec![s("中")]),
            sp(),
            {"t": "Image", "c": [attr0(), [s("alt"), sp(), {"t": "Emph", "c": [s("x")]}], ["i.png", "ti"]]},
        ])
    );
}

#[test]
fn reference_links_and_images_are_resolved() {
    let md = "[full][Ref] [collapsed][] [short] ![img][pic] [missing][nope]\n\n\
              [ref]: /full \"Full\"\n[collapsed]: <a b> 'C'\n[short]: /s\n[pic]: p.png\n";
    assert_eq!(
        inlines(md),
        json!([
            link("/full", "Full", vec![s("full")]),
            sp(),
            link("a b", "C", vec![s("collapsed")]),
            sp(),
            link("/s", "", vec![s("short")]),
            sp(),
            {"t": "Image", "c": [attr0(), [s("img")], ["p.png", ""]]},
            sp(),
            s("[missing][nope]"),
        ])
    );
}

#[test]
fn autolinks() {
    assert_eq!(
        inlines("<https://x.org/a> <me@x.org> www.x.org\n"),
        json!([
            {"t": "Link", "c": [["", ["uri"], []], [s("https://x.org/a")], ["https://x.org/a", ""]]},
            sp(),
            {"t": "Link", "c": [["", ["email"], []], [s("me@x.org")], ["mailto:me@x.org", ""]]},
            sp(),
            {"t": "Link", "c": [["", ["uri"], []], [s("www.x.org")], ["http://www.x.org", ""]]},
        ])
    );
}

#[test]
fn escapes_and_character_references_are_decoded() {
    assert_eq!(
        inlines("\\*a\\* &amp; &lt;b&gt; &#35; &#x4E2D; &copy; &bogus;\n"),
        json!([
            s("*a*"),
            sp(),
            s("&"),
            sp(),
            s("<b>"),
            sp(),
            s("#"),
            sp(),
            s("中"),
            sp(),
            s("©"),
            sp(),
            s("&bogus;")
        ])
    );
    assert_eq!(
        inlines("[x](/a\\_b&amp;c \"t\\\"q&quot;\")\n"),
        json!([link("/a_b&c", "t\"q\"", vec![s("x")])])
    );
}

#[test]
fn unsafe_url_schemes_are_blanked() {
    let md = "[a](javascript:alert(1)) [b](JaVaScRiPt:x) [c](vbscript:x) [d](file:///etc/passwd) \
              [e](data:text/html;base64,AAAA) [f](<java\tscript:x>) [g](https://ok.org) [h](/rel:colon)\n";
    let got = inlines(md);
    let urls: Vec<&str> = got
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["t"] == "Link")
        .map(|v| v["c"][2][0].as_str().unwrap())
        .collect();
    assert_eq!(
        urls,
        ["", "", "", "", "", "", "https://ok.org", "/rel:colon"]
    );
}

#[test]
fn data_images_become_alt_text_and_data_links_are_blanked() {
    // Changed: `data:image/...` images used to be kept; the image policy now
    // lets only relative and (opt-in) http(s) images reach pandoc.
    let got = inlines(
        "![i](data:image/png;base64,AAAA) ![j](data:text/html,x) [k](data:image/png;base64,AAAA)\n",
    );
    assert_eq!(got[0], s("i"));
    assert_eq!(got[2], s("j"));
    assert_eq!(got[4]["t"], "Link");
    assert_eq!(got[4]["c"][2][0], "");
}

#[test]
fn inline_html_follows_the_policy() {
    let md = "a <b onclick=\"x()\">b</b> <script>alert(1)</script>\n";
    let sanitized = convert_with(md, RawHtmlPolicy::Sanitize).to_string();
    assert!(sanitized.contains("RawInline"));
    assert!(!sanitized.contains("<script"));
    assert!(!sanitized.contains("onclick"));
    let dropped = convert_with(md, RawHtmlPolicy::Drop);
    assert!(!dropped.to_string().contains("RawInline"));
    assert_eq!(
        dropped["blocks"][0]["c"][0],
        s("a"),
        "text around dropped HTML stays"
    );
}

#[test]
fn footnotes_are_embedded_as_notes() {
    assert_eq!(
        blocks("a[^1] b\n\n[^1]: Note 中\n"),
        json!([para(vec![
            s("a"),
            note(vec![para(vec![s("Note"), sp(), s("中")])]),
            sp(),
            s("b"),
        ])])
    );
}

#[test]
fn a_footnote_shared_by_two_references_is_embedded_twice() {
    let got = blocks("x[^a] y[^a]\n\n[^a]: Same\n");
    let note = json!({"t": "Note", "c": [para(vec![s("Same")])]});
    assert_eq!(
        got,
        json!([para(vec![s("x"), note.clone(), sp(), s("y"), note])])
    );
}

#[test]
fn footnote_references_inside_notes_become_markers() {
    let got = blocks("a[^1]\n\n[^1]: one[^2]\n[^2]: two\n");
    assert_eq!(
        got,
        json!([para(vec![
            s("a"),
            note(vec![para(vec![s("one"), superscript("2")])]),
        ])])
    );
}

#[test]
fn self_referencing_footnotes_terminate() {
    let got = blocks("a[^1]\n\n[^1]: loop[^1]\n");
    assert_eq!(
        got,
        json!([para(vec![
            s("a"),
            note(vec![para(vec![s("loop"), superscript("1")])]),
        ])])
    );
    // A cycle through two footnotes ends at the first reference.
    let got = blocks("a[^1]\n\n[^1]: x[^2]\n[^2]: y[^1]\n");
    assert_eq!(
        got,
        json!([para(vec![
            s("a"),
            note(vec![para(vec![s("x"), superscript("2")])]),
        ])])
    );
}

fn superscript(label: &str) -> Value {
    json!({"t": "Superscript", "c": [s(label)]})
}

#[test]
fn undefined_footnote_references_stay_literal() {
    assert_eq!(inlines("a[^zz]\n"), json!([s("a[^zz]")]));
}

#[test]
fn exponential_footnote_chains_are_bounded() {
    let mut md = String::from("start[^0]\n\n");
    for i in 0..40 {
        md.push_str(&format!("[^{i}]: a[^{n}] b[^{n}]\n", n = i + 1));
    }
    md.push_str("[^40]: end\n");
    let started = std::time::Instant::now();
    let doc = convert_with(&md, RawHtmlPolicy::Sanitize);
    assert!(doc["blocks"].is_array());
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
}

#[test]
fn every_html5_named_entity_decodes() {
    assert_eq!(
        inlines("&hearts; &CounterClockwiseContourIntegral; &ngE; &bogus;\n"),
        json!([
            s("\u{2665}"),
            sp(),
            s("\u{2233}"),
            sp(),
            s("\u{2267}\u{338}"),
            sp(),
            s("&bogus;")
        ])
    );
    assert_eq!(
        inlines("[x](/a&hearts;b \"&hearts;\")\n"),
        json!([link("/a\u{2665}b", "\u{2665}", vec![s("x")])])
    );
}
