//! Comprehensive unit & runtime tests for the Z-axis floating rich-block draft
//! editor, atomic Live WYSIWYG lock across Math/Mermaid/Code/Image blocks,
//! 350 ms debounced preview, draft-only Apply writeback, and vector SVG export.

use pica_editor::ProjectionPolicy;
use pica_workbench::state_graph::g2_runtime::OverlayKind;
use rune::{Ime, Key};

use crate::layout_audit::audit_runtime;
use crate::rich_editor::{PREVIEW_DEBOUNCE_SECS, RichDraftKind};
use crate::rich_islands::{render_math_svg, render_mermaid_svg};
use crate::state::MAIN_WINDOW_KEY;
use crate::test_support::{TestRuntime, TestWorkbench};
use crate::theme::WorkbenchTheme;
use crate::ui_layers::{ActiveModalLayer, resolve_active_modal};

const SAMPLE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="90"><rect width="160" height="90" fill="#4f46e5"/></svg>"##;

const FOUR_BLOCK_DOC: &str = concat!(
    "# Rich Blocks\n\n",
    "Top prose line.\n\n",
    "$$\n",
    "E = mc^2\n",
    "$$\n\n",
    "```mermaid\n",
    "flowchart LR\n",
    "    A[Start] --> B[End]\n",
    "```\n\n",
    "```rust\n",
    "fn answer() -> u32 { 42 }\n",
    "```\n\n",
    "![架构示意图](diagram.svg)\n\n",
    "Bottom prose line.\n",
);

fn settle_rich(rt: &mut TestRuntime) {
    for _ in 0..16 {
        rt.frame(0.05);
    }
}

fn boot_four_blocks(size: (f32, f32), dark: bool) -> TestRuntime {
    let mut rt = TestWorkbench::new()
        .with_file("diagram.svg", SAMPLE_SVG)
        .with_file("rich.md", FOUR_BLOCK_DOC)
        .enable_all_plugins()
        .open_markdown("rich.md")
        .live()
        .boot(size, dark);
    settle_rich(&mut rt);
    rt
}

#[test]
fn vector_svg_export_renders_standalone_math_and_mermaid_svg() {
    let light = WorkbenchTheme::new(false);
    let dark = WorkbenchTheme::new(true);

    // 1. RaTeX display math SVG with fraction, radical, Greek, and superscript.
    let math_svg = render_math_svg(
        r"\frac{-b \pm \sqrt{b^2 - 4ac}}{2a} + \sum_{i=1}^{n} \alpha_i",
        true,
        20.0,
        light.ink,
    )
    .expect("valid LaTeX must render pure vector SVG");
    assert!(
        math_svg.starts_with("<svg "),
        "missing <svg> root: {math_svg}"
    );
    assert!(math_svg.ends_with("</svg>\n") || math_svg.ends_with("</svg>"));
    assert!(
        math_svg.contains("<path ") || math_svg.contains("<rect "),
        "math SVG must embed vector glyph outlines / fraction bars"
    );
    assert!(
        render_math_svg(r"\frac{\broken_unclosed{", true, 20.0, dark.ink).is_err(),
        "invalid LaTeX must return an error instead of corrupt SVG"
    );

    // 2. Mermaid native SVG export in both light and dark themes.
    for theme in [light, dark] {
        let mermaid_svg = render_mermaid_svg("flowchart LR\n  A[Input] --> B[Output]\n", theme)
            .expect("valid Mermaid diagram must render pure vector SVG");
        assert!(mermaid_svg.contains("<svg"));
        assert!(mermaid_svg.contains("</svg>"));
        assert!(mermaid_svg.contains("Input") && mermaid_svg.contains("Output"));
    }
}

