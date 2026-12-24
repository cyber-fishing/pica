use std::fs;

use tempfile::TempDir;

use super::*;
use crate::test_support::{TestWorkbench, write_workspace_file};

fn workspace() -> (TempDir, WorkbenchState) {
    TestWorkbench::new().into_state()
}

fn write(temp: &TempDir, relative: &str, contents: &str) {
    write_workspace_file(&temp.path().join("workspace"), relative, contents);
}

#[test]
fn opens_two_documents_and_preserves_cjk_emoji_and_crlf() {
    let (temp, mut state) = workspace();
    let first_text = "# 第一篇\r\n\r\n你好，Rune！🦀🙂\r\n";
    let second_text = "# Second\n\nNested 中文 🙂\n";
    write(&temp, "第一篇.md", first_text);
    write(&temp, "nested/second.markdown", second_text);

    let first = state.open_markdown("第一篇.md").unwrap();
    let second = state
        .main()
        .open_markdown("nested/second.markdown")
        .unwrap();

    assert_ne!(first, second);
    assert_eq!(state.tabs().tabs(), &[first, second]);
    assert_eq!(state.active_document(), Some(second));
    assert_eq!(state.document_text(first).as_deref(), Some(first_text));
    assert_eq!(state.document_text(second).as_deref(), Some(second_text));
    assert_eq!(
        state.document_path(first).map(WorkspacePath::as_str),
        Some("第一篇.md")
    );
    assert_eq!(
        state
            .main()
            .document_path(second)
            .map(WorkspacePath::as_str),
        Some("nested/second.markdown")
    );
    assert_eq!(
        state.document_revision(first),
        state
            .workspace()
            .document(first)
            .map(|document| document.revision())
    );
}

#[test]
fn reopening_activates_without_duplicating_a_tab() {
    let (temp, mut state) = workspace();
    write(&temp, "first.md", "first");
    write(&temp, "second.md", "second");
    let first = state.open_markdown("first.md").unwrap();
    let second = state.open_markdown("second.md").unwrap();

    assert_eq!(state.open_markdown("./first.md").unwrap(), first);
    assert_eq!(state.tabs().tabs(), &[first, second]);
    assert_eq!(state.active_document(), Some(first));
    assert!(state.activate(second));
    assert_eq!(state.active_document(), Some(second));
}

#[test]
fn close_selects_neighbours_and_releases_only_removed_documents() {
    let (temp, mut state) = workspace();
    write(&temp, "first.md", "first");
    write(&temp, "second.md", "second");
    write(&temp, "third.md", "third");
    let first = state.open_markdown("first.md").unwrap();
    let second = state.open_markdown("second.md").unwrap();
    let third = state.open_markdown("third.md").unwrap();

    assert!(state.activate(second));
    assert_eq!(state.main().close(second).unwrap(), Some(third));
    assert_eq!(state.tabs().tabs(), &[first, third]);
    assert!(state.workspace().document(first).is_some());
    assert!(state.workspace().document(second).is_none());
    assert!(state.workspace().document(third).is_some());

    assert_eq!(state.main().close(third).unwrap(), Some(first));
    assert_eq!(state.main().close(third).unwrap(), Some(first));
    assert!(state.workspace().document(first).is_some());
    assert_eq!(state.main().close(first).unwrap(), None);
    assert!(state.tabs().is_empty());
    assert!(state.workspace().document(first).is_none());
}

#[test]
fn closing_a_non_active_tab_keeps_the_active_document() {
    let (temp, mut state) = workspace();
    write(&temp, "first.md", "first");
    write(&temp, "second.md", "second");
    let first = state.open_markdown("first.md").unwrap();
    let second = state.open_markdown("second.md").unwrap();

    assert_eq!(state.main().close(first).unwrap(), Some(second));
    assert_eq!(state.active_document(), Some(second));
    assert_eq!(state.tabs().tabs(), &[second]);
    assert!(state.workspace().document(first).is_none());
    assert!(state.workspace().document(second).is_some());
}

