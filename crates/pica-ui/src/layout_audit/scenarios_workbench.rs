//! Workbench chrome, inline review, glossary, history, statistics, sync, launcher,
//! notification, and custom-syntax layout audit scenarios.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;

use pica_editor::ProjectionPolicy;
use pica_settings::ThemeSetting;
use tempfile::TempDir;

use super::{audit_runtime, audit_wb, boot_audit, key_of, settle_math_and_layout};
use crate::state::{MAIN_WINDOW_KEY, WorkbenchState};
use crate::test_support::{
    CUSTOM_SYNTAX_FOLD_TOML, FRAME_DT, TestRuntime, TestWorkbench, has_live_key,
};
use crate::workbench_chrome::ACTIVITY_SETTINGS_KEY;

#[test]
fn plan_a_inline_agent_review_20_changes_three_diff_modes_and_batch_actions_pass_audit() {
    let mut doc_a = String::from("# 第一篇笔记\n\n");
    for i in 1..=12 {
        doc_a.push_str(&format!("第 {i} 段原始正文，包含技术细节与中文排版。\n\n"));
    }
    let mut doc_b = String::from("# 第二篇笔记\n\n");
    for i in 1..=8 {
        doc_b.push_str(&format!("章节 {i} 原始内容说明。\n\n"));
    }
    let mut rt = boot_audit(
        &[("doc_a.md", &doc_a), ("doc_b.md", &doc_b)],
        "doc_a.md",
        (1440.0, 900.0),
        true,
    );

    let mut edits = Vec::with_capacity(20);
    for _ in 0..12 {
        edits.push(("doc_a.md", "原始正文", "精修后的正文"));
    }
    for _ in 0..8 {
        edits.push(("doc_b.md", "原始内容", "润色后的内容"));
    }
    rt.apply_mcp_inline_edits("claude", &edits);

    assert_eq!(rt.state.app.inline_review.total_count(), 20);
    assert!(rt.has_key("agent-inline-review-bar"));
    assert!(rt.has_key_prefix("agent-hunk-diff-"));
    audit_runtime(&rt).assert_clean("inline-agent-review-mode-inline-dark");

    rt.click_frame("agent-inline-mode-split");
    assert!(rt.has_key_prefix("agent-hunk-split-"));
    audit_runtime(&rt).assert_clean("inline-agent-review-mode-split-dark");

    rt.click_frame("agent-inline-mode-clean");
    audit_runtime(&rt).assert_clean("inline-agent-review-mode-clean-dark");

    rt.click_frame("agent-inline-mode-inline");

    let first_keep = rt.find_key_prefix("agent-hunk-keep-").expect("Keep button");
    rt.click_frame(&first_keep);
    assert_eq!(rt.state.app.inline_review.total_count(), 19);

    let next_revert = rt
        .find_key_prefix("agent-hunk-revert-")
        .expect("Undo button");
    rt.click_frame(&next_revert);
    assert_eq!(rt.state.app.inline_review.total_count(), 18);

    rt.click_frame("agent-inline-next");
    audit_runtime(&rt).assert_clean("inline-agent-review-after-nav");

    rt.click_frame("agent-inline-revert-all");
    assert_eq!(rt.state.app.inline_review.total_count(), 0);
    assert!(!rt.has_key("agent-inline-review-bar"));
    let final_a = rt.active_text();
    assert!(final_a.contains("第 1 段精修后的正文"));
    assert!(final_a.contains("第 2 段原始正文") && final_a.contains("第 12 段原始正文"));
    audit_runtime(&rt).assert_clean("inline-agent-review-resolved");
}

#[test]
fn inline_review_dedups_multiblock_anchors_list_leaf_and_centers_viewport_on_jump() {
    let mut md = String::from("# 顶部说明\n\n");
    for i in 1..=14 {
        md.push_str(&format!(
            "前置填充段落 {i}：用于让目标改动远离顶部，验证跳转居中定位。\n\n"
        ));
    }
    md.push_str(
        "## 目录速览\n\n\
         - 一、计算机（核心课程）\n- 二、人工智能（专业课程）\n- 三、心理学（神经解剖）\n\
         - 四、数学（基础与进阶）\n- 五、经济学（理论与实证）\n- 六、通用方法（写作与工具）\n",
    );
    let item7_before = "- 七、本地工具与 Git 范围";
    let item7_after = "- 七、本地工具与 Pica 工作区";
    let section_before = "## 七、本地工具与 Git 范围\n\n旧版本由 Git 单独管理。";
    let section_after = "## 七、本地工具与 Pica 工作区\n\n新版本已统一迁入 Pica 工作区。";
    md.push_str(item7_before);
    md.push_str("\n\n");
    md.push_str(section_before);
    md.push_str("\n\n");
    for i in 1..=14 {
        md.push_str(&format!(
            "尾部填充段落 {i}：确保下方还有充足滚动空间以便居中定位。\n\n"
        ));
    }

    let (temp, state) = TestWorkbench::new()
        .with_file("README.md", &md)
        .open_markdown("README.md")
        .into_state();
    let mut rt = TestRuntime::boot_app(Some(temp), state, (1280.0, 800.0), true, false);
    rt.apply_mcp_inline_edits(
        "antigravity",
        &[
            ("README.md", item7_before, item7_after),
            ("README.md", section_before, section_after),
        ],
    );
    rt.settle();

    // 1. Exactly 2 pending hunks -> must mount AT MOST 2 `agent-hunk-card-*` elements
    //    (multi-block section edit must NOT duplicate across Heading + BlankLines + Paragraph!).
    assert_eq!(rt.state.app.inline_review.total_count(), 2);
    // Scroll to the first hunk so both hunk anchors sit inside the mounted virtual window.
    rt.click("agent-inline-next");
    for _ in 0..120 {
        if !rt.frame(FRAME_DT) {
            break;
        }
    }
    let cards = rt.keys_with_prefix("agent-hunk-card-");
    assert_eq!(
        cards.len(),
        2,
        "2 hunks (including 1 multi-block section edit) must produce exactly 2 cards, got {cards:?}"
    );

    rt.click_settle("agent-inline-mode-split");
    // Step to hunk #2 (section edit) then back to hunk #1 (list item #7).
    rt.click("agent-inline-next");
    for _ in 0..120 {
        if !rt.frame(FRAME_DT) {
            break;
        }
    }

    let scroll_rect = rt.element_rect("document-scroll");
    let caret_rect = rt.element_rect(crate::view::EDITOR_CARET);
    let viewport_mid = scroll_rect[1] + scroll_rect[3] * 0.5;
    let caret_mid = caret_rect[1] + caret_rect[3] * 0.5;
    assert!((caret_mid - viewport_mid).abs() < scroll_rect[3] * 0.15);

    rt.click("agent-inline-prev");
    for _ in 0..120 {
        if !rt.frame(FRAME_DT) {
            break;
        }
    }
    let caret_item7 = rt.element_rect(crate::view::EDITOR_CARET);
    let item7_mid = caret_item7[1] + caret_item7[3] * 0.5;
    assert!((item7_mid - viewport_mid).abs() < scroll_rect[3] * 0.15);
    let split_item7 = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && key_of(e).starts_with("agent-hunk-split-")
                && caret_item7[1] >= e.rect[1] - 2.0
                && caret_item7[1] + caret_item7[3] <= e.rect[1] + e.rect[3] + 2.0
        })
        .expect("true 1:1 split comparison containing live item #7 caret in right column");
    assert!(
        caret_item7[0] >= split_item7.rect[0] + split_item7.rect[2] * 0.45,
        "live editable block must sit in the right column of Split mode (zero 3rd copy below): caret={caret_item7:?}, split={:?}",
        split_item7.rect
    );
    audit_runtime(&rt).assert_clean("inline-review-centered-split-no-dups");
}

#[test]
fn footnote_and_glossary_hover_popovers_including_table_footnotes_pass_audit() {
    let md = "\
# 脚注与术语悬停展开验证

Pica 使用 CST 驱动无损排版[^1]，并用 RaTeX 实时渲染数学公式，代码 `CST` 不应被误标注。

| 特性 | 说明 |
| --- | --- |
| ==表格高亮== | 表格内的脚注同样支持弹出预览[^t1] |

[^1]: 主文脚注支持 **粗体** 与行内公式 $E = mc^2$。

[^t1]: 表格脚注正文：彻底解决传统编辑器表格内脚注无法预览的痛点。

*[CST]: Concrete Syntax Tree（无损具体语法树，100% 保留原始字节）
";
    let mut rt = boot_audit(
        &[
            (
                ".pica-glossary.md",
                "*[RaTeX]: 纯 Rust 原生 LaTeX 数学排版引擎。\n",
            ),
            ("terms.md", md),
        ],
        "terms.md",
        (1280.0, 860.0),
        true,
    );
    settle_math_and_layout(&mut rt);
    audit_runtime(&rt).assert_clean("footnote-glossary-initial-dark");

    let toggle = rt
        .find_key_prefix("glossary-toggle-")
        .expect("glossary toggle");
    rt.click_frame(&toggle);
    assert!(rt.has_text("无损具体语法树"));
    audit_runtime(&rt).assert_clean("glossary-card-expanded");

    let prose_fn = rt
        .find_key_prefix("footnote-ref-b")
        .expect("prose footnote");
    rt.click(&prose_fn);
    settle_math_and_layout(&mut rt);
    assert!(rt.has_key("definition-popover") && rt.has_key("definition-popover-jump"));
    audit_runtime(&rt).assert_clean("prose-footnote-popover-open");

    let table_fn = rt
        .find_key_prefix("footnote-ref-rich-table-")
        .expect("table footnote");
    rt.click_frame(&table_fn);
    assert!(rt.has_text("表格脚注正文"));
    audit_runtime(&rt).assert_clean("table-footnote-popover-open");

    let term_triggers = rt.keys_with_prefix("glossary-term-");
    assert_eq!(term_triggers.len(), 2);
    rt.click_frame(&term_triggers[1]);
    assert!(rt.has_text("纯 Rust 原生 LaTeX"));
    audit_runtime(&rt).assert_clean("workspace-glossary-popover-open");

    rt.click_frame("definition-popover-close");
    assert!(!rt.has_key("definition-popover"));
}

