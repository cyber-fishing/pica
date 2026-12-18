#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;

use pica_buffer::BufferOffset;
use pica_editor::ProjectionPolicy;
use pica_settings::{
    MarkdownViewMode, PaneSession, SessionState, TabSession, TextPosition, ViewPosition,
};
use tempfile::TempDir;

use super::*;
use crate::persistence::StagedOpenOutcome;
use crate::state::MAIN_WINDOW_KEY;
use crate::status_chrome::StatusAction;

use crate::test_support::TestRuntime;

fn boot(state: WorkbenchState) -> TestRuntime {
    TestRuntime::from_state(state, (1200.0, 800.0), true)
}

fn text_tab(
    path: &str,
    anchor: u64,
    head: u64,
    scroll_y: f32,
    mode: MarkdownViewMode,
) -> TabSession {
    TabSession {
        path: path.to_owned(),
        view: ViewPosition::Text(TextPosition {
            anchor,
            head,
            scroll_offset: anchor,
            scroll_y,
            markdown_view: Some(mode),
        }),
    }
}

#[test]
fn session_recovery_large_invalid_utf8_tab_does_not_corrupt_previous_active_tab() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("ws");
    fs::create_dir_all(&root).unwrap();

    // Exact repro from Issue #472:
    // Small file A + >=128 KiB file B containing invalid UTF-8 bytes.
    fs::write(root.join("a.md"), "alpha body text for tab A\n").unwrap();
    let mut bad_bytes = vec![b'x'; crate::persistence::STAGED_OPEN_THRESHOLD_BYTES as usize + 1024];
    bad_bytes[100] = 0xFF;
    bad_bytes[101] = 0xFE;
    fs::write(root.join("b.md"), &bad_bytes).unwrap();

    let session = SessionState::new(
        vec![PaneSession {
            tabs: vec![
                text_tab("a.md", 2, 5, 42.0, MarkdownViewMode::Live),
                text_tab("b.md", 12, 18, 999.0, MarkdownViewMode::Source),
            ],
            active: Some(1),
        }],
        0,
    );

    let state = WorkbenchState::open_for_tests(&root).unwrap();
    let mut rt = boot(state);
    rt.update(|s, tx| {
        restore_session_state(s, MAIN_WINDOW_KEY, &session, tx);
    });

    // Immediately after restore_session_state returns, B is still pending async;
    // A MUST keep its own Live projection, anchor=2..head=5, and scroll_y=42.0!
    let doc_a = rt.state.active_document().expect("A must be attached");
    assert_eq!(
        rt.state.document_path(doc_a).map(|p| p.as_str()),
        Some("a.md")
    );
    let (_, pane_a) = rt.state.document_and_pane(doc_a).unwrap();
    assert_eq!(pane_a.projection(), ProjectionPolicy::LiveWysiwyg);
    assert_eq!(pane_a.selections().primary().anchor, BufferOffset::new(2));
    assert_eq!(pane_a.selections().primary().head, BufferOffset::new(5));
    assert!(
        (rt.state.windows[MAIN_WINDOW_KEY].editor_scroll_y.get() - 42.0).abs() < 0.01,
        "pending large tab B must not overwrite A's scroll_y"
    );
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .pending_tab_restores
            .len(),
        1,
        "large tab B must be tracked in pending_tab_restores until attach"
    );

    // Poll until B's background StagedOpen fails with invalid UTF-8.
    for _ in 0..80 {
        rt.frame(1.0 / 60.0);
        if !rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .staged_open
            .has_pending()
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    // Pending restore must be cleaned up, A must remain completely uncorrupted,
    // and failure must be surfaced as an error toast (never silently reported as success).
    let w = &rt.state.windows[MAIN_WINDOW_KEY];
    assert!(w.sub.pending_tab_restores.is_empty());
    assert_eq!(rt.state.active_document(), Some(doc_a));
    let (_, pane_a_after) = rt.state.document_and_pane(doc_a).unwrap();
    assert_eq!(pane_a_after.projection(), ProjectionPolicy::LiveWysiwyg);
    assert_eq!(
        pane_a_after.selections().primary().anchor,
        BufferOffset::new(2)
    );
    assert_eq!(
        pane_a_after.selections().primary().head,
        BufferOffset::new(5)
    );
    assert!(
        w.editor_scroll_y.get() < 100.0,
        "failed large tab B's scroll_y (999.0) must never leak into A, got {}",
        w.editor_scroll_y.get()
    );
    assert!(
        !w.sub.toasts.is_empty(),
        "failed large tab restore must surface an error toast"
    );
}