#[test]
fn insertion_enter_and_both_deletions_edit_the_real_session() {
    let (temp, mut state) = workspace();
    write(&temp, "note.md", "");
    let id = state.open_markdown("note.md").unwrap();
    assert_eq!(state.projection(), Some(ProjectionPolicy::RawSource));
    assert!(!state.insert_text(""));
    assert!(state.insert_text("a"));
    assert!(state.main().enter());
    assert!(state.insert_text("bc"));
    assert_eq!(state.document_text(id).as_deref(), Some("a\nbc"));
    assert!(state.main().backspace());
    assert_eq!(state.document_text(id).as_deref(), Some("a\nb"));
    assert!(state.main().move_caret(Direction::Left, false));
    assert!(state.main().delete_forward());
    assert_eq!(state.document_text(id).as_deref(), Some("a\n"));
    assert!(state.main().backspace());
    assert_eq!(state.document_text(id).as_deref(), Some("a"));
    assert!(!state.main().delete_forward());
    assert!(state.is_dirty());
    assert_ne!(state.document_revision(id), Some(Revision::default()));
}

#[test]
fn cjk_and_emoji_move_and_select_by_grapheme() {
    let (temp, mut state) = workspace();
    write(
        &temp,
        "graphemes.md",
        "中👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}🙂",
    );
    let id = state.open_markdown("graphemes.md").unwrap();
    let mut ends = Vec::new();
    for _ in 0..4 {
        assert!(state.main().move_caret(Direction::Right, true));
        let (_, pane) = state.document_and_pane(id).unwrap();
        ends.push(pane.selections().primary().head.get());
    }
    assert_eq!(ends, vec![3, 28, 31, 35]);
    assert_eq!(
        state.selected_text().as_deref(),
        Some("中👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}🙂")
    );
    assert!(!state.main().move_caret(Direction::Right, true));
    assert!(state.main().move_caret(Direction::Left, false));
    assert_eq!(state.selected_text(), None);
    assert!(
        state
            .main()
            .select_buffer_range(BufferOffset::new(28)..BufferOffset::new(35), false,)
    );
    assert_eq!(state.selected_text().as_deref(), Some("e\u{301}🙂"));
    assert!(state.main().backspace());
    assert_eq!(
        state.document_text(id).as_deref(),
        Some("中👨\u{200d}👩\u{200d}👧\u{200d}👦")
    );
    assert!(
        !state
            .main()
            .select_buffer_range(BufferOffset::new(1)..BufferOffset::new(2), false)
    );
}

#[test]
fn selection_and_cut_use_core_commands() {
    let (temp, mut state) = workspace();
    write(&temp, "cut.md", "你好🙂");
    let id = state.open_markdown("cut.md").unwrap();
    assert_eq!(state.selected_text(), None);
    assert!(!state.main().cut_selection());
    assert!(
        state
            .main()
            .select_buffer_range(BufferOffset::new(3)..BufferOffset::new(10), false,)
    );
    assert_eq!(state.selected_text().as_deref(), Some("好🙂"));
    assert!(state.main().cut_selection());
    assert_eq!(state.document_text(id).as_deref(), Some("你"));
    assert!(state.select_all());
    assert_eq!(state.selected_text().as_deref(), Some("你"));
    assert!(state.insert_text("完成"));
    assert_eq!(state.document_text(id).as_deref(), Some("完成"));
}

#[test]
fn crlf_is_preserved_by_enter_and_atomic_save() {
    let (temp, mut state) = workspace();
    write(&temp, "windows.md", "前\r\n后\r\n");
    let id = state.open_markdown("windows.md").unwrap();
    assert!(state.main().move_caret(Direction::Right, false));
    assert!(state.main().enter());
    assert_eq!(state.document_text(id).as_deref(), Some("前\r\n\r\n后\r\n"));
    state.save_active().unwrap();
    assert!(!state.document_is_dirty(id).unwrap());
    assert_eq!(
        state.document_saved_revision(id),
        state.document_revision(id)
    );
    assert_eq!(
        fs::read_to_string(temp.path().join("workspace/windows.md")).unwrap(),
        "前\r\n\r\n后\r\n"
    );
    assert_eq!(state.status(), Some("Saved windows.md"));
    state.main().clear_status();
    assert_eq!(state.status(), None);
}

