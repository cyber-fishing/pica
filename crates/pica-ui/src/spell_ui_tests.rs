//! Desktop UI integration, IME isolation, Undo consistency, user dictionary
//! persistence, and bilingual light/dark `layout_audit` tests for Issue `#503`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use pica_buffer::BufferOffset;
use pica_settings::{Language, SpellCheckLevel, ThemeSetting};
use pica_workbench::{SpellDiagKind, UserDictionary};
use rune::Ime;

use crate::layout_audit::{audit_runtime, settle_math_and_layout};
use crate::settings_sections::SettingsSection;
use crate::spell_host::{SpellHost, apply_input_spellcheck_skip};
use crate::state::{MAIN_WINDOW_KEY, WindowHost as _};
use crate::test_support::{TestRuntime, TestWorkbench};

const SPELL_TEST_DOC: &str = "\
---
title: teh frontmatter
---

This paragraph has a apple and teh recieve error.

```rust
fn teh_recieve_code() {}
```

Math $teh + recieve$ and https://example.com/teh stay silent.

这是一个中文段落，包含 teh 和 recieve 术语，不应出现拼写波浪线。
";

fn poll_workbench(rt: &mut TestRuntime) {
    rt.update(|s, tx| {
        crate::workbench_host::poll_all(s, MAIN_WINDOW_KEY, tx.clock(), tx);
    });
    rt.step();
}

fn enable_spell_level(rt: &mut TestRuntime, level: SpellCheckLevel) {
    rt.update(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub.spell.set_debounce_override(Duration::from_millis(5));
        w.settings_panel.set_spell_check_level(level);
    });
    rt.step();
}

fn wait_for_spell_diagnostics(rt: &mut TestRuntime) -> Vec<pica_workbench::SpellDiagnostic> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        poll_workbench(rt);
        let ready = rt.state.with_window(MAIN_WINDOW_KEY, |w| {
            let doc_id = w.active_document_id().unwrap();
            let rev = rt.state.workspace.document(doc_id).unwrap().revision();
            w.sub
                .spell
                .has_offline_diagnostics_for_doc(doc_id, rev)
                .then(|| w.sub.spell.diagnostics_for_doc(doc_id, rev).to_vec())
        });
        if let Some(Some(list)) = ready {
            return list;
        }
        std::thread::sleep(Duration::from_millis(12));
    }
    panic!("timed out waiting for background spell/grammar worker diagnostics");
}

#[test]
fn spell_off_default_spawns_zero_worker_and_zero_squiggles() {
    let mut rt = TestWorkbench::new()
        .with_file("note.md", SPELL_TEST_DOC)
        .open_markdown("note.md")
        .boot_view((1100.0, 720.0), true);
    poll_workbench(&mut rt);

    let (level, running, diag_count) = rt
        .state
        .with_window(MAIN_WINDOW_KEY, |w| {
            let doc_id = w.active_document_id().unwrap();
            let rev = rt.state.workspace.document(doc_id).unwrap().revision();
            (
                w.settings_panel.applied_settings().editor.spell_check,
                w.sub.spell.is_worker_running(),
                w.sub.spell.diagnostics_for_doc(doc_id, rev).len(),
            )
        })
        .unwrap();
    assert_eq!(level, SpellCheckLevel::Off);
    assert!(!running, "Off mode must not spawn background spell worker");
    assert_eq!(diag_count, 0);
}

#[test]
fn quickfix_replacement_updates_rope_keeps_cursor_and_undoes_cleanly() {
    let mut rt = TestWorkbench::new()
        .with_file("note.md", SPELL_TEST_DOC)
        .open_markdown("note.md")
        .boot_view((1100.0, 720.0), true);

    enable_spell_level(&mut rt, SpellCheckLevel::SystemAndGrammar);
    let diags = wait_for_spell_diagnostics(&mut rt);
    let recieve = diags
        .iter()
        .find(|d| d.matched_text == "recieve")
        .expect("expected spelling diagnostic for recieve");
    assert_eq!(recieve.kind, SpellDiagKind::Spelling);
    assert_eq!(
        recieve.suggestions.first().map(String::as_str),
        Some("receive")
    );
    let target_offset = BufferOffset::new(recieve.range.start + 1);
    let block_index = recieve.block_index;

    // Open the QuickFix popover on `recieve` and verify zero backdrop_blur.
    rt.update(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        let doc_id = w.active_document_id().unwrap();
        let pane_id = w.active_pane_id(doc_id).unwrap();
        let rev = s.workspace.document(doc_id).unwrap().revision();
        let sid = w
            .virtual_height_table
            .borrow()
            .stable_id(doc_id, block_index);
        let anchor = crate::document::stable_leaf_key(sid, 0);
        assert!(
            w.sub
                .spell
                .open_popover_at(doc_id, pane_id, rev, target_offset, anchor)
        );
    });
    rt.step();

    assert!(rt.has_key("spell-quickfix-popover-card"));
    assert!(rt.has_key("spell-quickfix-suggestion-0"));
    let blur_count = rt
        .elements()
        .iter()
        .filter(|e| e.backdrop_blur > 0.0)
        .count();
    assert_eq!(
        blur_count, 0,
        "QuickFix popover must never use backdrop_blur"
    );

    // Click the top suggestion (`receive`) and confirm Rope updated & popover closed.
    rt.click_frame("spell-quickfix-suggestion-0");
    assert!(!rt.has_key("spell-quickfix-popover-card"));
    let text_after = rt.active_text();
    assert!(text_after.contains("teh receive error."));
    assert!(!text_after.contains("teh recieve error."));

    // Mod+Z Undo restores `recieve` cleanly via TransactionOrigin::User.
    rt.update(|s, _| {
        let undone = s.route(MAIN_WINDOW_KEY, |w| w.undo()).unwrap_or(false);
        assert!(undone, "expected QuickFix transaction to be undoable");
    });
    rt.step();
    assert_eq!(rt.active_text(), SPELL_TEST_DOC);
}

