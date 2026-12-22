//! Code-enforced UI visual, proportion, and editing ergonomics invariants.
//!
//! Geometry checks in `checks.rs` catch NaN rects, overlaps, and hard box escapes,
//! but a UI can pass pure geometry while still being ergonomically broken for a
//! human writer (for example, side margins eating 50% of a split pane, a live
//! preview starving the code editor, a narrow code block silently slicing active
//! Mermaid lines mid-glyph inside `code-scroll-x-*`, or bordered pill clutter).
//!
//! Every check in this module runs automatically inside [`super::audit_elements`]
//! across the full test suite and CI/Canary matrix.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;

use rune::ElementInfo;

use super::{
    AuditRect, LayoutAuditReport, boot_audit, is_descendant_of, key_of, parent_path, rect_fmt,
    settle_math_and_layout,
};

/// Runs all visual-proportion and editing-ergonomics invariants on one settled frame.
pub(super) fn audit_ui_ergonomics(
    live: &[&ElementInfo],
    by_path: &HashMap<&str, &ElementInfo>,
    vp_rect: AuditRect,
    report: &mut LayoutAuditReport,
) {
    audit_document_column_ergonomics(live, report);
    audit_rich_preview_ergonomics(live, vp_rect, report);
    audit_active_code_block_ergonomics(live, by_path, report);
    audit_design_system_invariants(live, report);
}

/// E1. Document reading/editing columns must never be choked by cosmetic side margins.
///
/// When a pane is narrower than the user's configured `max_line_width + 2 * page_margin`,
/// margins must collapse responsively rather than wasting dead space while squeezing
/// prose or code blocks into tiny columns.
fn audit_document_column_ergonomics(live: &[&ElementInfo], report: &mut LayoutAuditReport) {
    let scrolls: Vec<&ElementInfo> = live
        .iter()
        .copied()
        .filter(|e| key_of(e) == "document-scroll" || key_of(e).ends_with("-document-scroll"))
        .collect();

    for scroll in scrolls {
        let sr = AuditRect::from_raw(scroll.rect);
        if sr.w < 360.0 || sr.h < 80.0 {
            continue;
        }
        let Some(rc) = live.iter().copied().find(|e| {
            is_descendant_of(&e.path, &scroll.path)
                && (key_of(e) == "document-reading-column"
                    || key_of(e).ends_with("-document-reading-column"))
        }) else {
            continue;
        };
        let rcr = AuditRect::from_raw(rc.rect);
        let pad_x = (rc.inset[0] + rc.inset[2]).max(0.0);
        let content_w = (rcr.w - pad_x).max(0.0);

        // E1a. Anti-squeeze floor: a >=460pt editor pane must never starve content below 420pt.
        if sr.w >= 460.0 {
            let min_usable = 420.0_f32.min(sr.w - 38.0);
            if content_w + 1.5 < min_usable {
                report.push(
                    "document_column_squeezed",
                    format!(
                        "reading column '{}' inner width {:.1}pt is squeezed below {:.1}pt \
                         inside {} (pad_x={:.1}pt)",
                        key_of(rc),
                        content_w,
                        min_usable,
                        rect_fmt(sr),
                        pad_x,
                    ),
                );
            }
        }

        // E1b. Margin waste guard: when the reading column is constrained by the pane width
        // (rather than intentionally centered at `max_line_width`), horizontal padding must
        // stay compact until the content reaches a comfortable reading width.
        let pane_constrained = rcr.w >= sr.w - 14.0;
        if pane_constrained && content_w < 520.0 && pad_x > 40.0 {
            report.push(
                "document_margin_waste",
                format!(
                    "constrained reading column '{}' wastes {:.1}pt on horizontal padding \
                     while content is only {:.1}pt wide inside {}",
                    key_of(rc),
                    pad_x,
                    content_w,
                    rect_fmt(sr),
                ),
            );
        } else if pane_constrained && content_w < 560.0 && pad_x > sr.w * 0.25 {
            report.push(
                "document_margin_waste",
                format!(
                    "constrained reading column '{}' spends {:.0}% ({:.1}pt) of {} on padding \
                     while content is only {:.1}pt wide",
                    key_of(rc),
                    (pad_x / sr.w) * 100.0,
                    pad_x,
                    rect_fmt(sr),
                    content_w,
                ),
            );
        }
    }
}

