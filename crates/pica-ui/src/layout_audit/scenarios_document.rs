//! Document, typography, math, table, preset, and virtualization layout audit scenarios.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;

use pica_editor::ProjectionPolicy;
use pica_settings::{AccentPalette, BlockStyleOverride, InlineStyleOverride, SyntaxStylesSettings};
use rune::{ElementInfo, Key, KeyEvent};

use super::checks::parse_block_index;
use super::{
    AuditRect, audit_elements, audit_runtime, audit_wb, boot_audit, is_descendant_of, key_of,
    parent_path, settle_math_and_layout,
};
use crate::test_support::{
    FRAME_DT, RICH_AUDIT_MD, TestRuntime, TestWorkbench, platform_primary_mods, shortcut_shift_key,
};
use crate::workbench_chrome::ACTIVITY_SETTINGS_KEY;

#[test]
fn rich_document_passes_full_layout_audit_across_themes_and_viewports() {
    for (dark, size, label) in [
        (true, (1440.0, 900.0), "rich-dark-1440x900"),
        (false, (1440.0, 900.0), "rich-light-1440x900"),
        (true, (1280.0, 800.0), "rich-dark-1280x800"),
        (true, (640.0, 700.0), "rich-dark-compact-640x700"),
    ] {
        let mut rt = boot_audit(&[("audit.md", RICH_AUDIT_MD)], "audit.md", size, dark);
        if size.0 >= 1000. {
            rt.click_settle("desk-outline");
        }
        settle_math_and_layout(&mut rt);

        let report = audit_runtime(&rt);
        report.assert_clean(label);
        assert!(
            report.checked_blocks >= 8,
            "{label}: blocks={}",
            report.checked_blocks
        );
        assert!(
            report.checked_tables >= 1 && report.checked_table_cells >= 12,
            "{label}: tables={} cells={}",
            report.checked_tables,
            report.checked_table_cells
        );
        assert!(
            report.checked_math_imgs >= 3,
            "{label}: math={}",
            report.checked_math_imgs
        );
        if size.0 >= 1000.0 {
            assert!(
                report.checked_outline_rows >= 3,
                "{label}: outline={}",
                report.checked_outline_rows
            );
        }
    }
}

#[test]
fn extreme_hostile_custom_syntax_styles_never_overlap_or_clip() {
    let mut rt = audit_wb(&[("audit.md", RICH_AUDIT_MD)], "audit.md")
        .with_settings(|cfg| {
            cfg.appearance.accent = AccentPalette::Amber;
            cfg.typography.font_size = 22.0;
            cfg.typography.line_height = 1.2;
            cfg.typography.paragraph_spacing = 0.0;
            cfg.styles = SyntaxStylesSettings {
                strong: InlineStyleOverride {
                    color: Some("#FF6B4A".to_owned()),
                    background: Some("amber".to_owned()),
                    font_scale: Some(1.25),
                    weight: Some(800),
                    italic: Some(false),
                    underline: Some(true),
                    radius: Some(8.0),
                },
                inline_code: InlineStyleOverride {
                    color: Some("cyan".to_owned()),
                    background: Some("indigo".to_owned()),
                    font_scale: Some(1.15),
                    ..InlineStyleOverride::default()
                },
                h1: BlockStyleOverride {
                    color: Some("accent".to_owned()),
                    background: Some("indigo".to_owned()),
                    accent_color: Some("coral".to_owned()),
                    font_scale: Some(2.5),
                    line_height: Some(1.15),
                    weight: Some(800),
                    margin_top: Some(0.0),
                    margin_bottom: Some(0.0),
                    padding_x: Some(0.0),
                    padding_y: Some(0.0),
                    border_left: Some(6.0),
                    border_bottom: Some(3.0),
                    radius: Some(16.0),
                    ..BlockStyleOverride::default()
                },
                h2: BlockStyleOverride {
                    color: Some("violet".to_owned()),
                    background: Some("violet".to_owned()),
                    font_scale: Some(1.9),
                    line_height: Some(1.15),
                    padding_x: Some(0.0),
                    padding_y: Some(0.0),
                    border_left: Some(5.0),
                    ..BlockStyleOverride::default()
                },
                quote: BlockStyleOverride {
                    background: Some("amber".to_owned()),
                    accent_color: Some("amber".to_owned()),
                    font_scale: Some(1.2),
                    line_height: Some(1.15),
                    padding_x: Some(0.0),
                    padding_y: Some(0.0),
                    border_left: Some(6.0),
                    ..BlockStyleOverride::default()
                },
                table: BlockStyleOverride {
                    font_scale: Some(1.35),
                    padding_x: Some(18.0),
                    padding_y: Some(12.0),
                    border_bottom: Some(2.0),
                    ..BlockStyleOverride::default()
                },
                math_block: BlockStyleOverride {
                    font_scale: Some(1.8),
                    padding_x: Some(20.0),
                    padding_y: Some(16.0),
                    ..BlockStyleOverride::default()
                },
                ..SyntaxStylesSettings::default()
            };
        })
        .boot_strict((1440.0, 900.0), true);
    rt.click_settle("desk-outline");
    settle_math_and_layout(&mut rt);

    let report = audit_runtime(&rt);
    report.assert_clean("extreme-hostile-custom-styles-dark");
    assert!(report.checked_blocks >= 8);
    assert!(report.checked_tables >= 1);
    assert!(report.checked_math_imgs >= 5);

    let els = rt.elements();
    let by_path: HashMap<&str, &ElementInfo> = els.iter().map(|e| (e.path.as_str(), e)).collect();
    let h1_leaf = els
        .iter()
        .find(|e| {
            e.label
                .as_deref()
                .is_some_and(|l| l.contains("Heading { level: 1 }"))
        })
        .expect("H1 leaf must be mounted");
    let h1_box = els
        .iter()
        .find(|e| {
            key_of(e).starts_with("heading-frame-") && is_descendant_of(&h1_leaf.path, &e.path)
        })
        .expect("H1 box must enclose H1 leaf");
    let h1_badge = els
        .iter()
        .find(|e| {
            key_of(e).starts_with("heading-level-") && is_descendant_of(&e.path, &h1_box.path)
        })
        .expect("H1 level badge must be mounted inside H1 box");
    assert!(
        h1_leaf.rect[0] - h1_box.rect[0] >= 13.5,
        "hostile H1 must enforce >= 14px rendered left clearance"
    );
    assert!(
        h1_badge.rect[0] >= h1_leaf.rect[0] + h1_leaf.rect[2] + 5.5
            && h1_badge.rect[0] + h1_badge.rect[2] <= h1_box.rect[0] + h1_box.rect[2] + 0.5,
        "Hover badge must clear the heading text and stay inside its right edge"
    );

    let quote_leaf = els
        .iter()
        .find(|e| {
            e.label
                .as_deref()
                .is_some_and(|l| l.contains("排版引擎必须为左边框"))
        })
        .expect("Quote leaf must be mounted");
    let quote_block = by_path[parent_path(&quote_leaf.path).unwrap()];
    let quote_card = by_path[parent_path(&quote_block.path).unwrap()];
    assert!(
        quote_leaf.rect[0] - quote_card.rect[0] >= 13.5,
        "hostile Quote must enforce >= 14px rendered left clearance"
    );
}

