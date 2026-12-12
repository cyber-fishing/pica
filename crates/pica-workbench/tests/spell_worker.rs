//! Integration tests for `#503-PR2` pure-Rust offline spell & grammar worker,
//! persistent user dictionary, CST false-positive silence, 300 ms debounce,
//! `(doc_id, revision)` fencing, and visible-block-first scheduling.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use pica_buffer::{BufferMetadata, BufferOffset, Rope, TextEdit, Timestamp, Transaction};
use pica_editor::{DEFAULT_SPELL_MAX_BLOCKS, DocumentSession, SpellCheckPlan, SpellCheckWindow};
use pica_markdown::{DialectFlags, SpellRangeOptions};
use pica_workbench::{
    DEFAULT_SPELL_DEBOUNCE, SpellDiagKind, SpellWorker, UserDictionary, build_request_from_plan,
    check_request_sync,
};

fn session_for(source: &str) -> DocumentSession {
    DocumentSession::new(
        Rope::from(source),
        BufferMetadata::default(),
        DialectFlags::pica(),
    )
}

#[test]
fn detects_prose_errors_and_silences_code_math_frontmatter_urls_and_cjk() {
    let md = "\
---
title: teh frontmatter recieve
slug: seperate_slug
---

Teh quick brown fox saw a apple and the the writer could of recieved it.

```rust
fn recieve_teh_seperate() {
    let alot = 1;
}
```

Inline code `teh recieve seperate` and math $teh + recieve$ stay silent.

$$
teh + seperate = recieved
$$

Check https://example.com/teh/recieve, commit 76a81aa, release v1.2.3-beta.1, and @teh_dev in crates/pica-ui/src/lib.rs.

这是一个中文主导段落，里面夹杂着 teh、recieve、seperate 和 API 等英文缩写，不应当被标红线。

We built an API for a university in an hour using a URL and Pica.
";
    let session = session_for(md);
    let plan = SpellCheckPlan::full(&session, &SpellRangeOptions::default());
    let req = build_request_from_plan(
        1,
        &session,
        &plan,
        BTreeSet::new(),
        BTreeSet::new(),
        true,
        Duration::ZERO,
    );
    let res = check_request_sync(&req);

    // Every reported diagnostic must come strictly from the English prose error paragraph.
    let prose_para_start = md.find("Teh quick").unwrap();
    let prose_para_end = md.find("recieved it.").unwrap() + "recieved it.".len();
    assert!(
        !res.diagnostics.is_empty(),
        "expected spelling & grammar diagnostics in prose paragraph"
    );
    for d in &res.diagnostics {
        assert!(
            d.range.start >= prose_para_start && d.range.end <= prose_para_end,
            "unexpected false positive outside prose paragraph: {d:?} ({:?})",
            &md[d.range.clone()]
        );
    }

    let find_diag = |matched: &str| {
        res.diagnostics
            .iter()
            .find(|d| d.matched_text == matched)
            .unwrap_or_else(|| {
                panic!(
                    "expected diagnostic for {matched:?}, got {:?}",
                    res.diagnostics
                )
            })
    };

    let teh = find_diag("Teh");
    assert_eq!(teh.kind, SpellDiagKind::Spelling);
    assert_eq!(teh.suggestions.first().map(String::as_str), Some("The"));

    let article = find_diag("a");
    assert_eq!(article.kind, SpellDiagKind::Grammar);
    assert_eq!(article.suggestions.first().map(String::as_str), Some("an"));

    let repeat = find_diag("the the");
    assert_eq!(repeat.kind, SpellDiagKind::Grammar);
    assert_eq!(repeat.suggestions.first().map(String::as_str), Some("the"));

    let could_of = find_diag("could of");
    assert_eq!(could_of.kind, SpellDiagKind::Grammar);
    assert_eq!(
        could_of.suggestions.first().map(String::as_str),
        Some("could have")
    );

    let recieved = find_diag("recieved");
    assert_eq!(recieved.kind, SpellDiagKind::Spelling);
    assert_eq!(
        recieved.suggestions.first().map(String::as_str),
        Some("received")
    );
}