/// E2. Docked live previews (Mermaid / Math) must never starve the editor, waste
/// excessive empty void beside a constrained editor, push sibling panels offscreen,
/// or nest redundant card borders inside the preview panel.
fn audit_rich_preview_ergonomics(
    live: &[&ElementInfo],
    vp_rect: AuditRect,
    report: &mut LayoutAuditReport,
) {
    let previews: Vec<&ElementInfo> = live
        .iter()
        .copied()
        .filter(|e| {
            e.role == "complementary"
                && (key_of(e).contains("mermaid-live-preview-b")
                    || key_of(e).contains("math-live-preview-b"))
        })
        .collect();

    for preview in previews {
        let pk = key_of(preview);
        let pr = AuditRect::from_raw(preview.rect);
        let prefix = pk
            .find("mermaid-live-preview-b")
            .or_else(|| pk.find("math-live-preview-b"))
            .map_or("", |i| &pk[..i]);
        let expected_scroll = format!("{prefix}document-scroll");
        let Some(scroll) = live.iter().copied().find(|e| key_of(e) == expected_scroll) else {
            continue;
        };
        let sr = AuditRect::from_raw(scroll.rect);

        let is_side_split = pr.x >= sr.right() - 2.0;
        let is_bottom_split = pr.y >= sr.bottom() - 2.0;

        if is_side_split {
            let combined_w = sr.w + pr.w;
            if sr.w < 520.0 {
                report.push(
                    "rich_preview_starves_editor_width",
                    format!(
                        "side-by-side preview '{}' {} leaves editor '{}' only {:.1}pt wide \
                         (must be >= 520pt or dock at bottom)",
                        pk,
                        rect_fmt(pr),
                        expected_scroll,
                        sr.w,
                    ),
                );
            }
            if pr.w > sr.w + 1.0 || (combined_w > 1.0 && pr.w / combined_w > 0.44) {
                report.push(
                    "rich_preview_disproportionate_width",
                    format!(
                        "side-by-side preview '{}' ({:.1}pt, {:.0}%) steals too much width \
                         from editor '{}' ({:.1}pt)",
                        pk,
                        pr.w,
                        (pr.w / combined_w.max(1.0)) * 100.0,
                        expected_scroll,
                        sr.w,
                    ),
                );
            }

            // E2c. For settled non-zoomed Mermaid diagrams, a side-by-side preview must not
            // hog huge empty void while the editor has not even reached full reading width.
            if pk.contains("mermaid-live-preview-b") && sr.w < 740.0 {
                let capture = live.iter().copied().find(|e| {
                    is_descendant_of(&e.path, &preview.path) && key_of(e).ends_with("-capture")
                });
                if let Some(cap) = capture
                    && let Some(drawing) = live.iter().copied().find(|e| {
                        is_descendant_of(&e.path, &cap.path)
                            && e.rect[2] > 10.0
                            && e.rect[3] > 10.0
                            && !key_of(e).ends_with("-canvas")
                    })
                {
                    let diag_w = drawing.rect[2];
                    let max_reasonable_w = (diag_w + 140.0).max(290.0);
                    if pr.w > max_reasonable_w + 2.0 {
                        report.push(
                            "rich_preview_dead_void",
                            format!(
                                "Mermaid preview '{}' is {:.1}pt wide for a {:.1}pt diagram \
                                 (dead void {:.1}pt) while editor '{}' is only {:.1}pt wide",
                                pk,
                                pr.w,
                                diag_w,
                                pr.w - diag_w,
                                expected_scroll,
                                sr.w,
                            ),
                        );
                    }
                }
            }
        } else if is_bottom_split {
            let combined_h = sr.h + pr.h;
            if sr.h < 160.0 || pr.h < 140.0 {
                report.push(
                    "rich_preview_starves_editor_height",
                    format!(
                        "bottom preview '{}' {} or editor '{}' {} is too cramped vertically",
                        pk,
                        rect_fmt(pr),
                        expected_scroll,
                        rect_fmt(sr),
                    ),
                );
            }
            if combined_h > 1.0 && pr.h / combined_h > 0.48 {
                report.push(
                    "rich_preview_disproportionate_height",
                    format!(
                        "bottom preview '{}' ({:.1}pt, {:.0}%) steals majority height from \
                         editor '{}' ({:.1}pt)",
                        pk,
                        pr.h,
                        (pr.h / combined_h) * 100.0,
                        expected_scroll,
                        sr.h,
                    ),
                );
            }
        }

        // E2d. Frameless preview surface: inner Mermaid diagram host must not paint a
        // redundant nested card border inside the already-separated preview panel.
        if pk.contains("mermaid-live-preview-b") {
            for desc in live
                .iter()
                .copied()
                .filter(|e| is_descendant_of(&e.path, &preview.path))
            {
                if matches!(desc.role, "img" | "region")
                    && key_of(desc).contains("mermaid-")
                    && desc.border_color.is_some()
                {
                    report.push(
                        "rich_preview_nested_card_frame",
                        format!(
                            "Mermaid diagram '{}' inside docked preview '{}' paints a redundant \
                             nested card border",
                            key_of(desc),
                            pk,
                        ),
                    );
                }
            }
        }

        // E2e. Preview must never push outline-inspector outside the viewport.
        if let Some(insp) = live
            .iter()
            .copied()
            .find(|e| key_of(e) == "outline-inspector")
        {
            let ir = AuditRect::from_raw(insp.rect);
            if !vp_rect.contains(ir, 1.0) || ir.w < 174.0 {
                report.push(
                    "rich_preview_extrudes_inspector",
                    format!(
                        "outline-inspector {} clipped or crushed while preview '{}' is open \
                         (viewport {})",
                        rect_fmt(ir),
                        pk,
                        rect_fmt(vp_rect),
                    ),
                );
            }
        }
    }
}

/// E3. Code blocks in the editor must maintain usable editing width and never
/// silently chop normal-length active code/Mermaid lines inside `code-scroll-x-*`.
fn audit_active_code_block_ergonomics(
    live: &[&ElementInfo],
    by_path: &HashMap<&str, &ElementInfo>,
    report: &mut LayoutAuditReport,
) {
    let scrolls: Vec<&ElementInfo> = live
        .iter()
        .copied()
        .filter(|e| key_of(e) == "document-scroll" || key_of(e).ends_with("-document-scroll"))
        .collect();

    for scroll in scrolls {
        let sr = AuditRect::from_raw(scroll.rect);
        if sr.w < 460.0 {
            continue;
        }
        let code_cards: Vec<&ElementInfo> = live
            .iter()
            .copied()
            .filter(|e| {
                is_descendant_of(&e.path, &scroll.path)
                    && (key_of(e).starts_with("code-card-") || key_of(e).contains("-code-card-"))
            })
            .collect();

        for card in code_cards {
            // Skip code blocks nested inside multi-column custom blocks or tables.
            let mut nested = false;
            let mut cur = parent_path(&card.path);
            while let Some(ap) = cur {
                if let Some(anc) = by_path.get(ap) {
                    let ak = key_of(anc);
                    if ak.contains("rich-table-") || ak.contains("custom-block-") {
                        nested = true;
                        break;
                    }
                }
                cur = parent_path(ap);
            }
            if nested {
                continue;
            }

            let Some(body) = live.iter().copied().find(|e| {
                let k = key_of(e);
                is_descendant_of(&e.path, &card.path)
                    && (k.starts_with("code-scroll-x-")
                        || (k.contains("code-wrap-b") && !k.contains("code-wrap-btn-")))
            }) else {
                continue;
            };
            let br = AuditRect::from_raw(body.rect);
            let body_inner_w = (br.w - body.inset[0] - body.inset[2]).max(0.0);
            let min_code_w = 340.0_f32.min(sr.w - 110.0);
            if body_inner_w + 1.5 < min_code_w {
                report.push(
                    "code_block_squeezed",
                    format!(
                        "code block '{}' (card={}) editable width {:.1}pt (body={}, inset={:?}) \
                         is squeezed below {:.1}pt inside {}",
                        key_of(card),
                        rect_fmt(AuditRect::from_raw(card.rect)),
                        body_inner_w,
                        rect_fmt(br),
                        body.inset,
                        min_code_w,
                        rect_fmt(sr),
                    ),
                );
            }

            // Close the `code-scroll-x-*` blind spot for actively edited code/Mermaid blocks:
            // normal-length lines (<= 380pt) must never be horizontally truncated mid-glyph
            // inside a >= 500pt document viewport.
            if sr.w >= 500.0
                && let Some(leaf) = live.iter().copied().find(|e| {
                    is_descendant_of(&e.path, &body.path)
                        && (key_of(e).starts_with("leaf-") || key_of(e).contains("-leaf-"))
                })
            {
                let is_active_edit = live.iter().any(|e| {
                    is_descendant_of(&e.path, &leaf.path) && key_of(e) == crate::view::EDITOR_CARET
                }) || leaf
                    .text
                    .as_deref()
                    .is_some_and(|t| t.starts_with("```") || t.starts_with("~~~"));
                if is_active_edit
                    && !leaf.wrap
                    && let Some([tw, _]) = leaf.text_size
                    && tw <= 380.0
                    && body_inner_w + 2.0 < tw
                {
                    report.push(
                        "active_code_silently_clipped",
                        format!(
                            "actively edited code leaf '{}' needs {:.1}pt but '{}' only \
                             provides {:.1}pt inner width inside {} (lines sliced mid-glyph)",
                            key_of(leaf),
                            tw,
                            key_of(body),
                            body_inner_w,
                            rect_fmt(sr),
                        ),
                    );
                }
            }
        }
    }
}