#[test]
fn multi_tab_titlebar_never_overlaps_and_keeps_close_button_left() {
    let files = [
        ("01-词法分析与自动机理论.md", "# 词法分析\n\n正文内容。\n"),
        (
            "02-语法分析与上下文无关文法.md",
            "# 语法分析\n\n正文内容。\n",
        ),
        ("03-中间代码生成与SSA形式.md", "# 中间代码\n\n正文内容。\n"),
        ("04-运行时环境与内存管理.md", "# 运行时环境\n\n正文内容。\n"),
        (
            "05-目标代码生成与寄存器分配.md",
            "# 目标代码\n\n正文内容。\n",
        ),
    ];
    for dark in [true, false] {
        let mut wb = TestWorkbench::new().with_files(&files).enable_all_plugins();
        for (rel, _) in &files {
            wb = wb.open_markdown(rel);
        }
        let (temp, state, ids) = wb.live().into_state_and_ids();
        let mut rt = TestRuntime::boot_app(Some(temp), state, (1280.0, 800.0), dark, true);
        rt.settle();

        let report = audit_runtime(&rt);
        report.assert_clean(if dark {
            "multi-tab-titlebar-5-cjk-tabs-dark"
        } else {
            "multi-tab-titlebar-5-cjk-tabs-light"
        });
        assert_eq!(report.checked_tabs, 5);

        // Rapid-click close: clicking close on tab 0 shifts tab 1's close button directly
        // under the cursor so users can click repeatedly in place.
        let first_close = rt.element_rect(&format!("close-{:?}", ids[0]));
        let (cx, cy) = (
            first_close[0] + first_close[2] * 0.5,
            first_close[1] + first_close[3] * 0.5,
        );
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.settle_frames(2);
        let next_close = rt.element_rect(&format!("close-{:?}", ids[1]));
        assert!(
            (next_close[0] - first_close[0]).abs() <= 0.5
                && (next_close[1] - first_close[1]).abs() <= 0.5,
            "next tab close button must land under cursor: first={first_close:?}, next={next_close:?}"
        );
        audit_runtime(&rt).assert_clean("multi-tab-after-rapid-close");
    }
}

#[test]
fn virtualized_large_document_passes_layout_audit_across_scroll_positions() {
    let mut md = String::with_capacity(96 * 1024);
    md.push_str("# 大型虚拟化文档排版测试\n\n");
    for section in 0..40 {
        md.push_str(&format!(
            "## 第 {} 章 性能与排版稳定性 $f_{{{}}}(x) = x^2 + {}$\n\n",
            section + 1,
            section + 1,
            section
        ));
        md.push_str(&format!(
            "这是第 {} 节正文，包含 **粗体重点词汇**、`virtual_rows` 虚拟滚动以及行内公式 $\\alpha_{{{}}} = \\frac{{1}}{{{}}}$，用来验证虚拟化窗口切换时块与块之间绝对没有重叠。\n\n",
            section + 1,
            section,
            section + 2
        ));
        if section % 8 == 0 {
            md.push_str("| 指标 | 目标 | 说明 |\n| --- | :---: | --- |\n| 帧预算 | $< 8\\text{ms}$ | **稳定** |\n| 内存 | $O(V)$ | 虚拟化 |\n\n");
        } else if section % 5 == 0 {
            md.push_str("> 章节引述：块级高度与外边距必须与非虚拟化路径完全一致。\n\n");
        }
    }

    let mut rt = boot_audit(&[("large.md", &md)], "large.md", (1440.0, 900.0), true);
    settle_math_and_layout(&mut rt);

    let top_report = audit_runtime(&rt);
    top_report.assert_clean("virtualized-large-doc-top");
    assert!(top_report.checked_blocks > 0 && top_report.checked_blocks < 90);

    rt.scroll_wheel("document-scroll", 18, -320.0);
    settle_math_and_layout(&mut rt);
    let mid_report = audit_runtime(&rt);
    mid_report.assert_clean("virtualized-large-doc-middle");
    assert!(mid_report.checked_blocks > 0);

    rt.scroll_wheel("document-scroll", 35, -480.0);
    settle_math_and_layout(&mut rt);
    let bot_report = audit_runtime(&rt);
    bot_report.assert_clean("virtualized-large-doc-bottom");
    assert!(bot_report.checked_blocks > 0);
}

#[test]
fn split_pane_and_settings_style_studio_pass_layout_audit() {
    let mut rt = boot_audit(
        &[
            ("audit.md", RICH_AUDIT_MD),
            (
                "second.md",
                "# Second Pane\n\n**Bold** and $a^2 + b^2 = c^2$.\n",
            ),
        ],
        "audit.md",
        (1440.0, 900.0),
        true,
    );
    settle_math_and_layout(&mut rt);

    rt.press(KeyEvent {
        key: Key::Command('\\'),
        mods: platform_primary_mods(),
    });
    settle_math_and_layout(&mut rt);
    assert!(rt.main_win().sub.dock.pane_count() >= 2);
    audit_runtime(&rt).assert_clean("split-pane-side-by-side");

    rt.open_navigation();
    rt.click_frame(ACTIVITY_SETTINGS_KEY);
    rt.click_settle("settings-nav-appearance");
    let app_report = audit_runtime(&rt);
    app_report.assert_clean("settings-appearance-accent-picker");
    assert!(app_report.checked_settings_controls >= 6);

    rt.click_settle("settings-nav-typography");
    let typo_report = audit_runtime(&rt);
    typo_report.assert_clean("settings-typography");
    assert!(rt.has_key("settings-open-syntax-studio-from-typography"));
    assert!(typo_report.checked_settings_controls >= 6);

    rt.click_frame("settings-open-syntax-studio-from-typography");
    rt.settle();
    let studio_report = audit_runtime(&rt);
    studio_report.assert_clean("settings-typography-syntax-studio");
    assert!(studio_report.checked_settings_controls >= 15);
}

#[test]
fn auditor_detects_injected_block_overlap_table_collision_overflow_and_zero_math() {
    let mut rt = boot_audit(
        &[("audit.md", RICH_AUDIT_MD)],
        "audit.md",
        (1440.0, 900.0),
        true,
    );
    rt.click_settle("desk-outline");
    settle_math_and_layout(&mut rt);

    rt.open_navigation();
    let baseline = rt.elements();
    let vp = rt.window_viewport();
    audit_elements(&baseline, vp).assert_clean("fault-injection-baseline");

    // Fault 1: Vertical overlap between adjacent document blocks.
    {
        let mut mutated = baseline.clone();
        let mut idx: Vec<usize> = mutated
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                e.key.as_deref().and_then(parse_block_index).is_some() && e.rect[3] > 10.0
            })
            .map(|(i, _)| i)
            .collect();
        idx.sort_by_key(|&i| parse_block_index(mutated[i].key.as_deref().unwrap()));
        assert!(idx.len() >= 2);
        mutated[idx[1]].rect[1] = mutated[idx[0]].rect[1] + 2.0;
        assert!(
            audit_elements(&mutated, vp)
                .violations
                .iter()
                .any(|v| v.check == "block_overlap")
        );
    }
    // Fault 2: Horizontal overflow of a document block past `document-scroll`.
    {
        let mut mutated = baseline.clone();
        let blk = mutated
            .iter_mut()
            .find(|e| e.key.as_deref().and_then(parse_block_index).is_some() && e.rect[3] > 10.0)
            .unwrap();
        blk.rect[2] += 400.0;
        assert!(
            audit_elements(&mutated, vp)
                .violations
                .iter()
                .any(|v| v.check == "block_horizontal_overflow")
        );
    }
    // Fault 3: Horizontal overlap between adjacent 2D table cells.
    {
        let mut mutated = baseline.clone();
        let cells: Vec<usize> = mutated
            .iter()
            .enumerate()
            .filter(|(_, e)| e.role == "columnheader")
            .map(|(i, _)| i)
            .collect();
        assert!(cells.len() >= 2);
        mutated[cells[1]].rect[0] = mutated[cells[0]].rect[0] + 10.0;
        assert!(
            audit_elements(&mutated, vp)
                .violations
                .iter()
                .any(|v| v.check == "table_cell_overlap")
        );
    }
    // Fault 4: Degenerate 0x0 math raster box.
    {
        let mut mutated = baseline.clone();
        let img = mutated
            .iter_mut()
            .find(|e| e.role == "img" && e.path.contains("document-scroll"))
            .unwrap();
        img.rect[2] = 0.0;
        img.rect[3] = 0.0;
        assert!(
            audit_elements(&mutated, vp)
                .violations
                .iter()
                .any(|v| v.check == "math_box_degenerate")
        );
    }
    // Fault 5: Chrome region collision between sidebar and stage card.
    {
        let mut mutated = baseline.clone();
        let nav = mutated
            .iter_mut()
            .find(|e| e.key.as_deref() == Some("navigation-column"))
            .unwrap();
        nav.rect[2] += 80.0;
        assert!(
            audit_elements(&mutated, vp)
                .violations
                .iter()
                .any(|v| v.check == "chrome_overlap")
        );
    }
}