#[test]
fn undo_and_redo_are_bound_to_the_active_session() {
    let (temp, mut state) = workspace();
    write(&temp, "history.md", "");
    let id = state.open_markdown("history.md").unwrap();
    assert!(!state.undo());
    assert!(state.insert_text("first"));
    assert!(state.undo());
    assert_eq!(state.document_text(id).as_deref(), Some(""));
    assert!(state.main().redo());
    assert_eq!(state.document_text(id).as_deref(), Some("first"));
    assert!(state.undo());
    assert!(state.main().redo());
    assert_eq!(state.document_text(id).as_deref(), Some("first"));
}

#[test]
fn every_tab_has_an_independent_pane_selection_and_projection() {
    let (temp, mut state) = workspace();
    write(&temp, "first.md", "first🙂");
    write(&temp, "second.md", "second");
    let first = state.open_markdown("first.md").unwrap();
    assert!(state.select_all());
    assert!(state.set_projection(ProjectionPolicy::LiveWysiwyg));
    let second = state.open_markdown("second.md").unwrap();
    assert!(state.main().move_caret(Direction::Right, false));
    assert!(state.insert_text("S"));
    assert_eq!(state.document_text(second).as_deref(), Some("sSecond"));
    assert_eq!(state.document_text(first).as_deref(), Some("first🙂"));
    assert!(state.activate(first));
    assert_eq!(state.selected_text().as_deref(), Some("first🙂"));
    assert_eq!(state.projection(), Some(ProjectionPolicy::LiveWysiwyg));
    assert_eq!(
        state
            .workspace()
            .document(first)
            .unwrap()
            .pane_ids()
            .count(),
        1
    );
    assert_eq!(
        state
            .workspace()
            .document(second)
            .unwrap()
            .pane_ids()
            .count(),
        1
    );
    assert!(state.activate(second));
    assert_eq!(state.projection(), Some(ProjectionPolicy::RawSource));
    assert_eq!(state.selected_text(), None);
}

#[test]
fn save_failure_preserves_dirty_text_and_reports_the_error() {
    let (temp, mut state) = workspace();
    write(&temp, "failure.md", "saved");
    let id = state.open_markdown("failure.md").unwrap();
    assert!(state.insert_text("draft"));
    fs::remove_file(temp.path().join("workspace/failure.md")).unwrap();
    let error = state.save_active().unwrap_err();
    assert!(matches!(
        error,
        WorkbenchError::Workspace(WorkspaceError::DiskChanged { .. })
    ));
    assert!(
        state
            .status()
            .is_some_and(|status| status.contains("could not save failure.md"))
    );
    assert!(state.is_dirty());
    assert_eq!(state.document_text(id).as_deref(), Some("draftsaved"));
    assert!(state.main().close(id).is_err());
}

#[test]
fn dirty_close_is_refused_until_save() {
    let (temp, mut state) = workspace();
    write(&temp, "dirty.md", "saved");
    let id = state.open_markdown("dirty.md").unwrap();
    assert!(state.insert_text("draft"));
    let error = state.main().close(id).unwrap_err();
    assert!(matches!(
        error,
        WorkbenchError::UnsavedChanges { ref path } if path.as_str() == "dirty.md"
    ));
    assert_eq!(error.to_string(), "save changes before closing: dirty.md");
    assert_eq!(
        state.status(),
        Some("save changes before closing: dirty.md")
    );
    assert_eq!(state.active_document(), Some(id));
    assert_eq!(
        state
            .main()
            .workspace()
            .document(id)
            .unwrap()
            .pane_ids()
            .count(),
        1
    );
    state.save_active().unwrap();
    assert_eq!(state.status(), Some("Saved dirty.md"));
    assert_eq!(state.main().close(id).unwrap(), None);
    assert!(state.workspace().document(id).is_none());
    assert!(state.tabs().tabs().is_empty());
    assert_eq!(state.status(), None);
    state.save_active().unwrap();
    assert_eq!(state.status(), None);
}