/// E4. Automated #583 visual design-system structural constraints enforced on every frame.
fn audit_design_system_invariants(live: &[&ElementInfo], report: &mut LayoutAuditReport) {
    for el in live {
        let k = key_of(el);
        // E4a. Zero backdrop_blur anywhere in the live element tree (#500, #583 Rule 2).
        if el.backdrop_blur > 0.0 {
            report.push(
                "backdrop_blur_prohibited",
                format!(
                    "element '{k}' uses backdrop_blur={:.1} (#583 Rule 2 violation)",
                    el.backdrop_blur
                ),
            );
        }
        // E4b. Outline H1-H6 indicators and hover heading tags must stay borderless.
        if (k.starts_with("outline-level-") || k.contains("heading-level-"))
            && el.border_color.is_some()
        {
            report.push(
                "heading_badge_bordered",
                format!("heading indicator '{k}' paints a bordered pill (#583 Rule 2 violation)"),
            );
        }
        // E4c. Location bar & sidebar Gallery buttons must remain flat borderless controls.
        if (k == "location-open-gallery"
            || k.ends_with("-location-open-gallery")
            || k == "files-sidebar-gallery")
            && el.border_color.is_some()
        {
            report.push(
                "location_gallery_bordered",
                format!(
                    "gallery button '{k}' paints a redundant 4-sided border (#583 Rule 1 violation)"
                ),
            );
        }
        // E4d. Fake decorative audio waveform is permanently banned (#583 Rule 2).
        if k.ends_with("resource-audio-waveform") {
            report.push(
                "fake_audio_waveform_mounted",
                format!("decorative fake audio waveform '{k}' must not exist (#583 Rule 2)"),
            );
        }
        // E4e. Cleaned chips and custom-syntax list rows must stay borderless (#583 Rule 1/2).
        if (k.starts_with("syntax-studio-rule-card-")
            || k.starts_with("settings-spell-dict-chip-")
            || k.starts_with("settings-ai-prompt-chip-")
            || k.starts_with("settings-font-sans-")
            || k.starts_with("settings-font-mono-"))
            && el.border_color.is_some()
        {
            report.push(
                "cleaned_chip_or_row_bordered",
                format!("cleaned control '{k}' regressed to a 4-sided border (#583 Rule 1/2)"),
            );
        }
    }
}

#[test]
fn chrome_typography_hierarchy_stays_monotonic_across_all_font_sizes() {
    use pica_settings::{FONT_SIZE_MAX, FONT_SIZE_MIN, Settings};

    for dark in [false, true] {
        for size in [
            FONT_SIZE_MIN,
            12.0,
            14.0,
            16.0,
            18.0,
            20.0,
            24.0,
            28.0,
            FONT_SIZE_MAX,
        ] {
            let mut settings = Settings::default();
            settings.typography.font_size = size;
            let theme = crate::settings::workbench_theme_with_override(&settings, None, dark);
            assert!(
                theme.title.size > theme.heading_md.size
                    && theme.heading_md.size > theme.heading_sm.size
                    && theme.heading_sm.size >= theme.ui.size
                    && theme.ui.size >= theme.detail.size
                    && theme.detail.size >= theme.caption.size
                    && theme.caption.size >= theme.micro.size,
                "typography hierarchy inverted at font_size={size} (dark={dark}): \
                 title={} heading_md={} heading_sm={} ui={} detail={} caption={} micro={}",
                theme.title.size,
                theme.heading_md.size,
                theme.heading_sm.size,
                theme.ui.size,
                theme.detail.size,
                theme.caption.size,
                theme.micro.size,
            );
        }
    }
}

#[test]
fn mermaid_editing_with_large_font_large_margin_and_outline_never_squeezes_code() {
    // Reproduces the exact reported failure mode:
    // Chinese `flowchart TD` Mermaid diagram + large reading font (20pt) + large user
    // page_margin (140pt) + right Outline inspector open across desktop viewport widths.
    let md = concat!(
        "# 04-蒙特卡洛方法\n\n",
        "## 走到底（不使用自举）\n\n",
        "```mermaid\n",
        "flowchart TD\n",
        "    MS0((\"状态 S_t\")) --> MA0[\"动作 A_t\"]\n",
        "    MA0 -->|\"奖励 R_{t+1}\"| MS1((\"状态 S_{t+1}\"))\n",
        "    MS1 --> MA1[\"动作 A_{t+1}\"]\n",
        "    MA1 -->|\"奖励 R_{t+2}\"| MDots[\"… 持续采样\"]\n",
        "    MDots -->|\"末步奖励\"| MEnd[\"终止状态（汇总真实回报 G_t）\"]\n",
        "```\n\n",
        "将蒙特卡洛方法的回溯图与动态规划的回溯图放在一起对照，可以看到三处本质区别：\n\n",
        "1. **回溯方式不同（单轨迹采样 vs 一步全宽回溯）**：动态规划在当前节点只向下展开一步。\n",
    );

    for dark in [true, false] {
        for (vw, vh) in [
            (1024.0, 760.0),
            (1200.0, 780.0),
            (1280.0, 820.0),
            (1440.0, 860.0),
        ] {
            let mut rt = boot_audit(&[("04-mc.md", md)], "04-mc.md", (vw, vh), dark);
            rt.with_tx(|s, _| {
                let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
                w.sub.sidebar_collapsed = true;
                w.outline_inspector_open = true;
                w.right_inspector_tab = crate::state::RightInspectorTab::Outline;
                w.settings_panel.update_typography(|t| {
                    t.font_size = 20.0;
                    t.page_margin = 140.0;
                    t.max_line_width = 688.0;
                });
                assert!(w.settings_panel.save());
            });
            settle_math_and_layout(&mut rt);

            // Enter the Mermaid block right on `flowchart TD` (exact user caret position).
            rt.place_caret_at("flowchart TD");
            settle_math_and_layout(&mut rt);

            let tag = format!(
                "mermaid-td-large-font-margin-{}x{}-dark={dark}",
                vw as u32, vh as u32
            );
            super::audit_runtime(&rt).assert_clean(&tag);

            assert!(
                rt.has_key_prefix("mermaid-live-preview-b"),
                "{tag}: Mermaid live preview must mount"
            );
            let scroll = rt.element_rect("document-scroll");
            let rc = rt.element("document-reading-column");
            let content_w = rc.rect[2] - rc.inset[0] - rc.inset[2];
            assert!(
                content_w >= 540.0,
                "{tag}: active editor content width {content_w:.1}pt must stay comfortable \
                 (scroll_w={:.1}pt, pad_x={:.1}pt)",
                scroll[2],
                rc.inset[0] + rc.inset[2],
            );
        }
    }
}