#[test]
fn code_copy_button_link_shortcut_live_math_preview_and_ime_preedit_pass_audit() {
    let md = "\
# 编辑体验与 IME 测试

正文含 **粗体中文** 与公式 $\\alpha + \\beta = \\gamma$ 段落。

| 名称 | 公式 |
| --- | --- |
| 单元 | $E = mc^2$ |

```rust
fn hello_pica() -> &'static str {
    \"ok\"
}
```

$$
\\int_0^1 x^2\\,dx = \\frac{1}{3}
$$
";
    let mut rt = boot_audit(
        &[("ergonomics.md", md)],
        "ergonomics.md",
        (1440.0, 900.0),
        true,
    );
    let mem_clip = rune::clipboard::memory();
    rt.use_clipboard(&mem_clip);
    settle_math_and_layout(&mut rt);

    // 1. One-click code block Copy button copies exact code body (without fence backticks).
    rt.place_caret_at("fn hello_pica");
    let copy_btn = rt
        .find_key_prefix("code-copy-btn-")
        .expect("code copy button");
    rt.click_frame(&copy_btn);
    assert_eq!(
        mem_clip.text().as_deref().map(String::as_str),
        Some("fn hello_pica() -> &'static str {\n    \"ok\"\n}")
    );
    audit_runtime(&rt).assert_clean("after-code-copy-click");

    // 2. Live math editing preview appears beneath revealed $$ ... $$ block with zero overlap.
    rt.place_caret_at("\\int_0^1");
    settle_math_and_layout(&mut rt);
    assert!(rt.has_key_prefix("math-live-preview-"));
    audit_runtime(&rt).assert_clean("live-math-block-edit-preview");

    // 3. IME Preedit in normal prose does not trigger math preview; inside `$math$` mounts immediately.
    rt.place_caret_at("粗体中文");
    rt.ime(rune::Ime::Enabled);
    rt.ime(rune::Ime::Preedit(
        "正在输入中文预编辑".to_owned(),
        Some((0, "正在输入中文预编辑".len())),
        Vec::new(),
    ));
    settle_math_and_layout(&mut rt);
    assert!(!rt.has_key_prefix("math-live-preview-"));
    audit_runtime(&rt).assert_clean("ime-preedit-inside-bold-and-inline-math");
    rt.ime_frame(rune::Ime::Commit("新词".to_owned()));

    let updated = rt.active_text();
    if let Some(dollar) = updated.find('$') {
        rt.place_caret(dollar + 1);
        assert!(rt.has_key_prefix("math-live-preview-"));
        audit_runtime(&rt).assert_clean("per-span-inline-math-micro-popover");
    }

    // 4. IME Preedit inside an active 2D table cell passes full geometry audit cleanly.
    rt.place_caret_at("单元");
    rt.ime_frame(rune::Ime::Preedit("表格拼音".to_owned(), None, Vec::new()));
    audit_runtime(&rt).assert_clean("ime-preedit-inside-2d-table-cell");
    rt.ime_frame(rune::Ime::Disabled);

    // 5. Mod+Shift+K wraps selected CJK text into `[text]()`.
    let sel_start = rt.active_text().find("粗体中文").unwrap();
    rt.click_frame(crate::view::EDITOR_KEY);
    rt.step();
    rt.select_range(sel_start..sel_start + "粗体中文".len());
    rt.press(shortcut_shift_key('k'));
    assert!(rt.active_text().contains("[粗体中文]()"));
}

#[test]
fn all_builtin_style_presets_pass_layout_audit_in_dark_and_light() {
    for preset in pica_settings::StylePresetId::ALL {
        for dark in [true, false] {
            let mut rt = audit_wb(&[("preset.md", RICH_AUDIT_MD)], "preset.md")
                .with_settings(move |cfg| preset.apply_to(cfg))
                .boot_strict((1440.0, 900.0), dark);
            settle_math_and_layout(&mut rt);
            let label = format!(
                "preset-{}-{}",
                preset.slug(),
                if dark { "dark" } else { "light" }
            );
            audit_runtime(&rt).assert_clean(&label);
        }
    }
}

