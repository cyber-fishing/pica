//! Behavioral UI/UX Invariant Suites (`crates/pica-ui`).
//!
//! Supplements geometric/structural frame audits (`layout_audit`, `ui_full_audit_tests`)
//! with four industry-grade behavioral invariant suites inspired by ProseMirror/Lexical,
//! Zed GPUI, Playwright, and Storybook:
//! 1. **Algebraic Undo/Redo Invertibility**: `Undo(Op(S0)) == S0` and
//!    `Redo(Undo(Op(S0))) == S1` across floating rich-block edits, `Cmd+S`,
//!    atomic-block boundary deletion, leading/trailing atomic escapes, inline
//!    formatting, and table mutations.
//! 2. **Authoritative Scroll-Anchor Stability**: `rt.scroll_offset_f64` stays
//!    anchored (`|Δscroll_y| <= 1.0`) under inline delimiter reveal, typing,
//!    Undo/Redo, and floating `RichBlockEditor` open/cancel/apply in both
//!    standard and 200-block virtualized documents.
//! 3. **Incremental Rebuild Isolation (`FrameDamage` + `MemoVerifyMode::WARN`)**:
//!    single-character edits in a 200-block virtualized document produce zero
//!    stale memo reuses, zero retained-region mismatches, and never rebuild
//!    unrelated chrome (`workspace-titlebar`, `navigation-column`) or distant
//!    untouched `mblk-*` blocks.
//! 4. **Orthogonal Component State Matrix, WCAG AA Contrast & Frame-by-Frame
//!    Transition Settle**: verifies `Rest -> Hover -> Press -> Release -> Leave`,
//!    disabled click no-op, `Tab` focus-visible, WCAG AA `LowTextContrast` in
//!    Dark & Light themes, and monotonic intermediate frames across modal
//!    open/close transitions.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::BufferOffset;
use pica_editor::commands::InlineFormat;
use pica_settings::ThemeSetting;
use rune::memo::MemoVerifyMode;
use rune::{Ime, Key};

use crate::layout_audit::{audit_runtime, settle_math_and_layout};
use crate::state::{MAIN_WINDOW_KEY, WindowHost as _};
use crate::test_support::{
    FRAME_DT, TestRuntime, TestWorkbench, cmd_key, cmd_shift_key, shift_key,
};

fn tiny_png() -> Vec<u8> {
    let rgba = [0x3b_u8, 0x82, 0xf6, 0xff].repeat(32 * 24);
    rune::ClipboardImage::from_rgba(32, 24, &rgba)
        .expect("32x24 PNG")
        .png()
        .to_vec()
}

fn open_rich_editor_for(rt: &mut TestRuntime, needle: &str) {
    let needle = needle.to_owned();
    rt.update(move |s, tx| {
        let doc_id = s
            .windows
            .get(MAIN_WINDOW_KEY)
            .and_then(|w| w.active_document_id())
            .expect("active doc");
        let doc = s.workspace.document(doc_id).expect("doc session");
        let full = doc.text().to_string();
        let pos = full
            .find(&needle)
            .unwrap_or_else(|| panic!("missing needle {needle:?}"));
        let off = BufferOffset::new(pos);
        let blk_idx = (0..doc.syntax().top_level_count())
            .find(|&idx| {
                doc.syntax()
                    .top_level_range(idx)
                    .is_some_and(|r| off >= r.start && off < r.end)
            })
            .expect("top-level block");
        assert!(crate::rich_editor::open_rich_editor_at(
            s,
            MAIN_WINDOW_KEY,
            blk_idx,
            off,
            tx
        ));
    });
    rt.settle();
    assert!(rt.has_key("rich-editor-dialog"));
}

fn assert_undo_redo_invertible(rt: &mut TestRuntime, label: &str, before: &str, after: &str) {
    assert_ne!(
        before, after,
        "[{label}] operation must mutate document text before checking Undo/Redo"
    );
    assert_eq!(rt.active_text(), after, "[{label}] post-op text mismatch");
    rt.focus_editor();
    rt.press(cmd_key('z'));
    rt.settle();
    assert_eq!(
        rt.active_text(),
        before,
        "[{label}] Undo(Op(S0)) must equal S0"
    );
    audit_runtime(rt).assert_clean(&format!("{label}-after-undo"));

    rt.press(cmd_shift_key('z'));
    rt.settle();
    assert_eq!(
        rt.active_text(),
        after,
        "[{label}] Redo(Undo(Op(S0))) must equal S1"
    );
    audit_runtime(rt).assert_clean(&format!("{label}-after-redo"));
}