#[test]
fn wide_landscape_mermaid_auto_docks_bottom_to_preserve_full_width() {
    let md = concat!(
        "# Landscape Flowchart\n\n",
        "```mermaid\n",
        "flowchart LR\n",
        "    A[Input Stage] --> B[Tokenize & Parse] --> C[Semantic Analysis] --> D[Layout Engine] --> E[GPU Paint]\n",
        "```\n\n",
        "Following prose.\n",
    );
    let mut rt = boot_audit(&[("wide.md", md)], "wide.md", (1280.0, 820.0), true);
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        w.sub.sidebar_collapsed = true;
    });
    settle_math_and_layout(&mut rt);
    rt.place_caret_at("flowchart LR");
    settle_math_and_layout(&mut rt);

    super::audit_runtime(&rt).assert_clean("wide-landscape-mermaid-auto-bottom");
    let els = rt.elements();
    let scroll = AuditRect::from_raw(
        els.iter()
            .find(|e| !e.exiting && key_of(e) == "document-scroll")
            .expect("document-scroll")
            .rect,
    );
    let preview = AuditRect::from_raw(
        els.iter()
            .find(|e| !e.exiting && key_of(e).starts_with("mermaid-live-preview-b"))
            .expect("mermaid-live-preview-b")
            .rect,
    );
    assert!(
        preview.y >= scroll.bottom() - 2.0,
        "wide flowchart LR preview {} should auto-dock below document-scroll {} for full width",
        rect_fmt(preview),
        rect_fmt(scroll),
    );
    assert!(
        preview.w >= scroll.w - 4.0,
        "bottom-docked wide Mermaid preview {} should span full editor width {}",
        rect_fmt(preview),
        rect_fmt(scroll),
    );
}