#[test]
fn style_studio_presets_custom_hex_toml_roundtrip_and_font_families_pass_audit() {
    let _locale_guard = crate::i18n::lock_global_locale_for_test();
    let mut rt = boot_audit(
        &[("studio.md", "# Style Studio\n\n**Bold** and `code`.\n")],
        "studio.md",
        (1440.0, 900.0),
        true,
    );
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        w.settings_panel.set_open(true);
        w.settings_panel
            .set_active_section(crate::settings_sections::SettingsSection::Typography);
    });
    let mem_clip = rune::clipboard::memory();
    rt.use_clipboard(&mem_clip);
    audit_runtime(&rt).assert_clean("style-studio-initial");

    // Narrow-window Settings Typography card wraps cleanly and links to Syntax Studio.
    {
        let mut narrow_rt = boot_audit(
            &[(
                "narrow.md",
                "# 一级标题\n\n## 二级标题\n\n### 三级标题\n\n#### 四级标题\n",
            )],
            "narrow.md",
            (860.0, 700.0),
            true,
        );
        narrow_rt.with_tx(|s, _| {
            let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
            w.settings_panel.set_open(true);
            w.settings_panel
                .set_active_section(crate::settings_sections::SettingsSection::Typography);
        });
        let rep = audit_runtime(&narrow_rt);
        rep.assert_clean("style-studio-narrow-860px");
        assert!(rep.checked_contained_nodes > 0);
        assert!(narrow_rt.has_key("settings-open-syntax-studio-from-typography"));
    }

    // H1..H4 heading badges mount in both Live Preview editor and Outline inspector.
    {
        let mut h_rt = boot_audit(
            &[(
                "headings.md",
                "# 标题一\n\n## 标题二\n\n### 标题三\n\n#### 标题四\n\n正文。\n",
            )],
            "headings.md",
            (1280.0, 800.0),
            true,
        );
        h_rt.click_settle("desk-outline");
        settle_math_and_layout(&mut h_rt);
        audit_runtime(&h_rt).assert_clean("heading-level-badges-editor-and-outline");
        assert_eq!(h_rt.keys_with_prefix("heading-level-").len(), 4);
        assert_eq!(h_rt.keys_with_prefix("outline-level-").len(), 4);
    }

    let click_settings = |rt: &mut TestRuntime, target_key: &str| {
        for _ in 0..16 {
            let body = rt.element_rect("settings-body");
            let el = rt.element_rect(target_key);
            if el[1] >= body[1] + 8.0 && el[1] + el[3] <= body[1] + body[3] - 8.0 {
                break;
            }
            let delta = if el[1] + el[3] > body[1] + body[3] - 8.0 {
                -220.0
            } else {
                220.0
            };
            rt.wheel(body[0] + body[2] * 0.5, body[1] + body[3] * 0.5, delta);
            rt.step();
        }
        rt.click_frame(target_key);
    };

    // 1. Select custom body & mono font families inside Settings → Typography and reset.
    click_settings(&mut rt, "settings-font-sans-serif");
    click_settings(&mut rt, "settings-font-mono-jetbrains");
    let applied = rt.main_win().settings_panel.applied_settings();
    assert_eq!(
        applied.typography.font_family.as_deref(),
        Some("Georgia, Times New Roman, serif")
    );
    assert_eq!(
        applied.typography.mono_font_family.as_deref(),
        Some("JetBrains Mono, ui-monospace")
    );
    audit_runtime(&rt).assert_clean("style-studio-custom-font-families");

    click_settings(&mut rt, "settings-font-sans-default");
    click_settings(&mut rt, "settings-font-mono-default");
    let applied = rt.main_win().settings_panel.applied_settings();
    assert_eq!(applied.typography.font_family, None);
    assert_eq!(applied.typography.mono_font_family, None);

    // 2. Jump from Settings → Typography into independent Syntax Studio.
    click_settings(&mut rt, "settings-open-syntax-studio-from-typography");
    rt.settle();
    assert!(rt.main_win().syntax_studio.is_open());
    assert!(rt.has_key(crate::syntax_studio::STUDIO_ROOT_KEY));
    audit_runtime(&rt).assert_clean("syntax-studio-opened-from-typography");

    // 3. Apply Technical preset inside Syntax Studio and audit.
    rt.click_frame("studio-library-1");
    rt.settle();
    rt.click_frame("settings-style-preset-technical");
    let applied = rt.main_win().settings_panel.applied_settings();
    assert_eq!(applied.appearance.accent, AccentPalette::Indigo);
    assert_eq!(applied.styles.strong.color.as_deref(), Some("amber"));
    audit_runtime(&rt).assert_clean("style-studio-preset-technical");

    // 4. Apply custom #RRGGBB HEX color on Strong foreground & verify invalid HEX rejection.
    rt.with_tx(|s, tx| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        w.syntax_studio.form.hex_fg = rune::TextEdit::new("#FF6B4A");
        assert!(
            w.syntax_studio
                .apply_color_input(crate::style_customizer::StyleColorSlot::Foreground, false)
        );
        crate::workbench_host::dispatch_studio_action(
            s,
            crate::state::MAIN_WINDOW_KEY,
            crate::syntax_studio::StudioHostAction::PreviewChanged,
            Some(tx),
        );
    });
    assert_eq!(
        rt.main_win()
            .settings_panel
            .applied_settings()
            .styles
            .strong
            .color
            .as_deref(),
        Some("#FF6B4A")
    );
    audit_runtime(&rt).assert_clean("style-studio-custom-hex-applied");

    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        w.syntax_studio.form.hex_fg = rune::TextEdit::new("not-a-hex");
        assert!(
            !w.syntax_studio
                .apply_color_input(crate::style_customizer::StyleColorSlot::Foreground, false)
        );
    });
    assert!(rt.main_win().syntax_studio.form.hex_error.is_some());
    assert_eq!(
        rt.main_win()
            .settings_panel
            .applied_settings()
            .styles
            .strong
            .color
            .as_deref(),
        Some("#FF6B4A")
    );

    // 5. Switch to File (TOML) view, copy TOML, and round-trip edit TOML directly.
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        w.syntax_studio.form.hex_error = None;
        w.syntax_studio
            .set_view_mode(crate::syntax_studio::StudioViewMode::File);
    });
    rt.settle();
    audit_runtime(&rt).assert_clean("style-studio-file-mode-open");
    rt.click_frame("syntax-studio-copy-toml");
    assert!(mem_clip.text().expect("copied TOML").contains("#FF6B4A"));

    rt.with_tx(|s, tx| {
        let w = s.windows.get_mut(crate::state::MAIN_WINDOW_KEY).unwrap();
        w.syntax_studio.file_edit = rune::TextEdit::new(
            "[appearance]\naccent = \"coral\"\n\n[styles.h2]\ncolor = \"#4A9EFF\"\nborder_left = 3.0\n",
        );
        assert!(w.syntax_studio.on_file_text_changed());
        crate::workbench_host::dispatch_studio_action(
            s,
            crate::state::MAIN_WINDOW_KEY,
            crate::syntax_studio::StudioHostAction::PreviewChanged,
            Some(tx),
        );
    });
    let applied = rt.main_win().settings_panel.applied_settings();
    assert_eq!(applied.appearance.accent, AccentPalette::Coral);
    assert_eq!(applied.styles.h2.color.as_deref(), Some("#4A9EFF"));
    assert_eq!(applied.styles.h2.border_left, Some(3.0));
    audit_runtime(&rt).assert_clean("style-studio-toml-imported");
}

#[test]
fn three_modes_locked_reading_and_highlight_syntax_pass_audit() {
    let md = "\
# 三模态与高亮语法回归

正文包含 ==重点高亮词==、**粗体**、*斜体*、`code`、~~删除线~~ 与 $E = mc^2$。

- [ ] 待办事项在只读模式下必须锁定不可勾选

| 列A | 列B |
| --- | --- |
| 单元1 | 单元2 |
";
    let mut rt = boot_audit(&[("modes.md", md)], "modes.md", (1280.0, 800.0), true);
    settle_math_and_layout(&mut rt);

    assert!(!rt.has_key("projection-raw"));
    rt.click_frame("projection-control");
    for key in ["projection-raw", "projection-live", "projection-reading"] {
        assert!(
            rt.has_key(key),
            "mode switcher button `{key}` must be mounted"
        );
    }
    rt.click_frame("projection-live");
    audit_runtime(&rt).assert_clean("three-modes-live");

    // Highlight text folds `==` delimiters in Live mode when caret is outside.
    let para_leaf = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains("重点高亮词")))
        .expect("highlight paragraph leaf");
    assert!(!para_leaf.text.as_deref().unwrap().contains("=="));

    // Mod+Shift+H wraps selected text into `==...==`.
    let start = rt.active_text().find("正文包含").unwrap();
    rt.click_frame(crate::view::EDITOR_KEY);
    rt.select_range(start..start + "正文包含".len());
    rt.press(shortcut_shift_key('h'));
    let after_hl = rt.active_text();
    assert!(after_hl.contains("==正文包含=="));

    // Reading mode locks out all edits and keeps `==` folded even with caret inside.
    rt.click_frame("projection-control");
    rt.click_frame("projection-reading");
    rt.place_caret(after_hl.find("重点高亮词").unwrap() + 3);
    settle_math_and_layout(&mut rt);
    audit_runtime(&rt).assert_clean("three-modes-reading-locked");
    let reading_leaf = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains("重点高亮词")))
        .expect("highlight leaf in Reading");
    assert!(!reading_leaf.text.as_deref().unwrap().contains("=="));

    let snapshot = rt.active_text();
    rt.key(KeyEvent::from(Key::Text("SHOULD_NOT_INSERT".to_owned())));
    rt.key(KeyEvent::from(Key::Backspace));
    rt.ime(rune::Ime::Commit("中文不应插入".to_owned()));
    rt.key(KeyEvent {
        key: Key::Command('b'),
        mods: platform_primary_mods(),
    });
    if let Some(cb) = rt.find_key_prefix("task-checkbox-") {
        rt.click(&cb);
    }
    rt.step();
    assert_eq!(rt.active_text(), snapshot);

    // Source mode shows raw delimiters cleanly.
    rt.click_frame("projection-control");
    rt.click_frame("projection-raw");
    audit_runtime(&rt).assert_clean("three-modes-source");
    assert!(rt.has_text("==重点高亮词=="));
}