#[test]
fn live_wysiwyg_locks_all_four_rich_block_types_and_raw_source_unlocks_them() {
    let mut rt = boot_four_blocks((1240.0, 820.0), true);
    let doc_id = rt.active_doc();
    let original = rt.doc_text(doc_id);

    // Caret touching each of the 4 closed blocks in LiveWysiwyg must NOT expose raw Markdown
    // or permit stray typing, Tab, Backspace, Delete, or IME preedit/commit mutation.
    for needle in ["E = mc^2", "A[Start]", "fn answer()", "diagram.svg"] {
        rt.place_caret_at(needle);
        rt.focus_editor();
        settle_rich(&mut rt);

        assert!(
            !rt.has_key("rich-editor-dialog"),
            "navigating onto {needle:?} must not auto-open the floating editor"
        );
        rt.press_key(Key::Text("X".to_owned()));
        rt.press_key(Key::Tab);
        rt.press_key(Key::Backspace);
        rt.press_key(Key::Delete);
        rt.ime_frame(Ime::Enabled);
        rt.ime_frame(Ime::Preedit("nihao".to_owned(), Some((5, 5)), Vec::new()));
        rt.ime_frame(Ime::Commit("你好".to_owned()));
        rt.ime_frame(Ime::Disabled);

        assert_eq!(
            rt.doc_text(doc_id),
            original,
            "LiveWysiwyg atomic lock failed to protect block containing {needle:?}"
        );
    }

    // Vertical Up/Down arrow navigation glides past locked blocks cleanly.
    rt.place_caret_at("E = mc^2");
    rt.focus_editor();
    let before_pos = rt.caret_head(doc_id);
    rt.press_key(Key::Up);
    assert!(
        rt.caret_head(doc_id) < before_pos,
        "Up arrow on locked math block must glide above it"
    );
    rt.place_caret_at("E = mc^2");
    rt.press_key(Key::Down);
    assert!(
        rt.caret_head(doc_id) > before_pos,
        "Down arrow on locked math block must glide below it"
    );

    // Switching to RawSource unlocks direct Markdown editing immediately.
    rt.set_projection(ProjectionPolicy::RawSource);
    rt.place_caret_at("E = mc^2");
    rt.focus_editor();
    rt.press_key(Key::Text("1".to_owned()));
    assert_ne!(
        rt.doc_text(doc_id),
        original,
        "RawSource mode must allow direct editing of rich block Markdown"
    );
}

#[test]
fn top_icon_action_bars_mount_copy_and_edit_across_all_four_block_types() {
    let mut rt = boot_four_blocks((1240.0, 860.0), true);
    let clip = rune::clipboard::memory();
    rt.use_clipboard(&clip);
    let doc_id = rt.active_doc();
    let original = rt.doc_text(doc_id);

    // Every one of the 4 object types mounts Edit + Export icons (and Copy button/icon).
    assert!(rt.has_key_prefix("rich-obj-edit-math-"));
    assert!(rt.has_key_prefix("rich-obj-copy-math-"));
    assert!(rt.has_key_prefix("rich-obj-export-math-"));

    assert!(rt.has_key_prefix("rich-obj-edit-mermaid-"));
    assert!(rt.has_key_prefix("rich-obj-copy-mermaid-"));
    assert!(rt.has_key_prefix("rich-obj-export-mermaid-"));

    assert!(rt.has_key_prefix("rich-obj-edit-code-"));
    assert!(rt.has_key_prefix("rich-obj-copy-code-") || rt.has_key_prefix("code-copy-btn-"));
    assert!(rt.has_key_prefix("rich-obj-export-code-"));

    assert!(rt.has_key_prefix("rich-obj-edit-image-"));
    assert!(rt.has_key_prefix("rich-obj-copy-image-"));
    assert!(rt.has_key_prefix("rich-obj-export-image-"));

    // Copy buttons copy exact clean source/link without mutating the document.
    let math_copy = rt.find_key_prefix("rich-obj-copy-math-").unwrap();
    rt.click_frame(&math_copy);
    assert_eq!(clip.text().as_deref().map(String::as_str), Some("E = mc^2"));

    let mermaid_copy = rt.find_key_prefix("rich-obj-copy-mermaid-").unwrap();
    rt.click_frame(&mermaid_copy);
    assert_eq!(
        clip.text().as_deref().map(String::as_str),
        Some("flowchart LR\n    A[Start] --> B[End]")
    );

    let code_copy = rt
        .find_key_prefix("rich-obj-copy-code-")
        .or_else(|| rt.find_key_prefix("code-copy-btn-"))
        .unwrap();
    rt.click_frame(&code_copy);
    assert_eq!(
        clip.text().as_deref().map(String::as_str),
        Some("fn answer() -> u32 { 42 }")
    );

    let img_copy = rt.find_key_prefix("rich-obj-copy-image-").unwrap();
    rt.click_frame(&img_copy);
    assert_eq!(
        clip.text().as_deref().map(String::as_str),
        Some("![架构示意图](diagram.svg)")
    );

    assert_eq!(rt.doc_text(doc_id), original);
}