#[test]
fn glossary_vault_inline_term_ref_save_mastered_and_browser_pass_audit() {
    let brief = "\
# AI 行业日报

今日追踪 [[term:KV Cache|键值缓存]] 与 [[term:Speculative Decoding]] 的最新推理优化，代码 `[[term:KV Cache]]` 不应解析。

*[Speculative Decoding]: 用小草稿模型并行验证以加速大语言模型自回归解码。
";
    let kv_vault_note = "\
---
term: KV Cache
aliases:
  - 键值缓存
summary: 在自回归推理中缓存历史注意力键值对以加速解码。
tags:
  - llm
  - inference
sources:
  - daily/2026-12-10.md
mastered: false
---

长上下文下 KV Cache 显存占用与序列长度线性增长。
";
    let mut rt = boot_audit(
        &[
            (".pica-glossary/kv-cache.md", kv_vault_note),
            ("daily/brief.md", brief),
        ],
        "daily/brief.md",
        (1280.0, 860.0),
        true,
    );
    let ws_root = rt.root();
    settle_math_and_layout(&mut rt);
    audit_runtime(&rt).assert_clean("glossary-vault-initial-dark");

    let triggers = rt.keys_with_prefix("glossary-term-");
    assert_eq!(triggers.len(), 2);

    rt.click_frame(&triggers[0]);
    assert!(rt.has_text("显存占用与序列长度"));
    assert!(rt.has_key("definition-popover-open-note"));
    assert!(rt.has_key("definition-popover-toggle-mastered"));
    audit_runtime(&rt).assert_clean("glossary-vault-popover-open");

    rt.click_frame("definition-popover-toggle-mastered");
    assert!(
        fs::read_to_string(ws_root.join(".pica-glossary/kv-cache.md"))
            .unwrap()
            .contains("mastered: true")
    );
    audit_runtime(&rt).assert_clean("glossary-vault-popover-mastered");

    rt.click_frame(&triggers[1]);
    assert!(rt.has_key("definition-popover-save-vault"));
    audit_runtime(&rt).assert_clean("glossary-adhoc-popover-open");

    rt.click_frame("definition-popover-save-vault");
    let saved_path = ws_root.join(".pica-glossary/speculative-decoding.md");
    assert!(saved_path.is_file());
    assert!(
        fs::read_to_string(&saved_path)
            .unwrap()
            .contains("daily/brief.md")
    );
    assert!(rt.has_key("definition-popover-open-note"));
    rt.click_frame("definition-popover-close");

    let open_vault = rt
        .find_key_prefix("glossary-open-vault-")
        .expect("vault trigger");
    rt.click_frame(&open_vault);
    assert!(rt.has_key("glossary-browser-overlay"));
    audit_runtime(&rt).assert_clean("glossary-browser-all-open");

    let item_count = |rt: &TestRuntime| {
        rt.keys_with_prefix("glossary-item-")
            .into_iter()
            .filter(|k| !k.contains("mastered") && !k.contains("open"))
            .count()
    };

    rt.click_frame("glossary-filter-unmastered");
    assert_eq!(item_count(&rt), 1);
    audit_runtime(&rt).assert_clean("glossary-browser-unmastered");

    rt.click_frame("glossary-filter-mastered");
    assert_eq!(item_count(&rt), 1);

    rt.click_frame("glossary-browser-close");
    assert!(!rt.has_key("glossary-browser-overlay"));
}

#[test]
fn local_history_timeline_three_view_diff_and_hunk_restore_pass_audit() {
    let v1 = "# 本地历史验收\n\n第一段原始文案，保留作为历史快照基准。\n\n第二段保持不变。\n";
    let v2 = "# 本地历史验收\n\n第一段已经修改后的最新草稿文案。\n\n第二段保持不变。\n";
    let (temp, mut state, ids) = audit_wb(&[("draft.md", v1)], "draft.md").into_state_and_ids();
    let doc_id = ids[0];
    assert_eq!(
        state.windows[MAIN_WINDOW_KEY]
            .sub
            .local_history
            .snapshots("draft.md")
            .len(),
        1
    );

    let pane_id = state.windows[MAIN_WINDOW_KEY].pane.pane(doc_id);
    assert!(crate::local_history::commit_restore(
        state.workspace.document_mut(doc_id).unwrap(),
        pane_id,
        0..v1.len(),
        v2,
    ));
    state.save_active().expect("save v2");
    assert_eq!(
        state.windows[MAIN_WINDOW_KEY]
            .sub
            .local_history
            .snapshots("draft.md")
            .len(),
        2
    );

    let mut rt = TestRuntime::boot_app(Some(temp), state, (1280.0, 900.0), true, true);

    rt.click_frame("history-open-btn");
    assert!(rt.has_key("local-history-dialog"));
    audit_runtime(&rt).assert_clean("local-history-inline");
    assert!(rt.has_key("history-restore-hunk-0"));

    rt.click_frame("history-mode-split");
    audit_runtime(&rt).assert_clean("local-history-split");

    rt.click_frame("history-mode-snapshot");
    audit_runtime(&rt).assert_clean("local-history-snapshot");

    rt.click_frame("history-mode-inline");
    rt.click_frame("history-restore-hunk-0");
    assert_eq!(rt.doc_text(doc_id), v1);

    rt.click_frame("history-close-btn");
    assert!(!rt.has_key("local-history-dialog"));
    assert!(rt.state.undo());
    assert_eq!(rt.doc_text(doc_id), v2);
}

#[test]
fn launcher_settings_reach_backup_and_return_to_welcome() {
    let state = WorkbenchState::open_welcome_for_tests().unwrap();
    let mut rt = TestRuntime::from_state_strict(state, (960.0, 740.0), false);
    rt.click_settle("welcome-settings-btn");
    rt.click_settle("settings-nav-backup");
    assert!(has_live_key(&rt, "settings-card-backup"));
    audit_runtime(&rt).assert_clean("launcher-settings-backup");
    rt.click_settle("settings-close");
    assert!(!rt.main_win().settings_panel.is_open());
    assert!(has_live_key(&rt, "welcome-settings-btn"));
}

#[test]
fn status_word_count_and_statistics_dashboard_pass_audit() {
    let md = "# 数据统计验收\n\n这是一段用于验证底部状态栏字数统计和阅读时间估算的中文与 English 混排正文。\n\n第二段包含更多内容，让工作区统计与当前文档统计都清晰可见。\n";
    let dir_a = "# 设计草稿\n\n第一行\n第二行\n第三行\n第四行\n第五行\n";
    let dir_b = "# 论文摘要\n\n摘要内容第一行\n摘要内容第二行\n";
    let mut rt = audit_wb(
        &[
            ("notes.md", md),
            ("notes/design.md", dir_a),
            ("papers/summary.md", dir_b),
        ],
        "notes.md",
    )
    .with_file("assets/photo.png", vec![1_u8; 4096])
    .with_file("assets/clip.mp4", vec![2_u8; 8192])
    .with_file("assets/voice.mp3", vec![3_u8; 2048])
    .with_file("assets/doc.pdf", vec![4_u8; 6144])
    .boot_strict((1280.0, 900.0), true);

    let wc_rect = rt.element_rect("status-word-count");
    assert!(wc_rect[2] > 30.0 && wc_rect[3] >= 16.0);
    audit_runtime(&rt).assert_clean("status-bar-word-count-dark");

    rt.select_range(0.."# 数据统计验收".len());
    assert!(rt.elements().iter().any(|e| {
        !e.exiting
            && e.path.contains("status-word-count")
            && e.text.as_deref().is_some_and(|t| t.contains('/'))
    }));

    rt.click("status-word-count");
    assert!(rt.settle_until(5_000, 10, |r| {
        r.state.windows[MAIN_WINDOW_KEY]
            .sub
            .workspace_stats
            .latest()
            .is_some()
    }));
    rt.step();

    for key in [
        "settings-card-statistics",
        "stats-kpi-lines",
        "stats-kpi-words",
        "stats-kpi-usage",
        "stats-kpi-size",
        "stats-active-doc-card",
        "stats-frequency-card",
        "stats-media-storage-card",
        "stats-dir-distribution-card",
        "stats-dir-donut",
        "stats-dir-legend",
        "stats-dir-row-0",
        "stats-media-images",
        "stats-media-videos",
    ] {
        assert!(rt.has_key(key), "Statistics dashboard missing `{key}`");
    }
    let ws = rt.main_win().sub.workspace_stats.latest().unwrap();
    assert_eq!(
        (
            ws.markdown_files,
            ws.images.count,
            ws.videos.count,
            ws.audio.count,
            ws.pdfs.count
        ),
        (3, 1, 1, 1, 1)
    );
    assert_eq!(ws.directory_notes.len(), 3);
    assert!(ws.total_bytes > 20_000);
    std::fs::write(rt.root().join("second.md"), "# Second").unwrap();
    rt.click("stats-refresh-btn");
    assert!(rt.settle_until(5_000, 10, |r| {
        r.state.windows[MAIN_WINDOW_KEY]
            .sub
            .workspace_stats
            .latest()
            .is_some_and(|ws| ws.markdown_files == 4)
    }));
    audit_runtime(&rt).assert_clean("statistics-dashboard-dark");

    rt.set_theme(ThemeSetting::Light);
    audit_runtime(&rt).assert_clean("statistics-dashboard-light");
    assert!(rt.has_key("stats-duration-bars"));
    rt.click_settle("stats-opens");
    assert!(has_live_key(&rt, "stats-launch-bars"));
    rt.click_settle("stats-time");
    assert!(has_live_key(&rt, "stats-duration-bars"));
    rt.click_settle("stats-scope");
    assert!(has_live_key(&rt, "stats-explanation"));
    audit_runtime(&rt).assert_clean("statistics-dashboard-details");
}