#[test]
fn continuous_scroll_progress_and_oversized_block_safety_valve_pass_audit() {
    let huge_single_block =
        "这是一段意外粘贴的超长无空行文本，含 **加粗** 与 `code` 与 [link](https://example.com)。"
            .repeat(1200);
    assert!(huge_single_block.len() > crate::document::OVERSIZED_BLOCK_BYTES);
    let rt_huge = boot_audit(
        &[("huge.md", &huge_single_block)],
        "huge.md",
        (1280.0, 820.0),
        true,
    );
    assert!(rt_huge.has_key("oversized-notice-0"));
    audit_runtime(&rt_huge).assert_clean("oversized-single-block-safety-valve");
    let doc_id = rt_huge.active_doc();
    assert_eq!(
        rt_huge
            .state
            .workspace
            .document(doc_id)
            .unwrap()
            .text()
            .len(),
        huge_single_block.len()
    );

    let mut long_doc = String::from("# 无极滚动测试\n\n");
    for i in 1..=90 {
        long_doc.push_str(&format!(
            "## 第 {i} 节\n\n第 {i} 节用于验证虚拟滚动 `virtual_row_estimates` 与无极平滑推进。\n\n"
        ));
    }
    let mut rt_long = boot_audit(&[("long.md", &long_doc)], "long.md", (1280.0, 820.0), true);
    assert!(!rt_long.has_key("reading-progress-bar") && !rt_long.has_key("reading-progress-track"));
    rt_long.scroll_wheel("document-scroll", 8, -320.0);
    rt_long.settle_frames(20);
    assert!(rt_long.main_win().editor_scroll_y.get() > 100.0);
    audit_runtime(&rt_long).assert_clean("continuous-scroll-long-doc");
}

#[test]
fn line_numbers_equation_numbering_tight_paragraphs_and_soft_dark_mode_pass_audit() {
    let md = "\
# 排版与代码行号及公式标号验收

第一段正文，用来测量两段之间的实际像素间距。

第二段正文，不再出现空行与段距叠加造成的 46px 巨大断层。

```rust
fn main() {
    println!(\"hello\");
}
```

$$
E = mc^2
$$

$$
a^2 + b^2 = c^2 \\tag{2.1}
$$

$$
\\int_0^1 x^2 \\, dx = \\frac{1}{3}
$$
";
    let mut rt = boot_audit(&[("craft.md", md)], "craft.md", (1280.0, 900.0), true);
    settle_math_and_layout(&mut rt);
    audit_runtime(&rt).assert_clean("craft-live-dark");

    let elems = rt.elements();
    let p1 = elems
        .iter()
        .find(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains("第一段正文")))
        .expect("paragraph 1");
    let p2 = elems
        .iter()
        .find(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains("第二段正文")))
        .expect("paragraph 2");
    let gap = p2.rect[1] - (p1.rect[1] + p1.rect[3]);
    assert!((4.0..=26.0).contains(&gap), "paragraph gap={gap:.1}px");

    let code_gutter = elems
        .iter()
        .find(|e| !e.exiting && key_of(e).starts_with("code-line-gutter-"))
        .expect("code-line-gutter-*");
    assert!(code_gutter.rect[2] >= 30.0 && code_gutter.rect[3] >= 40.0);

    let eq_labels: Vec<String> = elems
        .iter()
        .filter(|e| {
            !e.exiting
                && e.path.contains("math-eq-num-")
                && e.text.as_deref().is_some_and(|t| !t.is_empty())
        })
        .filter_map(|e| e.text.clone())
        .collect();
    assert_eq!(eq_labels, vec!["(1)", "(2.1)", "(2)"]);

    rt.click_frame("projection-control");
    rt.click_frame("projection-raw");
    audit_runtime(&rt).assert_clean("craft-source-line-numbers");
    assert!(rt.keys_with_prefix("source-line-gutter-").len() >= 5);
}

#[test]
fn audit_full_markdown_syntax_kitchen_sink_light_dark_narrow_and_three_projections() {
    let kitchen_sink = concat!(
        "# Markdown 全语法渲染与排版检测\n\n",
        "## 二级标题与混排正文\n\n",
        "正文包含 **中文粗体**、*斜体*、~~删除线~~、==高亮重点==、`inline_code()`、",
        "[链接](https://example.com)、行内公式 $\\alpha + \\beta$ 与 \\(\\gamma^2\\)、",
        "以及单行公式 $$ E = mc^2 $$ 与脚注[^1]。\n\n",
        "- 一级无序列表\n  - 二级嵌套无序列表\n    - 三级嵌套无序列表\n    - \n",
        "  1) 嵌套右括号有序一\n  2) 嵌套右括号有序二\n",
        "- [x] 已完成任务条目\n- [ ] 未完成任务条目\n\n",
        "> 外层引用块\n> > 二层嵌套引用块\n> > > 三层嵌套引用块\n\n",
        "> [!NOTE]- 默认折叠的 Callout\n> 折叠正文与嵌套引用\n> > 内部嵌套引用\n\n",
        "> [!TIP]+ 默认展开的 Callout\n> $$\n> \\sum_{k=1}^{n} k = \\frac{n(n+1)}{2} \\tag{1}\n> $$\n\n",
        "> ---\n\n",
        "\\[\n\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}\n\\]\n\n",
        "| 功能模块 | 状态 | 数学测试 |\n| :--- | :---: | ---: |\n",
        "| 无序嵌套列表 | 正常 | $O(n)$ |\n| 嵌套引用块 | 正常 | \\(a^2+b^2\\) |\n\n",
        "```rust\nfn greet() {\n    println!(\"你好 Pica 🦀\");\n}\n```\n\n",
        "[^1]: 脚注定义正文，含中文与 Emoji 🙂。\n",
    );

    for (label, dark, viewport) in [
        ("md-kitchen-sink-light-wide", false, (1280.0, 860.0)),
        ("md-kitchen-sink-dark-wide", true, (1280.0, 860.0)),
        ("md-kitchen-sink-light-narrow", false, (680.0, 820.0)),
    ] {
        let mut rt = audit_wb(&[("kitchen.md", kitchen_sink)], "kitchen.md")
            .with_settings(move |s| {
                s.appearance.theme = if dark {
                    pica_settings::ThemeSetting::Dark
                } else {
                    pica_settings::ThemeSetting::Light
                };
            })
            .boot_strict(viewport, dark);
        rt.settle();
        audit_runtime(&rt).assert_clean(&format!("{label}-live"));

        rt.set_projection(ProjectionPolicy::Reading);
        rt.settle();
        audit_runtime(&rt).assert_clean(&format!("{label}-reading"));

        rt.set_projection(ProjectionPolicy::RawSource);
        rt.settle();
        audit_runtime(&rt).assert_clean(&format!("{label}-raw"));
    }
}

#[test]
fn issue_500_css_margin_collapse_matches_standard_and_virtual_paths_and_zero_backdrop_blur() {
    let prefix = concat!(
        "# Heading One\n\n## Heading Two\n\n",
        "> A block quote for margin collapse verification.\n\n",
        "```rust\nlet x = 42;\n```\n\nClosing paragraph.\n",
    );
    let mut long_doc = String::from(prefix);
    for i in 0..75 {
        long_doc.push_str(&format!("\nVirtual padding paragraph {i}.\n"));
    }

    let measure_reading_gaps = |src: &str, name: &str| -> (f32, f32, usize) {
        let mut rt = audit_wb(&[(name, src)], name)
            .reading()
            .boot_strict((1180.0, 820.0), true);
        rt.settle();
        audit_runtime(&rt).assert_clean(name);
        let blur_count = rt
            .elements()
            .iter()
            .filter(|e| e.backdrop_blur > 0.0)
            .count();
        let h1 = rt.element_rect("leaf-b0-0");
        let h2 = rt.element_rect("leaf-b2-0");
        let quote = rt.element_rect("leaf-b4-0");
        let code = rt.element_rect("leaf-b6-0");
        (
            h2[1] - (h1[1] + h1[3]),
            code[1] - (quote[1] + quote[3]),
            blur_count,
        )
    };

    let (std_h1_h2, std_q_c, std_blurs) = measure_reading_gaps(prefix, "short.md");
    let (virt_h1_h2, virt_q_c, virt_blurs) = measure_reading_gaps(&long_doc, "long.md");

    assert_eq!(std_blurs, 0);
    assert_eq!(virt_blurs, 0);
    assert!((std_h1_h2 - virt_h1_h2).abs() <= 0.5);
    assert!((std_q_c - virt_q_c).abs() <= 0.5);

    let sheet = crate::layout_engine::DocumentStyleSheet::resolve(
        crate::theme::WorkbenchTheme::new(true),
        &pica_settings::TypographySettings::default(),
        &SyntaxStylesSettings::default(),
    );
    assert!(std_h1_h2 < sheet.h1.margin_bottom + sheet.h2.margin_top - 1.0);
}

