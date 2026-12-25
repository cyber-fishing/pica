//! `insert_link` and `paste`.

use crate::commands_support::{check, check_none, commit_and_check_undo, open};
use pica_buffer::UndoPolicy;
use pica_editor::commands::{insert_link, insert_link_template, paste, paste_html};
use pica_editor::{DocumentSession, PaneState};

type Tx = Option<pica_buffer::Transaction>;

fn link(url: &'static str) -> impl Fn(&DocumentSession, &PaneState) -> Tx {
    move |session, pane| insert_link(session, pane, url)
}

fn pasting(text: &'static str) -> impl Fn(&DocumentSession, &PaneState) -> Tx {
    move |session, pane| paste(session, pane, text)
}

#[test]
fn a_selection_becomes_link_text() {
    check("a «b» c", "a [«b»](https://x.y) c", link("https://x.y"));
    check("a |b", "a [|](https://x.y)b", link("https://x.y"));
    check("a |", "a [|](https://x.y)", link("https://x.y"));
    check("# «T»", "# [«T»](https://x.y)", link("https://x.y"));
    check(
        "> - «你好 🙂»",
        "> - [«你好 🙂»](https://x.y)",
        link("https://x.y"),
    );
    check("«a\nb»", "[«a\nb»](https://x.y)", link("https://x.y"));
    check("«![a](i.png)»", "[«![a](i.png)»](u)", link("u"));
    check("x «y `z` w»", "x [«y `z` w»](u)", link("u"));
    check("«`a`»", "[«`a`»](u)", link("u"));
    check("«a\\]b»", "[«a\\]b»](u)", link("u"));
    check("«[a]»", "[«[a]»](u)", link("u"));
}

#[test]
fn destinations_are_escaped() {
    check("«b»", "[«b»](<a b.md>)", link("a b.md"));
    check("«b»", "[«b»](https://x/a(b))", link("https://x/a(b)"));
    check("«b»", "[«b»](<https://x/a(b>)", link("https://x/a(b"));
    check("«b»", "[«b»](<https://x/a)b>)", link("https://x/a)b"));
    check("«b»", "[«b»](<a\\<b\\>c.md>)", link("a<b>c.md"));
    check("«b»", "[«b»](a\\\\b)", link("a\\b"));
    check("«b»", "[«b»](https://x.y/你好)", link("https://x.y/你好"));
    check("«b»", "[«b»](https://x.y)", link("  https://x.y  "));
}

#[test]
fn only_allowlisted_or_relative_urls_are_accepted() {
    for url in [
        "https://x.y",
        "HTTP://x.y",
        "mailto:a@b.c",
        "tel:+123",
        "docs/a.md",
        "./a.md",
        "../a",
        "#section",
        "a.md#x",
        "/abs/path",
        "?q=1",
    ] {
        let editor = open("«b»", false);
        assert!(
            insert_link(&editor.session, editor.pane_state(), url).is_some(),
            "{url}"
        );
    }
    for url in [
        "javascript:alert(1)",
        "JaVaScRiPt:x",
        "data:text/html,x",
        "file:///etc/passwd",
        "ftp://x",
        "vbscript:x",
        "C:\\dir",
        "",
        "   ",
        "a\nb",
        "a\tb",
        "x\u{0}y",
    ] {
        let editor = open("«b»", false);
        assert!(
            insert_link(&editor.session, editor.pane_state(), url).is_none(),
            "{url:?}"
        );
    }
}

#[test]
fn links_are_refused_where_they_would_break() {
    let l = link("u");
    check_none("«a\n\nb»", &l);
    check_none("a|b|c", &l);
    check_none("[«a»](x)", &l);
    check_none("[a|](x)", &l);
    check_none("«[a](x)»", &l);
    check_none("«a [b](x) c»", &l);
    check_none("«a [b»](x)", &l);
    check_none("`«a»`", &l);
    check_none("«x `y» z`", &l);
    check_none("$«a»$", &l);
    check_none("<https://x.y/«z»>", &l);
    check_none("«a]b»", &l);
    check_none("«[a»", &l);
    check_none("```\n«x»\n```\n", &l);
    check_none("```\n|\n```\n", &l);
    check_none("    «x»\n", &l);
    check_none("    indented|\n", &l);
    check_none("$$\n«x»\n$$\n", &l);
    check_none("$$\n|\n$$\n", &l);
    check_none("`a|b`", &l);
    check_none("$a|b$", &l);
    check_none("\\(a|b\\)", &l);
    check_none("---\ntitle: «x»\n---\n", &l);
    check_none("<div>\n«x»\n</div>\n", &l);
    check_none("a [^|1] b\n\n[^1]: note\n", &l);
    check_none("a [[term:|foo]] b", &l);
    check_none("«a» ⟦b⟧", &l);
}