#[test]
fn session_recovery_deterministic_out_of_order_staged_completion_multi_pane_and_user_switch() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("ws");
    fs::create_dir_all(&root).unwrap();

    fs::write(root.join("a.md"), "small file A content\n").unwrap();
    fs::write(root.join("c.md"), "small file C content\n").unwrap();
    fs::write(root.join("d.md"), "small file D content\n").unwrap();
    let big1_text = "# Big 1\n\n".to_owned() + &"pane0 big line.\n".repeat(9_000);
    let big2_text = "# Big 2\n\n".to_owned() + &"pane1 big line.\n".repeat(9_000);
    assert!(big1_text.len() as u64 >= crate::persistence::STAGED_OPEN_THRESHOLD_BYTES);
    assert!(big2_text.len() as u64 >= crate::persistence::STAGED_OPEN_THRESHOLD_BYTES);
    fs::write(root.join("big1.md"), &big1_text).unwrap();
    fs::write(root.join("big2.md"), &big2_text).unwrap();

    let state = WorkbenchState::open_for_tests(&root).unwrap();
    let mut rt = boot(state);

    // Pre-open small files into two panes:
    // Pane 0 (slot 1): [a.md, (pending big1.md), c.md], active = a.md
    // Pane 1 (slot 2): [d.md, (pending big2.md)], active = big2.md
    let (slot1, slot2, gen1, gen2, gen_cancel, loaded1, loaded2) = {
        let p_a = rt.state.workspace.resolve("a.md").unwrap();
        let p_c = rt.state.workspace.resolve("c.md").unwrap();
        let p_d = rt.state.workspace.resolve("d.md").unwrap();
        let p_b1 = rt.state.workspace.resolve("big1.md").unwrap();
        let p_b2 = rt.state.workspace.resolve("big2.md").unwrap();

        let loaded1 = match rt.state.workspace.begin_open(&p_b1).unwrap() {
            OpenStart::Load(s) => s.load().unwrap(),
            OpenStart::Ready(_) => panic!("big1 must not be open yet"),
        };
        let loaded2 = match rt.state.workspace.begin_open(&p_b2).unwrap() {
            OpenStart::Load(s) => s.load().unwrap(),
            OpenStart::Ready(_) => panic!("big2 must not be open yet"),
        };

        let mut slots = (crate::dock::PaneSlotId(1), crate::dock::PaneSlotId(1));
        rt.update(|s, tx| {
            let s1 = s.windows[MAIN_WINDOW_KEY].sub.dock.active_pane;
            open_workspace_path(s, MAIN_WINDOW_KEY, "a.md", false, tx).unwrap();
            open_workspace_path(s, MAIN_WINDOW_KEY, "c.md", false, tx).unwrap();
            let s2 = s
                .windows
                .get_mut(MAIN_WINDOW_KEY)
                .unwrap()
                .sub
                .dock
                .split_pane(s1, rune_kit::DockEdge::Right)
                .unwrap();
            s.windows
                .get_mut(MAIN_WINDOW_KEY)
                .unwrap()
                .sub
                .dock
                .active_pane = s2;
            open_workspace_path(s, MAIN_WINDOW_KEY, "d.md", false, tx).unwrap();
            s.windows
                .get_mut(MAIN_WINDOW_KEY)
                .unwrap()
                .sub
                .dock
                .active_pane = s1;
            slots = (s1, s2);
        });
        let (s1, s2) = slots;
        let w = rt.state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        let nav_gen = w.sub.restore_nav_gen;
        let gen1 = w.sub.staged_open.register_queued_for_tests(p_b1.clone());
        w.sub.pending_tab_restores.insert(
            gen1,
            PendingTabRestore {
                target_slot: s1,
                path: p_b1.clone(),
                position: TextPosition {
                    anchor: 15,
                    head: 22,
                    scroll_offset: 0,
                    scroll_y: 120.0,
                    markdown_view: Some(MarkdownViewMode::Reading),
                },
                make_active: false,
                is_active_pane: true,
                pane_tab_order: vec![p_a, p_b1, p_c],
                user_nav_gen: nav_gen,
            },
        );
        let gen2 = w.sub.staged_open.register_queued_for_tests(p_b2.clone());
        w.sub.pending_tab_restores.insert(
            gen2,
            PendingTabRestore {
                target_slot: s2,
                path: p_b2.clone(),
                position: TextPosition {
                    anchor: 30,
                    head: 30,
                    scroll_offset: 0,
                    scroll_y: 250.0,
                    markdown_view: Some(MarkdownViewMode::Source),
                },
                make_active: true,
                is_active_pane: false,
                pane_tab_order: vec![p_d, p_b2.clone()],
                user_nav_gen: nav_gen,
            },
        );
        let gen_cancel = w.sub.staged_open.register_queued_for_tests(p_b2.clone());
        w.sub.pending_tab_restores.insert(
            gen_cancel,
            PendingTabRestore {
                target_slot: s2,
                path: p_b2,
                position: TextPosition {
                    anchor: 99,
                    head: 99,
                    scroll_offset: 0,
                    scroll_y: 500.0,
                    markdown_view: Some(MarkdownViewMode::Live),
                },
                make_active: true,
                is_active_pane: true,
                pane_tab_order: Vec::new(),
                user_nav_gen: nav_gen,
            },
        );
        (s1, s2, gen1, gen2, gen_cancel, loaded1, loaded2)
    };

    // 1. Complete `gen2` (Pane 1's big2.md) FIRST — out of order before `gen1`!
    let p_b2 = rt.state.workspace.resolve("big2.md").unwrap();
    rt.state.windows[MAIN_WINDOW_KEY]
        .sub
        .staged_open
        .push_outcome_for_tests(StagedOpenOutcome {
            generation: gen2,
            path: p_b2.clone(),
            preview: false,
            task_id: None,
            result: Ok(Some(loaded2)),
        });
    rt.frame(1.0 / 60.0);

    // Verify big2.md attached into slot 2 (NOT slot 1!) with Source mode & caret 30,
    // while active pane stayed slot 1!
    let w = &rt.state.windows[MAIN_WINDOW_KEY];
    assert_eq!(w.sub.dock.active_pane, slot1);
    let pane2_tabs: Vec<String> = w.sub.dock.panes[&slot2]
        .ordered_tabs()
        .into_iter()
        .filter_map(|(_, t)| match t {
            PaneTab::Document(id) => rt.state.document_path(*id).map(|p| p.as_str().to_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(pane2_tabs, vec!["d.md", "big2.md"]);
    let big2_id = match w.sub.dock.panes[&slot2].active_tab() {
        Some(PaneTab::Document(id)) => *id,
        other => panic!("expected big2 active in slot 2, got {other:?}"),
    };
    let big2_pid = w.pane_id_for_slot(Some(slot2), big2_id).unwrap();
    let big2_pane = rt
        .state
        .workspace
        .document(big2_id)
        .unwrap()
        .pane(big2_pid)
        .unwrap();
    assert_eq!(big2_pane.projection(), ProjectionPolicy::RawSource);
    assert_eq!(big2_pane.selections().primary().head, BufferOffset::new(30));

    // 2. Deliver cancelled outcome for `gen_cancel`: cleans up without touching active tabs!
    rt.state.windows[MAIN_WINDOW_KEY]
        .sub
        .staged_open
        .push_outcome_for_tests(StagedOpenOutcome {
            generation: gen_cancel,
            path: p_b2,
            preview: false,
            task_id: None,
            result: Ok(None),
        });
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .pending_tab_restores
            .contains_key(&gen_cancel)
    );

    // 3. Simulate user manually switching active tab to `a.md` in slot 1 BEFORE `gen1` finishes!
    let a_id = rt
        .state
        .workspace
        .open_documents()
        .find_map(|(id, p)| (p.as_str() == "a.md").then_some(id))
        .unwrap();
    rt.update(|s, tx| {
        activate_pane_tab(s, MAIN_WINDOW_KEY, slot1, &PaneTab::Document(a_id), tx);
    });

    // 4. Now complete `gen1` (big1.md in slot 1): must land in saved order `[a.md, big1.md, c.md]`
    //    with Reading mode & selection 15..22, WITHOUT stealing user's active tab `a.md`!
    let p_b1 = rt.state.workspace.resolve("big1.md").unwrap();
    rt.state.windows[MAIN_WINDOW_KEY]
        .sub
        .staged_open
        .push_outcome_for_tests(StagedOpenOutcome {
            generation: gen1,
            path: p_b1,
            preview: false,
            task_id: None,
            result: Ok(Some(loaded1)),
        });
    rt.frame(1.0 / 60.0);

    let w = &rt.state.windows[MAIN_WINDOW_KEY];
    assert!(w.sub.pending_tab_restores.is_empty());
    let pane1_tabs: Vec<String> = w.sub.dock.panes[&slot1]
        .ordered_tabs()
        .into_iter()
        .filter_map(|(_, t)| match t {
            PaneTab::Document(id) => rt.state.document_path(*id).map(|p| p.as_str().to_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(
        pane1_tabs,
        vec!["a.md", "big1.md", "c.md"],
        "out-of-order async completion must preserve saved tab order"
    );
    assert_eq!(
        w.sub.dock.panes[&slot1].active_tab(),
        Some(&PaneTab::Document(a_id)),
        "late async restore must not hijack active tab after user switched tabs"
    );
    let big1_id = rt
        .state
        .workspace
        .open_documents()
        .find_map(|(id, p)| (p.as_str() == "big1.md").then_some(id))
        .unwrap();
    let big1_pid = w.pane_id_for_slot(Some(slot1), big1_id).unwrap();
    let big1_pane = rt
        .state
        .workspace
        .document(big1_id)
        .unwrap()
        .pane(big1_pid)
        .unwrap();
    assert_eq!(big1_pane.projection(), ProjectionPolicy::Reading);
    assert_eq!(
        big1_pane.selections().primary().anchor,
        BufferOffset::new(15)
    );
    assert_eq!(big1_pane.selections().primary().head, BufferOffset::new(22));
}

#[test]
fn session_recovery_snaps_restored_offsets_to_utf8_grapheme_and_crlf_boundaries() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("ws");
    fs::create_dir_all(&root).unwrap();

    // Natural external mutations from Issue #473:
    // 1) Old `a🙂abc` head=1 -> externally edited to `🙂abc` (byte 1 is inside 4-byte emoji!)
    fs::write(root.join("utf8.md"), "🙂abc").unwrap();
    // 2) Old `ex` head=1 -> externally edited to `e\u{0301}x` (byte 1 is mid-grapheme!)
    fs::write(root.join("grapheme.md"), "e\u{0301}x").unwrap();
    // 3) CRLF + ZWJ emoji + regional indicator + CJK
    fs::write(root.join("rich.md"), "a\r\n👨‍👩‍👧‍👦🇨🇳中文").unwrap();

    let crlf_mid = 2_u64; // between `\r` (byte 1) and `\n` (byte 2)
    let zwj_mid = ("a\r\n".len() + 7) as u64; // inside 👨‍👩‍👧‍👦
    let flag_mid = ("a\r\n👨‍👩‍👧‍👦".len() + 4) as u64; // between 🇨 and 🇳

    let session = SessionState::new(
        vec![PaneSession {
            tabs: vec![
                text_tab("utf8.md", 1, 1, 0.0, MarkdownViewMode::Live),
                text_tab("grapheme.md", 1, 1, 0.0, MarkdownViewMode::Live),
                // Backward selection from mid-flag back to mid-CRLF.
                text_tab(
                    "rich.md",
                    flag_mid,
                    crlf_mid,
                    10.0,
                    MarkdownViewMode::Source,
                ),
            ],
            active: Some(0),
        }],
        0,
    );

    let state = WorkbenchState::open_for_tests(&root).unwrap();
    let mut rt = boot(state);
    rt.update(|s, tx| {
        restore_session_state(s, MAIN_WINDOW_KEY, &session, tx);
    });
    rt.frame(1.0 / 60.0);

    // Verify utf8.md snapped to 0 and subsequent edit succeeds without Rope rejection!
    let utf8_id = rt.state.active_document().unwrap();
    assert_eq!(
        rt.state.document_path(utf8_id).map(|p| p.as_str()),
        Some("utf8.md")
    );
    let (doc_u, pane_u) = rt.state.document_and_pane(utf8_id).unwrap();
    let sel_u = pane_u.selections().primary();
    assert!(doc_u.text().is_grapheme_boundary(sel_u.anchor));
    assert!(doc_u.text().is_grapheme_boundary(sel_u.head));
    assert_eq!(sel_u.head, BufferOffset::ZERO);
    rt.state.insert_text("Z");
    assert_eq!(rt.state.document_text(utf8_id).as_deref(), Some("Z🙂abc"));

    // Verify grapheme.md snapped to 0 (start of `e\u{0301}`), NOT byte 1!
    let g_id = rt
        .state
        .workspace
        .open_documents()
        .find_map(|(id, p)| (p.as_str() == "grapheme.md").then_some(id))
        .unwrap();
    let slot1 = rt.state.windows[MAIN_WINDOW_KEY].sub.dock.active_pane;
    let g_pid = rt.state.windows[MAIN_WINDOW_KEY]
        .pane_id_for_slot(Some(slot1), g_id)
        .unwrap();
    let doc_g = rt.state.workspace.document(g_id).unwrap();
    let sel_g = doc_g.pane(g_pid).unwrap().selections().primary();
    assert!(doc_g.text().is_grapheme_boundary(sel_g.head));
    assert_eq!(sel_g.head, BufferOffset::ZERO);

    // Verify rich.md snapped both endpoints AND preserved backward orientation.
    let r_id = rt
        .state
        .workspace
        .open_documents()
        .find_map(|(id, p)| (p.as_str() == "rich.md").then_some(id))
        .unwrap();
    let r_pid = rt.state.windows[MAIN_WINDOW_KEY]
        .pane_id_for_slot(Some(slot1), r_id)
        .unwrap();
    let doc_r = rt.state.workspace.document(r_id).unwrap();
    let pane_r = doc_r.pane(r_pid).unwrap();
    let sel_r = pane_r.selections().primary();
    assert!(doc_r.text().is_grapheme_boundary(sel_r.anchor));
    assert!(doc_r.text().is_grapheme_boundary(sel_r.head));
    assert_eq!(sel_r.head, BufferOffset::new(1)); // snapped before `\r\n`
    assert_eq!(sel_r.anchor, BufferOffset::new("a\r\n👨‍👩‍👧‍👦".len())); // snapped to start of 🇨🇳
    assert!(
        sel_r.anchor > sel_r.head,
        "backward selection orientation must be preserved"
    );

    // Direct check on ZWJ mid-cluster offset too.
    assert_eq!(
        snap_restored_offset(doc_r.text(), zwj_mid),
        BufferOffset::new("a\r\n".len())
    );
}

#[test]
fn session_recovery_malformed_and_truncated_sessions_never_produce_illegal_carets() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("ws");
    fs::create_dir_all(&root).unwrap();

    fs::write(root.join("empty.md"), "").unwrap();
    fs::write(root.join("short.md"), "中文").unwrap();

    let session = SessionState::new(
        vec![PaneSession {
            tabs: vec![
                TabSession {
                    path: "empty.md".to_owned(),
                    view: ViewPosition::Text(TextPosition {
                        anchor: u64::MAX,
                        head: 99_999,
                        scroll_offset: u64::MAX,
                        scroll_y: f32::NAN,
                        markdown_view: Some(MarkdownViewMode::Live),
                    }),
                },
                TabSession {
                    path: "short.md".to_owned(),
                    view: ViewPosition::Text(TextPosition {
                        anchor: 2, // inside first CJK char
                        head: u64::MAX,
                        scroll_offset: 5, // inside second CJK char
                        scroll_y: -100.0,
                        markdown_view: Some(MarkdownViewMode::Live),
                    }),
                },
            ],
            active: Some(1),
        }],
        0,
    );

    let state = WorkbenchState::open_for_tests(&root).unwrap();
    let mut rt = boot(state);
    rt.update(|s, tx| {
        restore_session_state(s, MAIN_WINDOW_KEY, &session, tx);
    });
    rt.frame(1.0 / 60.0);

    let slot1 = rt.state.windows[MAIN_WINDOW_KEY].sub.dock.active_pane;
    for (name, expected_anchor, expected_head) in [
        ("empty.md", 0_usize, 0_usize),
        ("short.md", 0_usize, "中文".len()),
    ] {
        let id = rt
            .state
            .workspace
            .open_documents()
            .find_map(|(id, p)| (p.as_str() == name).then_some(id))
            .unwrap();
        let pid = rt.state.windows[MAIN_WINDOW_KEY]
            .pane_id_for_slot(Some(slot1), id)
            .unwrap();
        let doc = rt.state.workspace.document(id).unwrap();
        let pane = doc.pane(pid).unwrap();
        let sel = pane.selections().primary();
        assert!(doc.text().is_grapheme_boundary(sel.anchor));
        assert!(doc.text().is_grapheme_boundary(sel.head));
        assert_eq!(sel.anchor, BufferOffset::new(expected_anchor));
        assert_eq!(sel.head, BufferOffset::new(expected_head));
    }
    let scroll_y = rt.state.windows[MAIN_WINDOW_KEY].editor_scroll_y.get();
    assert!(scroll_y.is_finite() && scroll_y >= 0.0);
}

fn navigation_fixture() -> (TempDir, TestRuntime) {
    let temp = TempDir::new().unwrap();
    fs::write(
        temp.path().join("one.md"),
        "a short note with an untouched selection\n",
    )
    .unwrap();
    fs::write(
        temp.path().join("two.md"),
        format!("# Other\n\n## 目标章节\n\n{}", "abcdefg\n\n".repeat(16000)),
    )
    .unwrap();
    let mut rt = boot(WorkbenchState::open_for_tests(temp.path()).unwrap());
    rt.update(|state, tx| {
        super::commands_nav::open_workspace_path(state, MAIN_WINDOW_KEY, "one.md", false, tx)
            .unwrap();
    });
    (temp, rt)
}

fn visit_large_note(rt: &mut TestRuntime) {
    rt.update(|s, tx| {
        super::commands_nav::navigate_to_place(
            s,
            MAIN_WINDOW_KEY,
            crate::dock::NavPlace::Document {
                path: "two.md".to_owned(),
                offset: 9,
            },
            tx,
        );
    });
}

#[test]
fn staged_navigation_waits_for_the_target_document_before_moving_the_caret() {
    let (_temp, mut rt) = navigation_fixture();
    let first = rt.active_doc();
    let before = rt
        .state
        .document_and_pane(first)
        .unwrap()
        .1
        .selections()
        .primary()
        .head;
    visit_large_note(&mut rt);
    assert_eq!(
        rt.state
            .document_and_pane(first)
            .unwrap()
            .1
            .selections()
            .primary()
            .head,
        before
    );
    assert!(rt.settle_until(8000, 5, |r| {
        !r.state.windows[MAIN_WINDOW_KEY]
            .sub
            .staged_open
            .has_pending()
    }));
    assert_ne!(rt.active_doc(), first);
    assert_eq!(
        rt.state
            .document_and_pane(rt.active_doc())
            .unwrap()
            .1
            .selections()
            .primary()
            .head,
        BufferOffset::new(9)
    );
    assert_eq!(
        rt.state
            .document_and_pane(first)
            .unwrap()
            .1
            .selections()
            .primary()
            .head,
        before
    );
}

#[test]
fn staged_navigation_cannot_steal_focus_after_a_later_synchronous_open() {
    let (_temp, mut rt) = navigation_fixture();
    let first = rt.active_doc();
    visit_large_note(&mut rt);
    rt.update(|s, tx| {
        super::commands_nav::open_workspace_path(s, MAIN_WINDOW_KEY, "one.md", false, tx).unwrap();
    });
    assert!(rt.settle_until(8000, 5, |r| {
        !r.state.windows[MAIN_WINDOW_KEY]
            .sub
            .staged_open
            .has_pending()
    }));
    assert_eq!(rt.active_doc(), first);
    assert_eq!(
        rt.state
            .document_and_pane(first)
            .unwrap()
            .1
            .selections()
            .primary()
            .head,
        BufferOffset::ZERO
    );
}

#[test]
fn staged_navigation_quick_open_section_moves_to_matching_heading() {
    for use_mouse in [true, false] {
        let (_temp, mut rt) = navigation_fixture();
        rt.frame(1.0 / 60.0);
        rt.press_cmd('p');
        rt.key(rune::Key::Text("目标章节".to_owned()).into());
        assert!(rt.settle_until(3000, 3, |r| {
            r.state.windows[MAIN_WINDOW_KEY]
                .sub
                .quick_open
                .rows()
                .first()
                .is_some_and(|row| row.matched_heading.as_deref() == Some("目标章节"))
        }));
        if use_mouse {
            rt.click_frame("quick-open-row-0");
        } else {
            rt.press_key(rune::Key::Enter);
        }
        assert!(!rt.main_win().sub.quick_open.is_open());
        assert!(rt.settle_until(8000, 5, |r| {
            !r.state.windows[MAIN_WINDOW_KEY]
                .sub
                .staged_open
                .has_pending()
        }));
        assert_eq!(
            rt.state.document_path(rt.active_doc()).unwrap().as_str(),
            "two.md"
        );
        assert_eq!(
            rt.state
                .document_and_pane(rt.active_doc())
                .unwrap()
                .1
                .selections()
                .primary()
                .head,
            BufferOffset::new(9)
        );
    }
}

#[test]
fn staged_navigation_feishu_pull_edits_only_the_requested_note() {
    let (temp, mut rt) = navigation_fixture();
    let first = rt.active_doc();
    let before = rt.active_text();
    let second_disk = fs::read_to_string(temp.path().join("two.md")).unwrap();
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_feishu_action(
            s,
            MAIN_WINDOW_KEY,
            FeishuHostAction::ApplyPulledText {
                path: "two.md".to_owned(),
                text: "拉取的正文".to_owned(),
            },
            tx,
        );
    });
    assert_eq!(rt.active_text(), before);
    assert!(rt.settle_until(8000, 5, |r| {
        !r.state.windows[MAIN_WINDOW_KEY]
            .sub
            .staged_open
            .has_pending()
    }));
    assert_eq!(rt.doc_text(first), before);
    assert_eq!(
        rt.state
            .document_and_pane(first)
            .unwrap()
            .1
            .selections()
            .primary()
            .head,
        BufferOffset::ZERO
    );
    assert_eq!(rt.active_text(), "拉取的正文");
    assert_eq!(
        fs::read_to_string(temp.path().join("two.md")).unwrap(),
        second_disk
    );
}