#[test]
fn ime_composition_freezes_spell_checks_and_suppresses_squiggles() {
    let mut rt = TestWorkbench::new()
        .with_file("note.md", SPELL_TEST_DOC)
        .open_markdown("note.md")
        .boot((1100.0, 720.0), true);
    enable_spell_level(&mut rt, SpellCheckLevel::SystemAndGrammar);
    let diags = wait_for_spell_diagnostics(&mut rt);
    let diag = diags
        .iter()
        .find(|d| d.matched_text == "teh")
        .unwrap()
        .clone();

    // Open popover, then activate IME preedit: popover closes and checks freeze.
    rt.update(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        let doc_id = w.active_document_id().unwrap();
        let pane_id = w.active_pane_id(doc_id).unwrap();
        let rev = s.workspace.document(doc_id).unwrap().revision();
        let sid = w
            .virtual_height_table
            .borrow()
            .stable_id(doc_id, diag.block_index);
        assert!(w.sub.spell.open_popover_at(
            doc_id,
            pane_id,
            rev,
            BufferOffset::new(diag.range.start),
            crate::document::stable_leaf_key(sid, 0),
        ));
    });
    rt.step();
    assert!(rt.has_key("spell-quickfix-popover-card"));

    rt.ime_frame(Ime::Preedit("中文".to_owned(), Some((0, 6)), Vec::new()));
    let composing = rt
        .state
        .with_window(MAIN_WINDOW_KEY, |w| w.composition_doc().is_some())
        .unwrap_or(false);
    assert!(composing, "expected active IME composition state");
    poll_workbench(&mut rt);
    assert!(
        !rt.has_key("spell-quickfix-popover-card"),
        "IME preedit must close spell popover and freeze checks"
    );

    // Cancel IME composition and verify spell checking resumes cleanly.
    rt.ime_frame(Ime::Preedit(String::new(), None, Vec::new()));
    let resumed = wait_for_spell_diagnostics(&mut rt);
    assert!(!resumed.is_empty());
}

#[test]
fn ignore_once_add_to_dictionary_and_turn_off_lifecycle() {
    let dict_dir = tempfile::tempdir().unwrap();
    let dict_path = dict_dir.path().join("user-dictionary.txt");

    let mut rt = TestWorkbench::new()
        .with_file(
            "note.md",
            "This prose uses zorpword and quuxword for testing.\n",
        )
        .open_markdown("note.md")
        .boot_view((1100.0, 720.0), true);

    rt.update(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub.spell = SpellHost::with_user_dictionary(UserDictionary::load(&dict_path), true);
        w.sub.spell.set_debounce_override(Duration::from_millis(5));
        w.settings_panel
            .set_spell_check_level(SpellCheckLevel::SystemAndGrammar);
    });
    rt.step();

    let diags = wait_for_spell_diagnostics(&mut rt);
    let zorp = diags
        .iter()
        .find(|d| d.matched_text == "zorpword")
        .unwrap()
        .clone();
    let quux = diags
        .iter()
        .find(|d| d.matched_text == "quuxword")
        .unwrap()
        .clone();

    // 1. "Ignore once" clears `zorpword` without persisting to disk.
    rt.update(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        let doc_id = w.active_document_id().unwrap();
        let pane_id = w.active_pane_id(doc_id).unwrap();
        let rev = s.workspace.document(doc_id).unwrap().revision();
        let sid = w
            .virtual_height_table
            .borrow()
            .stable_id(doc_id, zorp.block_index);
        w.sub.spell.open_popover_at(
            doc_id,
            pane_id,
            rev,
            BufferOffset::new(zorp.range.start),
            crate::document::stable_leaf_key(sid, 0),
        );
    });
    rt.step();
    rt.click_frame("spell-quickfix-ignore");
    assert!(!UserDictionary::load(&dict_path).contains("zorpword"));

    // 2. "Add to dictionary" persists `quuxword` atomically and clears all diagnostics.
    rt.update(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        let doc_id = w.active_document_id().unwrap();
        let pane_id = w.active_pane_id(doc_id).unwrap();
        let rev = s.workspace.document(doc_id).unwrap().revision();
        let sid = w
            .virtual_height_table
            .borrow()
            .stable_id(doc_id, quux.block_index);
        w.sub.spell.open_popover_at(
            doc_id,
            pane_id,
            rev,
            BufferOffset::new(quux.range.start),
            crate::document::stable_leaf_key(sid, 0),
        );
    });
    rt.step();
    rt.click_frame("spell-quickfix-add-dict");
    assert!(
        UserDictionary::load(&dict_path).contains("quuxword"),
        "Add to dictionary must persist atomically to user-dictionary.txt"
    );

    let remaining = rt
        .state
        .with_window(MAIN_WINDOW_KEY, |w| {
            let doc_id = w.active_document_id().unwrap();
            let rev = rt.state.workspace.document(doc_id).unwrap().revision();
            w.sub.spell.diagnostics_for_doc(doc_id, rev).len()
        })
        .unwrap();
    assert_eq!(remaining, 0);

    // 3. Switching back to Off shuts down the worker cleanly with zero residual overhead.
    enable_spell_level(&mut rt, SpellCheckLevel::Off);
    poll_workbench(&mut rt);
    let running = rt
        .state
        .with_window(MAIN_WINDOW_KEY, |w| w.sub.spell.is_worker_running())
        .unwrap();
    assert!(!running);
}