#[test]
fn hovering_rich_block_or_edit_button_reveals_all_sibling_toolbar_icons() {
    let mut rt = boot_four_blocks((1240.0, 860.0), true);

    for stem in ["mermaid", "math"] {
        let edit_key = rt
            .find_key_prefix(&format!("rich-obj-edit-{stem}-"))
            .unwrap();
        let copy_key = rt
            .find_key_prefix(&format!("rich-obj-copy-{stem}-"))
            .unwrap();
        let export_key = rt
            .find_key_prefix(&format!("rich-obj-export-{stem}-"))
            .unwrap();

        // At rest (caret outside the block), sibling toolbar icons stay hidden.
        for key in [&edit_key, &copy_key, &export_key] {
            assert!(
                rt.element(key).opacity < 0.05,
                "{stem} icon `{key}` should be hidden at rest, got opacity={}",
                rt.element(key).opacity
            );
        }

        // Hovering the Edit button itself (which registers `.hover(...)`) must NOT
        // shadow the card's `hover_group` and hide sibling Copy / Export buttons.
        let r = rt.element_rect(&edit_key);
        rt.pointer_move(r[0] + r[2] * 0.5, r[1] + r[3] * 0.5);
        settle_rich(&mut rt);

        for key in [&edit_key, &copy_key, &export_key] {
            assert!(
                rt.element(key).opacity > 0.9,
                "{stem} sibling icon `{key}` stayed hidden when hovering `{edit_key}` (opacity={})",
                rt.element(key).opacity
            );
        }

        // Moving the pointer off the card fades all sibling icons back out.
        rt.pointer_move(4.0, 850.0);
        settle_rich(&mut rt);
        for key in [&edit_key, &copy_key, &export_key] {
            assert!(
                rt.element(key).opacity < 0.1,
                "{stem} icon `{key}` should fade out after unhover, got opacity={}",
                rt.element(key).opacity
            );
        }
    }
}

#[test]
fn z_axis_floating_draft_editor_debounces_preview_commits_only_on_apply_and_undoes_atomically() {
    let mut rt = boot_four_blocks((1240.0, 820.0), true);
    let doc_id = rt.active_doc();
    let original = rt.doc_text(doc_id);
    let scroll_rect_before = rt.element_rect("document-scroll");

    // 1. Open Math floating editor via Edit icon.
    let math_edit = rt.find_key_prefix("rich-obj-edit-math-").unwrap();
    rt.click_frame(&math_edit);
    settle_rich(&mut rt);

    assert!(rt.has_key("rich-editor-dialog"));
    assert_eq!(
        rt.element_rect("document-scroll"),
        scroll_rect_before,
        "Z-axis floating editor must never change document-scroll geometry"
    );
    assert_eq!(
        resolve_active_modal(&rt.state, rt.main_win(), MAIN_WINDOW_KEY),
        Some(ActiveModalLayer::RichBlockEditor)
    );
    assert!(
        rt.main_win()
            .overlay_set(false)
            .is_active(OverlayKind::RichBlockEditor)
    );
    assert!(!rt.has_key("rich-editor-dirty-dot"));

    // 2. Mutate Math draft -> dirty dot lights up, underlying document is UNCHANGED,
    //    and preview stays debounced until >= PREVIEW_DEBOUNCE_SECS (350 ms) idle!
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        if let Some(draft) = w.sub.rich_editor.active.as_mut()
            && let RichDraftKind::Math { source, .. } = &mut draft.kind
        {
            source.text = r"E = mc^2 + p^2 c^2".to_owned();
        }
    });
    rt.frame(0.05);

    assert!(
        rt.has_key("rich-editor-dirty-dot"),
        "unsaved draft edits must show modified dot indicator"
    );
    assert_eq!(
        rt.doc_text(doc_id),
        original,
        "draft editing must NEVER write back to DocumentSession before Apply"
    );
    let preview_immediately = rt
        .main_win()
        .sub
        .rich_editor
        .active
        .as_ref()
        .and_then(|d| match &d.kind {
            RichDraftKind::Math { preview_source, .. } => Some(preview_source.clone()),
            _ => None,
        });
    assert_eq!(
        preview_immediately.as_deref(),
        Some("E = mc^2"),
        "preview must remain debounced immediately after keystroke"
    );

    // Advance clock past the 350 ms idle debounce window -> preview refreshes once.
    rt.frame(PREVIEW_DEBOUNCE_SECS + 0.08);
    let preview_after_debounce =
        rt.main_win()
            .sub
            .rich_editor
            .active
            .as_ref()
            .and_then(|d| match &d.kind {
                RichDraftKind::Math { preview_source, .. } => Some(preview_source.clone()),
                _ => None,
            });
    assert_eq!(
        preview_after_debounce.as_deref(),
        Some(r"E = mc^2 + p^2 c^2"),
        "preview must refresh after idle debounce elapses"
    );
    assert_eq!(
        rt.doc_text(doc_id),
        original,
        "debounced preview refresh must still NOT mutate DocumentSession before Apply"
    );

    // 3. Clicking Cancel on a dirty draft shows inline discard confirmation instead of
    //    silently wiping edits; confirming discards with zero document mutation.
    rt.click_frame("rich-editor-cancel");
    settle_rich(&mut rt);
    assert!(
        rt.has_key("rich-editor-dialog") && rt.has_key("rich-editor-discard-banner"),
        "dirty draft must show discard confirmation banner on first Cancel"
    );
    rt.click_frame("rich-editor-keep-editing");
    settle_rich(&mut rt);
    assert!(
        rt.has_key("rich-editor-dialog") && !rt.has_key("rich-editor-discard-banner"),
        "Keep Editing must preserve dirty draft and close confirmation banner"
    );
    rt.click_frame("rich-editor-cancel");
    settle_rich(&mut rt);
    rt.click_frame("rich-editor-confirm-discard");
    settle_rich(&mut rt);
    assert!(!rt.has_key("rich-editor-dialog"));
    assert_eq!(rt.doc_text(doc_id), original);

    // 4. Re-open, edit, and click Apply -> writes back ONCE and Undo reverts atomically!
    let math_edit = rt.find_key_prefix("rich-obj-edit-math-").unwrap();
    rt.click_frame(&math_edit);
    settle_rich(&mut rt);
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        if let Some(draft) = w.sub.rich_editor.active.as_mut()
            && let RichDraftKind::Math { source, .. } = &mut draft.kind
        {
            source.text = r"a^2 + b^2 = c^2".to_owned();
        }
    });
    rt.frame(0.05);
    rt.click_frame("rich-editor-apply");
    settle_rich(&mut rt);

    assert!(!rt.has_key("rich-editor-dialog"));
    assert!(rt.doc_text(doc_id).contains("$$\na^2 + b^2 = c^2\n$$"));
    assert!(!rt.doc_text(doc_id).contains("E = mc^2"));

    assert!(rt.state.undo());
    rt.step();
    assert_eq!(
        rt.doc_text(doc_id),
        original,
        "single Undo must revert the entire rich-editor Apply transaction"
    );
}