fn set_y(rt: &mut TestRuntime, y: f32) {
    rt.with_tx(|s, tx| {
        let key = s.windows[MAIN_WINDOW_KEY].active_scroll_key();
        tx.scroll_to_instant(key, 0., y);
    });
    rt.settle_frames(5);
    assert!((rt.main_win().editor_scroll_y.get() - y).abs() < 3.);
}

#[test]
fn session_remembers_each_tabs_position_including_the_inactive_split() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let positions = [1024., 2048., 3072., 4096.];
    for path in ["a.md", "b.md", "c.md", "d.md"] {
        fs::write(root.join(path), format!("{path}\n\n").repeat(780)).unwrap();
    }
    let state = WorkbenchState::open_for_tests(root).unwrap();
    let mut rt = boot(state);
    for (i, path) in ["a.md", "b.md", "c.md", "d.md"].iter().enumerate() {
        if i == 2 {
            rt.press_cmd('\\');
            rt.settle();
            // A split copies the current document into its own tab. Keep
            // its scroll independent of the first copy in the original pane.
            set_y(&mut rt, 820.);
        }
        rt.with_tx(|s, tx| open_workspace_path(s, MAIN_WINDOW_KEY, path, false, tx).unwrap());
        rt.settle();
        set_y(&mut rt, positions[i]);
    }
    let captured = capture_session_state(&rt.state, MAIN_WINDOW_KEY);
    assert_eq!(captured.panes.len(), 2);
    assert_eq!(captured.active_pane, 1);
    let expected = [vec![1024., 2048.], vec![820., 3072., 4096.]];
    let saved: Vec<Vec<f32>> = captured
        .panes
        .iter()
        .map(|p| {
            p.tabs
                .iter()
                .map(|t| match &t.view {
                    ViewPosition::Text(text) => text.scroll_y,
                    _ => unreachable!(),
                })
                .collect()
        })
        .collect();
    assert_eq!(saved, expected);

    drop(rt);
    let mut rt = boot(WorkbenchState::open_for_tests(root).unwrap());
    rt.with_tx(|s, tx| restore_session_state(s, MAIN_WINDOW_KEY, &captured, tx));
    rt.settle_frames(12);
    assert!(rt.active_text().starts_with("d.md"));
    let slots = rt.main_win().sub.dock.pane_order();
    assert_eq!(slots.len(), 2);
    for (i, slot) in slots.into_iter().enumerate() {
        let p = &rt.main_win().sub.dock.panes[&slot];
        let before = p.scroll_y.get();
        assert!(
            (before - expected[i].last().unwrap()).abs() < 3.,
            "after restore: pane {i} was at {before}"
        );
        for (j, tab) in p.all_tabs().into_iter().enumerate() {
            rt.with_tx(|s, tx| activate_pane_tab(s, MAIN_WINDOW_KEY, slot, &tab, tx));
            rt.settle_frames(4);
            let actual = rt.main_win().editor_scroll_y.get();
            assert!(
                (actual - expected[i][j]).abs() < 3.,
                "pane={i} tab={j} actual={actual} expected={}",
                expected[i][j]
            );
        }
    }
}