#[test]
fn audit_backup_and_sync_in_settings_dark_and_light() {
    let mut rt = boot_audit(
        &[
            ("notes.md", "# 备份与同步测试\n\n内容寻址去重快照。\n"),
            ("second.md", "# 第二篇文档\n\n多标签对比度验收。\n"),
        ],
        "notes.md",
        (1280.0, 820.0),
        true,
    );

    rt.open_navigation();
    rt.click_frame(ACTIVITY_SETTINGS_KEY);
    rt.click("settings-nav-backup");
    assert!(rt.settle_until(5_000, 10, |r| has_live_key(r, "sync-dashboard")));
    assert!(rt.has_key("sync-auto-backup-switch"));
    assert!(rt.has_key("sync-dashboard"));
    assert!(rt.has_key("sync-backup-now-btn"));
    audit_runtime(&rt).assert_clean("sync-settings-dashboard-dark");

    rt.click_frame("sync-auto-backup-switch");
    assert!(rt.has_key("sync-auto-interval/segment2"));
    audit_runtime(&rt).assert_clean("sync-settings-scheduled-dark");

    rt.click_frame("sync-edit-config-btn");
    assert!(rt.has_key("sync-config-form"));
    assert!(!rt.has_key("sync-e2ee-switch"));
    audit_runtime(&rt).assert_clean("sync-settings-local-dark");

    rt.click_frame("sync-backend-selector/segment1");
    audit_runtime(&rt).assert_clean("sync-settings-s3-dark");
    rt.click_frame("sync-backend-selector/segment2");
    audit_runtime(&rt).assert_clean("sync-settings-webdav-dark");
    rt.click_frame("sync-backend-selector/segment0");
    rt.click_frame("sync-cancel-edit-btn");

    rt.set_theme(ThemeSetting::Light);
    audit_runtime(&rt).assert_clean("sync-settings-dashboard-light");
}

#[test]
fn audit_scattered_media_banner_settings_card_and_undoable_consolidation() {
    let sample_png = crate::app_icon::render_icon_png(false, false, 64).unwrap();
    let mut rt = audit_wb(
        &[
            ("README.md", "# 首页\n\n![头图](images/hero.png)\n"),
            ("notes/arch.md", "# 架构\n\n![同图](../images/hero.png)\n"),
        ],
        "README.md",
    )
    .with_file("images/hero.png", sample_png)
    .boot_strict((1280.0, 820.0), true);
    let ws_root = rt.root();
    assert!(!rt.main_win().sub.workspace_stats.is_scanning());
    assert!(rt.main_win().sub.workspace_stats.latest().is_none());
    rt.open_navigation();
    assert!(rt.settle_until(8_000, 10, |r| has_live_key(r, "scattered-media-banner")));
    for key in [
        "scattered-media-banner",
        "scattered-media-details-btn",
        "scattered-media-dismiss-btn",
    ] {
        assert!(rt.has_key(key), "missing `{key}`");
    }
    audit_runtime(&rt).assert_clean("scattered-media-banner-dark");

    rt.click("scattered-media-details-btn");
    assert!(rt.settle_until(8_000, 10, |r| has_live_key(r, "stats-media-collect-card")));
    rt.settle();
    assert!(!rt.has_key("scattered-media-banner"));
    assert!(rt.has_key("stats-media-collect-card"));
    audit_runtime(&rt).assert_clean("media-vault-collect-card-dark");

    rt.set_theme(ThemeSetting::Light);
    audit_runtime(&rt).assert_clean("media-vault-collect-card-light");

    assert!(!ws_root.join(".pica-assets").exists());
    assert!(rt.main_win().settings_panel.media_collect_keep_originals());
    rt.click_frame("stats-media-keep-originals-toggle");
    assert!(!rt.main_win().settings_panel.media_collect_keep_originals());
    rt.click_frame("stats-media-keep-originals-toggle");
    assert!(rt.main_win().settings_panel.media_collect_keep_originals());
    rt.click("stats-media-collect-btn");
    assert!(
        rt.settle_until(10_000, 10, |r| {
            let open_rewritten = r.state.windows[MAIN_WINDOW_KEY]
                .pane
                .tabs()
                .active()
                .and_then(|id| r.state.workspace.document(id))
                .is_some_and(|d| d.text().to_string().contains(".pica-assets/images/pica-"));
            let rescan_clean = r.state.windows[MAIN_WINDOW_KEY]
                .sub
                .workspace_stats
                .latest()
                .and_then(|s| s.scattered_media.as_ref())
                .is_some_and(pica_workspace::MediaCollectPlan::is_empty);
            open_rewritten && rescan_clean
        }),
        "timed out waiting for off-thread media consolidation and rescan"
    );

    assert!(
        fs::read_to_string(ws_root.join("notes/arch.md"))
            .unwrap()
            .contains("![同图](../.pica-assets/images/pica-")
    );
    assert!(ws_root.join("images/hero.png").is_file());
    let ledger = pica_workspace::AssetLedger::load(&ws_root.join(".pica-assets"));
    assert_eq!(ledger.entries.len(), 1);
    assert_eq!(
        ledger
            .entries
            .values()
            .next()
            .unwrap()
            .original_name
            .as_deref(),
        Some("images/hero.png")
    );

    let active_id = rt.active_doc();
    let doc = rt.state.workspace.document(active_id).unwrap();
    assert!(
        doc.text()
            .to_string()
            .contains("![头图](.pica-assets/images/pica-")
    );
    assert!(doc.can_undo());

    rt.with_tx(|s, _| {
        let pane_id = s.windows[MAIN_WINDOW_KEY].pane.pane(active_id);
        s.workspace
            .document_mut(active_id)
            .unwrap()
            .undo(pane_id)
            .unwrap();
    });
    assert!(rt.doc_text(active_id).contains("![头图](images/hero.png)"));
}

#[test]
fn audit_empty_folder_cleanup_card_and_off_thread_prune() {
    let mut rt = audit_wb(
        &[("notes/keep.md", "# 保留笔记\n\n正文内容。\n")],
        "notes/keep.md",
    )
    .with_dir("archive/2024")
    .with_file("archive/.DS_Store", b"finder")
    .with_dir("notes/empty-drafts")
    .boot_strict((1280.0, 820.0), true);
    let ws_root = rt.root();

    rt.open_navigation();
    rt.click_frame(ACTIVITY_SETTINGS_KEY);
    rt.click("settings-nav-statistics");
    assert!(rt.settle_until(8_000, 10, |r| has_live_key(r, "stats-maintenance")));
    assert!(!rt.has_key("stats-empty-dirs-card"));
    assert!(!rt.has_key("stats-media-images"));
    rt.with_tx(|_, tx| tx.scroll_into_view("stats-maintenance"));
    rt.settle();
    rt.click_settle("stats-maintenance");
    assert!(has_live_key(&rt, "stats-empty-dirs-card"));
    audit_runtime(&rt).assert_clean("stats-empty-dirs-dark");

    rt.set_theme(ThemeSetting::Light);
    audit_runtime(&rt).assert_clean("stats-empty-dirs-light");

    rt.click_settle("stats-maintenance");
    assert!(!has_live_key(&rt, "stats-empty-dirs-card"));
    rt.click_settle("stats-maintenance");
    rt.with_tx(|_, tx| tx.scroll_into_view("stats-clean-empty-dirs-btn"));
    rt.settle();
    rt.click_settle("stats-clean-empty-dirs-btn");
    assert!(rt.settle_until(8_000, 10, |r| {
        !ws_root.join("archive").exists()
            && !ws_root.join("notes/empty-drafts").exists()
            && r.state.windows[MAIN_WINDOW_KEY]
                .sub
                .workspace_stats
                .latest()
                .and_then(|s| s.empty_dirs.as_ref())
                .is_some_and(pica_workspace::EmptyDirsPlan::is_empty)
    }));
    rt.settle();
    assert!(!has_live_key(&rt, "stats-clean-empty-dirs-btn"));
    assert!(!has_live_key(&rt, "stats-media-vault-gc-btn"));
    assert!(!ws_root.join("archive").exists());
    assert!(!ws_root.join("notes/empty-drafts").exists());
    assert!(ws_root.join("notes/keep.md").is_file());
}