#[test]
fn issue_522_block_math_live_preview_overlay_no_width_collapse_and_single_border() {
    let md = concat!(
        "# UCB Action Selection\n\n",
        "$$\n",
        "A_t \\doteq \\arg\\max_a \\left[ Q_t(a) + c \\sqrt{\\frac{\\ln t}{N_t(a)}} \\right]\n",
        "$$\n\n",
        "Below the formula is body prose that must never bleed through the floating preview card.\n\n",
        "$$\n",
        "v_*(s) = \\max_a \\sum_{s', r} p(s', r \\mid s, a) \\left[ r + \\gamma v_*(s') \\right] \\tag{2.7}\n",
        "$$\n\n",
        "$$\n",
        "\\mathcal{L}(\\theta) = \\mathbb{E}_{(s,a,r,s')\\sim\\mathcal{D}} \\left[ \\left( r + \\gamma \\max_{a'} Q_{\\bar{\\theta}}(s', a') - Q_\\theta(s, a) \\right)^2 + \\lambda_1 \\|\\theta\\|_2^2 + \\lambda_2 \\sum_{k=1}^{K} \\alpha_k \\log \\pi_\\theta(a_k \\mid s_k) + \\lambda_3 \\sum_{m=1}^{M} \\beta_m \\left( V_\\phi(s_m) - \\hat{R}_m \\right)^2 \\right]\n",
        "$$\n\n",
        "$$\n",
        "\\frac{\\broken_unclosed{\n",
        "$$\n",
    );

    for dark in [true, false] {
        let mode_name = if dark { "dark" } else { "light" };
        let mut rt = boot_audit(&[("ucb.md", md)], "ucb.md", (1240.0, 900.0), dark);
        settle_math_and_layout(&mut rt);

        // 1. Auto-numbered UCB formula `$$ ... $$` -> `(1)`.
        rt.place_caret_at(r"\sqrt{\frac{\ln t}{N_t(a)}}");
        audit_runtime(&rt).assert_clean(&format!("issue-522-ucb-preview-{mode_name}"));
        let els = rt.elements();
        let card = els
            .iter()
            .find(|e| !e.exiting && key_of(e).starts_with("math-live-preview-b"))
            .expect("math-live-preview-b* overlay must mount when caret enters $$ block");
        let card_rect = AuditRect::from_raw(card.rect);
        assert!(
            card.fill.a >= 0.99 && card.border_color.is_some() && card.backdrop_blur == 0.0,
            "preview card must be a single opaque solid surface without backdrop blur: fill={:?}, border={:?}, blur={}",
            card.fill,
            card.border_color,
            card.backdrop_blur
        );

        let inner_img = els
            .iter()
            .find(|e| !e.exiting && e.role == "img" && e.path.starts_with(&card.path))
            .expect("inner role=img container must mount inside math-live-preview-b*");
        assert!(
            inner_img.border_color.is_none() && inner_img.fill.a <= 0.01,
            "floating preview inner container must not paint a duplicate nested border or fill: fill={:?}, border={:?}",
            inner_img.fill,
            inner_img.border_color
        );

        let raster = els
            .iter()
            .find(|e| !e.exiting && key_of(e) == "math-raster-px" && e.path.starts_with(&card.path))
            .expect("math-raster-px must mount inside math-live-preview-b*");
        let raster_rect = AuditRect::from_raw(raster.rect);
        let raster_vis = AuditRect::from_raw(raster.visible);
        assert!(
            raster_rect.w >= 40.0 && raster_rect.h >= 12.0,
            "math-raster-px must have non-collapsed layout size, got {:?}",
            raster.rect
        );
        assert!(
            raster_vis.w >= 40.0 && raster_vis.h >= 12.0 && raster_vis.w >= raster_rect.w - 1.5,
            "math-raster-px must be fully visible (not clipped to 0px by scroll_x), rect={:?}, visible={:?}, card={:?}",
            raster.rect,
            raster.visible,
            card.rect
        );

        let tag = els
            .iter()
            .find(|e| {
                !e.exiting && e.path.starts_with(&card.path) && key_of(e) == "math-preview-eq-num"
            })
            .expect("auto-numbered equation tag (1) must mount inside math-live-preview-b*");
        let tag_text = els
            .iter()
            .find(|e| {
                !e.exiting && e.path.starts_with(&tag.path) && e.text.as_deref() == Some("(1)")
            })
            .expect("equation number text '(1)' must render inside math-preview-eq-num");
        let tag_rect = AuditRect::from_raw(tag.rect);
        let tag_text_rect = AuditRect::from_raw(tag_text.rect);
        assert!(
            !raster_rect.overlaps(tag_rect, 0.5)
                && !raster_rect.overlaps(tag_text_rect, 0.5)
                && raster_rect.right() <= tag_rect.x + 0.5,
            "equation number {:?} must sit cleanly to the right of math-raster-px {:?} without overlap",
            tag.rect,
            raster.rect
        );
        assert!(
            !els.iter().any(|e| !e.exiting
                && e.path.starts_with(&card.path)
                && key_of(e) == "math-preview-scroll-x"),
            "non-overflowing UCB preview must not wrap formula in unnecessary scroll_x lane"
        );
        assert!(
            card_rect.contains(raster_rect, 1.0) && card_rect.contains(tag_rect, 1.0),
            "both math-raster-px {:?} and equation number {:?} must stay contained inside preview card {:?}",
            raster.rect,
            tag.rect,
            card.rect
        );

        // 2. Explicit `\tag{2.7}` formula.
        rt.place_caret_at(r"\gamma v_*(s')");
        audit_runtime(&rt).assert_clean(&format!("issue-522-explicit-tag-preview-{mode_name}"));
        let els = rt.elements();
        let card = els
            .iter()
            .find(|e| !e.exiting && key_of(e).starts_with("math-live-preview-b"))
            .expect("explicit-tag math-live-preview-b* must mount");
        let card_rect = AuditRect::from_raw(card.rect);
        let raster = els
            .iter()
            .find(|e| !e.exiting && key_of(e) == "math-raster-px" && e.path.starts_with(&card.path))
            .expect("explicit-tag math-raster-px must mount");
        let tag_text = els
            .iter()
            .find(|e| {
                !e.exiting && e.path.starts_with(&card.path) && e.text.as_deref() == Some("(2.7)")
            })
            .expect("explicit tag '(2.7)' must mount inside preview");
        let raster_rect = AuditRect::from_raw(raster.rect);
        let tag_text_rect = AuditRect::from_raw(tag_text.rect);
        assert!(
            raster_rect.w >= 40.0
                && raster.visible[2] >= 40.0
                && !raster_rect.overlaps(tag_text_rect, 0.5)
                && card_rect.contains(raster_rect, 1.0)
                && card_rect.contains(tag_text_rect, 1.0),
            "explicit-tag preview geometry invalid: card={:?}, raster={:?}, vis={:?}, tag={:?}",
            card.rect,
            raster.rect,
            raster.visible,
            tag_text.rect
        );

        // 3. Ultra-wide formula overflowing `max_card_w` uses fixed-width `scroll_x` lane (never 0px).
        rt.place_caret_at(r"\mathcal{L}(\theta)");
        audit_runtime(&rt).assert_clean(&format!("issue-522-wide-scroll-preview-{mode_name}"));
        let els = rt.elements();
        let card = els
            .iter()
            .find(|e| !e.exiting && key_of(e).starts_with("math-live-preview-b"))
            .expect("wide math-live-preview-b* must mount");
        let card_rect = AuditRect::from_raw(card.rect);
        let raster = els
            .iter()
            .find(|e| !e.exiting && key_of(e) == "math-raster-px" && e.path.starts_with(&card.path))
            .expect("wide math-raster-px must mount");
        let tag = els
            .iter()
            .find(|e| {
                !e.exiting && e.path.starts_with(&card.path) && key_of(e) == "math-preview-eq-num"
            })
            .expect("wide formula tag (2) must mount");
        let scroll_lane = els
            .iter()
            .find(|e| {
                !e.exiting && e.path.starts_with(&card.path) && key_of(e) == "math-preview-scroll-x"
            })
            .expect("overflowing wide formula must mount fixed-width math-preview-scroll-x lane");
        assert!(
            scroll_lane.scroll_axes[0] && scroll_lane.rect[2] >= 200.0,
            "wide formula scroll lane must be horizontally scrollable with non-collapsed width, got rect={:?}, axes={:?}",
            scroll_lane.rect,
            scroll_lane.scroll_axes
        );
        let tag_rect = AuditRect::from_raw(tag.rect);
        assert!(card_rect.w <= 641.0);
        assert!(raster.rect[2] >= 200.0 && raster.visible[2] >= 200.0 && raster.visible[3] >= 12.0);
        assert!(
            AuditRect::from_raw(raster.visible).right() <= tag_rect.x + 1.0
                && card_rect.contains(tag_rect, 1.0),
            "clipped wide formula {:?} must not overlap equation tag {:?} inside card {:?}",
            raster.visible,
            tag.rect,
            card.rect
        );

        // 4. Syntax error formula (`Slot::Failed`) keeps readable non-zero width and single border.
        rt.place_caret_at(r"\broken_unclosed{");
        audit_runtime(&rt).assert_clean(&format!("issue-522-failed-preview-{mode_name}"));
        let els = rt.elements();
        let card = els
            .iter()
            .find(|e| !e.exiting && key_of(e).starts_with("math-live-preview-b"))
            .expect("failed math-live-preview-b* must mount");
        let err_region = els
            .iter()
            .find(|e| !e.exiting && e.role == "region" && e.path.starts_with(&card.path))
            .expect("error region must mount inside failed preview");
        assert!(card.rect[2] >= 180.0 && card.rect[3] >= 36.0);
        assert!(err_region.border_color.is_none() && err_region.fill.a <= 0.01);
        // 5. Tall multi-line `\begin{array}` block math (Policy Iteration algorithm) + Mermaid:
        //    live edit preview docks side-by-side on wide windows (and at the bottom on narrow
        //    windows) strictly outside `document-scroll`, never occluding raw source, never
        //    climbing onto the titlebar, and never bleeding outside its clipped scroll pane.
        let tall_md = concat!(
            "Intro paragraph referencing $v_*$.\n\n",
            "$$\n",
            "\\begin{array}{l}\n",
            "\\hline\n",
            "\\textbf{Algorithm: Policy Iteration} \\\\\n",
            "\\hline\n",
            "\\textbf{1. Init: } V(s) \\in \\mathbb{R}, \\pi(s) \\in \\mathcal{A}(s) \\\\[6pt]\n",
            "\\textbf{2. Policy Evaluation:} \\\\\n",
            "\\quad \\Delta \\leftarrow 0 \\\\\n",
            "\\quad v \\leftarrow V(s) \\\\\n",
            "\\quad V(s) \\leftarrow \\sum_{s',r} p(s',r \\mid s,\\pi(s)) [r + \\gamma V(s')] \\\\\n",
            "\\quad \\Delta \\leftarrow \\max(\\Delta, |v - V(s)|) \\\\[6pt]\n",
            "\\textbf{3. Policy Improvement:} \\\\\n",
            "\\quad \\text{policy\\_stable} \\leftarrow \\text{true} \\\\\n",
            "\\quad \\pi(s) \\leftarrow \\arg\\max_a \\sum_{s',r} p(s',r \\mid s,a) [r + \\gamma V(s')] \\\\\n",
            "\\quad \\text{if } \\text{policy\\_stable}: \\text{ return } V, \\pi \\\\\n",
            "\\hline\n",
            "\\end{array}\n",
            "$$\n\n",
            "```mermaid\n",
            "graph LR\n",
            "  A[high] --> B[low]\n",
            "```\n\n",
            "Trailing paragraph.\n",
        );
        // 5a. Wide viewport -> docked RIGHT side-by-side split.
        let mut tall_rt = boot_audit(&[("algo.md", tall_md)], "algo.md", (1200.0, 680.0), dark);
        settle_math_and_layout(&mut tall_rt);
        tall_rt.place_caret_at(r"\begin{array}");
        settle_math_and_layout(&mut tall_rt);
        audit_runtime(&tall_rt).assert_clean(&format!("tall-block-math-docked-right-{mode_name}"));
        let tels = tall_rt.elements();
        let scroll_vp = AuditRect::from_raw(
            tels.iter()
                .find(|e| !e.exiting && key_of(e) == "document-scroll")
                .expect("document-scroll")
                .rect,
        );
        let preview = tels
            .iter()
            .find(|e| !e.exiting && key_of(e).starts_with("math-live-preview-b"))
            .expect("docked right math preview must mount");
        let preview_rect = AuditRect::from_raw(preview.rect);
        let raster = tels
            .iter()
            .find(|e| {
                !e.exiting && key_of(e) == "math-raster-px" && e.path.starts_with(&preview.path)
            })
            .expect("tall math-raster-px must mount inside docked preview");
        let raster_vis = AuditRect::from_raw(raster.visible);
        let raw_leaf = tels
            .iter()
            .find(|e| {
                !e.exiting
                    && key_of(e).starts_with("leaf-")
                    && e.text
                        .as_deref()
                        .is_some_and(|t| t.contains("\\begin{array}"))
            })
            .expect("revealed raw LaTeX leaf must mount");
        let raw_rect = AuditRect::from_raw(raw_leaf.rect);
        assert!(
            preview_rect.x >= scroll_vp.right() - 1.0 && preview_rect.x >= raw_rect.right() - 1.0,
            "docked right preview {:?} must sit strictly right of document-scroll {:?} and raw LaTeX {:?}",
            preview.rect,
            scroll_vp,
            raw_leaf.rect
        );
        assert!(
            preview_rect.y >= scroll_vp.y - 0.5,
            "docked preview {:?} must never climb above document-scroll {:?}",
            preview.rect,
            scroll_vp
        );
        assert!(
            preview_rect.contains(raster_vis, 1.5),
            "visible math raster {:?} must stay strictly clipped inside docked preview {:?}",
            raster.visible,
            preview.rect
        );

        // Clicking Done exits the $$ block and closes the docked preview pane.
        tall_rt.click_frame("rich-preview-done");
        settle_math_and_layout(&mut tall_rt);
        assert!(
            !tall_rt.has_key_prefix("math-live-preview-"),
            "Done button must exit $$ edit mode and close docked preview"
        );

        // 5b. Editing a Mermaid fenced block mounts the live Mermaid preview docked on the right.
        tall_rt.place_caret_at("A[high]");
        settle_math_and_layout(&mut tall_rt);
        assert!(
            tall_rt.has_key_prefix("mermaid-live-preview-b"),
            "editing Mermaid source must mount docked live Mermaid preview"
        );
        audit_runtime(&tall_rt).assert_clean(&format!("mermaid-docked-right-{mode_name}"));

        // 5c. Narrow viewport -> docked BOTTOM split (strictly below document-scroll).
        let mut narrow_rt = boot_audit(&[("algo.md", tall_md)], "algo.md", (700.0, 680.0), dark);
        settle_math_and_layout(&mut narrow_rt);
        narrow_rt.place_caret_at(r"\begin{array}");
        settle_math_and_layout(&mut narrow_rt);
        audit_runtime(&narrow_rt)
            .assert_clean(&format!("tall-block-math-docked-bottom-{mode_name}"));
        let nels = narrow_rt.elements();
        let n_scroll = AuditRect::from_raw(
            nels.iter()
                .find(|e| !e.exiting && key_of(e) == "document-scroll")
                .expect("narrow document-scroll")
                .rect,
        );
        let n_preview = AuditRect::from_raw(
            nels.iter()
                .find(|e| !e.exiting && key_of(e).starts_with("math-live-preview-b"))
                .expect("docked bottom math preview must mount")
                .rect,
        );
        assert!(
            n_preview.y >= n_scroll.bottom() - 1.0,
            "narrow docked preview {:?} must sit strictly below document-scroll {:?}",
            n_preview,
            n_scroll
        );
        let _ = FRAME_DT;
    }
}