#[test]
fn rapid_edits_debounce_and_discard_stale_revision_results() {
    let mut session = session_for("This is teh first draft.\n");
    let pane = session.attach_pane();
    let mut worker = SpellWorker::new();
    assert!(!worker.is_running());

    // Schedule rev 1 with full 300 ms debounce.
    let plan1 = SpellCheckPlan::full(&session, &SpellRangeOptions::default());
    let rev1 = plan1.revision.get();
    worker.schedule(build_request_from_plan(
        42,
        &session,
        &plan1,
        BTreeSet::new(),
        BTreeSet::new(),
        true,
        DEFAULT_SPELL_DEBOUNCE,
    ));
    assert!(worker.is_running());

    // Rapidly edit twice before the 300 ms debounce window expires.
    let tx1 = Transaction::new(vec![TextEdit::insert(
        BufferOffset::new(session.text().len()),
        "Another recieve line.\n",
    )]);
    session
        .commit(Some(pane), &tx1, None, Timestamp::from_millis(10))
        .unwrap();
    let plan2 = SpellCheckPlan::full(&session, &SpellRangeOptions::default());
    worker.schedule(build_request_from_plan(
        42,
        &session,
        &plan2,
        BTreeSet::new(),
        BTreeSet::new(),
        true,
        Duration::from_millis(120),
    ));

    let tx2 = Transaction::new(vec![TextEdit::replace(
        BufferOffset::ZERO..BufferOffset::new(session.text().len()),
        "Clean English prose with zero mistakes.\n",
    )]);
    session
        .commit(Some(pane), &tx2, None, Timestamp::from_millis(20))
        .unwrap();
    let plan3 = SpellCheckPlan::full(&session, &SpellRangeOptions::default());
    let rev3 = plan3.revision.get();
    assert!(rev3 > rev1);
    worker.schedule(build_request_from_plan(
        42,
        &session,
        &plan3,
        BTreeSet::new(),
        BTreeSet::new(),
        true,
        Duration::from_millis(25),
    ));

    // Wait up to 2s for rev 3 to complete; stale rev1/rev2 results must be discarded.
    let start = Instant::now();
    let mut got = None;
    while start.elapsed() < Duration::from_secs(2) {
        if let Some(res) = worker.drain_for(42, rev3) {
            got = Some(res);
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let result = got.expect("expected rev3 worker result");
    assert_eq!(result.doc_id, 42);
    assert_eq!(result.revision, rev3);
    assert!(
        result.diagnostics.is_empty(),
        "stale rev1/rev2 errors must not pollute clean rev3: {:?}",
        result.diagnostics
    );
    // Verify fencing also discards a ready result if queried under a stale revision.
    worker.schedule(build_request_from_plan(
        42,
        &session,
        &plan1,
        BTreeSet::new(),
        BTreeSet::new(),
        true,
        Duration::ZERO,
    ));
    std::thread::sleep(Duration::from_millis(40));
    assert!(
        worker.drain_for(42, rev3).is_none(),
        "stale rev1 result must be dropped by (doc_id, rev3) fence"
    );

    worker.shutdown();
    assert!(!worker.is_running());
}

#[test]
fn visible_block_first_plan_bounds_work_on_large_document() {
    let mut body = String::with_capacity(120_000);
    for i in 0..1_200 {
        if i == 605 {
            body.push_str("Visible paragraph with teh typo here.\n\n");
        } else {
            body.push_str("Normal clean English paragraph for performance validation.\n\n");
        }
    }
    let session = session_for(&body);
    let total = session.syntax().top_level_count();
    assert!(total > 1_000);

    let typo_off = BufferOffset::new(body.find("teh typo").unwrap());
    let target_block = session.syntax().top_level_index_at(typo_off).unwrap();
    let vis_start = target_block.saturating_sub(4);
    let vis_end = (target_block + 6).min(total);
    let window = SpellCheckWindow::new(vis_start..vis_end);
    let plan = SpellCheckPlan::build(&session, &window, &SpellRangeOptions::default());
    assert!(plan.truncated);
    assert!(plan.blocks.len() <= DEFAULT_SPELL_MAX_BLOCKS);

    let req = build_request_from_plan(
        7,
        &session,
        &plan,
        BTreeSet::new(),
        BTreeSet::new(),
        true,
        Duration::ZERO,
    );
    let res = check_request_sync(&req);
    assert_eq!(res.checked_blocks[0], vis_start);
    assert!(res.checked_blocks.len() <= DEFAULT_SPELL_MAX_BLOCKS);
    assert!(
        res.diagnostics.iter().any(|d| d.matched_text == "teh"),
        "expected visible block typo to be detected"
    );
}

#[test]
fn user_dictionary_persists_across_reload_and_suppresses_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let dict_path = dir.path().join("user-dictionary.txt");
    let session = session_for("This document introduces picafluxx as a local term.\n");
    let plan = SpellCheckPlan::full(&session, &SpellRangeOptions::default());

    let before = check_request_sync(&build_request_from_plan(
        9,
        &session,
        &plan,
        BTreeSet::new(),
        BTreeSet::new(),
        true,
        Duration::ZERO,
    ));
    assert!(
        before
            .diagnostics
            .iter()
            .any(|d| d.matched_text == "picafluxx"),
        "expected unknown invented word before adding to user dictionary"
    );

    let mut dict = UserDictionary::load(&dict_path);
    assert!(dict.add_word("PicaFluxx").unwrap());
    let reloaded = UserDictionary::load(&dict_path);
    assert!(reloaded.contains("picafluxx"));

    let after = check_request_sync(&build_request_from_plan(
        9,
        &session,
        &plan,
        reloaded.snapshot(),
        BTreeSet::new(),
        true,
        Duration::ZERO,
    ));
    assert!(
        after.diagnostics.is_empty(),
        "expected persisted user dictionary word to suppress diagnostic: {:?}",
        after.diagnostics
    );
}