#[test]
fn insert_link_template_wraps_or_inserts_safely_and_guards_literal_contexts() {
    check("a «b» c", "a [b](|) c", insert_link_template);
    check("a «你好 🙂» c", "a [你好 🙂](|) c", insert_link_template);
    check("a |b", "a [|]()b", insert_link_template);
    check("|", "[|]()", insert_link_template);
    check("a\n\n|\n\nb", "a\n\n[|]()\n\nb", insert_link_template);
    check("- |", "- [|]()", insert_link_template);
    check("> |", "> [|]()", insert_link_template);

    // Same CST safety guards as `insert_link`: refuses code blocks, indented
    // code, math blocks, inline code, inline math, existing links, autolinks,
    // HTML blocks, frontmatter, footnote/term refs, and IME composition.
    check_none("```\n«x»\n```\n", insert_link_template);
    check_none("```\n|\n```\n", insert_link_template);
    check_none("    «x»\n", insert_link_template);
    check_none("    code|\n", insert_link_template);
    check_none("$$\n«x»\n$$\n", insert_link_template);
    check_none("$$\n|\n$$\n", insert_link_template);
    check_none("`a|b`", insert_link_template);
    check_none("`«a»`", insert_link_template);
    check_none("$a|b$", insert_link_template);
    check_none("$«a»$", insert_link_template);
    check_none("[a|](x)", insert_link_template);
    check_none("[«a»](x)", insert_link_template);
    check_none("<https://x.y/|z>", insert_link_template);
    check_none("---\ntitle: «x»\n---\n", insert_link_template);
    check_none("<div>\n«x»\n</div>\n", insert_link_template);
    check_none("a [^|1] b\n\n[^1]: note\n", insert_link_template);
    check_none("a [[term:|foo]] b", insert_link_template);
    check_none("«a» ⟦b⟧", insert_link_template);
}

#[test]
fn paste_inserts_text_with_the_lines_ending() {
    check("a|b", "aXY|b", pasting("XY"));
    check("a|", "ax\ny\nz\nw|", pasting("x\ny\r\nz\rw"));
    check("a|b|c", "aX|bX|c", pasting("X"));
    check("a«b»c", "aX|c", pasting("X"));
    check("- a|", "- a你好\n  🙂|", pasting("你好\r\n🙂"));
    check("> a|", "> a\n>\n> |", pasting("\n\n"));
    check_none("a|", pasting(""));
}

#[test]
fn pasting_a_url_over_a_selection_makes_a_link() {
    check("a «b» c", "a [«b»](https://x.y) c", pasting("https://x.y"));
    check(
        "a «b» c",
        "a [«b»](https://x.y/z?q=1) c",
        pasting("https://x.y/z?q=1\n"),
    );
    check("«b»", "[«b»](mailto:a@b.c)", pasting("mailto:a@b.c"));
    check(
        "«你好»",
        "[«你好»](https://x.y/你好)",
        pasting("https://x.y/你好"),
    );
}

#[test]
fn pasting_other_text_replaces_the_selection() {
    check("a «b» c", "a javascript:x| c", pasting("javascript:x"));
    check("a «b» c", "a https://x.y z| c", pasting("https://x.y z"));
    check("a «b» c", "a docs/a.md| c", pasting("docs/a.md"));
    check("a |b", "a https://x.y|b", pasting("https://x.y"));
    check(
        "a|b|c",
        "ahttps://x.y|bhttps://x.y|c",
        pasting("https://x.y"),
    );
    // The link does not apply inside a code span, so the text is pasted.
    check("`a «b» c`", "`a https://x.y| c`", pasting("https://x.y"));
}

#[test]
fn paste_and_link_start_a_new_undo_step_and_freeze_during_composition() {
    let editor = open("a «b»", false);
    let transaction = paste(&editor.session, editor.pane_state(), "https://x.y").unwrap();
    assert_eq!(transaction.undo_policy, UndoPolicy::Boundary);
    check_none("a ⟦b⟧|", pasting("x"));
    check_none("a «b»⟦c⟧", pasting("https://x.y"));
    let mut editor = open("«b»", true);
    let transaction = insert_link(&editor.session, editor.pane_state(), "u").unwrap();
    commit_and_check_undo(&mut editor, &transaction);
}