#[test]
fn issue_490_491_rich_table_and_syntax_layout_audit_bilingual_light_dark_narrow() {
    let md = concat!(
        "Setext Heading\n",
        "===\n\n",
        "[docs]: https://pica.dev\n\n",
        "<!-- comment should leave zero ghost height -->\n\n",
        "Line one with x^2^ and H~2~O and &mdash; &copy; &#35; &#x1F600; and <kbd>Cmd</kbd>+<kbd>K</kbd> <u>underline</u> <mark>highlight</mark> <sup>sup</sup> <sub>sub</sub>.\n",
        "Second wrapped line right beneath superscript and subscript to verify zero overlap.\n\n",
        "| Column A | Column B | Column C |\n",
        "| :--- | :---: | ---: |\n",
        "| Line 1<br>Line 2<br />Line 3 | [Docs](https://pica.dev) &mdash; x^2^ | $E = mc^2$ |\n",
        "| ![](thumb.png) | H~2~O & [[term:Pica]] | $$\\frac{1}{2}$$ |\n\n",
        "<details open>\n<summary>Expanded Details &mdash; 详情</summary>\n**Bold** body with `code` and <kbd>Esc</kbd>.\n</details>\n\n",
        "    fn indented() -> usize { 7 }\n\n",
        "Footnote[^1].\n\n",
        "[^1]: Footnote definition text.\n\n",
        "*[Pica]: A Markdown workbench.\n",
    );

    let _locale_guard = crate::i18n::lock_global_locale_for_test();
    for (locale, dark, size, label) in [
        (
            pica_settings::Language::English,
            false,
            (1080.0, 820.0),
            "en-light-wide",
        ),
        (
            pica_settings::Language::SimplifiedChinese,
            true,
            (1080.0, 820.0),
            "zh-dark-wide",
        ),
        (
            pica_settings::Language::SimplifiedChinese,
            false,
            (540.0, 760.0),
            "zh-light-narrow",
        ),
    ] {
        let (temp, mut state, _) = TestWorkbench::new()
            .enable_all_plugins()
            .with_file("showcase.md", md)
            .open_markdown("showcase.md")
            .live()
            .into_state_and_ids();
        state.app.locale.apply(locale);
        let mut rt = TestRuntime::boot_app(Some(temp), state, size, true, dark);
        settle_math_and_layout(&mut rt);
        audit_runtime(&rt).assert_clean(&format!("issue-490-491-live-{label}"));

        // Also audit active table cell math editing preview popover for zero overlap.
        let math_off = md.find("E = mc^2").unwrap() + 1;
        rt.place_caret(math_off);
        settle_math_and_layout(&mut rt);
        assert!(
            rt.has_key_prefix("math-live-preview-"),
            "active table cell math edit must mount live preview popover in {label}"
        );
        audit_runtime(&rt).assert_clean(&format!("issue-490-table-math-edit-{label}"));

        // Also audit Reading mode projection.
        rt.with_tx(|s, _| {
            s.set_projection(pica_editor::ProjectionPolicy::Reading);
        });
        settle_math_and_layout(&mut rt);
        audit_runtime(&rt).assert_clean(&format!("issue-490-491-reading-{label}"));
    }
}