#[test]
fn ime_preedit_does_not_mutate_rope_and_commit_happens_once() {
    let (temp, mut state) = workspace();
    write(&temp, "ime.md", "你🙂");
    let id = state.open_markdown("ime.md").unwrap();
    let original = state.document_revision(id).unwrap();
    assert!(
        state
            .main()
            .select_buffer_range(BufferOffset::new(3)..BufferOffset::new(7), false,)
    );
    state.main().ime_preedit("好".to_owned());
    assert_eq!(state.composition_text(), Some("好"));
    assert_eq!(state.document_text(id).as_deref(), Some("你🙂"));
    assert_eq!(state.document_revision(id), Some(original));
    assert!(!state.is_dirty());
    let (_, pane) = state.document_and_pane(id).unwrap();
    assert_eq!(
        pane.marked_range(),
        Some(BufferOffset::new(3)..BufferOffset::new(7))
    );
    state.main().ime_preedit("好的".to_owned());
    assert_eq!(state.composition_text(), Some("好的"));
    assert_eq!(state.document_revision(id), Some(original));
    assert!(!state.main().enter());
    assert!(!state.main().backspace());
    assert!(!state.main().delete_forward());
    assert!(state.main().ime_commit("好🙂".to_owned()));
    assert_eq!(state.document_text(id).as_deref(), Some("你好🙂"));
    assert_eq!(state.composition_text(), None);
    assert_eq!(state.document_and_pane(id).unwrap().1.marked_range(), None);
    assert!(!state.main().ime_commit(String::new()));
    assert_eq!(state.document_text(id).as_deref(), Some("你好🙂"));
}

#[test]
fn composition_is_isolated_and_cancelled_by_tab_changes_and_close() {
    let (temp, mut state) = workspace();
    write(&temp, "first.md", "first");
    write(&temp, "second.md", "second");
    let first = state.open_markdown("first.md").unwrap();
    let second = state.open_markdown("second.md").unwrap();
    assert!(state.activate(first));
    state.main().ime_preedit("一".to_owned());
    assert!(state.activate(second));
    assert_eq!(state.composition_text(), None);
    assert_eq!(
        state
            .main()
            .document_and_pane(first)
            .unwrap()
            .1
            .marked_range(),
        None
    );
    assert_eq!(
        state
            .main()
            .document_and_pane(second)
            .unwrap()
            .1
            .marked_range(),
        None
    );
    state.main().ime_preedit("二".to_owned());
    state.main().ime_preedit(String::new());
    assert_eq!(state.composition_text(), None);
    assert_eq!(
        state
            .main()
            .document_and_pane(second)
            .unwrap()
            .1
            .marked_range(),
        None
    );
    assert_eq!(state.document_text(second).as_deref(), Some("second"));
    state.main().ime_preedit("三".to_owned());
    assert_eq!(state.main().close(second).unwrap(), Some(first));
    assert_eq!(state.composition_text(), None);
    assert_eq!(state.document_text(second), None);
}

#[test]
fn rejects_non_markdown_and_workspace_escape_without_opening_tabs() {
    let (temp, mut state) = workspace();
    write(&temp, "notes.txt", "plain text");
    fs::write(temp.path().join("outside.md"), "outside").unwrap();

    let error = state.open_markdown("notes.txt").unwrap_err();
    assert!(matches!(
        error,
        WorkbenchError::NotMarkdown { ref path } if path.as_str() == "notes.txt"
    ));
    assert_eq!(error.to_string(), "not a Markdown document: notes.txt");

    let error = state.open_markdown("../outside.md").unwrap_err();
    assert!(matches!(
        error,
        WorkbenchError::Workspace(WorkspaceError::OutsideWorkspace { .. })
    ));
    assert!(state.tabs().is_empty());
    assert_eq!(state.workspace().open_documents().count(), 0);
}

