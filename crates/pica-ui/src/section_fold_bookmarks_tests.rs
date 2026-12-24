//! End-to-end headless UI, persistence, memoization, navigation, and layout-audit
//! tests for WS9 (Endogenous Collapsible Sections & Proofs) and WS10 (Line Bookmarks
//! & Reading Jump-Back).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::Path;

use pica_buffer::BufferOffset;
use pica_editor::ProjectionPolicy;
use pica_settings::ThemeSetting;
use pica_sync::sha256_hex;
use pica_workbench::state_graph::g2_runtime::OverlayKind;
use pica_workspace::{
    BookmarkRecord, SIDECAR_META_DIR, SidecarStore, build_line_bookmark_record, resolve_bookmarks,
};
use rune::memo::MemoVerifyMode;
use rune::{Ime, Key};

use crate::bookmarks::{BOOKMARKS_POPOVER_KEY, OUTLINE_BOOKMARKS_STRIP_KEY};
use crate::layout_audit::audit_runtime;
use crate::state::{MAIN_WINDOW_KEY, RightInspectorTab, WindowHost as _, WorkbenchState};
use crate::test_support::{TestRuntime, TestWorkbench};

const FOLD_AND_BOOKMARK_DOC: &str = "\
# 强化学习基础

## 1. 策略梯度定理

定义目标函数 $J(\\theta)$ 并引入引理 1.1。

### 证明：策略梯度定理 <!-- fold -->

对贝尔曼期望方程求导，利用乘积法则展开：

$$
\\nabla_\\theta J(\\theta) = \\mathbb{E}[\\nabla_\\theta \\log \\pi_\\theta(a|s) Q^{\\pi}(s,a)]
$$

这里给出选读证明的最后一行结论。

## 2. 实验结论

正文继续，没有被证明过程打断。

:::proof 引理 1.1 推导
这里是内生零配置的证明折叠块内容。
:::

> [!PROOF]- 选读补充说明
> 这里是标准 Callout 折叠块内容。
";

fn file_sha256(path: &Path) -> String {
    sha256_hex(&fs::read(path).expect("read file for sha256"))
}

fn find_block_index(rt: &TestRuntime, needle: &str) -> usize {
    let doc_id = rt.main_win().active_document_id().expect("active doc");
    let doc = rt.state.workspace.document(doc_id).expect("doc");
    let full = doc.text().to_string();
    let pos = full
        .find(needle)
        .unwrap_or_else(|| panic!("missing needle {needle:?}"));
    doc.syntax()
        .top_level_index_at(BufferOffset::new(pos))
        .expect("block index")
}