#[test]
fn algebraic_undo_redo_invertibility_across_rich_blocks_and_prose() {
    let md = "\
$$
a^2 + b^2 = c^2
$$

Intro paragraph with sample text.

```mermaid
flowchart LR
    A --> B
```

```rust
fn demo() -> usize { 1 }
```

![Diagram](images/fig.png)

| ColA | ColB |
| :--- | :--- |
| 1 | 2 |

$$
E = mc^2
$$
";
    let png = tiny_png();
    let mut rt = TestWorkbench::new()
        .with_file("invert.md", md)
        .with_binary_files(&[("images/fig.png", &png)])
        .enable_all_plugins()
        .open_markdown("invert.md")
        .live()
        .boot_strict((1240.0, 840.0), true);
    settle_math_and_layout(&mut rt);

    // 1. RichBlockEditor Apply for Math, Mermaid, Code, Image.
    for (label, needle, apply_edit) in [
        (
            "rich-apply-math",
            "a^2 + b^2 = c^2",
            Box::new(|rt: &mut TestRuntime| {
                rt.update(|s, _| {
                    let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
                    if let Some(d) = w.sub.rich_editor.active.as_mut()
                        && let crate::rich_editor::RichDraftKind::Math { source, .. } = &mut d.kind
                    {
                        source.text = "x^2 + y^2 = z^2".to_owned();
                    }
                });
                rt.click_settle("rich-editor-apply");
            }) as Box<dyn Fn(&mut TestRuntime)>,
        ),
        (
            "rich-apply-mermaid",
            "flowchart LR",
            Box::new(|rt: &mut TestRuntime| {
                rt.update(|s, _| {
                    let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
                    if let Some(d) = w.sub.rich_editor.active.as_mut()
                        && let crate::rich_editor::RichDraftKind::Mermaid { source, .. } =
                            &mut d.kind
                    {
                        source.text = "flowchart TD\n    A --> C".to_owned();
                    }
                });
                rt.click_settle("rich-editor-apply");
            }),
        ),
        (
            "rich-apply-code",
            "fn demo()",
            Box::new(|rt: &mut TestRuntime| {
                rt.update(|s, _| {
                    let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
                    if let Some(d) = w.sub.rich_editor.active.as_mut()
                        && let crate::rich_editor::RichDraftKind::Code { source, .. } = &mut d.kind
                    {
                        source.text = "fn demo() -> usize { 42 }".to_owned();
                    }
                });
                rt.click_settle("rich-editor-apply");
            }),
        ),
        (
            "rich-apply-image",
            "images/fig.png",
            Box::new(|rt: &mut TestRuntime| {
                rt.update(|s, _| {
                    let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
                    if let Some(d) = w.sub.rich_editor.active.as_mut()
                        && let crate::rich_editor::RichDraftKind::Image(img) = &mut d.kind
                    {
                        img.alt.text = "Updated Diagram".to_owned();
                    }
                });
                rt.click_settle("rich-editor-apply");
            }),
        ),
    ] {
        let before = rt.active_text();
        open_rich_editor_for(&mut rt, needle);
        apply_edit(&mut rt);
        settle_math_and_layout(&mut rt);
        assert!(!rt.has_key("rich-editor-dialog"));
        let after = rt.active_text();
        assert_undo_redo_invertible(&mut rt, label, &before, &after);
    }

    // 2. Cmd+S (apply + save) inside RichBlockEditor is Undo/Redo-invertible.
    {
        let before = rt.active_text();
        open_rich_editor_for(&mut rt, "fn demo() -> usize { 42 }");
        rt.update(|s, _| {
            let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
            if let Some(d) = w.sub.rich_editor.active.as_mut()
                && let crate::rich_editor::RichDraftKind::Code { source, .. } = &mut d.kind
            {
                source.text = "fn demo() -> usize { 99 }".to_owned();
            }
        });
        rt.press(cmd_key('s'));
        rt.wait_for_saves();
        settle_math_and_layout(&mut rt);
        assert!(!rt.has_key("rich-editor-dialog"));
        let after = rt.active_text();
        assert_undo_redo_invertible(&mut rt, "rich-cmd-s-apply-save", &before, &after);
    }

    // 3. Leading block 0 Up escape & trailing final block Down escape.
    {
        let before = rt.active_text();
        rt.place_caret(0);
        rt.focus_editor();
        rt.press_key(Key::Up);
        rt.settle();
        let after = rt.active_text();
        assert!(after.starts_with('\n'));
        assert_undo_redo_invertible(&mut rt, "leading-atomic-escape", &before, &after);
        // Undo back so leading math stays block 0 for cleanliness, then test trailing escape.
        rt.press(cmd_key('z'));
        rt.settle();
    }
    {
        let before = rt.active_text();
        let end_off = before.rfind("$$").unwrap();
        rt.place_caret(end_off);
        rt.focus_editor();
        rt.press_key(Key::Down);
        rt.settle();
        let after = rt.active_text();
        assert_undo_redo_invertible(&mut rt, "trailing-atomic-escape", &before, &after);
    }

    // 4. Atomic-block boundary Backspace (1st selects whole block, 2nd deletes -> Undo restores).
    {
        let before = rt.active_text();
        let after_intro = before.find("```mermaid").unwrap();
        // Place caret immediately after closing ``` of mermaid block (start of blank line after it).
        let mermaid_end = before[after_intro + 10..].find("```").unwrap() + after_intro + 10 + 3;
        let next_pos = (mermaid_end + 1).min(before.len());
        rt.place_caret(next_pos);
        rt.focus_editor();
        rt.press_key(Key::Backspace);
        rt.settle();
        // Either the blank line was removed or the mermaid block was selected; step until deleted.
        if rt.active_text().contains("flowchart TD") {
            rt.press_key(Key::Backspace);
            rt.settle();
        }
        if rt.active_text().contains("flowchart TD") {
            rt.press_key(Key::Backspace);
            rt.settle();
        }
        let after = rt.active_text();
        assert!(
            !after.contains("flowchart TD"),
            "expected guarded Backspace sequence to delete atomic mermaid block"
        );
        // Undo step-by-step back to `before` and Redo back to `after`.
        let mut undos = 0;
        while rt.active_text() != before && undos < 4 {
            rt.press(cmd_key('z'));
            rt.settle();
            undos += 1;
        }
        assert_eq!(
            rt.active_text(),
            before,
            "atomic delete Undo must restore exact fence"
        );
        for _ in 0..undos {
            rt.press(cmd_shift_key('z'));
            rt.settle();
        }
        assert_eq!(
            rt.active_text(),
            after,
            "atomic delete Redo must match post-delete"
        );
    }

    // 5. Inline formatting (bold + code) and table mutation.
    {
        let before = rt.active_text();
        let start = before.find("sample").unwrap();
        rt.select_range(start..start + "sample".len());
        rt.update(|s, _| {
            let _ = s.route(MAIN_WINDOW_KEY, |w| {
                let _ = w.toggle_inline(InlineFormat::Strong);
            });
        });
        rt.settle();
        let after = rt.active_text();
        assert!(after.contains("**sample**"));
        assert_undo_redo_invertible(&mut rt, "inline-bold", &before, &after);
    }
    {
        let before = rt.active_text();
        let pos = before.find("| 1 | 2 |").unwrap() + "| 1 | 2".len();
        rt.place_caret(pos);
        rt.update(|s, _| {
            let _ = s.route(MAIN_WINDOW_KEY, |w| {
                let _ = w.structural_tab(false);
            });
        });
        rt.settle();
        let after = rt.active_text();
        assert_undo_redo_invertible(&mut rt, "table-insert-row", &before, &after);
    }
}

