//! Complete, exact and hash-bound human review of large agent plans.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::BTreeMap;

use common::{Fixture, fixture};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_mcp::{ErrorCode, McpError, PreviewHunk, PreviewStatus, ProposalId, WriteMode};
use serde_json::{Value, json};

fn submit(f: &mut Fixture, name: &str, arguments: Value) -> ProposalId {
    let reply = f.ok(name, arguments);
    assert_eq!(reply["status"], "pending_review");
    ProposalId::new(reply["proposal_id"].as_u64().unwrap())
}

fn manifest(f: &mut Fixture, id: ProposalId) -> pica_mcp::ProposalManifest {
    f.server
        .review_manifests()
        .into_iter()
        .find(|manifest| manifest.id == id)
        .unwrap()
}

fn collect_pages(
    f: &mut Fixture,
    id: ProposalId,
) -> (Vec<PreviewHunk>, Vec<pica_mcp::ProposalPreviewPage>) {
    let mut hunks = Vec::new();
    let mut pages = Vec::new();
    let mut cursor = None;
    loop {
        let page = f.server.review_preview_page(id, cursor.as_deref()).unwrap();
        assert!(page.hunks.len() <= 64);
        assert!(
            page.hunks
                .iter()
                .map(|hunk| hunk.before.len() + hunk.after.len())
                .sum::<usize>()
                <= 8 << 10
        );
        hunks.extend(page.hunks.iter().cloned());
        cursor = page.next_cursor.clone();
        let done = cursor.is_none();
        pages.push(page);
        if done {
            return (hunks, pages);
        }
    }
}

fn reassemble(hunks: &[PreviewHunk]) -> BTreeMap<usize, (String, String)> {
    let mut edits: BTreeMap<usize, (String, String)> = BTreeMap::new();
    let mut offsets = BTreeMap::new();
    for hunk in hunks {
        let expected = offsets
            .entry(hunk.edit_index)
            .or_insert((BufferOffset::ZERO, BufferOffset::ZERO));
        assert_eq!(*expected, (hunk.before_offset, hunk.after_offset));
        let (before, after) = edits.entry(hunk.edit_index).or_default();
        before.push_str(&hunk.before);
        after.push_str(&hunk.after);
        *expected = (
            hunk.before_offset + hunk.before.len(),
            hunk.after_offset + hunk.after.len(),
        );
    }
    edits
}

fn edit_args(revision: u64, edits: impl Iterator<Item = (usize, usize, String)>) -> Value {
    json!({
        "path": "a.md",
        "expected_revision": revision,
        "edits": edits.map(|(start, end, replacement)| json!({
            "range": { "start": start, "end": end },
            "replacement": replacement,
        })).collect::<Vec<_>>(),
    })
}

#[test]
fn edit_65_has_an_exact_page_and_a_wrong_hash_cannot_apply_it() {
    let source = (0..65)
        .map(|index| format!("token-{index:02}-SENTINEL\n"))
        .collect::<String>();
    let mut f = fixture(WriteMode::ReviewRequired, &[("a.md", source.as_bytes())]);
    let revision = f.revision("a.md");
    let edits = (0..65).map(|index| {
        let needle = format!("token-{index:02}-SENTINEL");
        let start = source.find(&needle).unwrap() + needle.len() - "SENTINEL".len();
        (
            start,
            start + "SENTINEL".len(),
            format!("REVIEWED_{:02}", index + 1),
        )
    });
    let id = submit(&mut f, "doc_apply_edits", edit_args(revision, edits));
    let manifest = manifest(&mut f, id);
    assert_eq!(manifest.file_count, 1);
    assert_eq!(manifest.edit_count, 65);
    assert_eq!(manifest.paths, ["a.md"]);
    assert_eq!(manifest.plan_hash.len(), 64);
    assert!(
        manifest
            .plan_hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    );

    let (hunks, pages) = collect_pages(&mut f, id);
    assert_eq!(pages[0].hunks.len(), 64);
    assert_eq!(pages.len(), 2);
    assert_eq!(hunks.len(), 65);
    let edits = reassemble(&hunks);
    assert_eq!(edits.len(), 65);
    assert_eq!(
        edits[&64],
        ("SENTINEL".to_owned(), "REVIEWED_65".to_owned())
    );

    let error = f
        .server
        .accept_proposal(id, "not-the-reviewed-hash")
        .unwrap_err();
    assert_eq!(error, McpError::PlanHashMismatch(id));
    assert_eq!(f.server.proposals().count(), 1);
    assert_eq!(f.read("a.md"), source.as_bytes());
    assert_eq!(f.text("a.md"), source);

    f.accept(id).unwrap();
    let accepted = f.text("a.md");
    assert!(accepted.contains("REVIEWED_65"));
    assert!(!accepted.contains("token-64-SENTINEL"));
    assert_eq!(f.read("a.md"), accepted.as_bytes());
}

