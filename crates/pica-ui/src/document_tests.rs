// Assertions should abort the test rather than being rewritten for clippy.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{BufferMetadata, BufferOffset, Selection, SelectionSet};
use pica_workspace::WorkspaceConfig;

use super::*;

fn session(source: &str) -> (DocumentSession, pica_editor::PaneId) {
    let mut document = DocumentSession::new(
        Rope::from(source),
        BufferMetadata::default(),
        WorkspaceConfig::default().dialect,
    );
    let pane = document.attach_pane();
    (document, pane)
}

fn project(
    document: &DocumentSession,
    pane: pica_editor::PaneId,
    policy: ProjectionPolicy,
) -> DocumentSnapshot {
    snapshot(
        document,
        document.pane(pane).expect("attached pane"),
        policy,
    )
}

fn assert_run_sources(document: &DocumentSession, snapshot: &DocumentSnapshot) {
    assert_eq!(snapshot.block_count, document.syntax().top_level_count());
    assert_eq!(snapshot.blocks.len(), snapshot.block_count);
    for (block_index, block) in snapshot.blocks.iter().enumerate() {
        assert_eq!(block.index, block_index);
        assert_eq!(
            block.range,
            document.syntax().top_level_range(block_index).unwrap()
        );
        let mut leaf_start = block.range.start;
        for (leaf_index, leaf) in block.leaves.iter().enumerate() {
            assert_eq!(leaf.index, leaf_index);
            assert_eq!(leaf.range.start, leaf_start);
            assert!(leaf.content_range.start >= leaf.range.start);
            assert!(leaf.content_range.end <= leaf.range.end);
            leaf_start = leaf.range.end;
            for run in &leaf.runs {
                assert!(run.range.start >= leaf.range.start);
                assert!(run.range.end <= leaf.range.end);
                assert!(document.text().is_char_boundary(run.range.start));
                assert!(document.text().is_char_boundary(run.range.end));
                assert_eq!(run.text, document.text().slice(run.range.clone()));
            }
        }
        assert_eq!(leaf_start, block.range.end);
    }
}

#[test]
fn raw_source_preserves_cjk_emoji_and_crlf_from_rope_runs() {
    let source = "前🙂 *强调*\r\n后 **粗体**\r\n尾";
    let (document, pane) = session(source);
    let snapshot = project(&document, pane, ProjectionPolicy::RawSource);

    assert_eq!(snapshot.policy, ProjectionPolicy::RawSource);
    assert_eq!(snapshot.revision, document.revision());
    assert!(!snapshot.dirty);
    assert_eq!(snapshot.visible_text(), source);
    assert!(
        snapshot.blocks[0].leaves[0]
            .runs
            .iter()
            .any(|run| run.text == "\r\n")
    );
    assert!(
        snapshot.blocks[0].leaves[0]
            .runs
            .iter()
            .any(|run| run.style.contains(RunStyle::EMPHASIS))
    );
    assert!(
        snapshot.blocks[0].leaves[0]
            .runs
            .iter()
            .any(|run| run.style.contains(RunStyle::STRONG))
    );
    assert_run_sources(&document, &snapshot);
}

#[test]
fn live_uses_presentation_folds_and_preserves_multibyte_text() {
    let source = "前🙂 *强调*\r\n后 **粗体**\r\n尾";
    let (document, pane) = session(source);
    let snapshot = project(&document, pane, ProjectionPolicy::LiveWysiwyg);

    let emphasis_at = BufferOffset::new(source.find("强调").unwrap());
    assert_eq!(snapshot.visible_text(), "前🙂 强调\r\n后 粗体\r\n尾");
    assert!(snapshot.blocks[0].leaves[0].runs.iter().any(|run| {
        run.text == "强调"
            && run.range == (emphasis_at..emphasis_at + "强调".len())
            && run.style.contains(RunStyle::EMPHASIS)
    }));
    let strong_at = BufferOffset::new(source.find("粗体").unwrap());
    assert!(snapshot.blocks[0].leaves[0].runs.iter().any(|run| {
        run.text == "粗体"
            && run.range == (strong_at..strong_at + "粗体".len())
            && run.style.contains(RunStyle::STRONG)
    }));
    assert_run_sources(&document, &snapshot);
}

#[test]
fn links_and_math_keep_typed_semantic_data() {
    let source = "[链接🙂](https://example.com/文档) and $x^2$\r\n\r\n$$\r\nx^2\r\n$$";
    let (document, pane) = session(source);
    let snapshot = project(&document, pane, ProjectionPolicy::LiveWysiwyg);

    assert!(snapshot.blocks[0].leaves[0].runs.iter().any(|run| {
        run.style.contains(RunStyle::LINK)
            && run
                .link
                .as_ref()
                .is_some_and(|target| target.destination.contains("example.com"))
    }));
    assert!(
        snapshot.blocks[0].leaves[0]
            .runs
            .iter()
            .any(|run| run.style.contains(RunStyle::MATH))
    );
    assert!(
        snapshot
            .blocks
            .iter()
            .flat_map(|block| &block.leaves)
            .any(|leaf| matches!(leaf.kind, LeafKind::MathBlock))
    );
    assert_run_sources(&document, &snapshot);
}