#[test]
fn typing_above_and_inside_rich_islands_never_causes_key_churn_or_skeleton_flash() {
    use std::collections::BTreeSet;

    // Realistic virtualized document (>64 blocks) with table, math, Mermaid, and code
    // below an editable paragraph, plus Outline inspector open.
    let mut md = String::from(
        "# 04-蒙特卡洛方法\n\n\
         这是正在编辑的段落，后面跟着表格、公式、Mermaid 图和代码块。\n\n\
         | 方法 | 更新方式 | 偏差 |\n\
         | --- | --- | --- |\n\
         | MC | 完整轨迹 $G_t$ | 零偏差 |\n\
         | TD | 单步自举 | 有偏差 |\n\n\
         $$\nV(s) \\leftarrow V(s) + \\alpha (G_t - V(s))\n$$\n\n\
         ```mermaid\n\
         flowchart TD\n\
             A[状态 S_t] --> B[动作 A_t]\n\
             B --> C[奖励 R_t]\n\
             C --> D[终止状态]\n\
         ```\n\n\
         ```rust\n\
         fn step(v: f64, g: f64) -> f64 {\n\
             v + 0.1 * (g - v)\n\
         }\n\
         ```\n\n",
    );
    for i in 0..72 {
        md.push_str(&format!("第 {i} 段补充内容用于触发虚拟化渲染路径。\n\n"));
    }

    let mut rt = boot_audit(&[("flash.md", &md)], "flash.md", (1280.0, 860.0), true);
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        w.outline_inspector_open = true;
        w.right_inspector_tab = crate::state::RightInspectorTab::Outline;
    });
    settle_math_and_layout(&mut rt);

    let snapshot_island_keys = |rt: &crate::test_support::TestRuntime| -> BTreeSet<String> {
        rt.elements()
            .into_iter()
            .filter(|e| !e.exiting && e.opacity > 0.01)
            .filter_map(|e| e.key)
            .filter(|k| {
                k.starts_with("rich-table-")
                    || k.starts_with("mermaid-s")
                    || k.starts_with("rich-media-")
                    || k.starts_with("inline-math-")
            })
            .collect()
    };

    let assert_frame_calm = |label: &str,
                             before: &BTreeSet<String>,
                             rt: &crate::test_support::TestRuntime| {
        let after = snapshot_island_keys(rt);
        let removed: Vec<&String> = before.difference(&after).collect();
        let added: Vec<&String> = after.difference(before).collect();
        assert!(
            removed.is_empty() && added.is_empty(),
            "{label}: typing caused rich-island key churn (remount flash) — removed={removed:?}, added={added:?}"
        );
        let els = rt.elements();
        let exiting: Vec<&str> = els
            .iter()
            .filter(|e| e.exiting)
            .map(|e| e.key.as_deref().unwrap_or(&e.path))
            .collect();
        let moving: Vec<&str> = els
            .iter()
            .filter(|e| !e.exiting && e.moving)
            .map(|e| e.key.as_deref().unwrap_or(&e.path))
            .collect();
        assert!(
            exiting.is_empty() && moving.is_empty(),
            "{label}: typing triggered unexpected exit/spring motion — exiting={exiting:?}, moving={moving:?}"
        );
        assert_eq!(rt.paint_keep_mismatches(), 0, "{label}: PaintKeep mismatch");
    };

    // 1. Typing & Chinese IME Preedit/Commit above table/math/Mermaid/code must cause ZERO key churn.
    rt.place_caret_at("这是正在编辑的段落");
    settle_math_and_layout(&mut rt);
    let before_type = snapshot_island_keys(&rt);
    assert!(
        before_type.iter().any(|k| k.starts_with("rich-table-"))
            && before_type.iter().any(|k| k.starts_with("mermaid-s")),
        "baseline must mount both table and Mermaid islands: {before_type:?}"
    );
    rt.ime_frame(rune::Ime::Preedit("ceshi".into(), Some((5, 5)), Vec::new()));
    rt.frame(crate::test_support::FRAME_DT);
    assert_frame_calm("ime-preedit-above-islands", &before_type, &rt);
    rt.ime_frame(rune::Ime::Commit("测试".into()));
    rt.frame(crate::test_support::FRAME_DT);
    assert_frame_calm("ime-commit-above-islands", &before_type, &rt);

    // 2. Typing inside Mermaid must NEVER flash a loading skeleton or bounce preview width.
    settle_math_and_layout(&mut rt);
    rt.place_caret_at("状态 S_t");
    settle_math_and_layout(&mut rt);
    let preview_key = rt
        .keys_with_prefix("mermaid-live-preview-b")
        .into_iter()
        .next()
        .expect("mermaid live preview mounted");
    let preview_w_before = rt.element_rect(&preview_key)[2];
    let before_mermaid_islands = snapshot_island_keys(&rt);
    rt.ime_frame(rune::Ime::Commit("2".into()));
    rt.frame(crate::test_support::FRAME_DT);
    assert_frame_calm("type-inside-mermaid", &before_mermaid_islands, &rt);
    let preview_w_after = rt.element_rect(&preview_key)[2];
    assert!(
        (preview_w_after - preview_w_before).abs() <= 1.0,
        "Mermaid live preview width bounced from {preview_w_before:.1}pt to {preview_w_after:.1}pt while typing"
    );
    let has_mermaid_loading_flash = rt.elements().iter().any(|e| {
        !e.exiting
            && e.role == "status"
            && e.label
                .as_deref()
                .is_some_and(|l| l.starts_with("Mermaid ") && l.contains(':'))
    });
    assert!(
        !has_mermaid_loading_flash,
        "Mermaid live preview flashed back to a loading skeleton on keystroke"
    );
    // 3. Structural double-Enter in the MIDDLE of a paragraph above Table & Mermaid in a
    //    >64-block virtualized document must preserve surviving island keys (`stable_id`)!
    rt.place_caret_at("，后面跟着");
    settle_math_and_layout(&mut rt);
    let before_split = snapshot_island_keys(&rt);
    rt.press_key(rune::Key::Enter);
    rt.press_key(rune::Key::Enter);
    rt.frame(crate::test_support::FRAME_DT);
    assert_frame_calm("structural-double-enter-above-islands", &before_split, &rt);

    // 4. Typing inside a Rust code block must keep syntax highlight spans populated on the
    //    keystroke frame (stale-while-revalidate, zero flash-to-white).
    #[cfg(feature = "syntax-highlighting")]
    {
        use pica_buffer::TextSource as _;
        settle_math_and_layout(&mut rt);
        rt.place_caret_at("v + 0.1");
        settle_math_and_layout(&mut rt);
        rt.ime_frame(rune::Ime::Commit(" ".into()));
        let doc_id = rt.active_doc();
        let doc = rt.state.workspace.document(doc_id).unwrap();
        let rust_blk = (0..doc.syntax().top_level_count())
            .find(|&idx| {
                doc.syntax()
                    .top_level_range(idx)
                    .is_some_and(|r| doc.text().slice(r).contains("fn step"))
            })
            .expect("rust code block");
        let rust_range = doc.syntax().top_level_range(rust_blk).unwrap();
        let raw_body = doc.text().slice(rust_range).to_string();
        let body_inner = raw_body
            .trim_start_matches("```rust\n")
            .trim_end_matches("```")
            .trim_end();
        let src = crate::rich_islands::highlight::CodeSource::from_plain(
            body_inner,
            pica_buffer::BufferOffset::ZERO,
        )
        .unwrap();
        let slot = rt
            .state
            .app
            .islands
            .highlight
            .lookup_for_owner_in_block(doc_id, rust_blk, &src, "rust", doc.revision())
            .map(|(_, s)| s);
        assert!(
            matches!(slot, Some(crate::rich_islands::highlight::HighlightSlot::Ready(ref spans)) if !spans.is_empty()),
            "code highlight must preserve stale-while-revalidate spans on active keystroke, got {slot:?}"
        );
    }
}