#[test]
fn ws9_heading_section_fold_collapses_to_title_persists_sidecar_and_memo_clean() {
    let mut rt = TestWorkbench::new()
        .with_file("rl.md", FOLD_AND_BOOKMARK_DOC)
        .enable_all_plugins()
        .open_markdown("rl.md")
        .projection(ProjectionPolicy::LiveWysiwyg)
        .boot((1280.0, 820.0), false);
    rt.verify_memos(MemoVerifyMode::WARN);
    rt.settle();

    let md_path = rt.root().join("rl.md");
    let sha_before = file_sha256(&md_path);

    // 1. Outline strips `<!-- fold -->` so standard headings stay clean.
    let doc_id = rt.main_win().active_document_id().expect("active doc");
    let doc = rt.state.workspace.document(doc_id).expect("doc");
    let outline_items = pica_markdown::outline(doc.syntax(), doc.text());
    let proof_item = outline_items
        .iter()
        .find(|h| h.title.contains("证明：策略梯度定理"))
        .expect("proof heading in outline");
    assert!(
        !proof_item.title.contains("fold"),
        "outline must strip <!-- fold --> comment: {:?}",
        proof_item.title
    );

    // 2. `### 证明：策略梯度定理 <!-- fold -->` defaults to collapsed in Live mode:
    //    only the heading + quiet folded-count pill render; body blocks have 0pt height.
    let proof_blk = find_block_index(&rt, "### 证明：策略梯度定理");
    let proof_body_blk = find_block_index(&rt, "对贝尔曼期望方程求导");
    let next_sec_blk = find_block_index(&rt, "## 2. 实验结论");
    let pill_key = format!("heading-folded-pill-b{proof_blk}");
    let body_block_key = crate::view::block_key_for_window(rt.main_win(), doc_id, proof_body_blk);
    let next_block_key = crate::view::block_key_for_window(rt.main_win(), doc_id, next_sec_blk);

    assert!(
        rt.has_key(&pill_key),
        "collapsed heading must show quiet folded summary pill"
    );
    let body_rect = rt.element_rect(&body_block_key);
    assert!(
        body_rect[3] <= 0.5,
        "hidden proof body block must collapse to 0pt height, got {body_rect:?}"
    );
    let next_rect = rt.element_rect(&next_block_key);
    assert!(next_rect[3] > 10.0, "following section must remain visible");

    // 3. Zero-config `:::proof` and `> [!PROOF]-` render collapsed by default without `.pica-syntax.toml`.
    let custom_proof_blk = find_block_index(&rt, ":::proof 引理 1.1 推导");
    let custom_toggle_key = format!("custom-syntax-card-toggle-{custom_proof_blk}");
    assert!(
        rt.has_key(&custom_toggle_key),
        "built-in zero-config :::proof card must render"
    );
    let callout_blk = find_block_index(&rt, "> [!PROOF]- 选读补充说明");
    assert!(
        rt.has_key(&format!("callout-fold-b{callout_blk}")),
        "[!PROOF]- callout must render foldable header"
    );

    // 4. Clicking the folded summary pill expands the proof body and persists to `.pica-meta`
    //    without modifying a single byte of `rl.md`.
    rt.click_settle(&pill_key);
    assert!(
        !rt.has_key(&pill_key),
        "expanded proof must hide folded pill"
    );
    let body_rect_expanded = rt.element_rect(&body_block_key);
    assert!(
        body_rect_expanded[3] > 14.0,
        "expanded proof body must take positive height"
    );
    assert_eq!(
        file_sha256(&md_path),
        sha_before,
        "folding/unfolding must never mutate .md bytes"
    );

    // 5. Invoking `toggle_current_section_fold` while caret is inside the proof body snaps
    //    the caret to the heading line and collapses immediately.
    let body_pos = rt.active_text().find("对贝尔曼期望方程求导").unwrap();
    rt.place_caret(body_pos);
    rt.settle();
    rt.update(|s, tx| {
        crate::workbench_host::toggle_current_section_fold(s, MAIN_WINDOW_KEY, tx);
    });
    rt.settle();
    assert!(
        rt.has_key(&pill_key),
        "collapsing while caret was inside body must snap caret to heading and collapse immediately"
    );

    // 6. Active Find match inside the collapsed proof temporarily peeks it open.
    rt.update(|s, tx| {
        crate::find::open(s, MAIN_WINDOW_KEY, false, tx);
    });
    rt.settle();
    rt.ime_frame(Ime::Commit("选读证明的最后一行".to_owned()));
    rt.settle();
    let peeked_rect = rt.element_rect(&body_block_key);
    assert!(
        peeked_rect[3] > 14.0,
        "Find match inside folded proof must temporarily peek body open"
    );

    // Closing Find and moving the caret out of the proof body restores the collapsed state cleanly.
    rt.update(|s, _| {
        s.route(MAIN_WINDOW_KEY, |w| w.close_find());
    });
    rt.place_caret(0);
    rt.settle();
    assert!(rt.has_key(&pill_key));

    // 7. Reading mode preserves collapsed heading sections too.
    rt.set_projection(ProjectionPolicy::Reading);
    rt.settle();
    assert!(rt.has_key(&pill_key));

    // 8. MemoVerifyMode::WARN must report zero stale memo reuses across all fold toggles.
    assert!(
        rt.stale_memo_reuses().is_empty(),
        "heading fold toggles must cause zero stale memo reuses: {:?}",
        rt.stale_memo_reuses()
    );
    audit_runtime(&rt).assert_clean("ws9-heading-fold-live-reading");
}

#[test]
fn ws9_vertical_arrow_motion_skips_collapsed_heading_body() {
    let mut rt = TestWorkbench::new()
        .with_file("skip.md", FOLD_AND_BOOKMARK_DOC)
        .enable_all_plugins()
        .open_markdown("skip.md")
        .projection(ProjectionPolicy::LiveWysiwyg)
        .boot((1280.0, 820.0), false);
    rt.settle();

    let doc_id = rt.active_doc();
    let heading_pos = rt.active_text().find("### 证明：策略梯度定理").unwrap();
    let next_sec_pos = rt.active_text().find("## 2. 实验结论").unwrap();
    rt.place_caret(heading_pos + 4);
    rt.focus_editor();
    rt.settle();

    // Pressing Down from the collapsed proof heading must skip directly past the hidden body to `## 2. 实验结论`.
    rt.press_key(Key::Down);
    rt.settle();
    let after_down = rt.caret_head(doc_id);
    assert!(
        after_down >= next_sec_pos,
        "Down from collapsed heading must skip folded proof body (head={after_down}, next_sec={next_sec_pos})"
    );
}