#[test]
fn closing_a_tab_presents_its_previous_position_and_retires_an_empty_split() {
    let mut rt = crate::test_support::TestWorkbench::new()
        .unwatched()
        .with_file("a.md", "Source row\n\n".repeat(65))
        .with_file("b.md", "Peer row\n\n".repeat(65))
        .open_markdown("a.md")
        .live()
        .boot_strict((1300., 780.), true);
    let source = rt.active_doc();
    set_y(&mut rt, 1130.);
    rt.press_cmd('\\');
    rt.settle();
    set_y(&mut rt, 880.);
    rt.with_tx(|s, tx| open_workspace_path(s, MAIN_WINDOW_KEY, "b.md", false, tx).unwrap());
    rt.settle();
    set_y(&mut rt, 1490.);
    rt.press_cmd('w');
    rt.settle();
    assert_eq!(rt.active_doc(), source);
    let y = rt.main_win().editor_scroll_y.get();
    assert!(
        (y - 880.).abs() < 2.,
        "closing b should return to a in the right split: got {y}"
    );
    rt.press_cmd('w');
    rt.settle();
    assert_eq!(rt.main_win().sub.dock.pane_count(), 1);
    let y = rt.main_win().editor_scroll_y.get();
    assert!(
        (y - 1130.).abs() < 2.,
        "return to the original pane: got {y}"
    );
    assert_eq!(rt.active_doc(), source);
    assert_eq!(
        rt.state
            .workspace
            .document(source)
            .unwrap()
            .pane_ids()
            .count(),
        1
    );
}