#[test]
fn clicking_deep_math_or_mermaid_preserves_scroll_position_in_standard_and_virtual_docs() {
    for (virtualized, filler_before, filler_after, vw, max_line_w, font_size) in [
        (false, 18usize, 6usize, 1280.0_f32, 688.0_f32, 16.0_f32),
        (true, 45usize, 30usize, 1280.0_f32, 688.0_f32, 16.0_f32),
        (true, 45usize, 30usize, 1080.0_f32, 960.0_f32, 20.0_f32),
    ] {
        let mut md = String::from("# 第 4 讲 蒙特卡洛学习\n\n## 内容提要\n\n");
        for i in 0..filler_before {
            md.push_str(&format!(
                "{}. Paragraph {i} — 第 {i} 段正文内容，用于在公式与 Mermaid 块之前拉开足够高的滚动距离，确保无论系统是否安装中文字体都处于页面深处。\n\n",
                i + 1
            ));
        }
        md.push_str(concat!(
            "$$\n",
            "\\begin{array}{l}\n",
            "\\textbf{算法：探索性起步蒙特卡洛控制（MC ES）} \\\\\n",
            "Q(S_t, A_t) \\leftarrow \\text{average}(\\text{Returns}(S_t, A_t)) \\\\\n",
            "\\pi(S_t) \\leftarrow \\arg\\max_a Q(S_t, a)\n",
            "\\end{array}\n",
            "$$\n\n",
            "下面用 Mermaid 回溯图进一步展示单轨迹采样的完整路径：\n\n",
            "```mermaid\n",
            "flowchart TD\n",
            "    MS0((\"状态 S_t\")) --> MA0[\"动作 A_t\"]\n",
            "    MA0 -->|\"奖励 R_t\"| MS1((\"状态 S_{t+1}\"))\n",
            "```\n\n",
            "收尾过渡段，用于退出 Mermaid 预览后保持滚动位置稳定。\n\n",
        ));
        for i in 0..filler_after {
            md.push_str(&format!(
                "Tail paragraph {i} — 尾部段落 {i}，保持下方在任意字体环境下都有充足的滚动余量。\n\n"
            ));
        }

        let mut rt = boot_audit(&[("mc.md", &md)], "mc.md", (vw, 760.0), true);
        rt.with_tx(|s, _| {
            let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
            w.sub.sidebar_collapsed = true;
            w.outline_inspector_open = false;
            w.settings_panel.update_typography(|t| {
                t.max_line_width = max_line_w;
                t.font_size = font_size;
            });
            assert!(w.settings_panel.save());
        });
        settle_math_and_layout(&mut rt);

        // Steers `document-scroll` up or down in bounded steps until the matching
        // element's vertical center is cleanly inside the visible scroll viewport,
        // avoiding fixed-direction overshoots across differing OS font metrics.
        let scroll_center_into_view = |rt: &mut crate::test_support::TestRuntime,
                                       matches: &dyn Fn(&rune::ElementInfo) -> bool|
         -> Option<String> {
            let mut dir = -1.0_f32;
            let mut stuck_steps = 0_u8;
            for _ in 0..72 {
                let sr = rt.element_rect("document-scroll");
                let top = sr[1] + 12.0;
                let bottom = sr[1] + sr[3] - 12.0;
                let els = rt.elements();
                if let Some(el) = els.iter().find(|e| matches(e)) {
                    let cy = el.rect[1] + el.rect[3] * 0.5;
                    if cy >= top && cy <= bottom && el.visible[3] > 24.0 {
                        return el.key.clone();
                    }
                    let step = if cy < top { 110.0 } else { -110.0 };
                    rt.scroll_wheel("document-scroll", 1, step);
                    settle_math_and_layout(rt);
                    continue;
                }
                let y_before = rt.main_win().editor_scroll_y.get();
                rt.scroll_wheel("document-scroll", 1, 150.0 * dir);
                settle_math_and_layout(rt);
                let y_after = rt.main_win().editor_scroll_y.get();
                if (y_after - y_before).abs() < 1.0 {
                    stuck_steps += 1;
                    if stuck_steps >= 2 {
                        dir = -dir;
                        stuck_steps = 0;
                    }
                } else {
                    stuck_steps = 0;
                }
            }
            None
        };

        let is_math_capture =
            |e: &rune::ElementInfo| !e.exiting && key_of(e).starts_with("math-capture-b");
        let math_key = scroll_center_into_view(&mut rt, &is_math_capture)
            .expect("deep math block must scroll into view");
        let scroll_before_math = rt.main_win().editor_scroll_y.get();
        assert!(
            scroll_before_math > 400.0,
            "virtualized={virtualized}: expected deep scroll position (>400pt), got {scroll_before_math:.1}pt"
        );

        // Click the math block -> right preview mounts, left editor MUST NOT jump back to top!
        rt.click_frame(&math_key);
        settle_math_and_layout(&mut rt);
        super::audit_runtime(&rt).assert_clean(&format!("deep-math-click-virtual={virtualized}"));
        assert!(
            rt.has_key_prefix("math-live-preview-b"),
            "virtualized={virtualized}: clicking deep math block must mount docked live preview"
        );
        let scroll_after_math = rt.main_win().editor_scroll_y.get();
        assert!(
            scroll_after_math > 300.0,
            "virtualized={virtualized}: clicking deep math block reset scroll_y from \
             {scroll_before_math:.1}pt back to {scroll_after_math:.1}pt (jumped to top of page!)"
        );
        let raw_math_visible = rt.elements().iter().any(|e| {
            !e.exiting
                && key_of(e).starts_with("leaf-")
                && e.text.as_deref().is_some_and(|t| t.contains("MC ES"))
                && e.visible[3] > 10.0
        });
        assert!(
            raw_math_visible,
            "virtualized={virtualized}: revealed raw LaTeX source must remain visible in left pane \
             (scroll_y={scroll_after_math:.1}pt)"
        );

        // Clicking Done closes preview and MUST ALSO preserve deep scroll position!
        rt.click_frame("rich-preview-done");
        settle_math_and_layout(&mut rt);
        assert!(!rt.has_key_prefix("math-live-preview-b"));
        let scroll_after_done = rt.main_win().editor_scroll_y.get();
        assert!(
            scroll_after_done > 300.0,
            "virtualized={virtualized}: closing math preview reset scroll_y from \
             {scroll_after_math:.1}pt back to {scroll_after_done:.1}pt"
        );

        // Steer the Mermaid block cleanly into the visible viewport regardless of OS font metrics.
        let is_mermaid_root = |e: &rune::ElementInfo| {
            let k = key_of(e);
            !e.exiting
                && k.starts_with("mermaid-s")
                && !k.ends_with("-capture")
                && !k.ends_with("-header")
                && !k.ends_with("-export-png")
                && !k.ends_with("-canvas")
        };
        let mermaid_key = scroll_center_into_view(&mut rt, &is_mermaid_root)
            .expect("deep Mermaid block must be visible");
        let scroll_before_mermaid = rt.main_win().editor_scroll_y.get();
        rt.click_frame(&mermaid_key);
        settle_math_and_layout(&mut rt);
        super::audit_runtime(&rt)
            .assert_clean(&format!("deep-mermaid-click-virtual={virtualized}"));
        assert!(
            rt.has_key_prefix("mermaid-live-preview-b"),
            "virtualized={virtualized}: clicking deep Mermaid block must mount docked live preview"
        );
        let scroll_after_mermaid = rt.main_win().editor_scroll_y.get();
        assert!(
            scroll_after_mermaid > 300.0,
            "virtualized={virtualized}: clicking deep Mermaid block reset scroll_y from \
             {scroll_before_mermaid:.1}pt back to {scroll_after_mermaid:.1}pt"
        );
        let raw_mermaid_visible = rt.elements().iter().any(|e| {
            !e.exiting
                && key_of(e).starts_with("leaf-")
                && e.text
                    .as_deref()
                    .is_some_and(|t| t.contains("flowchart TD"))
                && e.visible[3] > 10.0
        });
        assert!(
            raw_mermaid_visible,
            "virtualized={virtualized}: revealed raw Mermaid source must remain visible in left pane \
             (scroll_y={scroll_after_mermaid:.1}pt)"
        );

        // Closing Mermaid preview must also keep deep scroll position intact.
        rt.click_frame("rich-preview-done");
        settle_math_and_layout(&mut rt);
        assert!(!rt.has_key_prefix("mermaid-live-preview-b"));
        let scroll_after_mermaid_done = rt.main_win().editor_scroll_y.get();
        assert!(
            scroll_after_mermaid_done > 300.0,
            "virtualized={virtualized}: closing Mermaid preview reset scroll_y from \
             {scroll_after_mermaid:.1}pt back to {scroll_after_mermaid_done:.1}pt"
        );
    }
}