#[test]
fn floating_editor_commits_mermaid_code_and_image_and_passes_layout_audit_all_viewports() {
    for (label, size, dark) in [
        ("wide-dark", (1280.0, 800.0), true),
        ("wide-light", (1280.0, 800.0), false),
        ("narrow-dark", (680.0, 560.0), true),
    ] {
        let mut rt = boot_four_blocks(size, dark);
        let doc_id = rt.active_doc();
        let scroll_before = rt.element_rect("document-scroll");

        // 1. Mermaid edit + Apply
        let mermaid_edit = rt.find_key_prefix("rich-obj-edit-mermaid-").unwrap();
        rt.click_frame(&mermaid_edit);
        settle_rich(&mut rt);
        assert_eq!(rt.element_rect("document-scroll"), scroll_before);
        audit_runtime(&rt).assert_clean(&format!("floating-mermaid-{label}"));
        rt.with_tx(|s, _| {
            let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
            if let Some(draft) = w.sub.rich_editor.active.as_mut()
                && let RichDraftKind::Mermaid { source, .. } = &mut draft.kind
            {
                source.text = "flowchart TD\n    X[Draft] --> Y[Applied]".to_owned();
            }
        });
        rt.frame(PREVIEW_DEBOUNCE_SECS + 0.08);
        rt.click_frame("rich-editor-apply");
        settle_rich(&mut rt);
        assert!(rt.doc_text(doc_id).contains("X[Draft] --> Y[Applied]"));

        // 2. Code block language + body edit + Apply (including nested backtick fence widening!)
        let code_edit = rt.find_key_prefix("rich-obj-edit-code-").unwrap();
        rt.click_frame(&code_edit);
        settle_rich(&mut rt);
        assert_eq!(rt.element_rect("document-scroll"), scroll_before);
        audit_runtime(&rt).assert_clean(&format!("floating-code-{label}"));
        rt.with_tx(|s, _| {
            let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
            if let Some(draft) = w.sub.rich_editor.active.as_mut()
                && let RichDraftKind::Code {
                    language, source, ..
                } = &mut draft.kind
            {
                language.text = "python".to_owned();
                source.text = "print('```nested```')".to_owned();
            }
        });
        rt.frame(0.05);
        rt.click_frame("rich-editor-apply");
        settle_rich(&mut rt);
        let after_code = rt.doc_text(doc_id);
        assert!(
            after_code.contains("````python\nprint('```nested```')\n````"),
            "fence length must auto-widen when code body contains triple backticks: {after_code}"
        );

        // 3. Standalone Image alt + size preset edit + Apply (scroll into view on narrow height)
        for _ in 0..8 {
            let visible = rt.elements().iter().any(|e| {
                !e.exiting
                    && e.key
                        .as_deref()
                        .is_some_and(|k| k.starts_with("rich-obj-edit-image-"))
                    && e.visible[3] >= 16.0
            });
            if visible {
                break;
            }
            rt.scroll_wheel("document-scroll", 2, -160.0);
            settle_rich(&mut rt);
        }
        let img_edit = rt.find_key_prefix("rich-obj-edit-image-").unwrap();
        rt.click_frame(&img_edit);
        settle_rich(&mut rt);
        assert_eq!(rt.element_rect("document-scroll"), scroll_before);
        audit_runtime(&rt).assert_clean(&format!("floating-image-{label}"));
        rt.with_tx(|s, _| {
            let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
            if let Some(draft) = w.sub.rich_editor.active.as_mut()
                && let RichDraftKind::Image(img) = &mut draft.kind
            {
                img.alt.text = "新架构图".to_owned();
            }
        });
        rt.click_frame("rich-editor-img-size-75");
        rt.click_frame("rich-editor-apply");
        settle_rich(&mut rt);
        assert!(rt.doc_text(doc_id).contains("![新架构图|75%](diagram.svg)"));
    }
}