#[test]
fn undo_splits_across_caret_relocations_and_time_gaps() {
    let (temp, mut state) = workspace();
    write(&temp, "note.md", "alpha\n\nbeta\n");
    let id = state.open_markdown("note.md").unwrap();

    // Type at start of document.
    state.insert_text("123 ");
    assert_eq!(
        state.document_text(id).as_deref(),
        Some("123 alpha\n\nbeta\n")
    );

    // Relocate caret via `select_buffer_range` (same path as mouse click / jump) and type again
    // immediately within the same millisecond: must NOT coalesce with the earlier paragraph!
    let end = pica_buffer::TextSource::end(state.workspace().document(id).unwrap().text());
    assert!(state.select_buffer_range(end..end, false));
    state.insert_text("gamma");
    assert_eq!(
        state.document_text(id).as_deref(),
        Some("123 alpha\n\nbeta\ngamma")
    );

    assert!(state.undo());
    assert_eq!(
        state.document_text(id).as_deref(),
        Some("123 alpha\n\nbeta\n"),
        "single Cmd+Z after caret jump must only undo edits at the new location"
    );

    // Advance logical clock past the 1s coalesce window and type twice in separate bursts.
    state.advance_clock_for_tests(1500);
    state.insert_text("first ");
    state.advance_clock_for_tests(1500);
    state.insert_text("second");
    assert!(state.undo());
    assert_eq!(
        state.document_text(id).as_deref(),
        Some("123 alpha\n\nbeta\nfirst "),
        "typing bursts separated by > 1s must form distinct undo steps"
    );
}

#[test]
fn block_cache_bounds_entries_and_retains_nearest_blocks() {
    let (temp, mut state) = workspace();
    let source = "paragraph\n\n".repeat(MAX_BLOCK_CACHE_ENTRIES + 80);
    write(&temp, "big.md", &source);
    let id = state.open_markdown("big.md").unwrap();
    let doc = state.workspace().document(id).unwrap();
    let viewport = pica_editor::ViewportProjection::new(
        doc.text(),
        doc.syntax(),
        ProjectionPolicy::LiveWysiwyg,
        &[],
        None,
    );
    let cached = CachedSnapshot {
        id,
        revision: doc.revision().get(),
        syntax: doc.syntax().clone(),
        policy: ProjectionPolicy::LiveWysiwyg,
        reveal: Vec::new(),
        has_oversized: false,
        oversized_caret: None,
        snapshot: None,
        viewport,
        block_cache: std::cell::RefCell::new(std::collections::HashMap::new()),
        rendered_oversized: std::cell::RefCell::new(std::collections::HashMap::new()),
        doc_meta: std::cell::RefCell::new(None),
        frontmatter: Default::default(),
    };

    let total = MAX_BLOCK_CACHE_ENTRIES + 60;
    for index in 0..total {
        let block = crate::document::block_snapshot_projected(doc, &cached.viewport, index)
            .expect("block snapshot");
        cached.insert_block(index, std::sync::Arc::new(block));
        assert!(cached.block_cache.borrow().len() <= MAX_BLOCK_CACHE_ENTRIES);
    }

    let map = cached.block_cache.borrow();
    assert!(map.contains_key(&(total - 1)));
    assert!(!map.contains_key(&0));
}