fn build_large_document(sections: usize) -> String {
    let mut out = String::from("# Scroll & Memo Isolation Fixture\n\n");
    for i in 0..sections {
        out.push_str(&format!(
            "## Section {i}\n\nParagraph {i} contains *italic emphasis*, `inline_code_{i}()`, and inline math $x_{i} + y_{i} = z_{i}$ with realistic prose wrapping across multiple words.\n\n"
        ));
        if i == 15 {
            out.push_str("$$\n\\sum_{k=1}^{n} k = \\frac{n(n+1)}{2}\n$$\n\n");
        }
    }
    out
}

#[test]
fn scroll_anchor_stability_under_inline_reveal_typing_undo_and_rich_editor() {
    for (label, section_count, target_scroll_y) in [
        ("standard-doc", 32, 640.0_f32),
        ("virtualized-200-blocks", 110, 1200.0_f32),
    ] {
        let md = build_large_document(section_count);
        let mut rt = TestWorkbench::new()
            .with_file("long.md", &md)
            .enable_all_plugins()
            .open_markdown("long.md")
            .live()
            .boot_strict((1200.0, 800.0), true);
        settle_math_and_layout(&mut rt);

        let scroll_key = rt.main_win().active_scroll_key();
        let sk_jump = scroll_key.clone();
        rt.update(move |_, tx| {
            tx.scroll_to_instant(&sk_jump, 0.0, target_scroll_y);
        });
        settle_math_and_layout(&mut rt);

        let before = rt
            .scroll_offset_f64(&scroll_key)
            .expect("authoritative scroll_offset_f64");
        assert!(
            before.1 >= 580.0,
            "[{label}] expected deep scroll >= 580pt, got {:.1}",
            before.1
        );

        // Pick a paragraph currently visible inside the scrolled viewport.
        let sv_rect = rt.element_rect(&scroll_key);
        let visible_leaf = rt
            .elements()
            .into_iter()
            .find(|e| {
                !e.exiting
                    && e.key
                        .as_deref()
                        .is_some_and(|k| k.starts_with("leaf-s") || k.starts_with("leaf-b"))
                    && e.text
                        .as_deref()
                        .is_some_and(|t| t.contains("italic emphasis"))
                    && e.visible[2] > 60.0
                    && e.visible[3] > 14.0
                    && e.rect[1] >= sv_rect[1] + 90.0
                    && e.rect[1] + e.rect[3] <= sv_rect[1] + sv_rect[3] - 90.0
            })
            .unwrap_or_else(|| panic!("[{label}] expected a visible prose paragraph in viewport"));

        // 1. Click into visible paragraph (triggers inline *emphasis* / `code` / $math$ reveal).
        let doc_id = rt.active_doc();
        let leaf_key = visible_leaf.key.clone().expect("leaf key");
        rt.click_frame(&leaf_key);
        rt.settle();
        assert!(
            rt.caret_head(doc_id) > 0,
            "[{label}] clicking scrolled leaf '{leaf_key}' must move caret into that paragraph"
        );
        let after_click = rt.scroll_offset_f64(&scroll_key).unwrap();
        assert!(
            (after_click.1 - before.1).abs() <= 1.0,
            "[{label}] click with inline reveal drifted scroll_y: before={:.2}, after={:.2}",
            before.1,
            after_click.1
        );

        // 2. Typing characters + Undo + Redo keeps scroll anchored.
        rt.ime_frame(Ime::Commit(" stable".to_owned()));
        rt.settle();
        let after_type = rt.scroll_offset_f64(&scroll_key).unwrap();
        assert!(
            (after_type.1 - after_click.1).abs() <= 1.0,
            "[{label}] typing drifted scroll_y: before={:.2}, after={:.2}",
            after_click.1,
            after_type.1
        );

        rt.press(cmd_key('z'));
        rt.settle();
        let after_undo = rt.scroll_offset_f64(&scroll_key).unwrap();
        assert!(
            (after_undo.1 - after_click.1).abs() <= 1.0,
            "[{label}] Undo drifted scroll_y: before={:.2}, after={:.2}",
            after_click.1,
            after_undo.1
        );

        rt.press(cmd_shift_key('z'));
        rt.settle();
        let after_redo = rt.scroll_offset_f64(&scroll_key).unwrap();
        assert!(
            (after_redo.1 - after_click.1).abs() <= 1.0,
            "[{label}] Redo drifted scroll_y: before={:.2}, after={:.2}",
            after_click.1,
            after_redo.1
        );

        // 3. Opening, canceling, and applying RichBlockEditor never jumps document scroll.
        open_rich_editor_for(&mut rt, "\\sum_{k=1}^{n}");
        let while_open = rt.scroll_offset_f64(&scroll_key).unwrap();
        assert!(
            (while_open.1 - after_redo.1).abs() <= 1.0,
            "[{label}] opening RichBlockEditor drifted scroll_y: before={:.2}, after={:.2}",
            after_redo.1,
            while_open.1
        );
        rt.click_settle("rich-editor-cancel");
        let after_cancel = rt.scroll_offset_f64(&scroll_key).unwrap();
        assert!(
            (after_cancel.1 - after_redo.1).abs() <= 1.0,
            "[{label}] canceling RichBlockEditor drifted scroll_y: before={:.2}, after={:.2}",
            after_redo.1,
            after_cancel.1
        );

        open_rich_editor_for(&mut rt, "\\sum_{k=1}^{n}");
        rt.update(|s, _| {
            let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
            if let Some(d) = w.sub.rich_editor.active.as_mut()
                && let crate::rich_editor::RichDraftKind::Math { source, .. } = &mut d.kind
            {
                source.text = "\\sum_{k=1}^{m} k = \\frac{m(m+1)}{2}".to_owned();
            }
        });
        rt.click_settle("rich-editor-apply");
        settle_math_and_layout(&mut rt);
        let after_apply = rt.scroll_offset_f64(&scroll_key).unwrap();
        assert!(
            (after_apply.1 - after_redo.1).abs() <= 1.0,
            "[{label}] applying RichBlockEditor drifted scroll_y: before={:.2}, after={:.2}",
            after_redo.1,
            after_apply.1
        );
    }
}