#[test]
fn rich_preview_dock_toggle_and_resize_preserve_scroll_and_editor_floor() {
    let mut md = String::from("# Rich Preview Controls\n\n");
    for i in 0..24 {
        md.push_str(&format!(
            "Paragraph {i}: spacer text to keep the math block deep in the document scroll.\n\n"
        ));
    }
    md.push_str("$$\nQ(s, a) = r + \\gamma \\max_{a'} Q(s', a')\n$$\n\nTail paragraph.\n");

    let mut rt = boot_audit(&[("preview.md", &md)], "preview.md", (1280.0, 760.0), true);
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        w.sub.sidebar_collapsed = true;
        w.outline_inspector_open = false;
    });
    settle_math_and_layout(&mut rt);

    // Scroll deep to the math block and click it.
    for _ in 0..24 {
        if rt
            .elements()
            .iter()
            .any(|e| !e.exiting && key_of(e).starts_with("math-capture-b") && e.visible[3] > 20.0)
        {
            break;
        }
        rt.scroll_wheel("document-scroll", 2, -160.0);
        settle_math_and_layout(&mut rt);
    }
    let math_key = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && key_of(e).starts_with("math-capture-b") && e.visible[3] > 20.0)
        .and_then(|e| e.key)
        .expect("deep math block visible");
    rt.click_frame(&math_key);
    settle_math_and_layout(&mut rt);

    let preview_key = rt
        .keys_with_prefix("math-live-preview-b")
        .into_iter()
        .next()
        .expect("math live preview mounted");
    let scroll_right = rt.main_win().editor_scroll_y.get();
    let pr_right = rt.element_rect(&preview_key);
    let sr_right = rt.element_rect("document-scroll");
    assert!(
        pr_right[0] >= sr_right[0] + sr_right[2] - 2.0,
        "1280pt math preview should default to right dock: preview={pr_right:?} scroll={sr_right:?}"
    );
    assert!(
        rt.has_key("rich-preview-resize-handle"),
        "right-docked preview must mount draggable resize handle"
    );

    // Drag the resize handle right by 80pt to narrow the preview, staying within ergonomic bounds.
    let hr = rt.element_rect("rich-preview-resize-handle");
    let hx = hr[0] + hr[2] * 0.5;
    let hy = hr[1] + hr[3] * 0.5;
    rt.pointer_move(hx, hy);
    rt.pointer_down(hx, hy);
    rt.frame(crate::test_support::FRAME_DT);
    for step in 1..=10 {
        rt.pointer_move(hx + (step as f32) * 8.0, hy);
        rt.frame(crate::test_support::FRAME_DT);
    }
    rt.pointer_up(hx + 80.0, hy);
    settle_math_and_layout(&mut rt);
    let pr_resized = rt.element_rect(&preview_key);
    assert!(
        pr_resized[2] < pr_right[2] - 40.0,
        "dragging resize handle right must narrow right preview: before={:.1}pt after={:.1}pt",
        pr_right[2],
        pr_resized[2]
    );
    super::audit_runtime(&rt).assert_clean("rich-preview-resized");

    // 1-click toggle from Right -> Bottom must keep deep scroll intact and unmount resize handle.
    rt.click_frame("rich-preview-toggle-dock");
    settle_math_and_layout(&mut rt);
    super::audit_runtime(&rt).assert_clean("rich-preview-toggled-bottom");
    let pr_bottom = rt.element_rect(&preview_key);
    let sr_bottom = rt.element_rect("document-scroll");
    assert!(
        pr_bottom[1] >= sr_bottom[1] + sr_bottom[3] - 2.0,
        "toggling dock must move preview to bottom: preview={pr_bottom:?} scroll={sr_bottom:?}"
    );
    assert!(
        !rt.has_key("rich-preview-resize-handle"),
        "bottom-docked preview should not mount side resize handle"
    );
    let scroll_bottom = rt.main_win().editor_scroll_y.get();
    assert!(
        (scroll_bottom - scroll_right).abs() < 80.0 && scroll_bottom > 300.0,
        "toggling Right->Bottom must preserve deep scroll: before={scroll_right:.1}pt after={scroll_bottom:.1}pt"
    );

    // 1-click toggle back Bottom -> Right must restore user-resized width and preserve scroll.
    rt.click_frame("rich-preview-toggle-dock");
    settle_math_and_layout(&mut rt);
    super::audit_runtime(&rt).assert_clean("rich-preview-toggled-right");
    let pr_restored = rt.element_rect(&preview_key);
    assert!(
        (pr_restored[2] - pr_resized[2]).abs() <= 2.0,
        "toggling back to Right must preserve user-resized width: expected {:.1}pt got {:.1}pt",
        pr_resized[2],
        pr_restored[2]
    );
}