#[test]
fn tall_math_floating_editor_has_line_numbers_scrollbars_zero_top_cut_and_zero_bleed() {
    let md = concat!(
        "# Semi-gradient TD(lambda)\n\n",
        "$$\n",
        "\\begin{array}{l}\n",
        "\\hline\n",
        "\\textbf{算法：半梯度 TD}(\\lambda)\\textbf{ 策略评估} \\\\\n",
        "\\hline\n",
        "\\text{输入：待评估策略 } \\pi\\text{，可微函数 } \\hat{v}(s, \\mathbf{w}) \\\\\n",
        "\\qquad \\text{（令终止状态恒为 } 0\\text{）} \\\\\n",
        "\\text{参数：步长 } \\alpha > 0\\text{，迹衰减率 } \\lambda \\in [0, 1]\\text{；初始化 } \\mathbf{w} \\\\[4pt]\n",
        "\\textbf{循环每个片段：} \\\\\n",
        "\\quad \\text{初始化状态 } S \\\\\n",
        "\\quad \\mathbf{z} \\leftarrow \\mathbf{0}\\text{（} d \\text{ 维零向量）} \\\\\n",
        "\\quad \\textbf{每一步循环：} \\\\\n",
        "\\qquad \\text{按策略 } \\pi(\\cdot \\mid S) \\text{ 选动作 } A\\text{，执行并观测 } R, S' \\\\\n",
        "\\qquad \\mathbf{z} \\leftarrow \\gamma \\lambda \\mathbf{z} + \\nabla \\hat{v}(S, \\mathbf{w}) \\\\\n",
        "\\qquad \\delta \\leftarrow R + \\gamma \\hat{v}(S', \\mathbf{w}) - \\hat{v}(S, \\mathbf{w}) \\\\\n",
        "\\qquad \\mathbf{w} \\leftarrow \\mathbf{w} + \\alpha \\delta \\mathbf{z} \\\\\n",
        "\\qquad S \\leftarrow S' \\\\\n",
        "\\quad \\text{直到 } S' \\text{ 为终止状态} \\\\\n",
        "\\text{备注 1：资格迹 } \\mathbf{z} \\text{ 在每个回合开始时清零。} \\\\\n",
        "\\text{备注 2：当 } \\lambda = 0 \\text{ 时退化为单步半梯度 TD(0)。} \\\\\n",
        "\\text{备注 3：当 } \\lambda = 1 \\text{ 时近似梯度蒙特卡洛更新。} \\\\\n",
        "\\text{备注 4：步长 } \\alpha \\text{ 需随特征维度缩放以保持稳定。} \\\\\n",
        "\\text{备注 5：终结状态价值估计恒为 } 0\\text{。} \\\\\n",
        "\\text{备注 6：函数逼近可采用线性瓦片编码或神经网络。} \\\\\n",
        "\\text{备注 7：在线更新无需等待整条轨迹结束。} \\\\\n",
        "\\text{备注 8：离线策略需结合重要性采样修正。} \\\\\n",
        "\\hline\n",
        "\\end{array}\n",
        "$$\n",
    );
    let mut rt = TestWorkbench::new()
        .with_file("td.md", md)
        .enable_all_plugins()
        .open_markdown("td.md")
        .live()
        .boot((1180.0, 760.0), true);
    settle_rich(&mut rt);

    let math_edit = rt.find_key_prefix("rich-obj-edit-math-").unwrap();
    rt.click_frame(&math_edit);
    settle_rich(&mut rt);

    audit_runtime(&rt).assert_clean("tall-math-floating-editor-no-bleed");

    let dialog = rt.element("rich-editor-dialog");
    let preview = rt.element("rich-editor-preview");
    let source = rt.element("rich-editor-source");
    let els = rt.elements();

    // 1. Tall formula starts cleanly at top of preview (never cut off above preview.y)
    //    and NEVER bleeds past preview bottom or behind rich-editor-source!
    let raster = els
        .iter()
        .find(|e| {
            !e.exiting
                && e.key.as_deref() == Some("math-raster-px")
                && e.path.starts_with(&preview.path)
        })
        .expect("math-raster-px mounted inside rich-editor-preview");
    assert!(
        raster.rect[1] >= preview.rect[1] - 1.0,
        "tall math preview top {:?} must not be cut off above preview viewport {:?}",
        raster.rect,
        preview.rect
    );
    assert!(
        raster.visible[1] + raster.visible[3] <= preview.rect[1] + preview.rect[3] + 1.5,
        "tall math preview visible {:?} must not bleed below preview viewport {:?}",
        raster.visible,
        preview.rect
    );
    assert!(
        raster.visible[1] + raster.visible[3] <= source.rect[1] + 1.5,
        "tall math preview visible {:?} must never overlap or bleed behind source editor {:?}",
        raster.visible,
        source.rect
    );

    // 2. Source editor fills cleanly to bottom of dialog (zero awkward bottom void).
    let dialog_bottom = dialog.rect[1] + dialog.rect[3];
    let source_bottom = source.rect[1] + source.rect[3];
    assert!(
        (dialog_bottom - source_bottom).abs() <= 4.0,
        "source editor bottom ({source_bottom:.1}) should fill dialog bottom ({dialog_bottom:.1})"
    );

    // 3. Synchronized line numbers (`1`, `2`, ...) and interactive scrollbars mount!
    let has_line_numbers = els.iter().any(|e| {
        !e.exiting
            && e.path.starts_with(&source.path)
            && e.text.as_deref().is_some_and(|t| {
                t.lines().any(|l| l.trim() == "1") && t.lines().any(|l| l.trim() == "2")
            })
    });
    assert!(
        has_line_numbers,
        "floating math/code editor must render synchronized line numbers"
    );
    let dialog_bar_keys: Vec<String> = els
        .iter()
        .filter(|e| !e.exiting && e.path.starts_with(&dialog.path))
        .filter_map(|e| e.key.clone())
        .filter(|k| k.contains("bar") || k.contains("scroll"))
        .collect();
    let has_preview_scrollbar = els.iter().any(|e| {
        !e.exiting
            && e.path.starts_with(&dialog.path)
            && e.path.contains("/rich-editor-preview-scroll-area/")
            && e.key.as_deref() == Some("scroll-bar")
    });
    let source_scrollbars = els
        .iter()
        .filter(|e| {
            !e.exiting && e.path.starts_with(&source.path) && e.key.as_deref() == Some("scroll-bar")
        })
        .count();
    assert!(
        has_preview_scrollbar && source_scrollbars >= 1,
        "tall floating editor must mount visible interactive scrollbars on both preview ({has_preview_scrollbar}) and source ({source_scrollbars}); keys={dialog_bar_keys:?}"
    );
}