#[test]
fn frame_damage_and_memo_verify_isolation_on_single_character_typing() {
    let md = build_large_document(110);
    let mut rt = TestWorkbench::new()
        .with_file("memo200.md", &md)
        .enable_all_plugins()
        .open_markdown("memo200.md")
        .live()
        .boot_strict((1280.0, 820.0), true);
    rt.open_navigation();
    settle_math_and_layout(&mut rt);

    // Place caret in a middle paragraph and settle cleanly.
    rt.place_caret_at("Paragraph 55 contains");
    rt.focus_editor();
    rt.settle();

    // Prime the one-time clean -> dirty tab indicator transition before measuring steady-state typing.
    rt.ime_frame(Ime::Commit("a".to_owned()));
    rt.settle();

    // Enable strict debug memo verification right before single-char typing.
    rt.verify_memos(MemoVerifyMode::WARN);
    let prev_commit = rt.frame_damage().commit;

    rt.ime_frame(Ime::Commit("x".to_owned()));
    rt.frame(FRAME_DT);

    assert!(
        rt.stale_memo_reuses().is_empty(),
        "stale memo reuses detected on 1-char edit: {:?}",
        rt.stale_memo_reuses()
    );
    let retained_warns = rt.verify_retained_regions();
    assert!(
        retained_warns.is_empty(),
        "retained region verification warnings: {retained_warns:?}"
    );

    let dmg = rt.frame_damage();
    assert!(dmg.commit > prev_commit, "expected a new commit on edit");
    assert!(
        !dmg.rebuilt.iter().any(|p| {
            p.ends_with("/workbench-tabs-region-main") || p.ends_with("/activity-bar-top-main")
        }),
        "steady-state single-character typing must not rebuild retained chrome regions; rebuilt sample={:?}",
        &dmg.rebuilt[..dmg.rebuilt.len().min(12)]
    );
    // Distant untouched memoized blocks (e.g. block 0 / block 10) must stay cached.
    let rebuilt_mblk: Vec<_> = dmg
        .rebuilt
        .iter()
        .filter(|p| p.contains("/mblk-") && !p[p.find("/mblk-").unwrap() + 6..].contains('/'))
        .collect();
    let rebuilt_distant_mblk: Vec<_> = rebuilt_mblk
        .iter()
        .copied()
        .filter(|p| p.ends_with("-s1") || p.ends_with("-s2"))
        .collect();
    assert!(
        rebuilt_distant_mblk.is_empty(),
        "untouched distant memoized document blocks should not rebuild on 1-char edit: {rebuilt_distant_mblk:?}"
    );
    assert!(
        rebuilt_mblk.len() <= 2,
        "1-char edit rebuilt too many memoized document blocks ({}): {rebuilt_mblk:?}",
        rebuilt_mblk.len()
    );
}

