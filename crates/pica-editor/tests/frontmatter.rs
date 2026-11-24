//! Frontmatter reads and CST-ranged rewrites.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::Rope;
use pica_editor::{frontmatter_metadata, frontmatter_rewrite};
use pica_markdown::{DialectFlags, SyntaxTree};
use serde_json::{Map, Value, json};

fn rewrite(source: &str, patch: Value, remove: &[&str]) -> String {
    let rope = Rope::from(source);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let patch = patch.as_object().cloned().unwrap_or_else(Map::new);
    let remove: Vec<String> = remove.iter().map(|key| (*key).to_owned()).collect();
    let edit = frontmatter_rewrite(&tree, &rope, &patch, &remove)
        .unwrap()
        .unwrap();
    let mut changed = rope;
    changed.apply_edits(&[edit]).unwrap();
    changed.to_string()
}

#[test]
fn yaml_update_preserves_cjk_crlf_and_the_entire_markdown_body() {
    let source = "---\r\ntitle: old\r\ntags: [one]\r\nnested:\r\n  keep: yes\r\n  change: 1\r\n---\r\n# 标题 🙂\r\n\r\n正文  \r\n";
    let changed = rewrite(
        source,
        json!({ "title": "新 标题 🙂", "nested": { "change": 2 }, "added": true }),
        &["tags"],
    );
    assert!(changed.starts_with("---\r\n"), "{changed:?}");
    assert!(changed.contains("title: 新 标题 🙂"), "{changed}");
    assert!(!changed.contains("tags:"), "{changed}");
    assert!(changed.contains("keep: \"yes\""), "{changed}");
    assert!(changed.ends_with("---\r\n# 标题 🙂\r\n\r\n正文  \r\n"));

    let rope = Rope::from(changed.as_str());
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let metadata = frontmatter_metadata(&tree, &rope).unwrap();
    assert_eq!(metadata["title"], "新 标题 🙂");
    assert_eq!(metadata["added"], true);
    assert_eq!(metadata["nested"]["change"], "2");
}

#[test]
fn creates_yaml_without_losing_an_initial_body_byte() {
    let changed = rewrite("# 你好 🙂\nbody\n", json!({ "title": "Note" }), &[]);
    assert!(changed.starts_with("---\n"), "{changed:?}");
    assert!(changed.ends_with("---\n\n# 你好 🙂\nbody\n"), "{changed:?}");
}

#[test]
fn toml_update_recursively_merges_and_removes_top_level_keys() {
    let changed = rewrite(
        "+++\ntitle = \"old\"\nremove = true\n[owner]\nname = \"甲\"\n+++\nbody\r\n",
        json!({ "title": "新", "owner": { "active": true } }),
        &["remove"],
    );
    assert!(changed.starts_with("+++\n"), "{changed:?}");
    assert!(changed.contains("title = \"新\""), "{changed}");
    assert!(!changed.contains("remove ="), "{changed}");
    assert!(changed.contains("name = \"甲\""), "{changed}");
    assert!(changed.contains("active = true"), "{changed}");
    assert!(changed.ends_with("+++\nbody\r\n"), "{changed:?}");
}

#[test]
fn malformed_or_unclosed_frontmatter_is_not_discarded() {
    for source in [
        "---\ntitle: old\n# body\n",
        "---\n[not: a: map\n---\nbody\n",
    ] {
        let rope = Rope::from(source);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let error = frontmatter_rewrite(
            &tree,
            &rope,
            &Map::from_iter([("title".to_owned(), json!("new"))]),
            &[],
        );
        assert!(error.is_err(), "{source:?}");
        assert_eq!(rope.to_string(), source);
    }
}

#[test]
fn an_empty_patch_has_no_edit() {
    let rope = Rope::from("body\n");
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    assert_eq!(
        frontmatter_rewrite(&tree, &rope, &Map::new(), &[]).unwrap(),
        None
    );
}

#[test]
fn deep_arrays_are_rejected_and_large_unsigned_integers_do_not_round() {
    let mut deep = json!(0);
    for _ in 0..70 {
        deep = json!([deep]);
    }
    let rope = Rope::from("body\n");
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let patch = Map::from_iter([("deep".to_owned(), deep)]);
    assert!(frontmatter_rewrite(&tree, &rope, &patch, &[]).is_err());

    let changed = rewrite("body\n", json!({"id": u64::MAX}), &[]);
    let rope = Rope::from(changed);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    assert_eq!(
        frontmatter_metadata(&tree, &rope).unwrap()["id"],
        u64::MAX.to_string()
    );
}