#[test]
fn ime_preedit_freezes_smart_pair_wrap_and_skip_over_across_modes() {
    for policy in [ProjectionPolicy::RawSource, ProjectionPolicy::LiveWysiwyg] {
        let (temp, mut state) = workspace();
        write(&temp, "pair.md", "()");
        let id = state.open_markdown("pair.md").unwrap();
        state.set_projection(policy);
        assert!(state.select_buffer_range(BufferOffset::new(1)..BufferOffset::new(1), false));

        // Active CJK preedit establishes `marked_range = 1..1`: calling `smart_insert_text("(")`
        // must NOT prematurely cancel marked_range before core's composition guard runs.
        state.main().ime_preedit("か".to_owned());
        assert_eq!(
            state.document_and_pane(id).unwrap().1.marked_range(),
            Some(BufferOffset::new(1)..BufferOffset::new(1))
        );
        assert!(state.test_main().smart_insert_text("("));
        assert_eq!(
            state.document_text(id).as_deref(),
            Some("(()"),
            "{policy:?}: active IME composition must freeze auto-pair and insert literal `(`"
        );
        assert_eq!(state.composition_text(), None);
        assert_eq!(state.document_and_pane(id).unwrap().1.marked_range(), None);

        // Closing delimiter during active preedit must NOT skip over; inserts literal `)`.
        let _ = state.select_buffer_range(BufferOffset::new(2)..BufferOffset::new(2), false);
        state.main().ime_preedit("日本語🙂".to_owned());
        assert!(state.test_main().smart_insert_text(")"));
        assert_eq!(
            state.document_text(id).as_deref(),
            Some("(())"),
            "{policy:?}: active IME composition must freeze closing-delimiter skip-over"
        );
        assert_eq!(state.composition_text(), None);
        assert_eq!(state.document_and_pane(id).unwrap().1.marked_range(), None);

        // Markdown delimiters during active preedit on a non-empty selection must NOT wrap.
        let end = BufferOffset::new(state.document_text(id).unwrap().len());
        assert!(state.select_buffer_range(BufferOffset::ZERO..end, false));
        assert!(state.insert_text("word"));
        assert!(state.select_buffer_range(BufferOffset::ZERO..BufferOffset::new(4), false));
        state.main().ime_preedit("漢".to_owned());
        assert!(state.test_main().smart_insert_text("*"));
        assert_eq!(
            state.document_text(id).as_deref(),
            Some("*"),
            "{policy:?}: active IME composition must freeze selection wrapping"
        );
        assert_eq!(state.composition_text(), None);

        // Non-composition smart auto-pair, selection wrap, and skip-over remain intact.
        assert!(state.select_buffer_range(BufferOffset::ZERO..BufferOffset::new(1), false));
        assert!(state.insert_text("()"));
        assert!(state.select_buffer_range(BufferOffset::new(1)..BufferOffset::new(1), false));
        assert!(state.test_main().smart_insert_text("("));
        assert_eq!(
            state.document_text(id).as_deref(),
            Some("(())"),
            "{policy:?}: ordinary non-IME typing still auto-pairs"
        );
        assert!(state.test_main().smart_insert_text(")"));
        assert_eq!(
            state.document_text(id).as_deref(),
            Some("(())"),
            "{policy:?}: ordinary non-IME closing delimiter still skips over"
        );
        assert_eq!(
            state
                .document_and_pane(id)
                .unwrap()
                .1
                .selections()
                .primary()
                .head,
            BufferOffset::new(3)
        );
    }

    // Reading mode rejects both preedit and smart insert without mutating text.
    let (temp, mut state) = workspace();
    write(&temp, "ro.md", "()");
    let id = state.open_markdown("ro.md").unwrap();
    state.set_projection(ProjectionPolicy::Reading);
    assert!(state.select_buffer_range(BufferOffset::new(1)..BufferOffset::new(1), false));
    state.main().ime_preedit("か".to_owned());
    assert_eq!(state.composition_text(), None);
    assert!(!state.test_main().smart_insert_text("("));
    assert_eq!(state.document_text(id).as_deref(), Some("()"));
}