#[test]
fn issue_536_table_cell_math_preview_never_occludes_table_content() {
    let md = concat!(
        "# 表格公式预览回归\n\n",
        "| 名称 | 公式 | 相邻公式 | 备注 |\n",
        "| --- | --- | --- | --- |\n",
        "| 首行 | $\\frac{a}{b} + \\sqrt{x^2 + y^2}$ | $\\alpha + \\beta$ | 编辑时保持可读 |\n",
        "| 长公式 | $\\int_{-\\infty}^{\\infty} e^{-x^2}\\,dx = \\sqrt{\\pi} + \\sum_{k=1}^{n} \\frac{1}{k^2}$ | $O(n \\log n)$ | 不可水平溢出 |\n",
        "| 末行 | $E = mc^2$ | $\\lambda_i \\ge 0$ | 不应被预览遮挡 |\n\n",
        "后续正文段落，确认表格高度与布局稳定。\n",
    );

    for (size, dark, label) in [
        ((1280.0, 820.0), true, "wide-dark"),
        ((640.0, 720.0), false, "narrow-light"),
    ] {
        let mut rt = boot_audit(&[("table_math.md", md)], "table_math.md", size, dark);
        settle_math_and_layout(&mut rt);

        let table_key = rt
            .elements()
            .iter()
            .find(|e| e.role == "table" && key_of(e).starts_with("rich-table-"))
            .and_then(|e| e.key.clone())
            .expect("table element key");
        let table_rect_before = rt.element_rect(&table_key);

        for (needle, case_name) in [
            ("\\frac{a}{b}", "first-row-col1"),
            ("\\alpha + \\beta", "first-row-col2"),
            ("\\int_{-\\infty}", "long-formula"),
            ("E = mc^2", "last-row-col1"),
        ] {
            let off = md.find(needle).unwrap() + 1;
            rt.place_caret(off);
            settle_math_and_layout(&mut rt);

            let preview_key = rt
                .keys_with_prefix("math-live-preview-table-")
                .into_iter()
                .next()
                .unwrap_or_else(|| panic!("expected table math preview for {case_name} ({label})"));
            let pr = AuditRect::from_raw(rt.element_rect(&preview_key));
            let tr = AuditRect::from_raw(rt.element_rect(&table_key));
            let vp = AuditRect::from_raw(rt.element_rect("document-scroll"));

            assert!(
                !pr.overlaps(tr, 0.5),
                "preview {pr:?} overlapped table {tr:?} in {case_name} ({label})"
            );
            assert!(
                vp.contains_horizontally(pr, 2.0),
                "preview {pr:?} overflowed document-scroll {vp:?} in {case_name} ({label})"
            );
            assert!(
                (tr.w - table_rect_before[2]).abs() <= 1.0,
                "table width jumped from {} to {} in {case_name} ({label})",
                table_rect_before[2],
                tr.w
            );
            audit_runtime(&rt).assert_clean(&format!("issue-536-{label}-{case_name}"));
        }
    }
}
