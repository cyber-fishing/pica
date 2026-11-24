//! The AST builder as the gate for images and footnote output size.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use pica_export::{AstOptions, ImagePolicy, to_pandoc};
use pica_markdown::{DialectFlags, SyntaxTree};
use serde_json::Value;

fn convert_with(markdown: &str, options: &AstOptions) -> Value {
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    to_pandoc(&tree, markdown, options).as_value().clone()
}

/// Every `Image` URL in the document.
fn image_urls(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if map.get("t").and_then(Value::as_str) == Some("Image") {
                if let Some(url) = value["c"][2][0].as_str() {
                    out.push(url.to_owned());
                }
            }
            map.values().for_each(|child| image_urls(child, out));
        }
        Value::Array(items) => items.iter().for_each(|child| image_urls(child, out)),
        _ => {}
    }
}

fn images(markdown: &str, policy: ImagePolicy) -> Vec<String> {
    let options = AstOptions {
        images: policy,
        ..AstOptions::default()
    };
    let mut out = Vec::new();
    image_urls(&convert_with(markdown, &options), &mut out);
    out
}

#[test]
fn local_only_keeps_contained_relative_images() {
    let md = "![a](a/../b.png) ![b](图片/封面.png) ![c](<my dir/x y.png>)\n";
    assert_eq!(
        images(md, ImagePolicy::LocalOnly),
        ["a/../b.png", "图片/封面.png", "my dir/x y.png"]
    );
}

#[test]
fn hostile_images_become_alt_text() {
    let md = "![a](/abs/secret.txt) ![b](../../etc/hosts) ![c](http://127.0.0.1:9/x.png) \
              ![d](%2e%2e/x.png) ![e](file:///etc/hosts)\n";
    assert_eq!(images(md, ImagePolicy::LocalOnly), Vec::<String>::new());
    let doc = convert_with(md, &AstOptions::default());
    let text = doc.to_string();
    assert!(!text.contains("\"Image\""), "{text}");
    assert_eq!(doc["blocks"][0]["c"][0]["c"], "a");
    assert_eq!(doc["blocks"][0]["c"][2]["c"], "b");
}

#[test]
fn remote_images_need_the_opt_in() {
    let md = "![a](https://h.example/x.png) ![b](ftp://h/x.png) ![c](../x.png)\n";
    assert!(images(md, ImagePolicy::LocalOnly).is_empty());
    assert_eq!(
        images(md, ImagePolicy::AllowRemote),
        ["https://h.example/x.png"]
    );
}

#[test]
fn reference_images_follow_the_policy_too() {
    let md = "![a][r] ![b][s]\n\n[r]: ../../x.png\n[s]: ok.png\n";
    assert_eq!(images(md, ImagePolicy::LocalOnly), ["ok.png"]);
}

/// `k` references to a note that holds `k` references to a big note.
fn blow_up(k: usize) -> String {
    let mut md = String::new();
    for _ in 0..k {
        md.push_str("x[^a] ");
    }
    md.push_str("\n\n[^a]:");
    for _ in 0..k {
        md.push_str(" y[^b]");
    }
    md.push_str("\n[^b]: ");
    md.push_str(&"big ".repeat(2_000));
    md.push('\n');
    md
}

#[test]
fn footnote_blow_up_is_linear() {
    let started = Instant::now();
    let doc = convert_with(&blow_up(100), &AstOptions::default());
    assert!(started.elapsed() < Duration::from_secs(5));
    // The big note is never expanded, only the small one 100 times.
    assert!(
        doc.to_string().len() < 2_000_000,
        "{}",
        doc.to_string().len()
    );
}

#[test]
fn notes_beyond_the_byte_budget_become_markers() {
    let md = "a[^1] b[^1] c[^1]\n\n[^1]: Some note text here\n";
    let unlimited = convert_with(md, &AstOptions::default());
    assert_eq!(unlimited.to_string().matches("\"Note\"").count(), 3);
    let capped = convert_with(
        md,
        &AstOptions {
            max_note_bytes: 450,
            ..AstOptions::default()
        },
    );
    let text = capped.to_string();
    let notes = text.matches("\"Note\"").count();
    assert!((1..3).contains(&notes), "{notes}: {text}");
    assert!(text.contains("\"Superscript\""), "{text}");
}

#[test]
fn a_zero_budget_emits_no_notes() {
    let doc = convert_with(
        "a[^1]\n\n[^1]: text\n",
        &AstOptions {
            max_note_bytes: 0,
            ..AstOptions::default()
        },
    );
    assert!(!doc.to_string().contains("\"Note\""));
}

#[test]
fn table_cell_escapes_do_not_leak_into_notes() {
    let md = "| a |\n|---|\n| x[^n] |\n\ny[^n]\n\n[^n]: `a\\|b`\n";
    let doc = convert_with(md, &AstOptions::default());
    let text = doc.to_string();
    // Both notes keep the backslash: it is not a table cell inside a note.
    assert_eq!(text.matches("a\\\\|b").count(), 2, "{text}");
    assert!(!text.contains("\"a|b\""), "{text}");
}