#[test]
fn closing_document_evicts_only_its_window_caches() {
    for force in [false, true] {
        let (_tmp, mut state) = TestWorkbench::new()
            .unwatched()
            .with_file("first.md", "# One")
            .with_file("second.md", "# Two")
            .into_state();
        let first = state.open_markdown("first.md").unwrap();
        let second = state.open_markdown("second.md").unwrap();
        let stamp = HeightEnvStamp {
            width_bucket: 600,
            theme_epoch: 0,
            policy: ProjectionPolicy::LiveWysiwyg,
            inline_review_gen: 0,
            proposal_sig: 0,
            diff_mode_tag: 0,
        };
        let w = state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        for id in [first, second] {
            let pid = w.active_pane_id(id).unwrap();
            w.sub.ephemeral_code_wrap.insert((id, (0, 0)));
            w.sub.ephemeral_folded_code.insert((id, (0, 0)));
            w.virtual_height_table
                .borrow_mut()
                .record(id, pid, stamp, 0, 32.0);
        }
        if force {
            state.main().force_close(first);
        } else {
            state.main().close(first).unwrap();
        }
        let w = &state.windows[MAIN_WINDOW_KEY];
        assert_eq!(w.virtual_height_table.borrow().measured_count(first), 0);
        assert_eq!(w.virtual_height_table.borrow().measured_count(second), 1);
        assert!(!w.sub.ephemeral_code_wrap.contains(&(first, (0, 0))));
        assert!(w.sub.ephemeral_folded_code.contains(&(second, (0, 0))));
    }
}

#[test]
fn virtual_height_table_preserves_measured_heights_and_stable_ids_across_mid_doc_enter() {
    let mut md = String::from("# Stable Layout\n\n");
    for i in 1..=80 {
        md.push_str(&format!(
            "Paragraph {i}: measured height stability test.\n\n"
        ));
    }
    let (_tmp, mut state) = TestWorkbench::new()
        .unwatched()
        .with_file("long.md", &md)
        .into_state();
    let id = state.open_markdown("long.md").unwrap();
    let pid = state.windows[MAIN_WINDOW_KEY].active_pane_id(id).unwrap();
    let stamp = HeightEnvStamp {
        width_bucket: 680,
        theme_epoch: 1,
        policy: ProjectionPolicy::LiveWysiwyg,
        inline_review_gen: 0,
        proposal_sig: 0,
        diff_mode_tag: 0,
    };

    let (old_count, id_before_10, id_before_40, id_before_120, epoch0) = {
        let doc = state.workspace.document(id).unwrap();
        let syntax = doc.syntax().clone();
        let text = doc.text().clone();
        let count = syntax.top_level_count();
        let mut tbl = state.windows[MAIN_WINDOW_KEY]
            .virtual_height_table
            .borrow_mut();
        let ep = tbl.sync_syntax(id, pid, stamp, &syntax, &text);
        for idx in 0..count {
            tbl.record(id, pid, stamp, idx, 30.0 + (idx as f32) * 1.5);
        }
        (
            count,
            tbl.stable_id(id, 10),
            tbl.stable_id(id, 40),
            tbl.stable_id(id, 120),
            ep,
        )
    };
    assert!(old_count > 130);

    // Insert a brand-new paragraph right after block 20 (changing `top_level_count()`).
    let insert_at = state
        .workspace
        .document(id)
        .unwrap()
        .syntax()
        .top_level_range(20)
        .unwrap()
        .end;
    {
        let doc = state.workspace.document_mut(id).unwrap();
        let tx = pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::insert(
            insert_at,
            "\nInserted mid-doc paragraph.\n",
        )]);
        doc.commit(None, &tx, None, pica_buffer::Timestamp::from_millis(10))
            .unwrap();
    }

    let doc = state.workspace.document(id).unwrap();
    let new_syntax = doc.syntax().clone();
    let new_text = doc.text().clone();
    let new_count = new_syntax.top_level_count();
    let delta = new_count - old_count;
    assert!(delta >= 1, "expected block count growth, delta={delta}");

    let mut tbl = state.windows[MAIN_WINDOW_KEY]
        .virtual_height_table
        .borrow_mut();
    let epoch1 = tbl.sync_syntax(id, pid, stamp, &new_syntax, &new_text);
    assert!(
        epoch1 > epoch0,
        "structural insert must bump topology_epoch"
    );

    // Prefix block IDs and measured heights stay 100% untouched.
    assert_eq!(tbl.stable_id(id, 10), id_before_10);
    assert_eq!(tbl.get(id, pid, stamp, 10), Some(30.0 + 10.0 * 1.5));

    // Suffix block IDs and measured heights shift cleanly to their exact new indices (zero wipe!).
    assert_eq!(tbl.stable_id(id, 40 + delta), id_before_40);
    assert_eq!(tbl.get(id, pid, stamp, 40 + delta), Some(30.0 + 40.0 * 1.5));
    assert_eq!(tbl.stable_id(id, 120 + delta), id_before_120);
    assert_eq!(
        tbl.get(id, pid, stamp, 120 + delta),
        Some(30.0 + 120.0 * 1.5)
    );
    assert!(
        tbl.measured_count(id) >= old_count - 3,
        "measured heights must be incrementally shifted, not wiped: got {} of {old_count}",
        tbl.measured_count(id)
    );
}

