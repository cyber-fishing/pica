//! Frontmatter reads and CST-ranged rewrites.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::Rope;
use pica_editor::{
    FrontmatterDraft, frontmatter_draft, frontmatter_metadata, frontmatter_rewrite,
    frontmatter_set_draft, frontmatter_summary, has_frontmatter,
};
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
fn only_the_initial_fence_can_introduce_metadata() {
    for (source, present, parsed) in [
        ("", false, false),
        ("\n---\ntitle: Later\n---\n", false, false),
        ("正文\n\n+++\ntitle = 'Later'\n+++\n", false, false),
        ("\u{feff}---\ntitle: Hi\n---\nBody\n", true, true),
        ("+++\ntitle = 'Hi'\n+++\n", true, true),
        ("---\ntitle: Missing closing fence\n", true, false),
    ] {
        let rope = Rope::from(source);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        assert_eq!(has_frontmatter(&tree), present, "{source:?}");
        assert_eq!(
            frontmatter_metadata(&tree, &rope).is_some(),
            parsed,
            "{source:?}"
        );
    }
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

fn set_draft(source: &str, draft: bool) -> Option<String> {
    let rope = Rope::from(source);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let transaction = frontmatter_set_draft(&tree, &rope, draft).unwrap()?;
    let mut changed = rope;
    changed.apply_edits(&transaction.edits).unwrap();
    Some(changed.to_string())
}

#[test]
fn draft_switch_is_a_lossless_yaml_edit_with_crlf_cjk_emoji_and_comments() {
    let source = "---\r\n# keep this comment\r\ntitle: \"旧 标题 🙂\" # keep too\r\nDraft: 'yes' # why\r\ntags: [一, two]\r\nnested:\r\n  quoted: 'it''s kept'\r\n---\r\n# 正文 🙂\r\n";
    let changed = set_draft(source, false).unwrap();
    assert_eq!(
        changed,
        source.replace("Draft: 'yes'", "Draft: false"),
        "{changed:?}"
    );
    assert!(changed.ends_with("# 正文 🙂\r\n"));
    assert_eq!(set_draft(&changed, false), None);
    assert_eq!(
        set_draft(&changed, true).unwrap(),
        source.replace("Draft: 'yes'", "Draft: true")
    );
}

#[test]
fn draft_switch_updates_every_case_variant_and_adds_a_missing_field() {
    let source = "---\ntitle: 笔记 🙂\nDraft: no\nDRAFT: \"off\" # both change\n---\nbody\n";
    let changed = set_draft(source, true).unwrap();
    assert!(
        changed.contains("Draft: true\nDRAFT: true # both change"),
        "{changed}"
    );
    assert!(changed.contains("title: 笔记 🙂\n"), "{changed}");

    let added = set_draft(
        "---\r\n# heading comment\r\ntitle: 笔记\r\n---\r\nbody\r\n",
        true,
    )
    .unwrap();
    assert_eq!(
        added,
        "---\r\n# heading comment\r\ntitle: 笔记\r\ndraft: true\r\n---\r\nbody\r\n"
    );
}

#[test]
fn draft_switch_preserves_toml_formatting_comments_and_tables() {
    let source = "+++\n# keep\ntitle = \"笔记 🙂\"\nDraft = \"no\" # state\n\n[owner]\nname = \"甲\" # person\n+++\nbody\n";
    let changed = set_draft(source, true).unwrap();
    assert!(changed.contains("Draft = true # state"), "{changed}");
    assert!(changed.contains("# keep\n"), "{changed}");
    assert!(changed.contains("name = \"甲\" # person"), "{changed}");
    assert!(changed.ends_with("+++\nbody\n"));

    let added = set_draft("+++\ntitle = \"x\"\n\n[owner]\nname = \"甲\"\n+++\n", false).unwrap();
    let rope = Rope::from(added.as_str());
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let metadata = frontmatter_metadata(&tree, &rope).unwrap();
    assert_eq!(metadata["draft"], false);
    assert_eq!(metadata["owner"]["name"], "甲");
    assert_eq!(frontmatter_draft(&metadata), FrontmatterDraft::Ready);
}

#[test]
fn draft_switch_creates_standard_yaml_only_when_frontmatter_is_absent() {
    let changed = set_draft("# 标题 🙂\r\nbody\r\n", true).unwrap();
    assert_eq!(
        changed,
        "---\r\ndraft: true\r\n---\r\n\r\n# 标题 🙂\r\nbody\r\n"
    );
}

#[test]
fn malformed_unknown_and_multi_document_drafts_are_never_rewritten() {
    for source in [
        "---\ndraft: perhaps\n---\nbody\n",
        "---\ndraft: [true]\n---\nbody\n",
        "---\ndraft: false\ndraft: true\n---\nbody\n",
        "---\n{title: x}\n---\nbody\n",
        "---\ntitle: x\n...\n---\ndraft: true\n---\nbody\n",
        "---\ntitle: x\nbody\n",
        "---\n[not: a: map\n---\nbody\n",
    ] {
        let rope = Rope::from(source);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        assert!(
            frontmatter_set_draft(&tree, &rope, false).is_err(),
            "{source:?}"
        );
        assert_eq!(rope.to_string(), source);
    }
}

#[test]
fn yaml_aliases_and_flow_scalars_do_not_derail_later_draft_edits() {
    let aliased = set_draft(
        "---\ntitle: &base 笔记\nalias: *base\ndraft: no\n---\n",
        true,
    )
    .unwrap();
    assert_eq!(
        aliased,
        "---\ntitle: &base 笔记\nalias: *base\ndraft: true\n---\n"
    );
    let flow = set_draft("---\n{title: 笔记 🙂, draft: no}\n---\n", true).unwrap();
    assert_eq!(flow, "---\n{title: 笔记 🙂, draft: true}\n---\n");
}

#[test]
fn draft_state_matches_the_websites_boolean_vocabulary() {
    let draft = |value| frontmatter_draft(&Map::from_iter([("DRAFT".to_owned(), value)]));
    assert_eq!(draft(json!(true)), FrontmatterDraft::Draft);
    assert_eq!(draft(json!("On")), FrontmatterDraft::Draft);
    assert_eq!(draft(json!("off")), FrontmatterDraft::Ready);
    assert_eq!(draft(json!("perhaps")), FrontmatterDraft::Unknown);
    assert_eq!(
        frontmatter_draft(&Map::from_iter([
            ("draft".to_owned(), json!(true)),
            ("DRAFT".to_owned(), json!("perhaps")),
        ])),
        FrontmatterDraft::Unknown,
        "a true variant must not make another unclear value editable"
    );
    assert_eq!(frontmatter_draft(&Map::new()), FrontmatterDraft::Ready);
}

#[test]
fn the_live_summary_is_bounded_and_does_not_serialize_large_containers() {
    let metadata = Map::from_iter([
        ("title".to_owned(), json!("  标题\n🙂  ")),
        ("draft".to_owned(), json!(false)),
        ("publish".to_owned(), json!(true)),
        ("array".to_owned(), json!(["one", "two"])),
        ("nested".to_owned(), json!({"large": ["do not flatten"]})),
        ("long".to_owned(), json!("界🙂".repeat(200))),
        ("extra".to_owned(), json!(true)),
        ("last".to_owned(), json!(true)),
    ]);
    let summary = frontmatter_summary(&metadata);
    assert_eq!(summary.fields.len(), 5);
    assert_eq!(summary.omitted, 1);
    let shown = |value| {
        frontmatter_summary(&Map::from_iter([("field".to_owned(), value)])).fields[0]
            .value
            .clone()
    };
    assert_eq!(shown(json!("  标题\n🙂  ")), "标题 🙂");
    assert_eq!(shown(json!("  🌳\u{3000}\t\r\n🍂 ")), "🌳 🍂");
    let boundary = format!("{}\n   新", "界".repeat(239));
    assert_eq!(shown(json!(boundary)), format!("{} ", "界".repeat(239)));
    assert_eq!(shown(json!(["one", "two"])), "one, two");
    assert_eq!(shown(json!({"large": ["do not flatten"]})), "{…}");
    assert_eq!(shown(json!("界🙂".repeat(200))).chars().count(), 240);
    let long_key = frontmatter_summary(&Map::from_iter([(
        format!("  标题\n{}", "界🙂".repeat(200)),
        json!(true),
    )]));
    assert!(long_key.fields[0].key.starts_with("标题 界🙂"));
    assert_eq!(long_key.fields[0].key.chars().count(), 240);
    assert!(
        summary
            .fields
            .iter()
            .all(|field| field.value.chars().count() <= 240)
    );
    assert!(
        summary
            .fields
            .iter()
            .all(|field| field.key != "draft" && field.key != "publish")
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