#[test]
fn oversized_unicode_reassembly_and_hash_bound_cursors_survive_stale_transitions() {
    let source = "prefix 中文🙂e\u{301}\r\nsuffix";
    let replacement = "开始🙂e\u{301}\r\n中间👋🏽\r\n".repeat(900) + "结束🙂e\u{301}\r\n";
    assert!(replacement.len() > 3 * (8 << 10));
    let mut f = fixture(WriteMode::ReviewRequired, &[("a.md", source.as_bytes())]);
    let revision = f.revision("a.md");
    let id = submit(
        &mut f,
        "doc_apply_edits",
        edit_args(
            revision,
            std::iter::once((0, source.len(), replacement.clone())),
        ),
    );
    let other = submit(
        &mut f,
        "doc_apply_edits",
        edit_args(revision, std::iter::once((0, 0, "other".to_owned()))),
    );
    let original_hash = manifest(&mut f, id).plan_hash;

    let first = f.server.review_preview_page(id, None).unwrap();
    let cursor = first.next_cursor.clone().unwrap();
    assert_eq!(
        f.server
            .review_preview_page(other, Some(&cursor))
            .unwrap_err(),
        McpError::PreviewCursorMismatch(other)
    );
    assert_eq!(
        f.server
            .review_preview_page(id, Some("not-a-cursor"))
            .unwrap_err(),
        McpError::PreviewCursorMismatch(id)
    );
    assert_eq!(f.server.proposals().count(), 2);

    let (hunks, pages) = collect_pages(&mut f, id);
    assert!(pages.len() > 3);
    assert!(hunks.len() > 1);
    assert!(hunks.iter().any(|hunk| !hunk.after_complete));
    let edits = reassemble(&hunks);
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[&0], (source.to_owned(), replacement.clone()));

    let path = f.server.workspace().resolve("a.md").unwrap();
    let document = f.server.workspace().find_open(&path).unwrap();
    f.server
        .workspace_mut()
        .document_mut(document)
        .unwrap()
        .commit(
            None,
            &Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "user ")]),
            None,
            Timestamp::from_millis(1),
        )
        .unwrap();
    let stale = manifest(&mut f, id);
    assert!(matches!(stale.status, PreviewStatus::Stale { .. }));
    assert_eq!(stale.plan_hash, original_hash);

    // The old cursor remains valid against the immutable base, not the user's
    // new text. Reusing it also cannot select the other proposal's plan.
    let continued = f.server.review_preview_page(id, Some(&cursor)).unwrap();
    assert_eq!(continued.manifest.plan_hash, original_hash);
    assert!(matches!(
        continued.manifest.status,
        PreviewStatus::Stale { .. }
    ));
    assert!(continued.hunks.iter().all(|hunk| hunk.before.is_empty()));
    let (stale_hunks, _) = collect_pages(&mut f, id);
    assert_eq!(
        reassemble(&stale_hunks)[&0],
        (source.to_owned(), replacement)
    );

    // Hash binding precedes policy::apply: even a stale proposal reports the
    // dedicated mismatch and remains untouched when the hash is wrong.
    assert_eq!(
        f.server.accept_proposal(id, "wrong-hash").unwrap_err(),
        McpError::PlanHashMismatch(id)
    );
    let McpError::Apply(failure) = f.accept(id).unwrap_err() else {
        panic!("a matching hash must reach the ordinary revision gate")
    };
    assert_eq!(failure.code, ErrorCode::RevisionConflict);
    assert_eq!(f.server.proposals().count(), 2);
    assert_eq!(f.read("a.md"), source.as_bytes());
}

#[test]
fn rename_pages_include_every_open_and_disk_only_reference_with_exact_before_text() {
    const DOCUMENTS: usize = 66;
    let mut files = vec![("old.md".to_owned(), b"# target\n".to_vec())];
    let mut originals = BTreeMap::new();
    for index in 0..DOCUMENTS {
        let name = format!("r{index:03}.md");
        let source =
            "first [a](old.md)\r\nsecond [b](old.md#fragment)\r\n中文🙂e\u{301}\r\n".to_owned();
        files.push((name.clone(), source.as_bytes().to_vec()));
        originals.insert(name, source);
    }
    let borrowed: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
        .collect();
    let mut f = fixture(WriteMode::ReviewRequired, &borrowed);

    // Open a subset through the document gate; all other referencing documents
    // remain disk-only in the same complete rename plan.
    for index in (0..DOCUMENTS).step_by(3) {
        f.revision(&format!("r{index:03}.md"));
    }
    let id = submit(
        &mut f,
        "doc_rename",
        json!({ "from_path": "old.md", "to_path": "new.md", "update_links": true }),
    );
    let manifest = manifest(&mut f, id);
    assert_eq!(manifest.file_count, DOCUMENTS + 1);
    assert_eq!(manifest.edit_count, DOCUMENTS * 2);
    assert_eq!(manifest.paths.len(), DOCUMENTS + 2);
    assert!(manifest.paths.contains(&"old.md".to_owned()));
    assert!(manifest.paths.contains(&"new.md".to_owned()));

    let (hunks, pages) = collect_pages(&mut f, id);
    assert!(pages.len() >= 3);
    assert_eq!(hunks.len(), DOCUMENTS * 2);
    let edits = reassemble(&hunks);
    assert_eq!(edits.len(), DOCUMENTS * 2);
    for index in 0..DOCUMENTS {
        let name = format!("r{index:03}.md");
        let original = &originals[&name];
        let ranges: Vec<_> = original.match_indices("old.md").collect();
        assert_eq!(ranges.len(), 2);
        for (link, (start, _)) in ranges.iter().enumerate() {
            let edit_index = index * 2 + link;
            let hunk = &hunks[edit_index];
            assert_eq!(hunk.path, name);
            assert_eq!(hunk.start.get(), *start);
            let (expected_before, expected_after) = if link == 0 {
                ("old.md", "new.md")
            } else {
                ("old.md#fragment", "new.md#fragment")
            };
            assert_eq!(
                edits[&edit_index],
                (expected_before.to_owned(), expected_after.to_owned())
            );
        }
    }

    f.accept(id).unwrap();
    for (name, original) in originals {
        let expected = original
            .replace("old.md#fragment", "new.md#fragment")
            .replace("old.md", "new.md");
        assert_eq!(f.read(&name), expected.as_bytes(), "{name}");
    }
    assert!(!f.root.join("old.md").exists());
    assert_eq!(f.read("new.md"), b"# target\n");
}