#[test]
fn typing_wrap_and_enter_land_in_one_frame_with_zero_spring_jitter() {
    use rune::{Key, KeyEvent};

    let mut md = String::from("# Zero Jitter\n\n");
    for i in 1..=80 {
        md.push_str(&format!(
            "Paragraph {i}: baseline prose line for layout jitter audit.\n\n"
        ));
    }
    let mut rt = TestWorkbench::new()
        .with_file("jitter.md", &md)
        .open_markdown("jitter.md")
        .live()
        .boot_strict((1000.0, 720.0), true);
    let doc_id = rt.state.active_document().unwrap();
    rt.settle();

    // Scroll down so blocks 0..10 are offscreen above and block 16 is near top of viewport.
    rt.with_tx(|s, tx| {
        let key = s.windows[MAIN_WINDOW_KEY].active_scroll_key();
        tx.scroll_to_instant(key, 0.0, 620.0);
    });
    rt.settle();

    // Place caret at the end of a visible block and record measured height count + a block above.
    let target_block = 20;
    let caret_off = rt
        .state
        .workspace
        .document(doc_id)
        .unwrap()
        .syntax()
        .top_level_range(target_block)
        .unwrap()
        .end;
    rt.with_tx(|s, _| {
        s.select_buffer_range(caret_off..caret_off, false);
    });
    rt.settle();
    let measured_before = rt
        .main_win()
        .virtual_height_table
        .borrow()
        .measured_count(doc_id);
    assert!(measured_before >= 8);

    // Press Enter twice (creates new BlankLines + Paragraph) -> must land in 1 single frame
    // with ZERO multi-frame spring oscillation and WITHOUT wiping VirtualHeightTable!
    rt.key(KeyEvent::from(Key::Enter));
    rt.key(KeyEvent::from(Key::Enter));
    rt.step();
    let caret_y_frame1 = rt.element_rect(crate::view::EDITOR_CARET)[1];
    let scroll_y_frame1 = rt.main_win().editor_scroll_y.get();
    let measured_after = rt
        .main_win()
        .virtual_height_table
        .borrow()
        .measured_count(doc_id);
    assert!(
        measured_after >= measured_before.saturating_sub(2),
        "Enter must preserve measured heights incrementally: before={measured_before}, after={measured_after}"
    );

    // Step 12 more animation frames -> caret Y and scroll Y MUST NOT spring-oscillate!
    for _ in 0..12 {
        rt.frame(1.0 / 60.0);
    }
    let caret_y_later = rt.element_rect(crate::view::EDITOR_CARET)[1];
    let scroll_y_later = rt.main_win().editor_scroll_y.get();
    assert!(
        (caret_y_later - caret_y_frame1).abs() < 0.5,
        "Enter must land in 1 frame without spring bounce: frame1={caret_y_frame1}, later={caret_y_later}"
    );
    assert!(
        (scroll_y_later - scroll_y_frame1).abs() < 0.5,
        "scroll viewport must not jitter after Enter: frame1={scroll_y_frame1}, later={scroll_y_later}"
    );
}