#[test]
fn ws10_bookmarks_persist_relocate_jump_back_unfold_and_pass_layout_audit() {
    let mut rt = TestWorkbench::new()
        .with_file("study.md", FOLD_AND_BOOKMARK_DOC)
        .enable_all_plugins()
        .open_markdown("study.md")
        .projection(ProjectionPolicy::LiveWysiwyg)
        .boot((1280.0, 820.0), false);
    rt.verify_memos(MemoVerifyMode::WARN);
    rt.settle();

    let doc_id = rt.active_doc();
    let md_path = rt.root().join("study.md");
    let sha_before = file_sha256(&md_path);

    // 1. Place a bookmark on the last proof conclusion line (inside the collapsed proof section).
    let target_needle = "这里给出选读证明的最后一行结论。";
    let target_off = rt.active_text().find(target_needle).unwrap();
    let target_line = {
        let doc = rt.state.workspace.document(doc_id).unwrap();
        doc.text()
            .offset_to_point(BufferOffset::new(target_off))
            .row as usize
            + 1
    };
    rt.update(move |s, tx| {
        crate::workbench_host::toggle_line_bookmark(s, MAIN_WINDOW_KEY, Some(target_line), tx);
    });
    rt.settle();

    assert_eq!(
        file_sha256(&md_path),
        sha_before,
        "adding a bookmark must never mutate .md bytes"
    );
    assert!(
        rt.root().join(SIDECAR_META_DIR).is_dir(),
        "workspace mode must persist bookmark in .pica-meta"
    );

    // 2. Move caret to top of document (simulating jumping back to Lemma 1.1) and insert 2 new lines above!
    rt.update(|s, _| {
        s.route(MAIN_WINDOW_KEY, |w| {
            w.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
            assert!(w.insert_text("前置批注行一\n前置批注行二\n"));
        });
    });
    rt.settle();

    // Verify TextQuoteSelector automatically relocated the bookmark down by +2 lines!
    let relocated_line = {
        let doc = rt.state.workspace.document(doc_id).unwrap();
        let bms = crate::workbench_host::resolved_bookmarks_for_doc(rt.main_win(), doc_id, doc);
        assert_eq!(bms.len(), 1);
        bms[0].line
    };
    assert_eq!(
        relocated_line,
        target_line + 2,
        "inserting 2 lines above must relocate bookmark from L{target_line} to L{}",
        target_line + 2
    );

    // 3. Open the Location Bar Bookmarks popover (`OverlayKind::BookmarksPopover`) and audit layout.
    assert!(rt.has_key("location-bookmarks-btn"));
    rt.click_settle("location-bookmarks-btn");
    assert!(rt.has_key(BOOKMARKS_POPOVER_KEY));
    assert!(
        rt.main_win()
            .overlay_set(false)
            .is_active(OverlayKind::BookmarksPopover)
    );
    audit_runtime(&rt).assert_clean("ws10-bookmarks-popover-open");
    // Emulate macOS 78pt traffic-light titlebar inset AND narrow viewport while the bookmark
    // confirmation toast is still live, reproducing macOS CI geometry locally on every OS.
    assert!(
        rt.has_key(crate::status_chrome::TOP_CENTER_TOAST_KEY),
        "bookmark confirmation toast must still be live during occlusion regression check"
    );
    rt.apply_platform_profile(crate::test_support::PlatformProfile::MacWindowed);
    audit_runtime(&rt).assert_clean("ws10-bookmarks-popover-mac-windowed-with-toast");
    rt.resize_settled((680.0, 720.0), 1.0);
    audit_runtime(&rt).assert_clean("ws10-bookmarks-popover-narrow-with-toast");
    rt.apply_platform_profile(crate::test_support::PlatformProfile::LinuxCsd);
    rt.resize_settled((1280.0, 820.0), 1.0);

    // 4. Clicking the bookmark row jumps back to the relocated line, records back history,
    //    and automatically unfolds the enclosing collapsed `### 证明 <!-- fold -->` section!
    rt.click_settle("bookmarks-row-0");
    assert!(!rt.has_key(BOOKMARKS_POPOVER_KEY));
    let landed_line = {
        let doc = rt.state.workspace.document(doc_id).unwrap();
        let head = rt.primary_selection(doc_id).head;
        doc.text().offset_to_point(head).row as usize + 1
    };
    assert_eq!(landed_line, target_line + 2);
    assert!(
        rt.main_win().sub.dock.history.has_previous(),
        "jumping to a bookmark must push origin into navigation history"
    );
    let proof_blk = find_block_index(&rt, "### 证明：策略梯度定理");
    assert!(
        !rt.has_key(&format!("heading-folded-pill-b{proof_blk}")),
        "jumping to a bookmark inside a collapsed proof section must auto-unfold it"
    );

    // 5. Open Outline inspector: `outline-bookmarks-strip` appears at top and passes layout audit in dark theme.
    rt.update(|s, _| {
        if let Some(w) = s.windows.get_mut(MAIN_WINDOW_KEY) {
            w.outline_inspector_open = true;
            w.right_inspector_tab = RightInspectorTab::Outline;
            w.settings_panel.set_theme(ThemeSetting::Dark);
        }
    });
    rt.settle();
    assert!(
        rt.has_key(OUTLINE_BOOKMARKS_STRIP_KEY),
        "Outline inspector must display top bookmarks strip"
    );
    audit_runtime(&rt).assert_clean("ws10-outline-bookmarks-strip-dark");

    // 6. Slash command `/shuqian` removes `/shuqian` and toggles a bookmark on that line.
    let end_off = BufferOffset::new(rt.active_text().len());
    rt.update(move |s, _| {
        s.route(MAIN_WINDOW_KEY, |w| {
            w.select_buffer_range(end_off..end_off, false);
            assert!(w.insert_text("\n"));
        });
    });
    rt.focus_editor();
    rt.settle();
    rt.ime_frame(Ime::Commit("/".to_owned()));
    rt.ime_frame(Ime::Commit("shuqian".to_owned()));
    rt.settle();
    assert!(rt.main_win().sub.slash_menu.is_open());
    rt.press_key(Key::Enter);
    rt.settle();
    assert!(
        !rt.active_text().contains("/shuqian"),
        "/shuqian must remove the slash query"
    );
    let count_after_slash = {
        let doc = rt.state.workspace.document(doc_id).unwrap();
        crate::workbench_host::resolved_bookmarks_for_doc(rt.main_win(), doc_id, doc).len()
    };
    assert_eq!(count_after_slash, 2, "/shuqian must add a second bookmark");

    // 7. Next bookmark stepping wraps cleanly back to the relocated proof bookmark.
    rt.update(|s, tx| {
        crate::workbench_host::step_bookmark(s, MAIN_WINDOW_KEY, true, tx);
    });
    rt.settle();
    let stepped_line = {
        let doc = rt.state.workspace.document(doc_id).unwrap();
        doc.text()
            .offset_to_point(rt.primary_selection(doc_id).head)
            .row as usize
            + 1
    };
    assert_eq!(stepped_line, target_line + 2);
    assert!(rt.stale_memo_reuses().is_empty());
}