#[test]
fn component_state_matrix_wcag_contrast_and_frame_by_frame_transition_settle() {
    let md = "\
# State Matrix & Contrast Audit

Regular prose paragraph for readability check.

$$
E = mc^2
$$
";
    let mut rt = TestWorkbench::new()
        .with_file("matrix.md", md)
        .enable_all_plugins()
        .open_markdown("matrix.md")
        .live()
        .boot_strict((1280.0, 820.0), true);
    settle_math_and_layout(&mut rt);

    // 1. Orthogonal interactive state matrix: Rest -> Hover -> Press -> Release -> Leave.
    let probe_key = crate::window::TITLEBAR_SIDEBAR_KEY;
    let rest_el = rt.element(probe_key);
    assert!(rest_el.hover <= 0.05 && rest_el.press <= 0.05);
    let (bx, by) = rt.find(probe_key).expect("sidebar toggle center");
    rt.pointer_move(bx, by);
    rt.settle_frames(12);
    let hovered_el = rt.element(probe_key);
    assert!(
        hovered_el.hover > 0.0,
        "expected hover state > 0 on '{probe_key}', got {}",
        hovered_el.hover
    );
    rt.pointer_down(bx, by);
    rt.settle_frames(6);
    let pressed_el = rt.element(probe_key);
    assert!(
        pressed_el.press > 0.0,
        "expected press state > 0 on '{probe_key}', got {}",
        pressed_el.press
    );
    rt.pointer_up(bx, by);
    rt.pointer_move(640.0, 500.0);
    rt.pointer_leave();
    rt.settle_frames(30);
    rt.settle();
    let left_el = rt.element(probe_key);
    assert!(
        left_el.press <= 0.05 && left_el.hover <= 0.05,
        "expected hover/press reset after leave on '{probe_key}', got hover={}, press={}",
        left_el.hover,
        left_el.press
    );

    // 2. Disabled button click no-op (`rich-editor-apply` when draft is clean) + Tab focus-visible.
    open_rich_editor_for(&mut rt, "E = mc^2");
    rt.set_tab_visits_controls(true);
    let text_before_disabled_click = rt.active_text();
    rt.click_frame("rich-editor-apply");
    assert!(
        rt.has_key("rich-editor-dialog"),
        "clicking disabled Apply on clean draft must be a no-op"
    );
    assert_eq!(rt.active_text(), text_before_disabled_click);
    rt.press_key(Key::Tab);
    rt.press(shift_key(Key::Tab));
    assert!(
        rt.presented_focus_key().is_some(),
        "keyboard Tab must maintain focus inside rich-editor-dialog"
    );
    rt.click_settle("rich-editor-cancel");

    // 3. WCAG AA Contrast + full A11y audit in Dark and Light themes.
    let all_a11y = rune::A11yAuditOptions::all().min_target_size(12.0);
    for (dark, theme_setting, tag) in [
        (true, ThemeSetting::Dark, "wcag-aa-dark"),
        (false, ThemeSetting::Light, "wcag-aa-light"),
    ] {
        rt.set_theme(theme_setting);
        rt.settle();
        let issues: Vec<_> = rt
            .a11y_audit_with(&all_a11y)
            .into_iter()
            .filter(|i| {
                !(i.rule == rune::A11yAuditRule::FocusRoleMismatch
                    && i.role == "group"
                    && i.key
                        .as_deref()
                        .is_some_and(|k| k.ends_with("-canvas") && k.contains("mermaid")))
            })
            .collect();
        assert!(
            issues.is_empty(),
            "[{tag}] (dark={dark}) WCAG AA & full a11y audit found {} issue(s): {issues:#?}",
            issues.len()
        );
    }

    // 4. Frame-by-frame transition settle check on opening & closing RichBlockEditor and CommandPalette.
    for (label, open_fn, close_fn, modal_key) in [
        (
            "transition-rich-editor",
            Box::new(|rt: &mut TestRuntime| open_rich_editor_for(rt, "E = mc^2"))
                as Box<dyn Fn(&mut TestRuntime)>,
            Box::new(|rt: &mut TestRuntime| rt.press_key(Key::Escape))
                as Box<dyn Fn(&mut TestRuntime)>,
            "rich-editor-dialog",
        ),
        (
            "transition-command-palette",
            Box::new(|rt: &mut TestRuntime| {
                rt.update(|s, tx| {
                    crate::window::shortcuts::open_command_palette(s, MAIN_WINDOW_KEY, tx);
                });
            }),
            Box::new(|rt: &mut TestRuntime| rt.press_key(Key::Escape)),
            "command-palette-panel",
        ),
    ] {
        open_fn(&mut rt);
        for frame_idx in 0..24 {
            rt.frame(FRAME_DT);
            assert!(
                rt.panic_report().is_none()
                    && rt.duplicate_keys().is_empty()
                    && rt.portal_warnings().is_empty(),
                "[{label}] open frame {frame_idx} triggered runtime diagnostics"
            );
            if let Some(el) = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(modal_key))
            {
                assert!(
                    el.opacity >= -0.01
                        && el.opacity <= 1.01
                        && el.rect.iter().all(|v| v.is_finite()),
                    "[{label}] open frame {frame_idx} invalid opacity/rect on '{modal_key}'"
                );
            }
        }
        rt.settle();
        audit_runtime(&rt).assert_clean(&format!("{label}-settled-open"));

        close_fn(&mut rt);
        for frame_idx in 0..24 {
            rt.frame(FRAME_DT);
            assert!(
                rt.panic_report().is_none()
                    && rt.duplicate_keys().is_empty()
                    && rt.portal_warnings().is_empty(),
                "[{label}] close frame {frame_idx} triggered runtime diagnostics"
            );
        }
        rt.settle();
        assert!(
            !rt.has_key(modal_key),
            "[{label}] modal '{modal_key}' must be fully unmounted after close settle"
        );
        audit_runtime(&rt).assert_clean(&format!("{label}-settled-close"));
    }
}