#[test]
fn selections_reveal_live_source_delimiters() {
    let source = "before *强调🙂* after\n\nnext **other**";
    let (mut document, pane) = session(source);
    let emphasis_start = BufferOffset::new(source.find("强调").unwrap());
    let emphasis_end = emphasis_start + "强调🙂".len();
    // Collapsed caret reveals surrounding delimiters for editing.
    document
        .pane_mut(pane)
        .unwrap()
        .set_selections(SelectionSet::single(Selection::caret(emphasis_start)));
    let snapshot = project(&document, pane, ProjectionPolicy::LiveWysiwyg);

    assert!(snapshot.visible_text().starts_with("before *强调🙂* after"));
    assert!(snapshot.visible_text().contains("next other"));
    assert_run_sources(&document, &snapshot);

    // Non-empty range selection keeps delimiters folded so glyphs never jump.
    document
        .pane_mut(pane)
        .unwrap()
        .set_selections(SelectionSet::single(Selection::new(
            emphasis_start,
            emphasis_end,
        )));
    let selected_snapshot = project(&document, pane, ProjectionPolicy::LiveWysiwyg);
    assert!(
        selected_snapshot
            .visible_text()
            .starts_with("before 强调🙂 after")
    );
    assert!(selected_snapshot.visible_text().contains("next other"));
    assert_run_sources(&document, &selected_snapshot);
}

#[test]
fn marked_range_reveals_live_source_delimiters() {
    let source = "before *强调🙂* after";
    let (mut document, pane) = session(source);
    let start = BufferOffset::new(source.find('*').unwrap());
    let end = BufferOffset::new(source.rfind('*').unwrap() + 1);
    document
        .pane_mut(pane)
        .unwrap()
        .set_marked_range(Some(start..end));
    let snapshot = project(&document, pane, ProjectionPolicy::LiveWysiwyg);

    assert_eq!(snapshot.visible_text(), source);
    assert_run_sources(&document, &snapshot);
}

#[test]
fn snapshots_are_revision_tagged_and_never_own_document_history() {
    let (mut document, pane) = session("first");
    let before = project(&document, pane, ProjectionPolicy::RawSource);
    let edit = pica_buffer::TextEdit::replace(BufferOffset::new(5)..BufferOffset::new(5), " 🙂");
    document
        .commit(
            Some(pane),
            &pica_buffer::Transaction::new(vec![edit]),
            Some(before.revision),
            pica_buffer::Timestamp::from_millis(0),
        )
        .unwrap();

    assert!(!before.dirty);
    assert_eq!(before.visible_text(), "first");
    assert_ne!(before.revision, document.revision());
    let after = project(&document, pane, ProjectionPolicy::RawSource);
    assert!(after.dirty);
    assert_eq!(after.visible_text(), "first 🙂");
    assert_run_sources(&document, &after);
}

#[test]
fn nested_blocks_keep_their_semantics_and_exact_source_ranges() {
    let source =
        "# 标题🙂\r\n\r\n> 引用 **粗体**\r\n> 第二行 🙂\r\n\r\n```rust\r\nlet 值 = \"🙂\";\r\n```";
    let (document, pane) = session(source);
    let snapshot = project(&document, pane, ProjectionPolicy::LiveWysiwyg);

    assert!(snapshot.blocks.len() >= 3);
    assert!(matches!(
        snapshot.blocks[0].leaves[0].kind,
        LeafKind::Heading { level: 1 }
    ));
    assert_eq!(snapshot.blocks[0].leaves[0].visible_text(), "# 标题🙂");
    assert!(
        snapshot
            .blocks
            .iter()
            .flat_map(|block| &block.leaves)
            .flat_map(|leaf| &leaf.containers)
            .any(|container| matches!(container, Container::Quote))
    );
    assert!(
        snapshot
            .blocks
            .iter()
            .any(|block| block.leaves.iter().any(|leaf| matches!(
                leaf.kind,
                LeafKind::CodeBlock { language: Some(ref language) } if language == "rust"
            )))
    );
    assert_run_sources(&document, &snapshot);
}