#[test]
fn ws10_single_file_bookmarks_stay_ephemeral_with_zero_sidecar_pollution() {
    let dir = tempfile::tempdir().unwrap();
    let solo = dir.path().join("solo.md");
    fs::write(&solo, "# Solo\n\nAlpha line\n\nBeta line\n").unwrap();
    let state = WorkbenchState::open_single_file_for_tests(&solo).unwrap();
    let mut rt = TestRuntime::boot_app(Some(dir), state, (1100.0, 760.0), false, true);
    rt.with_tx(crate::workbench_host::on_app_ready);
    rt.settle();

    rt.update(|s, tx| {
        crate::workbench_host::toggle_line_bookmark(s, MAIN_WINDOW_KEY, Some(5), tx);
    });
    rt.settle();

    let doc_id = rt.main_win().active_document_id().unwrap();
    let doc = rt.state.workspace.document(doc_id).unwrap();
    let list = crate::workbench_host::resolved_bookmarks_for_doc(rt.main_win(), doc_id, doc);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].line, 5);
    assert!(
        !rt.root().join(SIDECAR_META_DIR).exists(),
        "Single-File mode must NEVER create .pica-meta on disk"
    );
}

#[test]
fn ws10_sidecar_bookmark_roundtrip_relocation_and_prune_safety() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let doc_rel = "proof.md";
    let v1 = "# Title\n\nLine 3 anchor text\n\n```rust\nfn a() {}\n```\n";
    let v2 = "# Title\n\nInserted line A\nInserted line B\n\nLine 3 anchor text\n\n```rust\nfn b() {}\n```\n";
    fs::write(root.join(doc_rel), v1).unwrap();
    let mut store = SidecarStore::open(root, "dev-a").unwrap();

    let rope1 = pica_buffer::Rope::from(v1);
    let rec: BookmarkRecord =
        build_line_bookmark_record("bm-1".to_owned(), 3, &rope1, 1_700_000_000);
    store.set_bookmark(doc_rel, rec).unwrap();

    // Pruning stale presentation keys after editing the code block must NEVER drop live bookmarks.
    let _ = store.prune_stale_presentation(doc_rel, v2).unwrap();
    let loaded = store.get_document_presentation(doc_rel).unwrap();
    let live = loaded.live_bookmarks();
    assert_eq!(live.len(), 1);

    let rope2 = pica_buffer::Rope::from(v2);
    let resolved = resolve_bookmarks(&live, &rope2);
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].line, 6);
}