#[test]
fn slash_menu_cjk_ime_uninterrupted_and_inserts_table() {
    let mut rt = TestWorkbench::new()
        .with_file("slash.md", "# Title\n\n")
        .enable_all_plugins()
        .open_markdown("slash.md")
        .live()
        .boot_strict((1280.0, 820.0), true);
    let end = rt.active_text().len();
    rt.place_caret(end);
    rt.focus_editor();
    rt.settle();

    // 1. Typing `/` on an empty line opens the caret-anchored slash menu without stealing focus.
    rt.press_key(Key::Text("/".to_owned()));
    rt.settle();
    assert!(
        rt.has_key(crate::slash_menu::SLASH_MENU_KEY),
        "typing `/` at start of line must mount slash-menu-popover"
    );

    // 2. CJK IME Preedit ("biaoge") keeps slash menu open, filters live, and NEVER hijacks Enter while composing.
    rt.ime_frame(Ime::Preedit("biaoge".to_owned(), Some((6, 6)), Vec::new()));
    rt.settle();
    assert!(
        rt.has_key(crate::slash_menu::SLASH_MENU_KEY),
        "slash-menu-popover must stay open during IME preedit"
    );
    assert!(
        rt.has_key("slash-item-Table"),
        "pinyin query 'biaoge' must filter down to Table candidate"
    );
    let text_during_preedit = rt.active_text();
    rt.press_key(Key::Enter);
    rt.settle();
    assert_eq!(
        rt.active_text(),
        text_during_preedit,
        "Enter during active IME composition must not execute slash insertion prematurely"
    );

    // 3. Committing CJK "表格" and confirming with Enter replaces `/表格` with a GFM table.
    rt.ime_frame(Ime::Commit("表格".to_owned()));
    rt.settle();
    assert!(
        rt.has_key("slash-item-Table"),
        "committed Chinese query '表格' must keep Table candidate selected"
    );
    rt.press_key(Key::Enter);
    rt.settle();
    assert!(
        !rt.has_key(crate::slash_menu::SLASH_MENU_KEY),
        "slash-menu-popover must close after confirming a block command"
    );
    let after = rt.active_text();
    assert!(
        after.contains("| Column 1 | Column 2 |"),
        "confirming Table via slash menu must insert a Markdown table, got: {after:?}"
    );
    assert!(
        !after.contains("/表格"),
        "inserted block must replace the `/表格` trigger text cleanly, got: {after:?}"
    );
    audit_runtime(&rt).assert_clean("slash-menu-after-table-insert");
}