#[test]
fn universal_box_text_containment_blocks_overflow_across_toasts_popovers_dialogs_and_panels() {
    const LONG_PATH: &str = "/Users/hongweiqin/Desktop/cogsci2027/manuscripts/extremely-long-unbreakable-project-folder/2026-12-10-final-revision-v3.html";
    const LONG_REL_DOC: &str =
        "extremely-long-unbreakable-folder-name/2026-12-10-final-revision-v3.md";
    const LONG_LINE_BEFORE: &str = "段落包含超长无空格路径 /Users/hongweiqin/Desktop/cogsci2027/manuscripts/extremely-long-unbreakable-project-folder/2026-12-10-final-revision-v3.html 以及超长链接 https://example.com/very/deep/nested/unbreakable/documentation/endpoint/without/any/spaces/index.html 必须严格限制在正文容器内。";
    let long_md = format!("# 长路径与超长链接容器审计\n\n{LONG_LINE_BEFORE}\n");

    let mut rt = boot_audit(
        &[(LONG_REL_DOC, &long_md)],
        LONG_REL_DOC,
        (1120.0, 760.0),
        true,
    );
    rt.settle();
    audit_runtime(&rt).assert_clean("long-path-editor");

    // 1. Export toast with long unbreakable path.
    rt.with_tx(|s, tx| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .toasts
            .push_with_action(
                crate::status_chrome::ToastSeverity::Success,
                format!("已导出修订 1 到 {LONG_PATH}"),
                Some(format!("目标路径：{LONG_PATH}")),
                crate::status_chrome::TaskActionPayload {
                    label: Some("在文件管理器中显示".to_owned()),
                    action: crate::status_chrome::ResultAction::RevealPath(LONG_PATH.into()),
                },
                tx.clock(),
                Some(tx),
            );
    });
    rt.settle();
    audit_runtime(&rt).assert_clean("export-toast-long-path");

    // 2. Non-save floating status-notice-pill with long path.
    rt.with_tx(|s, tx| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub.toasts.dismiss_all(tx.clock(), Some(tx));
        w.notice = Some(format!("could not read {LONG_PATH}"));
    });
    rt.settle();
    audit_runtime(&rt).assert_clean("status-notice-pill-long-path");

    // 3. Task Center tab with long path.
    rt.with_tx(|s, tx| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.notice = None;
        let tok = w.sub.tasks.begin(
            pica_workbench::tasks::TaskKind::Export,
            pica_workbench::tasks::Scope::Workspace,
            format!("导出 {LONG_PATH}"),
        );
        w.sub.tasks.finish(
            tok,
            pica_workbench::tasks::Completion::Failed,
            format!("已导出修订 1 到 {LONG_PATH}"),
            vec![format!("Missing image asset at {LONG_PATH}")],
            [],
        );
        w.sub.tasks.toggle_expanded(tok.id);
        crate::workbench_host::dispatch_status_action(
            s,
            MAIN_WINDOW_KEY,
            crate::status_chrome::StatusAction::ToggleTaskCenter,
            tx,
        );
    });
    rt.settle();
    assert!(rt.has_key("task-center-page"));
    assert!(!rt.has_key("task-center-close"));
    audit_runtime(&rt).assert_clean("task-center-page-long-path");
    rt.click_settle("close-surface-tab-page:tasks");

    // 4. Notification Center popover with long summary, path, and detail.
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub.notifications.upsert(pica_workbench::NoticeDraft {
            document: None,
            kind: pica_workbench::NoticeKind::Save,
            severity: pica_workbench::NoticeSeverity::Warning,
            path: Some(LONG_PATH.to_owned()),
            summary: format!("检测到外部变更：{LONG_PATH}"),
            detail: format!("磁盘文件已被其他进程更新：{LONG_PATH}"),
        });
        w.sub.notifications.open = true;
    });
    rt.settle();
    audit_runtime(&rt).assert_clean("notification-center-popover-long-path");

    // 5. Export dialog with long path.
    let doc_id = rt.active_doc();
    rt.with_tx(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .notifications
            .open = false;
        crate::workbench_host::open_export_for_document(s, MAIN_WINDOW_KEY, doc_id);
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .export_panel
            .set_output(std::path::Path::new(LONG_PATH));
    });
    rt.settle();
    audit_runtime(&rt).assert_clean("export-panel-long-path");

    // 6. Files panel delete dialog with long path.
    rt.with_tx(|s, _| {
        let doc_path = s.workspace.document_path(doc_id).unwrap().clone();
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub.export_panel.close();
        w.sub.files_panel.start_delete(doc_path);
    });
    rt.settle();
    audit_runtime(&rt).assert_clean("files-panel-dialog-long-path");

    // 7. Inline Agent Review (Inline & Split) with long unbreakable URL diff.
    rt.with_tx(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .files_panel
            .close_dialog()
    });
    let replacement = format!(
        "已更新为 {LONG_PATH} 与 https://example.com/extremely/long/unbreakable/review/diff/endpoint/without/spaces/v2.html"
    );
    rt.apply_mcp_inline_edits(
        "antigravity",
        &[(LONG_REL_DOC, LONG_LINE_BEFORE, &replacement)],
    );
    for (mode, label) in [
        (
            crate::agent_inline_review::InlineDiffViewMode::Inline,
            "inline-review-inline-long-path",
        ),
        (
            crate::agent_inline_review::InlineDiffViewMode::Split,
            "inline-review-split-long-path",
        ),
    ] {
        rt.with_tx(|s, tx| {
            crate::workbench_host::inline_review_set_mode_and_center(s, MAIN_WINDOW_KEY, mode, tx);
        });
        rt.settle();
        audit_runtime(&rt).assert_clean(label);
    }

    // 8. Top-of-document Save & Format floating micro-toast audit.
    rt.with_tx(|s, tx| {
        crate::workbench_host::format_active_document_with_feedback(s, MAIN_WINDOW_KEY, tx);
    });
    rt.settle();
    audit_runtime(&rt).assert_clean("doc-action-toast-format");

    // 9. Narrow viewport stress check (900x680) with Toast visible.
    let mut rt_narrow = boot_audit(
        &[(LONG_REL_DOC, &long_md)],
        LONG_REL_DOC,
        (900.0, 680.0),
        false,
    );
    rt_narrow.with_tx(|s, tx| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .toasts
            .push_info(format!("Saved backup to {LONG_PATH}"), tx.clock(), Some(tx));
    });
    rt_narrow.settle();
    audit_runtime(&rt_narrow).assert_clean("narrow-viewport-toast-long-path");
}

#[test]
fn audit_launcher_quick_note_move_modal_drill_down_breadcrumb_and_quick_open_preview() {
    let ws_a = TempDir::new().unwrap();
    let long_rel = "10-计算机系统导论/01-非常长标题的计算机体系结构与总线协议导论.md";
    fs::create_dir_all(ws_a.path().join("10-计算机系统导论/子目录")).unwrap();
    fs::write(
        ws_a.path().join(long_rel),
        "# 非常长标题的计算机体系结构与总线协议导论\n\n## 寄存器与调用约定\n\n正文预览第一行：这里是一段用于测试两栏 Quick Open 预览与面包屑切换的中文正文。\n",
    )
    .unwrap();
    fs::write(
        ws_a.path().join("10-计算机系统导论/02-汇编.md"),
        "# 汇编语言基础\n\n## 寻址方式\n\n寄存器间接寻址说明。\n",
    )
    .unwrap();

    // 1. Workspace Launcher with long paths + pinned workspace + recent single files.
    let mut welcome = WorkbenchState::open_welcome_for_tests().unwrap();
    {
        let sp = &mut welcome
            .windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .session_persistence;
        sp.record_recent(ws_a.path().to_path_buf(), pica_settings::RecentKind::Folder);
        sp.toggle_pinned_workspace(ws_a.path().to_path_buf());
        sp.record_recent(ws_a.path().join(long_rel), pica_settings::RecentKind::File);
    }
    let rt_launcher = TestRuntime::from_state_strict(welcome, (1280.0, 820.0), false);
    audit_runtime(&rt_launcher).assert_clean("workspace-launcher-light");

    // 2. Empty Workspace Stage + Tree Files Sidebar.
    let mut rt_ws = TestRuntime::from_state_strict(
        WorkbenchState::open_for_tests(ws_a.path()).unwrap(),
        (1280.0, 820.0),
        true,
    );
    audit_runtime(&rt_ws).assert_clean("empty-workspace-stage-tree-dark");

    // 3. Expand subfolder, open note, open Breadcrumb Sibling Popover & Quick Open preview.
    rt_ws.open_navigation();
    rt_ws.click_settle("files-row-10-计算机系统导论");
    audit_runtime(&rt_ws).assert_clean("files-tree-subfolder-dark");

    rt_ws.with_tx(|s, tx| {
        let _ = crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, long_rel, false, tx);
    });
    rt_ws.settle();
    rt_ws.click_settle("location-siblings-trigger");
    audit_runtime(&rt_ws).assert_clean("breadcrumb-sibling-popover-dark");

    rt_ws.with_tx(|s, tx| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .location_siblings = None;
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::QuickOpen,
            tx,
        );
    });
    for _ in 0..8 {
        rt_ws.frame(0.05);
    }
    audit_runtime(&rt_ws).assert_clean("quick-open-two-column-preview-dark");

    // 4. Quick Note + Move-to-Workspace Modal.
    let inbox_dir = TempDir::new().unwrap();
    let mut rt_qn = TestRuntime::from_state_strict(
        WorkbenchState::open_quick_note_for_tests(inbox_dir.path()).unwrap(),
        (1280.0, 820.0),
        false,
    );
    rt_qn
        .state
        .insert_text("# 随手记迁移测试标题\n\n测试正文内容。\n");
    rt_qn.with_tx(|s, tx| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .session_persistence
            .record_recent(ws_a.path().to_path_buf(), pica_settings::RecentKind::Folder);
        crate::workbench_host::open_move_to_workspace_modal(s, MAIN_WINDOW_KEY, tx);
    });
    rt_qn.settle();
    audit_runtime(&rt_qn).assert_clean("quick-note-move-to-workspace-modal");
}

