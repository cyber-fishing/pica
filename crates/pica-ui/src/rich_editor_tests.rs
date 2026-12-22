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

    // 3. Cancel discards draft with zero document mutation.
    rt.click_frame("rich-editor-cancel");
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