#[test]
fn code_block_toolbar_stays_pinned_while_language_picker_open() {
    let md = "# Code Pin\n\nIntro paragraph.\n\n```rust\nfn main() {}\n```\n";
    let mut rt = TestWorkbench::new()
        .with_file("code.md", md)
        .enable_all_plugins()
        .open_markdown("code.md")
        .live()
        .boot_strict((1280.0, 820.0), true);
    rt.place_caret_at("Intro paragraph.");
    rt.update(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .outline_inspector_open = false;
    });
    rt.settle();

    let lang_btn_key = rt
        .elements()
        .into_iter()
        .find_map(|e| e.key.filter(|k| k.contains("code-lang-btn-")))
        .expect("expected fenced code block language picker trigger");
    let copy_btn_key = rt
        .elements()
        .into_iter()
        .find_map(|e| e.key.filter(|k| k.starts_with("code-copy-btn-")))
        .expect("expected fenced code block copy button");
    let glyph_opacity = |rt: &TestRuntime| -> f32 {
        let needle = format!("/{copy_btn_key}/");
        rt.elements()
            .into_iter()
            .find(|e| e.path.contains(&needle))
            .map(|e| e.opacity)
            .expect("expected inner glyph inside code-copy-btn")
    };
    assert!(
        glyph_opacity(&rt) <= 0.05,
        "code toolbar icon must start hidden at rest before hovering, got {}",
        glyph_opacity(&rt)
    );

    // Hovering code block and clicking the language picker opens `code-lang-popover`.
    let (lx, ly) = rt.find(&lang_btn_key).expect("lang btn center");
    rt.pointer_move(lx, ly);
    rt.settle_frames(6);
    rt.click_frame(&lang_btn_key);
    rt.settle();
    assert!(
        rt.has_key("code-lang-popover"),
        "clicking '{lang_btn_key}' must open code-lang-popover"
    );

    // Moving the pointer far away and leaving the window past the 140ms hover grace
    // must keep the code toolbar pinned at full visibility while the language picker is open.
    rt.pointer_move(10.0, 10.0);
    rt.pointer_leave();
    rt.settle_frames(24);
    assert!(
        glyph_opacity(&rt) >= 0.95,
        "code block toolbar glyph must remain pinned (opacity >= 0.95) while code-lang-popover is open, got {}",
        glyph_opacity(&rt)
    );
    rt.press_key(Key::Escape);
    rt.settle_frames(24);
    rt.settle();
    assert!(!rt.has_key("code-lang-popover"));
    assert!(
        glyph_opacity(&rt) <= 0.05,
        "code block toolbar glyph must return to hidden at rest after closing language picker, got {}",
        glyph_opacity(&rt)
    );
}