#[test]
fn audit_instant_math_popover_bellman_fit_page_margins_image_resize_and_style_studio_sidebar() {
    let md = "\
# 强化学习与贝尔曼期望方程

负责学习与决策的主体称为**智能体**（Agent），外部一切事物合称为**环境**（Environment）。

利用回报的递推关系 $G_t = R_{t+1} + \\gamma G_{t+1}$ ，把 $v_\\pi(s)$ 展开一步，就能得到当前状态价值与所有可能后继状态价值之间的自治方程—— $v_\\pi$ 的**贝尔曼期望方程**（Bellman Expectation Equation）：

$$
\\begin{aligned}
v_\\pi(s) &\\doteq \\mathbb{E}_\\pi[G_t \\mid S_t = s] \\\\
&= \\mathbb{E}_\\pi[R_{t+1} + \\gamma G_{t+1} \\mid S_t = s] \\\\
&= \\sum_a \\pi(a \\mid s) \\sum_{s', r} p(s', r \\mid s, a) \\Big[ r + \\gamma \\mathbb{E}_\\pi[G_{t+1} \\mid S_{t+1} = s'] \\Big] \\\\
&= \\sum_a \\pi(a \\mid s) \\sum_{s', r} p(s', r \\mid s, a) [r + \\gamma v_\\pi(s')], \\quad \\forall s
\\end{aligned}
$$

![架构示意图](diagram.svg)
";
    let svg_diagram = r##"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180" viewBox="0 0 320 180">
  <rect width="320" height="180" rx="12" fill="#23324d"/>
  <rect x="24" y="34" width="116" height="112" rx="8" fill="#3a598a"/>
  <rect x="180" y="34" width="116" height="112" rx="8" fill="#4f74ad"/>
</svg>"##;
    let mut rt = boot_audit(
        &[("rl.md", md), ("diagram.svg", svg_diagram)],
        "rl.md",
        (1360.0, 1080.0),
        true,
    );
    settle_math_and_layout(&mut rt);
    let image_ready = |r: &rune::Runtime<WorkbenchState>| {
        r.elements().iter().any(|e| {
            !e.exiting && key_of(e).starts_with("rich-media-") && key_of(e).ends_with("-image")
        })
    };
    assert!(rt.settle_until(15_000, 8, image_ready), "initial image");
    audit_runtime(&rt).assert_clean("rl-bellman-initial-dark");

    // 1. Caret at 0: no preview popover; Bellman equation pixels fit inside card left of (1).
    assert!(!rt.has_key_prefix("math-live-preview-"));
    let els = rt.elements();
    let bellman_card = els
        .iter()
        .find(|e| {
            !e.exiting
                && e.role == "img"
                && e.label
                    .as_deref()
                    .is_some_and(|l| l.starts_with("Math formula") && l.contains("aligned"))
        })
        .expect("Bellman display equation card");
    let bellman_px = els
        .iter()
        .find(|e| {
            !e.exiting && key_of(e) == "math-raster-px" && e.path.starts_with(&bellman_card.path)
        })
        .expect("Bellman pixels");
    let eq_num = els
        .iter()
        .find(|e| !e.exiting && key_of(e).starts_with("math-eq-num-"))
        .expect("equation number (1)");
    assert!(
        bellman_px.rect[0] >= bellman_card.rect[0]
            && bellman_px.rect[0] + bellman_px.rect[2] <= eq_num.rect[0] + 2.0
    );

    // 2. Caret inside `$v_\pi(s)$` -> instant micro-popover while neighboring `$G_t$` stays rendered.
    let target_offset = md.find("v_\\pi(s)").unwrap() + 2;
    rt.place_caret(target_offset);
    audit_runtime(&rt).assert_clean("rl-per-token-instant-math-micro-popover");
    assert!(!rt.elements().iter().any(|e| {
        !e.exiting && key_of(e).contains("math-inline-anchor-") && key_of(e).ends_with("-s0")
    }));
    assert_eq!(rt.keys_with_prefix("math-live-preview-").len(), 1);

    // 3. Body reading width & page side margins live exclusively in Settings -> Typography;
    //    no document-margin-drag handles exist on the document canvas (#538).
    assert!(
        !rt.has_key("document-margin-drag-left") && !rt.has_key("document-margin-drag-right"),
        "margin drag handles must be removed from the document canvas (#538)"
    );
    assert!(rt.has_key("document-reading-column"));
    let col_w_before = rt.element_rect("document-reading-column")[2];
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.settings_panel.update_typography(|t| {
            t.page_margin = 20.0;
            t.max_line_width = 1120.0;
        });
        assert!(w.settings_panel.save());
    });
    audit_runtime(&rt).assert_clean("rl-widened-reading-column");
    assert!(
        rt.element_rect("document-reading-column")[2] >= col_w_before + 40.0,
        "saving Settings -> Typography width/margin must widen document-reading-column"
    );

    // 4. Interactive image resizing (`50%` preset click + Undo roundtrip).
    rt.place_caret(0);
    assert!(rt.find_key_suffix("-size-bar").is_none());
    // Changing the reading width may queue a new raster at the new size.
    assert!(rt.settle_until(15_000, 8, image_ready), "resized image");
    let image = rt.find_key_suffix("-image").expect("rendered image");
    rt.click_frame(&image);
    assert!(rt.has_key("inspector-image"));
    let preset_50 = rt.find_key_suffix("-preset-50").expect("image 50% preset");
    rt.click_frame(&preset_50);
    audit_runtime(&rt).assert_clean("rl-image-resized-50pct");
    assert!(rt.active_text().contains("![架构示意图|50%](diagram.svg)"));
    rt.click_frame("inspector-image-source");
    assert!(
        rt.has_key("rich-editor-dialog"),
        "source action on standalone image should open Z-axis floating draft editor"
    );
    audit_runtime(&rt).assert_clean("rl-image-floating-editor");
    rt.click_frame("rich-editor-cancel");
    assert!(!rt.has_key("rich-editor-dialog"));
    assert!(rt.state.undo());
    rt.step();
    assert!(rt.active_text().contains("![架构示意图](diagram.svg)"));

    // 5. Independent Workbench Syntax Studio + clean 1:1 single-element preview.
    rt.open_navigation();
    rt.click_frame(crate::workbench_chrome::ACTIVITY_STYLE_STUDIO_KEY);
    audit_runtime(&rt).assert_clean("workbench-syntax-studio-3col");
    assert!(rt.has_key(crate::syntax_studio::STUDIO_ROOT_KEY));
    assert!(rt.has_key("studio-note-scroll"));
    rt.click_frame("syntax-studio-preview-source-0");
    assert!(rt.has_key(crate::syntax_studio::STUDIO_SINGLE_PREVIEW_KEY));
    rt.click_frame("settings-style-target-callout");
    assert_eq!(
        rt.main_win().syntax_studio.selection,
        crate::syntax_studio::StudioSelection::Builtin(
            crate::style_customizer::SyntaxStyleTarget::Callout
        )
    );
    audit_runtime(&rt).assert_clean("workbench-syntax-studio-callout-selected");
}

#[test]
fn audit_compact_keyboard_launcher_dark_light_and_narrow() {
    let ws_a = TempDir::new().unwrap();
    let ws_missing = ws_a.path().join("vanished-vault");
    let solo = ws_a
        .path()
        .join("01-非常长标题的计算机体系结构与总线协议导论.md");
    fs::write(&solo, "# 导论\n").unwrap();

    let make_welcome = || {
        let mut wstate = WorkbenchState::open_welcome_for_tests().unwrap();
        let sp = &mut wstate
            .windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .session_persistence;
        sp.record_recent(ws_missing.clone(), pica_settings::RecentKind::Folder);
        sp.record_recent(ws_a.path().to_path_buf(), pica_settings::RecentKind::Folder);
        sp.toggle_pinned_workspace(ws_a.path().to_path_buf());
        sp.record_recent(solo.clone(), pica_settings::RecentKind::File);
        wstate
    };

    let mut rt_dark =
        TestRuntime::from_state_strict(make_welcome(), crate::window::LAUNCHER_WINDOW_SIZE, true);
    audit_runtime(&rt_dark).assert_clean("compact-launcher-560x480-dark-sel0");
    rt_dark.press_key(rune::Key::Down);
    audit_runtime(&rt_dark).assert_clean("compact-launcher-560x480-dark-sel1");
    rt_dark.press_key(rune::Key::Down);
    audit_runtime(&rt_dark).assert_clean("compact-launcher-560x480-dark-sel2");

    let rt_light =
        TestRuntime::from_state_strict(make_welcome(), crate::window::LAUNCHER_WINDOW_SIZE, false);
    audit_runtime(&rt_light).assert_clean("compact-launcher-560x480-light");

    let mut rt_narrow =
        TestRuntime::from_state_strict(make_welcome(), crate::window::LAUNCHER_MIN_SIZE, true);
    audit_runtime(&rt_narrow).assert_clean("compact-launcher-460x360-narrow-dark");

    rt_narrow.main_win_mut().sub.launcher_filter = rune::TextEdit::new("zzzz-no-such-match");
    rt_narrow.invalidate();
    rt_narrow.step();
    audit_runtime(&rt_narrow).assert_clean("compact-launcher-460x360-no-matches");
}

#[test]
fn audit_notification_granularity_top_center_bottom_right_and_compact_task_center() {
    let mut rt = TestWorkbench::new()
        .with_file("article.md", "# 排版与通知层级验证\n\n正文内容。\n")
        .open_markdown("article.md")
        .boot_strict((1280.0, 820.0), true);

    // 1. Export completion mounts at Top-Center with inline Reveal action.
    rt.with_tx(|s, tx| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .toasts
            .push_with_action(
                crate::status_chrome::ToastSeverity::Success,
                "已导出 article.html",
                None,
                crate::status_chrome::TaskActionPayload::reveal("/tmp/article.html".into()),
                tx.clock(),
                Some(tx),
            );
    });
    rt.settle();
    audit_runtime(&rt).assert_clean("top-center-export-toast-dark");
    let top_rect = rt.element_rect(crate::status_chrome::TOP_CENTER_TOAST_KEY);
    assert!(top_rect[1] < 100.0 && ((top_rect[0] + top_rect[2] * 0.5) - 640.0).abs() < 40.0);
    assert!(rt.has_key("toast-inline-action"));

    // 2. Active long-running tasks appear in Bottom-Right, and hide when Task Center opens.
    let mut ids = None;
    rt.with_tx(|s, tx| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub.toasts.dismiss_all(tx.clock(), Some(tx));
        let t_media = w.sub.tasks.begin_with_actor(
            pica_workbench::tasks::TaskKind::Import,
            pica_workbench::tasks::Scope::Workspace,
            pica_workbench::tasks::TaskActor::Media,
            "媒体收纳与去重",
        );
        let t_media = w
            .sub
            .tasks
            .enter(
                t_media,
                pica_workbench::tasks::Phase::Running,
                crate::status_chrome::TaskProgress::Count {
                    label: "tasks.import_files",
                    done: 18,
                    total: 42,
                },
                Some(Box::new(|| {})),
            )
            .unwrap();
        let t_export = w.sub.tasks.begin_with_actor(
            pica_workbench::tasks::TaskKind::Export,
            pica_workbench::tasks::Scope::Workspace,
            pica_workbench::tasks::TaskActor::Exporter,
            "导出 article.pdf",
        );
        let t_export = w
            .sub
            .tasks
            .enter(
                t_export,
                pica_workbench::tasks::Phase::Running,
                crate::status_chrome::TaskProgress::Stage {
                    label: "menu.export",
                    step: 2,
                    total: 4,
                    status: "Typst 编译中".to_owned(),
                },
                Some(Box::new(|| {})),
            )
            .unwrap();
        let t_agent = w.sub.tasks.record_completed_with_actor(
            pica_workbench::tasks::TaskKind::Agent,
            pica_workbench::tasks::Scope::Workspace,
            pica_workbench::tasks::TaskActor::Agent(Some("antigravity".to_owned())),
            "修改 article.md",
            pica_workbench::tasks::Completion::Succeeded,
            "共 3 处变更",
            Vec::new(),
            [crate::status_chrome::TaskActionPayload::open_review()],
            true,
        );
        let t_fmt = w.sub.tasks.record_completed_with_actor(
            pica_workbench::tasks::TaskKind::Format,
            pica_workbench::tasks::Scope::Workspace,
            pica_workbench::tasks::TaskActor::Formatter,
            "格式化 article.md",
            pica_workbench::tasks::Completion::Succeeded,
            "",
            Vec::new(),
            Vec::new(),
            false,
        );
        let t_core = w.sub.tasks.record_completed_with_actor(
            pica_workbench::tasks::TaskKind::Check,
            pica_workbench::tasks::Scope::Workspace,
            pica_workbench::tasks::TaskActor::Core,
            "工作区健康检查",
            pica_workbench::tasks::Completion::Succeeded,
            "",
            Vec::new(),
            Vec::new(),
            false,
        );
        ids = Some((t_media.id, t_export.id, t_agent.id, t_fmt.id, t_core.id));
    });
    let (media_id, export_id, agent_id, fmt_id, core_id) = ids.unwrap();
    rt.settle();
    audit_runtime(&rt).assert_clean("bottom-right-live-long-tasks-dark");
    // Concurrent > 1 active long-running tasks collapse into ONE compact aggregate pill!
    assert!(!rt.has_key_prefix("live-task-card-"));
    assert!(rt.has_key(crate::status_chrome::LIVE_TASKS_AGGREGATE_PILL_KEY));
    let pill_rect = rt.element_rect(crate::status_chrome::LIVE_TASKS_AGGREGATE_PILL_KEY);
    assert!(pill_rect[1] > 500.0 && pill_rect[0] > 800.0);

    // 3. Status bar holds the sole canonical Tasks entry (no desk-tasks pseudo-tab in inspector).
    assert!(!rt.has_key("desk-tasks"));
    assert!(rt.has_key("status-tasks"));
    rt.click_settle(crate::status_chrome::LIVE_TASKS_AGGREGATE_PILL_KEY);
    assert!(rt.has_key("task-center-page"));
    assert!(!rt.has_key("task-center-close"));
    audit_runtime(&rt).assert_clean("compact-actor-task-center-dark");
    assert!(!rt.has_key_prefix("live-task-card-"));
    assert!(!rt.has_key(crate::status_chrome::LIVE_TASKS_AGGREGATE_PILL_KEY));
    for id in [media_id, export_id, agent_id, fmt_id, core_id] {
        assert!(rt.has_key(&format!("task-phase-{}", id.0)));
        assert!(!rt.has_key(&format!("task-actor-{}", id.0)));
    }
    assert!(rt.element_rect(&format!("task-row-{}", fmt_id.0))[3] <= 42.0);

    rt.click_settle(&format!("task-details-toggle-{}", agent_id.0));
    assert!(rt.has_key(&format!("task-actor-{}", agent_id.0)));
    rt.click_settle(&format!("task-details-toggle-{}", agent_id.0));
    assert!(!rt.has_key(&format!("task-actor-{}", agent_id.0)));
    rt.click_settle("close-surface-tab-page:tasks");
    assert!(!rt.has_key("task-center-page"));

    // 4. Bottom-right error alert stays at bottom-right.
    rt.with_tx(|s, tx| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub
            .toasts
            .push_error("导出失败：未检测到 Typst", tx.clock(), Some(tx));
    });
    rt.settle();
    audit_runtime(&rt).assert_clean("bottom-right-error-plus-live-progress-dark");
    let err_toast = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.role == "alert" && key_of(e).starts_with("toast-"))
        .expect("error alert toast");
    assert!(err_toast.rect[1] > 400.0 && err_toast.rect[0] > 800.0);
}