#[test]
fn oversized_window_aligns_start_and_end_to_grapheme_zwj_flag_cjk_and_crlf_boundaries() {
    // Construct a >64 KiB single paragraph packed with combining marks, ZWJ family
    // emoji, regional-indicator flags, CJK characters, and CRLF line breaks.
    let unit = "中文e\u{0301}👨‍👩‍👧‍👦🇨🇳🇺🇸\r\n";
    let repeat = (OVERSIZED_BLOCK_BYTES / unit.len()) + 200;
    let source = unit.repeat(repeat);
    assert!(source.len() > OVERSIZED_BLOCK_BYTES);

    let (document, _pane) = session(&source);
    let vp = ViewportProjection::new(
        document.text(),
        document.syntax(),
        ProjectionPolicy::LiveWysiwyg,
        &[],
        None,
    );
    let total_len = document.text().len();
    for caret_raw in [
        0,
        unit.len() * 3,
        total_len / 2,
        total_len.saturating_sub(unit.len() * 2),
        total_len,
    ] {
        let caret =
            crate::editor_motion::snap_to_grapheme(document.text(), BufferOffset::new(caret_raw));
        let block = block_snapshot_projected_for_caret(&document, &vp, 0, Some(caret))
            .expect("oversized block snapshot");
        assert!(block.oversized_bytes.is_some());
        let leaf = &block.leaves[0];
        let win_start = leaf.range.start;
        let win_end = leaf.range.end;
        assert!(
            document.text().is_grapheme_boundary(win_start),
            "window start {win_start:?} must align to grapheme/CRLF boundary (caret={caret:?})"
        );
        assert!(
            document.text().is_grapheme_boundary(win_end),
            "window end {win_end:?} must align to grapheme/CRLF boundary (caret={caret:?})"
        );
        assert!(
            win_end.get() - win_start.get() <= MAX_OVERSIZED_WINDOW_BYTES,
            "window length {} exceeded hard cap {}",
            win_end.get() - win_start.get(),
            MAX_OVERSIZED_WINDOW_BYTES
        );
        assert!(
            caret >= win_start && caret <= win_end,
            "caret {caret:?} must sit inside rendered window {win_start:?}..{win_end:?}"
        );
    }
}

#[test]
fn oversized_giant_combining_cluster_degrades_with_strict_byte_cap_at_start_and_end() {
    // Exact Issue #474 pathological input: "a" + 40,000 U+0301 COMBINING ACUTE (>64 KiB,
    // one single extended grapheme cluster).
    let mut giant = String::with_capacity(80_010);
    giant.push('a');
    for _ in 0..40_000 {
        giant.push('\u{0301}');
    }
    assert!(giant.len() > OVERSIZED_BLOCK_BYTES);

    // 1. Pure giant grapheme: caret at start and caret at end must remain bounded.
    let (doc_pure, _) = session(&giant);
    let vp_pure = ViewportProjection::new(
        doc_pure.text(),
        doc_pure.syntax(),
        ProjectionPolicy::LiveWysiwyg,
        &[],
        None,
    );
    for caret in [BufferOffset::ZERO, doc_pure.text().end()] {
        let blk = block_snapshot_projected_for_caret(&doc_pure, &vp_pure, 0, Some(caret))
            .expect("oversized snapshot");
        let leaf = &blk.leaves[0];
        let win_len = leaf.range.end.get() - leaf.range.start.get();
        assert!(win_len > 0 && win_len <= MAX_OVERSIZED_WINDOW_BYTES);
        assert!(doc_pure.text().is_char_boundary(leaf.range.start));
        assert!(doc_pure.text().is_char_boundary(leaf.range.end));
        assert!(caret >= leaf.range.start && caret <= leaf.range.end);
    }

    // 2. Giant grapheme followed by normal text: caret at tail snaps window start cleanly
    //    to the grapheme boundary right before "tail_words".
    let with_tail = format!("{giant}tail_words");
    let (doc_tail, _) = session(&with_tail);
    let vp_tail = ViewportProjection::new(
        doc_tail.text(),
        doc_tail.syntax(),
        ProjectionPolicy::LiveWysiwyg,
        &[],
        None,
    );
    let tail_blk =
        block_snapshot_projected_for_caret(&doc_tail, &vp_tail, 0, Some(doc_tail.text().end()))
            .expect("tail snapshot");
    let tail_leaf = &tail_blk.leaves[0];
    assert!(doc_tail.text().is_grapheme_boundary(tail_leaf.range.start));
    assert!(doc_tail.text().is_grapheme_boundary(tail_leaf.range.end));
    assert_eq!(tail_leaf.visible_text(), "tail_words");

    // 3. Normal text followed by giant grapheme: caret at start snaps window end cleanly
    //    to the grapheme boundary right after "head_words".
    let with_head = format!("head_words{giant}");
    let (doc_head, _) = session(&with_head);
    let vp_head = ViewportProjection::new(
        doc_head.text(),
        doc_head.syntax(),
        ProjectionPolicy::LiveWysiwyg,
        &[],
        None,
    );
    let head_blk =
        block_snapshot_projected_for_caret(&doc_head, &vp_head, 0, Some(BufferOffset::ZERO))
            .expect("head snapshot");
    let head_leaf = &head_blk.leaves[0];
    assert!(doc_head.text().is_grapheme_boundary(head_leaf.range.start));
    assert!(doc_head.text().is_grapheme_boundary(head_leaf.range.end));
    assert_eq!(head_leaf.visible_text(), "head_words");
}