#[test]
fn images_never_explode_to_raw_source_on_click_and_support_copy_image_and_copy_source() {
    let md = concat!(
        "# Image Actions\n\n",
        "![独立图片](sample.png)\n\n",
        "如下所示：\n![段落内图](diagram.svg)\n",
    );
    let png_rgba = [0x4f_u8, 0x46, 0xe5, 0xff].repeat(32 * 24);
    let sample_png = rune::ClipboardImage::from_rgba(32, 24, &png_rgba)
        .expect("32x24 PNG")
        .png()
        .to_vec();
    let mut rt = TestWorkbench::new()
        .with_file("sample.png", &sample_png)
        .with_file("diagram.svg", SAMPLE_SVG)
        .with_file("imgs.md", md)
        .enable_all_plugins()
        .open_markdown("imgs.md")
        .live()
        .boot((1180.0, 820.0), true);
    let clip = rune::clipboard::memory();
    rt.use_clipboard(&clip);
    assert!(
        rt.settle_until(3_000, 8, |rt| {
            rt.elements()
                .iter()
                .filter(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.ends_with("-image")))
                .count()
                >= 2
        }),
        "both PNG and SVG images must finish decoding"
    );

    // 1. Clicking BOTH standalone and paragraph-embedded images keeps them rendered
    //    without exploding raw `![...](...)` Markdown onto the page!
    let img_keys: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.key)
        .filter(|k| k.ends_with("-image"))
        .collect();
    assert!(
        img_keys.len() >= 2,
        "expected both standalone and embedded images rendered: {img_keys:?}"
    );
    for img_key in &img_keys {
        rt.click_frame(img_key);
        settle_rich(&mut rt);
        assert!(
            !rt.has_text("![独立图片](sample.png)") && !rt.has_text("![段落内图](diagram.svg)"),
            "clicking {img_key} in LiveWysiwyg must NEVER reveal raw image Markdown"
        );
    }

    // Even moving a collapsed caret inside the paragraph-embedded image never explodes it!
    rt.place_caret_at("diagram.svg");
    settle_rich(&mut rt);
    assert!(
        !rt.has_text("![段落内图](diagram.svg)"),
        "collapsed caret on image in LiveWysiwyg must stay locked (no raw Markdown reveal)"
    );

    // 2. Both standalone and embedded images mount Copy Image + Copy Source + Edit + Export icons!
    let copy_img_btns = rt.keys_with_prefix("rich-obj-copy-img-image-");
    let copy_src_btns = rt.keys_with_prefix("rich-obj-copy-image-");
    assert!(
        copy_img_btns.len() >= 2 && copy_src_btns.len() >= 2,
        "both standalone & embedded images must mount Copy Image & Copy Source icons: img={copy_img_btns:?} src={copy_src_btns:?}"
    );

    // 3. Clicking Copy Image on PNG copies real PNG bitmap to clipboard!
    rt.click_frame(&copy_img_btns[0]);
    settle_rich(&mut rt);
    let copied_png = clip
        .content()
        .and_then(|c| c.image().cloned())
        .expect("Copy Image on PNG must put real ClipboardImage on clipboard");
    assert!(copied_png.png().starts_with(b"\x89PNG\r\n\x1a\n"));

    // 4. Clicking Copy Image on rasterized SVG also puts a real PNG bitmap on clipboard!
    rt.click_frame(&copy_img_btns[1]);
    settle_rich(&mut rt);
    let copied_svg_png = clip
        .content()
        .and_then(|c| c.image().cloned())
        .expect("Copy Image on SVG must put rasterized ClipboardImage on clipboard");
    assert!(copied_svg_png.png().starts_with(b"\x89PNG\r\n\x1a\n"));

    // 5. Clicking Copy Source copies exact Markdown image link!
    rt.click_frame(&copy_src_btns[0]);
    assert_eq!(
        clip.text().as_deref().map(String::as_str),
        Some("![独立图片](sample.png)")
    );

    // 6. Floating Image editor also exposes Copy Image + Copy Source + Export + dimensions!
    let edit_btns = rt.keys_with_prefix("rich-obj-edit-image-");
    rt.click_frame(&edit_btns[0]);
    settle_rich(&mut rt);
    assert!(rt.has_key("rich-editor-dialog"));
    assert!(rt.has_key("rich-editor-copy-image"));
    assert!(rt.has_key("rich-editor-copy"));
    assert!(rt.has_key("rich-editor-export"));
    audit_runtime(&rt).assert_clean("floating-image-editor-with-copy-image");

    rt.click_frame("rich-editor-copy-image");
    assert!(clip.content().and_then(|c| c.image().cloned()).is_some());
}