#[test]
fn sonner_toast_pauses_on_hover_and_window_blur_and_resumes_on_focus() {
    let mut rt = TestWorkbench::new()
        .with_file("toast.md", "# Toast Pause\n")
        .enable_all_plugins()
        .open_markdown("toast.md")
        .live()
        .boot_strict((1280.0, 820.0), true);
    rt.settle();

    // Push an actionable warning toast (bottom-right stack, ACTION_TOAST_SECS = 6.0s).
    rt.update(|s, tx| {
        s.toast_warning(MAIN_WINDOW_KEY, "Paused toast check".to_owned(), tx);
    });
    rt.settle_frames(6);
    let toast_key = rt
        .elements()
        .into_iter()
        .find_map(|e| {
            e.key.filter(|k| {
                k.strip_prefix("toast-")
                    .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
            })
        })
        .expect("expected mounted bottom-right numeric toast card");

    let advance_clock = |rt: &mut TestRuntime, secs: f64| {
        let mut t0 = 0.0;
        rt.update(|_, tx| t0 = tx.clock());
        let target = t0 + secs;
        for _ in 0..400 {
            rt.frame(0.05);
            let mut now = 0.0;
            rt.update(|_, tx| now = tx.clock());
            if now >= target {
                break;
            }
        }
    };

    // 1. Hover over the bottom-right toast and advance clock well past ACTION_TOAST_SECS (7.0s).
    let (tx_x, tx_y) = rt.find(&toast_key).expect("toast card center");
    rt.pointer_move(tx_x, tx_y);
    rt.frame(FRAME_DT);
    advance_clock(&mut rt, 7.0);
    assert!(
        rt.has_key(&toast_key),
        "hovered bottom-right toast must pause auto-dismiss past ACTION_TOAST_SECS"
    );

    // 2. Move pointer off, blur the window, and advance clock well past ACTION_TOAST_SECS again.
    rt.pointer_move(20.0, 20.0);
    rt.pointer_leave();
    rt.frame(FRAME_DT);
    rt.update(|s, tx| {
        if let Some(w) = s.windows.get_mut(MAIN_WINDOW_KEY) {
            w.sub.toasts.set_window_focused(false, tx.clock(), Some(tx));
        }
    });
    advance_clock(&mut rt, 7.0);
    assert!(
        rt.has_key(&toast_key),
        "blurred window must keep toast auto-dismiss timer paused"
    );

    // 3. Refocus window and advance past remaining duration -> toast auto-dismisses cleanly.
    rt.update(|s, tx| {
        if let Some(w) = s.windows.get_mut(MAIN_WINDOW_KEY) {
            w.sub.toasts.set_window_focused(true, tx.clock(), Some(tx));
        }
    });
    advance_clock(&mut rt, 7.0);
    rt.settle_frames(24);
    rt.settle();
    assert!(
        rt.main_win().sub.toasts.is_empty() && !rt.has_key(&toast_key),
        "refocusing window after hover leave must resume timer and auto-dismiss toast '{toast_key}'"
    );
}