#[test]
fn design_system_tokens_and_tones_honor_583_prohibitions() {
    use pica_settings::AccentPalette;
    use rune::Color;

    use crate::theme::{CalloutFamily, WorkbenchTheme};
    use crate::ui_kit::{Tone, tone_colors};

    let to_srgb = |x: f32| {
        let c = x.clamp(0.0, 1.0);
        if c <= 0.003_130_8 {
            12.92 * c
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        }
    };
    let srgb_spread = |c: Color| {
        let (r, g, b) = (to_srgb(c.r), to_srgb(c.g), to_srgb(c.b));
        r.max(g).max(b) - r.min(g).min(b)
    };
    let lum = |c: Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;

    let palettes = [
        AccentPalette::Indigo,
        AccentPalette::Amber,
        AccentPalette::Coral,
        AccentPalette::Violet,
        AccentPalette::Cyan,
        AccentPalette::Graphite,
    ];
    for palette in palettes {
        let light = WorkbenchTheme::with_accent(false, palette);
        let dark = WorkbenchTheme::with_accent(true, palette);

        for theme in [light, dark] {
            // Rule 4: single accent convergence — info derives from accent, saved stays neutral monochrome.
            assert_eq!(
                theme.info, theme.accent,
                "theme.info must converge to single theme.accent ({palette:?}, dark={})",
                theme.dark
            );
            assert!(
                srgb_spread(theme.saved) < 0.04,
                "theme.saved must stay neutral monochrome ({palette:?}, dark={})",
                theme.dark
            );

            // Rule 1: zero drop shadow on static raised surfaces and active/inactive tabs.
            assert!(
                theme.kit().elevation.raised.is_empty(),
                "kit.elevation.raised must stay shadow-free (dark={})",
                theme.dark
            );
            assert!(theme.tab_chrome(true).shadow.is_none());
            assert!(theme.tab_chrome(false).shadow.is_none());

            // Rule 4: semantic tone fills must be strictly opaque (no dark linear-light alpha glow).
            for tone in [
                Tone::Accent,
                Tone::Primary,
                Tone::Success,
                Tone::Warning,
                Tone::Danger,
            ] {
                let (fill, hover, _ink) = tone_colors(tone, true, theme);
                assert!(
                    fill.a >= 0.999,
                    "tone_colors({tone:?}) resting fill must be opaque (a={:.2}, dark={})",
                    fill.a,
                    theme.dark
                );
                if tone != Tone::Success {
                    assert!(
                        hover.a >= 0.999,
                        "tone_colors({tone:?}) hover fill must be opaque (a={:.2}, dark={})",
                        hover.a,
                        theme.dark
                    );
                }
            }
            assert_eq!(
                tone_colors(Tone::Warning, true, theme).0,
                theme.callout_colors(CalloutFamily::Warning).1
            );
            assert_eq!(
                tone_colors(Tone::Danger, true, theme).0,
                theme.callout_colors(CalloutFamily::Danger).1
            );
        }

        // Dark semantic fills must always stay strictly darker than light semantic fills.
        for tone in [Tone::Accent, Tone::Warning, Tone::Danger] {
            let dark_bg = tone_colors(tone, true, dark).0;
            let light_bg = tone_colors(tone, true, light).0;
            assert!(
                lum(dark_bg) < lum(light_bg),
                "dark {tone:?} surface must stay darker than light surface"
            );
        }
    }
}

#[test]
fn ergonomics_matrix_across_viewports_fonts_and_margins() {
    let md = concat!(
        "# Matrix Ergonomics\n\n",
        "Prose paragraph verifying responsive reading column collapse under varied viewports, font sizes, and margins.\n\n",
        "$$\n\\pi^*(s) = \\arg\\max_a \\sum_{s', r} p(s', r \\mid s, a)\\,[r + \\gamma V^*(s')]\n$$\n\n",
        "```mermaid\n",
        "flowchart TD\n",
        "    S0((\"状态 S_t\")) --> A0[\"动作 A_t\"]\n",
        "    A0 -->|\"奖励 R_t\"| S1((\"状态 S_{t+1}\"))\n",
        "```\n\n",
        "```mermaid\n",
        "flowchart LR\n",
        "    In[\"Input\"] --> Parse[\"Parse\"] --> Layout[\"Layout\"] --> Paint[\"Paint\"] --> Present[\"Present\"]\n",
        "```\n"
    );

    let matrix = [
        (
            "desktop-default",
            1280.0_f32,
            760.0_f32,
            16.0_f32,
            48.0_f32,
            688.0_f32,
            false,
            false,
        ),
        (
            "repro-large-font",
            1080.0,
            760.0,
            20.0,
            96.0,
            960.0,
            false,
            false,
        ),
        (
            "compact-sidebar",
            1024.0,
            720.0,
            18.0,
            80.0,
            820.0,
            true,
            false,
        ),
        (
            "wide-both-rails",
            1440.0,
            860.0,
            16.0,
            72.0,
            760.0,
            true,
            true,
        ),
        (
            "narrow-bottom-dock",
            920.0,
            700.0,
            14.0,
            64.0,
            688.0,
            false,
            false,
        ),
        (
            "large-font-inspector",
            1160.0,
            740.0,
            22.0,
            112.0,
            920.0,
            false,
            true,
        ),
    ];

    for (label, vw, vh, font_size, page_margin, max_line_w, sidebar_open, inspector_open) in matrix
    {
        let mut rt = boot_audit(&[("matrix.md", md)], "matrix.md", (vw, vh), true);
        rt.with_tx(|s, _| {
            let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
            w.sub.sidebar_collapsed = !sidebar_open;
            w.outline_inspector_open = inspector_open;
            w.settings_panel.update_typography(|t| {
                t.font_size = font_size;
                t.page_margin = page_margin;
                t.max_line_width = max_line_w;
            });
            assert!(w.settings_panel.save());
        });
        settle_math_and_layout(&mut rt);
        super::audit_runtime(&rt).assert_clean(&format!("matrix-resting-{label}"));

        // Active display math preview.
        rt.place_caret_at("\\pi^*(s)");
        settle_math_and_layout(&mut rt);
        assert!(
            rt.has_key_prefix("math-live-preview-b"),
            "{label}: expected math live preview"
        );
        super::audit_runtime(&rt).assert_clean(&format!("matrix-math-{label}"));

        // Active portrait Mermaid preview.
        rt.place_caret_at("状态 S_t");
        settle_math_and_layout(&mut rt);
        assert!(
            rt.has_key_prefix("mermaid-live-preview-b"),
            "{label}: expected portrait Mermaid live preview"
        );
        super::audit_runtime(&rt).assert_clean(&format!("matrix-mermaid-td-{label}"));

        // Active wide landscape Mermaid preview.
        rt.place_caret_at("Parse");
        settle_math_and_layout(&mut rt);
        assert!(
            rt.has_key_prefix("mermaid-live-preview-b"),
            "{label}: expected landscape Mermaid live preview"
        );
        super::audit_runtime(&rt).assert_clean(&format!("matrix-mermaid-lr-{label}"));
    }
}
