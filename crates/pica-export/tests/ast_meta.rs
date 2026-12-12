//! Frontmatter mapping of the Pandoc AST export.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use pica_export::{AstOptions, to_pandoc};
use pica_markdown::{DialectFlags, SyntaxTree};
use serde_json::json;
use support::{code_block, convert, word_para};

fn ms(text: &str) -> serde_json::Value {
    json!({"t": "MetaString", "c": text})
}

#[test]
fn yaml_scalars_lists_and_maps() {
    let doc = convert(
        "---\ntitle: 中文 🙂\ndraft: true\ncount: 3\nratio: 1.5\ntags: [a, b]\nauthor:\n  name: Ann\n  langs:\n    - en\n    - 中文\nnothing: ~\n---\nbody\n",
    );
    assert_eq!(
        doc["meta"],
        json!({
            "title": ms("中文 🙂"),
            "draft": {"t": "MetaBool", "c": true},
            "count": ms("3"),
            "ratio": ms("1.5"),
            "tags": {"t": "MetaList", "c": [ms("a"), ms("b")]},
            "author": {"t": "MetaMap", "c": {
                "name": ms("Ann"),
                "langs": {"t": "MetaList", "c": [ms("en"), ms("中文")]},
            }},
            "nothing": ms(""),
        })
    );
    assert_eq!(doc["blocks"], json!([word_para("body")]));
}

#[test]
fn toml_scalars_lists_and_maps() {
    let doc = convert(
        "+++\ntitle = \"T\"\ndraft = false\ncount = 7\ntags = [\"x\", \"y\"]\n[author]\nname = \"中\"\n+++\nbody\r\n",
    );
    assert_eq!(
        doc["meta"],
        json!({
            "title": ms("T"),
            "draft": {"t": "MetaBool", "c": false},
            "count": ms("7"),
            "tags": {"t": "MetaList", "c": [ms("x"), ms("y")]},
            "author": {"t": "MetaMap", "c": {"name": ms("中")}},
        })
    );
    assert_eq!(doc["blocks"], json!([word_para("body")]));
}

#[test]
fn crlf_frontmatter_parses() {
    let doc = convert("---\r\ntitle: Win\r\n---\r\ntext\r\n");
    assert_eq!(doc["meta"], json!({"title": ms("Win")}));
}

#[test]
fn yaml_metadata_keeps_scalar_key_spelling_and_omits_complex_keys() {
    let doc = convert("---\ntrue: bool\n3.50: real\n7: integer\n[a, b]: complex\n---\n");
    assert_eq!(
        doc["meta"],
        json!({"true": ms("bool"), "3.50": ms("real"), "7": ms("integer")})
    );
}

#[test]
fn toml_metadata_formats_dates_and_floats_as_strings() {
    let doc = convert("+++\npublished = 2026-11-30\nratio = 1.50\n+++\n");
    assert_eq!(
        doc["meta"],
        json!({"published": ms("2026-11-30"), "ratio": ms("1.5")})
    );
}

#[test]
fn title_accessor_reads_plain_string_titles() {
    let md = "---\ntitle: Hello\n---\n";
    let tree = SyntaxTree::parse(md, DialectFlags::pica());
    let doc = to_pandoc(&tree, md, &AstOptions::default());
    assert_eq!(doc.title(), Some("Hello"));
    let md = "---\ntitle: [a]\n---\n";
    let tree = SyntaxTree::parse(md, DialectFlags::pica());
    assert_eq!(to_pandoc(&tree, md, &AstOptions::default()).title(), None);
    let md = "no meta\n";
    let tree = SyntaxTree::parse(md, DialectFlags::pica());
    assert_eq!(to_pandoc(&tree, md, &AstOptions::default()).title(), None);
}

#[test]
fn invalid_yaml_is_kept_as_a_frontmatter_code_block() {
    let md = "---\nkey: [unclosed\n  : :\n---\nbody\n";
    let doc = convert(md);
    assert_eq!(doc["meta"], json!({}));
    assert_eq!(
        doc["blocks"],
        json!([
            code_block(&["frontmatter"], "---\nkey: [unclosed\n  : :\n---"),
            word_para("body")
        ])
    );
}

#[test]
fn non_mapping_yaml_is_kept_as_a_code_block() {
    let doc = convert("---\n- a\n- b\n---\n");
    assert_eq!(doc["meta"], json!({}));
    assert_eq!(
        doc["blocks"],
        json!([code_block(&["frontmatter"], "---\n- a\n- b\n---")])
    );
}

#[test]
fn invalid_toml_is_kept_as_a_code_block() {
    let doc = convert("+++\nnot toml\n+++\n");
    assert_eq!(doc["meta"], json!({}));
    assert_eq!(
        doc["blocks"],
        json!([code_block(&["frontmatter"], "+++\nnot toml\n+++")])
    );
}

#[test]
fn unclosed_frontmatter_is_kept_as_a_code_block() {
    let doc = convert("---\ntitle: x\nstill going\n");
    assert_eq!(doc["meta"], json!({}));
    assert_eq!(
        doc["blocks"],
        json!([
            code_block(&["frontmatter"], "---\ntitle: x"),
            {
                "t": "Para",
                "c": [
                    {"t": "Str", "c": "still"},
                    {"t": "Space"},
                    {"t": "Str", "c": "going"}
                ]
            }
        ])
    );
}

#[test]
fn empty_frontmatter_gives_empty_meta_and_no_block() {
    let doc = convert("---\n---\nbody\n");
    assert_eq!(doc["meta"], json!({}));
    assert_eq!(doc["blocks"], json!([word_para("body")]));
}

#[test]
fn deeply_nested_yaml_does_not_overflow() {
    let body = format!("{}1{}", "[".repeat(5000), "]".repeat(5000));
    let doc = convert(&format!("---\nk: {body}\n---\n"));
    assert!(doc["meta"].is_object());
}