#[test]
fn html_paste_preserves_crlf_cjk_and_emoji_in_one_undo_step() {
    let mut editor = open("前缀|", true);
    let transaction = paste_html(
        &editor.session,
        editor.pane_state(),
        "<p>你好🙂</p><p>第二段</p>",
    )
    .unwrap()
    .unwrap();
    assert_eq!(transaction.undo_policy, UndoPolicy::Boundary);
    commit_and_check_undo(&mut editor, &transaction);
    assert_eq!(
        editor.session.text().to_string(),
        "前缀你好🙂\r\n\r\n第二段"
    );
    assert_eq!(editor.render(), "前缀你好🙂\r\n\r\n第二段|");
}

#[test]
fn html_paste_keeps_literal_brackets_and_converts_math_and_scripts() {
    for (html, expected) in [
        ("<p>[Bug] crash on start</p>", "\\[Bug\\] crash on start"),
        ("<p>Rust is fast.[1]</p>", "Rust is fast.\\[1\\]"),
        ("<p>use a[0] and b[i]</p>", "use a\\[0\\] and b\\[i\\]"),
        (
            "<table><thead><tr><th>k</th></tr></thead><tbody><tr><td>a[0]</td></tr></tbody></table>",
            "| k |\n| --- |\n| a\\[0\\] |",
        ),
        (
            r#"<p><span class="katex"><annotation encoding="application/x-tex">E = mc^2</annotation></span></p>"#,
            "$E = mc^2$",
        ),
        (
            r"<p>inline \(x_1 + x_2\) math</p>",
            "inline $x_1 + x_2$ math",
        ),
        (
            "<p>10<sup>6</sup> and H<sub>2</sub>O</p>",
            "10^6^ and H~2~O",
        ),
    ] {
        let mut editor = open("|", false);
        let tx = paste_html(&editor.session, editor.pane_state(), html)
            .expect("html_paste ok")
            .expect("tx");
        commit_and_check_undo(&mut editor, &tx);
        let got = editor.session.text().to_string();
        assert_eq!(got, expected, "html={html:?}");
        assert!(
            !got.contains("$$") || html.contains("katex-display"),
            "unexpected display math for {html:?}: {got:?}"
        );
    }
}

#[test]
fn cut_and_paste_in_place_preserves_lists_and_blockquotes() {
    use pica_buffer::{BufferOffset, Selection, SelectionSet, Timestamp};
    use pica_editor::commands::paste_plain_raw;

    let cases = [
        // Unordered list: cut full items (`- banana\n- cherry\n`)
        (
            "- apple\n- banana\n- cherry\n- date\n",
            "- banana\n- cherry\n",
        ),
        // Unordered list: cut across item boundary without trailing newline
        ("- apple\n- banana\n- cherry\n", "nana\n- che"),
        // Unordered list: cut tail + full item + newline
        ("- apple\n- banana\n- cherry\n", "apple\n- banana\n"),
        // Ordered list
        ("1. one\n2. two\n3. three\n", "2. two\n3. three\n"),
        ("1. one\n2. two\n3. three\n", "ne\n2. tw"),
        // Task list
        ("- [ ] a\n- [x] b\n- [ ] c\n", "- [x] b\n"),
        ("- [ ] a\n- [x] b\n- [ ] c\n", "a\n- [x] b"),
        // Blockquote
        ("> first line\n> second line\n", "line\n> second"),
        ("> first line\n> second line\n", "> first line\n"),
    ];

    for (doc, snippet) in cases {
        let mut editor = open(doc, false);
        let start = doc.find(snippet).expect("snippet in doc");
        let end = start + snippet.len();
        let pane_id = editor.pane;
        editor
            .session
            .pane_mut(pane_id)
            .expect("pane")
            .set_selections(SelectionSet::single(Selection::new(
                BufferOffset::new(start),
                BufferOffset::new(end),
            )));
        let cut_tx =
            pica_editor::commands::backspace(&editor.session, editor.pane_state()).expect("cut tx");
        editor
            .session
            .commit(Some(pane_id), &cut_tx, None, Timestamp::from_millis(1))
            .expect("commit cut");
        let paste_tx =
            paste_plain_raw(&editor.session, editor.pane_state(), snippet).expect("paste tx");
        editor
            .session
            .commit(Some(pane_id), &paste_tx, None, Timestamp::from_millis(2))
            .expect("commit paste");
        assert_eq!(
            editor.session.text().to_string(),
            doc,
            "roundtrip failed for snippet={snippet:?} in {doc:?}"
        );
    }
}