#[test]
fn rune_input_spellcheck_skip_helper_compiles_and_applies_without_hunspell() {
    let edit = rune::TextEdit::new("check wrnog `code_ident`");
    let field = rune::text_input(&edit, rune::TextStyle::new(14.0, 400.0));
    let _styled =
        apply_input_spellcheck_skip(field, SpellCheckLevel::SystemOnly, std::iter::once(12..24));
}

#[test]
fn editor_settings_and_quickfix_pass_bilingual_light_dark_layout_audit() {
    let mut rt = TestWorkbench::new()
        .with_file("note.md", SPELL_TEST_DOC)
        .open_markdown("note.md")
        .boot_view((1180.0, 760.0), true);

    enable_spell_level(&mut rt, SpellCheckLevel::SystemAndGrammar);
    let diags = wait_for_spell_diagnostics(&mut rt);
    let diag = diags
        .iter()
        .find(|d| d.matched_text == "recieve")
        .unwrap()
        .clone();

    // Seed custom dictionary words so chip wrapping is also audited.
    rt.update(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        let _ = w.sub.spell.add_user_word("picaeditor");
        let _ = w.sub.spell.add_user_word("ratexmath");
        let _ = w.sub.spell.add_user_word("runekit");
    });

    for (lang, theme_setting) in [
        (Language::English, ThemeSetting::Light),
        (Language::English, ThemeSetting::Dark),
        (Language::SimplifiedChinese, ThemeSetting::Light),
        (Language::SimplifiedChinese, ThemeSetting::Dark),
    ] {
        // 1. Audit Settings -> Editor section.
        rt.update(|s, _| {
            let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
            w.settings_panel.set_language(lang);
            w.settings_panel.set_theme(theme_setting);
            s.app.locale.apply(lang);
            w.settings_panel.set_open(true);
            w.sub.active_surface = crate::workbench_host::ActiveSurface::Settings;
            w.settings_panel.set_active_section(SettingsSection::Editor);
        });
        poll_workbench(&mut rt);
        settle_math_and_layout(&mut rt);
        assert!(rt.has_key("settings-spell-check-group"));
        assert!(rt.has_key("settings-spell-dictionary"));
        let report = audit_runtime(&rt);
        assert!(
            report.violations.is_empty(),
            "Settings->Editor layout_audit failed for ({lang:?}, {theme_setting:?}): {:#?}",
            report.violations
        );

        // 2. Audit open Spell QuickFix popover in the document view.
        rt.update(|s, _| {
            let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
            w.settings_panel.set_open(false);
            w.sub.active_surface = crate::workbench_host::ActiveSurface::Document;
            let doc_id = w.active_document_id().unwrap();
            let pane_id = w.active_pane_id(doc_id).unwrap();
            let rev = s.workspace.document(doc_id).unwrap().revision();
            assert!(w.sub.spell.open_popover_at(
                doc_id,
                pane_id,
                rev,
                BufferOffset::new(diag.range.start),
                crate::document::indexed_leaf_key(diag.block_index, 0),
            ));
        });
        settle_math_and_layout(&mut rt);
        assert!(rt.has_key("spell-quickfix-popover-card"));
        let pop_report = audit_runtime(&rt);
        assert!(
            pop_report.violations.is_empty(),
            "Spell QuickFix layout_audit failed for ({lang:?}, {theme_setting:?}): {:#?}",
            pop_report.violations
        );
    }
}