#[test]
fn audit_custom_syntax_inline_and_blocks_light_dark_and_narrow() {
    let extra_blocks = r##"
[[block]]
id = "card-block"
name = "信息卡片"
kind = "fenced"
fence_type = "card"
background = "indigo"
border_color = "indigo"
border_radius = 8.0
accent_bar_color = "indigo"
top_bar = true
margin_y = 10.0
padding_x = 16.0
padding_y = 12.0
max_width = 680.0
export = "titled_section"

[[block]]
id = "columns-block"
name = "双栏对照"
kind = "fenced"
fence_type = "columns"
background = "cyan"
border_color = "cyan"
border_radius = 8.0
top_bar = true
margin_y = 12.0
padding_x = 14.0
padding_y = 12.0
columns = 2
export = "plain_body"
"##;
    let syntax_toml = format!("{CUSTOM_SYNTAX_FOLD_TOML}{extra_blocks}");
    let note = r#"# 自定义语法排版验证

段落包含 @@重点标记@@、正常中文混排 @@另一处重点@@，以及受保护的行内代码 `@@代码内不匹配@@` 和公式 $a^2 + b^2 = c^2$。

:::fold 展开详情
折叠块内部正文，包含 @@折叠内重点@@ 与多行说明文本，用于验证展开后零重叠。
:::

:::card 核心架构卡片
自定义排版块带顶部与左侧强调条，保证在浅色、深色和窄窗宽度下零截断、零越界。
:::

:::columns 双栏布局
左侧栏内容包含 @@左栏重点@@，测试多栏宽度平分与自动换行。
---
右侧栏内容测试窄窗自动回落单栏以避免文本裁切。
:::

```markdown
:::fold 代码块内不渲染
@@代码块内不匹配@@
:::
```
"#;

    for (label, size, dark) in [
        ("custom-syntax-light-wide", (1280.0, 860.0), false),
        ("custom-syntax-dark-wide", (1280.0, 860.0), true),
        ("custom-syntax-narrow-light", (640.0, 820.0), false),
        ("custom-syntax-narrow-dark", (640.0, 820.0), true),
    ] {
        let mut rt = boot_audit(
            &[(".pica-syntax.toml", &syntax_toml), ("custom.md", note)],
            "custom.md",
            size,
            dark,
        );
        rt.place_caret(0);
        rt.settle();
        audit_runtime(&rt).assert_clean(label);

        let custom_cards = rt
            .keys_with_prefix("custom-syntax-card-")
            .into_iter()
            .filter(|k| !k.contains("-header-") && !k.contains("-edit-") && !k.contains("-col"))
            .count();
        assert!(
            custom_cards >= 3,
            "{label}: found {custom_cards} custom cards"
        );

        let doc_id = rt.active_doc();
        rt.with_tx(|s, _| {
            s.windows
                .get_mut(MAIN_WINDOW_KEY)
                .unwrap()
                .sub
                .toggled_custom_blocks
                .insert((doc_id, 4));
        });
        rt.settle();
        audit_runtime(&rt).assert_clean(&format!("{label}-fold-expanded"));

        rt.set_projection(ProjectionPolicy::RawSource);
        rt.settle();
        audit_runtime(&rt).assert_clean(&format!("{label}-raw-source"));

        let source_text = rt.doc_text(doc_id);
        assert!(source_text.contains("@@重点标记@@") && source_text.contains(":::fold 展开详情"));
    }
}