#[test]
fn floating_editor_focus_scoping_cmd_s_apply_save_and_atomic_boundary_guards() {
    let md = concat!(
        "```rust\n",
        "fn main() {}\n",
        "```\n",
        "After code\n",
        "$$\n",
        "E = mc^2\n",
        "$$\n",
        "![end](pic.png)",
    );
    let png_rgba = [0x4f_u8, 0x46, 0xe5, 0xff].repeat(32 * 24);
    let sample_png = rune::ClipboardImage::from_rgba(32, 24, &png_rgba)
        .expect("32x24 PNG")
        .png()
        .to_vec();
    let mut rt = TestWorkbench::new()
        .with_file("pic.png", &sample_png)
        .with_file("guard.md", md)
        .enable_all_plugins()
        .open_markdown("guard.md")
        .live()
        .boot((1180.0, 800.0), true);
    settle_rich(&mut rt);
    let doc_id = rt.active_doc();

    // 1. Open Find bar in background, then open Code floating editor: typing MUST land in
    //    `rich-editor-source`, NEVER in `rich-editor-code-lang` or background `find-query`!
    rt.press_cmd('f');
    settle_rich(&mut rt);
    assert!(rt.main_win().find.is_open());

    let code_edit = rt.find_key_prefix("rich-obj-edit-code-").unwrap();
    rt.click_frame(&code_edit);
    settle_rich(&mut rt);
    assert!(rt.has_key("rich-editor-dialog"));

    rt.press_key(rune::Key::Text("// ok\n".into()));
    settle_rich(&mut rt);
    let (lang_after, src_after) = match &rt
        .main_win()
        .sub
        .rich_editor
        .active
        .as_ref()
        .expect("active draft")
        .kind
    {
        RichDraftKind::Code {
            language, source, ..
        } => (language.text.clone(), source.text.clone()),
        other => panic!("expected Code draft, got {other:?}"),
    };
    assert_eq!(lang_after, "rust", "typing must not pollute language input");
    assert!(
        src_after.contains("// ok"),
        "typing must land inside rich-editor-source, got {src_after:?}"
    );
    assert!(
        rt.main_win().find.query().is_empty(),
        "typing inside modal must never leak into background find-query"
    );

    // 2. Backdrop click on dirty draft shows discard guard instead of wiping work;
    //    Cmd+S applies the draft AND saves the document!
    let bg = rt.element("rich-editor-backdrop").rect;
    rt.pointer_move(bg[0] + 6.0, bg[1] + 6.0);
    rt.pointer_down(bg[0] + 6.0, bg[1] + 6.0);
    rt.pointer_up(bg[0] + 6.0, bg[1] + 6.0);
    settle_rich(&mut rt);
    assert!(
        rt.has_key("rich-editor-dialog") && rt.has_key("rich-editor-discard-banner"),
        "stray backdrop click on dirty draft must guard rather than destroy"
    );

    rt.press_cmd('s');
    rt.wait_for_saves();
    settle_rich(&mut rt);
    assert!(!rt.has_key("rich-editor-dialog"));
    assert!(
        rt.doc_text(doc_id).contains("// ok"),
        "Cmd+S inside floating editor must apply draft before saving"
    );
    assert!(
        !rt.state.workspace.document(doc_id).unwrap().is_dirty(),
        "Cmd+S inside floating editor must persist the document"
    );

    // 3. Adjacent Backspace at start of "After code" selects the code block instead of
    //    eating the newline onto the closing ``` fence!
    rt.place_caret_at("After code");
    rt.focus_editor();
    let before_bs = rt.doc_text(doc_id);
    rt.press_key(rune::Key::Backspace);
    settle_rich(&mut rt);
    assert_eq!(
        rt.doc_text(doc_id),
        before_bs,
        "first Backspace right after a locked code block must select it instead of breaking ``` fence"
    );
    assert!(
        !rt.state
            .workspace
            .document(doc_id)
            .unwrap()
            .pane(rt.main_win().active_pane_id(doc_id).unwrap())
            .unwrap()
            .selections()
            .primary()
            .is_empty(),
        "first Backspace after locked block must select the whole block"
    );

    // 4. Leading block 0 escape (`Up` on leading code block inserts blank line at offset 0).
    rt.place_caret_at("fn main");
    rt.focus_editor();
    rt.press_key(rune::Key::Up);
    settle_rich(&mut rt);
    assert!(
        rt.doc_text(doc_id).starts_with("\n```rust"),
        "Up on leading block 0 must insert an editable line above it: {:?}",
        rt.doc_text(doc_id)
    );

    // 5. Trailing final standalone image escape (`Down` appends blank line below it).
    rt.place_caret_at("pic.png");
    rt.focus_editor();
    rt.press_key(rune::Key::Down);
    settle_rich(&mut rt);
    assert!(
        rt.doc_text(doc_id).ends_with("![end](pic.png)\n\n"),
        "Down on trailing standalone image must append an editable line below it: {:?}",
        rt.doc_text(doc_id)
    );
}