#[test]
fn leaving_workspace_tools_and_resource_previews_keeps_the_reading_position() {
    let mut failed = Vec::new();
    for lines in [76, 2700] {
        for action in [
            "settings",
            "studio",
            "tasks",
            "resource",
            "review",
            "artifacts",
            "folders",
            "problems",
            "tasks-tab",
        ] {
            let mut rt = crate::test_support::TestWorkbench::new()
                .unwatched()
                .with_file("source.md", "Source row\n\n".repeat(lines))
                .with_file("asset.bin", [0, 1, 2])
                .open_markdown("source.md")
                .live()
                .enable_all_plugins()
                .boot_strict((1370., 800.), false);
            let source = rt.active_doc();
            set_y(&mut rt, 1234.);
            rt.with_tx(|s, tx| match action {
                "resource" => {
                    open_workspace_path(s, MAIN_WINDOW_KEY, "asset.bin", true, tx).unwrap()
                }
                "tasks" | "tasks-tab" => {
                    dispatch_status_action(s, MAIN_WINDOW_KEY, StatusAction::ToggleTaskCenter, tx)
                }
                _ => dispatch_command_effect(
                    s,
                    MAIN_WINDOW_KEY,
                    match action {
                        "settings" => CommandEffect::Settings,
                        "studio" => CommandEffect::OpenSyntaxStudio,
                        "review" => CommandEffect::OpenReview,
                        "artifacts" => CommandEffect::OpenArtifacts,
                        "folders" => CommandEffect::OpenFolders,
                        _ => CommandEffect::OpenProblems,
                    },
                    tx,
                ),
            });
            rt.settle();
            assert!(
                !matches!(
                    rt.main_win().sub.dock.active_tab(),
                    Some(PaneTab::Document(_))
                ),
                "{action}"
            );
            match action {
                "tasks" => rt.with_tx(|s, tx| {
                    dispatch_status_action(s, MAIN_WINDOW_KEY, StatusAction::CloseTaskCenter, tx)
                }),
                "tasks-tab" => rt.click_settle(&format!("tab-{source:?}")),
                "settings" => {
                    rt.with_tx(|s, tx| crate::settings_host::close_settings(s, MAIN_WINDOW_KEY, tx))
                }
                "studio" => rt.with_tx(|s, tx| {
                    dispatch_studio_action(
                        s,
                        MAIN_WINDOW_KEY,
                        crate::syntax_studio::StudioHostAction::Close,
                        Some(tx),
                    )
                }),
                _ => rt.press_cmd('w'),
            }
            rt.settle();
            let y = rt.main_win().editor_scroll_y.get();
            if rt.main_win().sub.dock.active_tab() != Some(&PaneTab::Document(source))
                || (y - 1234.).abs() > 2.
            {
                failed.push((
                    lines,
                    action,
                    y,
                    rt.main_win().sub.dock.active_tab().cloned(),
                ));
            }
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
}

#[test]
fn plain_text_session_restores_distinct_pane_selections_and_viewports() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let source = "# Not a heading\n\nlet raw = true;\n\n".repeat(1200);
    fs::write(root.join("notes.txt"), &source).unwrap();
    let mut rt = boot(WorkbenchState::open_for_tests(root).unwrap());
    rt.with_tx(|s, tx| open_workspace_path(s, MAIN_WINDOW_KEY, "notes.txt", false, tx).unwrap());
    assert!(rt.settle_until(5000, 1, |r| {
        r.state.windows[MAIN_WINDOW_KEY]
            .sub
            .resource_tabs
            .is_empty()
    }));
    rt.select_range(2..5);
    set_y(&mut rt, 696.);
    rt.press_cmd('\\');
    rt.settle();
    rt.select_range(17..24);
    set_y(&mut rt, 1420.);
    let saved = capture_session_state(&rt.state, MAIN_WINDOW_KEY);
    assert_eq!(saved.panes.len(), 2);
    assert_eq!(saved.active_pane, 1);
    drop(rt);
    let mut rt = boot(WorkbenchState::open_for_tests(root).unwrap());
    rt.with_tx(|s, tx| restore_session_state(s, MAIN_WINDOW_KEY, &saved, tx));
    rt.settle();
    let id = rt.active_doc();
    let doc = rt.state.workspace.document(id).unwrap();
    assert_eq!(doc.pane_ids().count(), 2);
    assert!(rt.main_win().sub.resource_tabs.is_empty());
    let dock = &rt.main_win().sub.dock;
    for (slot, (a, b, y)) in dock
        .pane_order()
        .iter()
        .zip([(2, 5, 696.), (17, 24, 1420.)])
    {
        let pane = &dock.panes[slot];
        let editor = doc.pane(pane.editor_panes[&id]).unwrap();
        assert_eq!(
            editor.projection(),
            pica_editor::ProjectionPolicy::RawSource
        );
        let primary = editor.selections().primary();
        assert_eq!((primary.anchor.get(), primary.head.get()), (a, b));
        assert!(
            (pane.scroll_y.get() - y).abs() < 3.,
            "slot={slot:?} got={} want={y} saved={saved:?}",
            pane.scroll_y.get()
        );
    }
}

#[test]
fn navigating_back_to_closed_source_keeps_the_destination_even_after_a_truncation() {
    let (temp, mut rt) = navigation_fixture();
    for (file, offset, expected) in [("example.txt", 7, 7), ("short.txt", 200, 12)] {
        fs::write(temp.path().join(file), "abcdef ghijk").unwrap();
        rt.update(|s, tx| {
            super::commands_nav::navigate_to_place(
                s,
                MAIN_WINDOW_KEY,
                crate::dock::NavPlace::Document {
                    path: file.to_owned(),
                    offset,
                },
                tx,
            );
        });
        let id = rt.active_doc();
        assert_eq!(rt.state.workspace.document_path(id).unwrap().as_str(), file);
        let pane = rt.state.document_and_pane(id).unwrap().1;
        assert_eq!(pane.projection(), ProjectionPolicy::RawSource);
        assert_eq!(
            pane.selections().primary().head,
            BufferOffset::new(expected)
        );
    }
}