#[test]
fn audit_settings_custom_syntax_panel_and_conflict_blocking() {
    let mut rt = boot_audit(
        &[("note.md", "# Hello\n")],
        "note.md",
        (1280.0, 860.0),
        false,
    );
    rt.with_tx(|s, _| {
        let p = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().settings_panel;
        p.set_open(true);
        p.set_active_section(crate::settings_sections::SettingsSection::CustomSyntax);
    });
    rt.settle();
    audit_runtime(&rt).assert_clean("settings-custom-syntax-jump-card-light");
    assert!(rt.has_key("settings-open-syntax-studio"));
    assert!(!rt.has_key("settings-custom-syntax-add-inline"));

    // Jump into Syntax Studio, add inline + fold presets, and verify live custom preview.
    rt.click_frame("settings-open-syntax-studio");
    rt.settle();
    assert!(rt.main_win().syntax_studio.is_open());
    rt.click_frame("studio-library-1");
    rt.settle();
    rt.click_frame(crate::syntax_studio::STUDIO_ADD_INLINE_KEY);
    rt.click_frame(crate::syntax_studio::STUDIO_ADD_FOLD_KEY);
    rt.settle();
    audit_runtime(&rt).assert_clean("syntax-studio-custom-rules-safe-light");
    assert!(rt.has_key(crate::syntax_studio::STUDIO_SINGLE_PREVIEW_KEY));

    // Inject conflicting `$$...$$` delimiter -> blocks Save and surfaces visible conflict alert.
    rt.with_tx(|s, tx| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.syntax_studio
            .select(crate::syntax_studio::StudioSelection::CustomInline {
                id: "focus-tag".to_owned(),
                fallback_idx: 0,
            });
        w.syntax_studio.form.inline_start = rune::TextEdit::new("$$");
        w.syntax_studio.form.inline_end = rune::TextEdit::new("$$");
        assert!(w.syntax_studio.apply_custom_text_fields());
        assert!(!w.syntax_studio.merged_check_report().is_safe());
        crate::workbench_host::dispatch_studio_action(
            s,
            MAIN_WINDOW_KEY,
            crate::syntax_studio::StudioHostAction::Save,
            Some(tx),
        );
    });
    rt.settle();
    assert!(rt.main_win().syntax_studio.is_dirty());
    assert_eq!(
        rt.main_win().sub.toasts.latest().map(|t| t.severity),
        Some(crate::status_chrome::ToastSeverity::Error)
    );
    audit_runtime(&rt).assert_clean("syntax-studio-custom-conflict-light");
    assert!(rt.has_key(crate::syntax_studio::STUDIO_CHECKER_KEY));
    assert!(rt.has_key("syntax-studio-rule-conflict"));
}

#[test]
fn audit_settings_unified_items_bilingual_narrow_and_long_text() {
    use crate::settings_sections::SettingsSection;

    let _guard = crate::i18n::lock_global_locale_for_test();
    let cases = [
        (
            "en-narrow",
            pica_settings::Language::English,
            (860.0, 700.0),
            false,
        ),
        (
            "zh-narrow",
            pica_settings::Language::SimplifiedChinese,
            (860.0, 700.0),
            true,
        ),
        (
            "en-compact-sidebar-hidden",
            pica_settings::Language::English,
            (720.0, 700.0),
            false,
        ),
        (
            "zh-standard",
            pica_settings::Language::SimplifiedChinese,
            (1160.0, 800.0),
            false,
        ),
    ];

    for (tag, lang, viewport, dark) in cases {
        let mut rt = audit_wb(
            &[("note.md", "# Settings Audit\n\nBody copy.\n")],
            "note.md",
        )
        .with_settings(move |s| s.general.language = lang)
        .boot_strict(viewport, dark);
        rt.with_tx(|s, _| {
            let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
            if viewport.0 < 800.0 {
                w.sub.sidebar_collapsed = true;
            }
            w.settings_panel.set_open(true);
            w.settings_panel
                .set_active_section(SettingsSection::Appearance);
        });
        rt.settle();

        // Zero "All settings" / "全部设置" entry in either language.
        assert!(
            !rt.has_key("settings-nav-all"),
            "{tag}: aggregate nav must not exist"
        );
        assert!(
            !rt.has_text("All settings"),
            "{tag}: English aggregate copy must not exist"
        );
        assert!(
            !rt.has_text("全部设置"),
            "{tag}: Chinese aggregate copy must not exist"
        );
        assert!(
            !rt.has_text("所有设置"),
            "{tag}: Chinese aggregate copy must not exist"
        );

        for section in [
            SettingsSection::Appearance,
            SettingsSection::General,
            SettingsSection::Editor,
            SettingsSection::Files,
            SettingsSection::Typography,
            SettingsSection::CustomSyntax,
            SettingsSection::Keybindings,
            SettingsSection::Statistics,
            SettingsSection::Plugins,
            SettingsSection::About,
            SettingsSection::Backup,
            SettingsSection::AiPrompts,
        ] {
            rt.with_tx(|s, _| {
                let p = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().settings_panel;
                if section == SettingsSection::AiPrompts {
                    p.set_plugin_enabled(pica_workbench::plugins::ids::AI_PROMPTS, true);
                }
                p.set_active_section(section);
            });
            rt.settle();
            if section == SettingsSection::AiPrompts {
                assert!(rt.has_key("settings-card-ai-prompts"));
            }
            audit_runtime(&rt).assert_clean(&format!("settings-{tag}-{section:?}"));
        }

        // Files section: verify disabled-reason slot when AutoSave is Off, then enabled + invalid error.
        rt.with_tx(|s, _| {
            let p = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().settings_panel;
            p.set_active_section(SettingsSection::Files);
            p.set_auto_save_mode(pica_settings::AutoSaveMode::Off);
        });
        rt.settle();
        assert!(rt.has_key("settings-autosave-delay-ms-disabled-reason"));
        audit_runtime(&rt).assert_clean(&format!("settings-{tag}-files-disabled-reason"));

        rt.with_tx(|s, _| {
            let p = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().settings_panel;
            p.set_auto_save_mode(pica_settings::AutoSaveMode::AfterDelay);
            p.core_form_mut()
                .auto_save_delay
                .edit_mut()
                .replace_text("999999");
            let _ = p.preview_draft();
        });
        rt.settle();
        assert!(!rt.has_key("settings-autosave-delay-ms-disabled-reason"));
        assert!(rt.has_key("settings-autosave-delay-ms-error"));
        audit_runtime(&rt).assert_clean(&format!("settings-{tag}-files-validation-error"));

        // AI Prompts: long validation error message + stacked inputs must not overlap.
        rt.with_tx(|s, _| {
            let p = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().settings_panel;
            p.set_active_section(SettingsSection::AiPrompts);
            p.prompt_form_mut().error = Some(
                "Validation failed: template slug contains invalid uppercase characters and exceeds recommended path depth for cross-platform Markdown vaults / 模板标识包含非法字符且超过跨平台路径建议长度".to_owned(),
            );
        });
        rt.settle();
        audit_runtime(&rt).assert_clean(&format!("settings-{tag}-ai-prompts-long-error"));
    }

    // Standalone stress audit for setting_item protocol at 420px narrow column with long labels,
    // long descriptions, disabled reasons, and long error messages across all control types.
    struct ItemStressHost {
        num: rune_kit::NumberFieldState,
        txt: rune::TextEdit,
    }
    let mut stress_rt = rune::Runtime::new(
        ItemStressHost {
            num: rune_kit::NumberFieldState::new(Some(16.0)),
            txt: rune::TextEdit::new("/very/long/unbreakable/workspace/assets/directory/path"),
        },
        |state: &ItemStressHost, cx: &mut rune::Cx<ItemStressHost>| {
            use crate::setting_item::{
                self, NumericSpec, RadioOption, SettingItemMeta, TextItemOptions,
            };
            let theme = crate::theme::WorkbenchTheme::new(cx.env().system_dark);
            rune::col()
                .key("stress-root")
                .w_full()
                .px(16.0)
                .py(16.0)
                .gap(12.0)
                .fill(theme.paper)
                .child(setting_item::boolean_item(
                    SettingItemMeta::new(
                        "stress-bool",
                        "Extremely Long Bilingual Setting Title / 超长双语布尔配置项标题用于验证窄窗换行",
                    )
                    .description(
                        "Long description explaining why this preference is locked while background indexing runs in the active workspace.",
                    )
                    .disabled(true)
                    .disabled_reason(
                        "Disabled because an active workspace migration is currently writing settings atomically.",
                    ),
                    true,
                    theme,
                    |_: &mut ItemStressHost| {},
                ))
                .child(setting_item::segmented_item(
                    SettingItemMeta::new(
                        "stress-seg",
                        "Long Segmented Control Setting Label / 超长分段选择器标题",
                    )
                    .description("Three options must stay aligned without clipping or overlapping.")
                    .stacked(),
                    &[
                        "Automatic System Default".to_owned(),
                        "Balanced Daylight".to_owned(),
                        "High Contrast Midnight".to_owned(),
                    ],
                    Some(1),
                    None,
                    theme,
                    |_: &mut ItemStressHost, _, _| {},
                ))
                .child(setting_item::number_item(
                    SettingItemMeta::new(
                        "stress-num",
                        "Long Numeric Stepper Preference / 超长数值步进配置项标题",
                    )
                    .description("Accepts decimal values within range.")
                    .error(Some(
                        "Value 999.0 is outside the allowed range 10..=32 px; committed settings remain unchanged."
                            .to_owned(),
                    )),
                    &state.num,
                    None,
                    NumericSpec::decimal(10.0, 32.0, 1.0, 1).unit("px"),
                    theme,
                    |h: &mut ItemStressHost| &mut h.num,
                    |_: &mut ItemStressHost, _, _| {},
                    |_: &mut ItemStressHost, _, _| {},
                ))
                .child(setting_item::text_item(
                    SettingItemMeta::new(
                        "stress-text",
                        "Long Path Configuration Input With Auxiliary Button",
                    )
                    .stacked()
                    .trailing_action(
                        rune_kit::Button::new("Browse…")
                            .variant(rune_kit::ButtonVariant::Ghost)
                            .control_size(rune_kit::ControlSize::Small)
                            .build(&theme.kit())
                            .key("stress-browse"),
                    ),
                    &state.txt,
                    TextItemOptions::default(),
                    theme,
                    |h: &mut ItemStressHost| &mut h.txt,
                    |_: &mut ItemStressHost, _| {},
                ))
                .child(setting_item::radio_list_item(
                    SettingItemMeta::new("stress-radio", "Extended Radio Choice List").stacked(),
                    &[
                        RadioOption {
                            label: "Standard Markdown Pipeline".to_owned(),
                            description: None,
                            disabled: false,
                        },
                        RadioOption {
                            label: "Academic Pandoc + BibTeX Pipeline".to_owned(),
                            description: None,
                            disabled: false,
                        },
                        RadioOption {
                            label: "Legacy Compatibility Mode (Disabled)".to_owned(),
                            description: Some(
                                "Disabled because this pipeline requires an archived runtime."
                                    .to_owned(),
                            ),
                            disabled: true,
                        },
                    ],
                    Some(0),
                    theme,
                    |_: &mut ItemStressHost, _| {},
                ))
        },
        (420.0, 960.0),
        rune::Env::new(false, 1.0),
    );
    stress_rt.frame(0.0);
    stress_rt.frame(FRAME_DT);
    crate::layout_audit::audit_elements(&stress_rt.elements(), (420.0, 960.0))
        .assert_clean("setting-item-narrow-420px-stress");
}

#[test]
fn audit_quick_note_inbox_bilingual_cjk_themes_narrow_and_blocked_handoff() {
    let inbox = TempDir::new().unwrap();
    let target_ws = TempDir::new().unwrap();
    let extra_workspaces: Vec<_> = (0..5).map(|_| TempDir::new().unwrap()).collect();
    fs::write(target_ws.path().join("README.md"), "# Vault\n").unwrap();
    fs::write(
        inbox.path().join("2026-06-01-090000.md"),
        "# 超长中文标题：分布式存储系统架构演进与一致性协议深度复盘记录\n\n第一行预览：这是一段包含中文、English identifiers 与长文件名截断测试的随手记正文。\n",
    )
    .unwrap();
    fs::write(
        inbox.path().join("2026-06-01-091500.md"),
        "# Very Long English Quick Note Title Covering Multi-Workspace Asset Handoff & Collision Safety\n\nPreview body for bilingual layout audit.\n",
    )
    .unwrap();
    fs::write(
        inbox
            .path()
            .join("nested-plain-filename-without-heading-0123456789abcdef.md"),
        "Plain paragraph without an H1 heading so filename fallback renders cleanly.\n",
    )
    .unwrap();
    fs::write(inbox.path().join("historical-empty.md"), "").unwrap();

    for (locale, locale_tag, dark, size, label) in [
        (
            crate::i18n::ENGLISH,
            "en",
            false,
            crate::window::NOTEBOOK_DEFAULT_SIZE,
            "quick-note-inbox-en-light-900x640",
        ),
        (
            crate::i18n::SIMPLIFIED_CHINESE,
            "zh",
            true,
            crate::window::NOTEBOOK_DEFAULT_SIZE,
            "quick-note-inbox-zh-dark-900x640",
        ),
        (
            crate::i18n::SIMPLIFIED_CHINESE,
            "zh",
            false,
            (640.0, 480.0),
            "quick-note-inbox-zh-light-narrow-640x480",
        ),
        (
            crate::i18n::ENGLISH,
            "en",
            true,
            (640.0, 480.0),
            "quick-note-inbox-en-dark-narrow-640x480",
        ),
        (
            crate::i18n::ENGLISH,
            "en",
            false,
            crate::window::NOTEBOOK_MIN_SIZE,
            "quick-note-inbox-en-light-minimum",
        ),
        (
            crate::i18n::SIMPLIFIED_CHINESE,
            "zh",
            true,
            crate::window::NOTEBOOK_MIN_SIZE,
            "quick-note-inbox-zh-dark-minimum",
        ),
    ] {
        let _guard = crate::i18n::with_test_locale(locale);
        let mut rt = TestRuntime::from_state_strict(
            WorkbenchState::open_quick_note_for_tests(inbox.path()).unwrap(),
            size,
            dark,
        );
        rt.state
            .insert_text("# 随手记正文测试\n\n![missing](missing-asset.png)\n");
        rt.settle();
        audit_runtime(&rt).assert_clean(label);

        // Include a scrollable list of destinations and a rejected preflight.
        rt.with_tx(|s, tx| {
            for extra in &extra_workspaces {
                s.windows
                    .get_mut(MAIN_WINDOW_KEY)
                    .unwrap()
                    .sub
                    .session_persistence
                    .record_recent(
                        extra.path().to_path_buf(),
                        pica_settings::RecentKind::Folder,
                    );
            }
            s.windows
                .get_mut(MAIN_WINDOW_KEY)
                .unwrap()
                .sub
                .session_persistence
                .record_recent(
                    target_ws.path().to_path_buf(),
                    pica_settings::RecentKind::Folder,
                );
            crate::workbench_host::open_move_to_workspace_modal(s, MAIN_WINDOW_KEY, tx);
        });
        rt.settle();
        let check_visible = |rt: &TestRuntime| {
            for key in [
                "move-to-workspace-modal",
                "move-ws-confirm",
                "move-ws-cancel",
            ] {
                let [x, y, width, height] = rt.element_rect(key);
                assert!(
                    x >= -0.5
                        && y >= -0.5
                        && width >= 32.
                        && height >= 24.
                        && x + width <= size.0 + 0.5
                        && y + height <= size.1 + 0.5,
                    "{label} {key} {x} {y} {width} {height}"
                );
            }
        };
        check_visible(&rt);
        assert!(!rt.has_key("move-ws-choice-1"));
        rt.click_settle("move-ws-current");
        assert!(rt.has_key("move-ws-choice-5"));
        assert!(!rt.has_key("move-ws-confirm"));
        audit_runtime(&rt).assert_clean(&format!("move-folders-{label}"));
        rt.press_key(rune::Key::Escape);
        rt.settle();
        assert!(rt.has_key("move-ws-current"));
        rt.click_settle("move-ws-current");
        rt.click_settle("move-ws-choice-1");
        assert_ne!(
            rt.state.windows[MAIN_WINDOW_KEY]
                .sub
                .move_to_workspace_modal
                .as_ref()
                .unwrap()
                .target_workspace
                .as_deref(),
            Some(target_ws.path())
        );
        check_visible(&rt);
        rt.click_settle("move-ws-confirm");
        assert!(rt.has_key("move-ws-blocking-list"));
        check_visible(&rt);
        audit_runtime(&rt).assert_clean(&format!(
            "quick-note-move-modal-blocked-{locale_tag}-{label}"
        ));
        rt.click_settle("move-ws-cancel");
        assert!(!rt.has_key("move-to-workspace-modal"));
    }
}
