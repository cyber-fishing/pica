//! User key bindings (#139): live application, persistence, conflicts and the
//! settings page that records them.

#![allow(
    clippy::expect_used,
    reason = "integration test crates do not inherit the lib test allowances"
)]

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use gpui::{
    Action as _, App, AppContext as _, Entity, KeyBinding, Keystroke, TestAppContext,
    VisualTestContext,
};
use gpui_kit::test::TestWindowExt as _;
use pica_settings::KeybindingsStore;
use pica_ui::action_registry::{
    ActionDescriptor, ActionSurface, ActionTarget, EXPORT_DOCUMENT_ID, INSERT_MEDIA_ID,
    OPEN_SETTINGS_ID, registry,
};
use pica_ui::keybindings::{AssignError, Chord, Conflict, KeybindingsManager};
use pica_ui::keymap::{CURRENT_PLATFORM, ExportDocument, Minimize, OpenSettings};
use pica_ui::settings::SettingsSection;
use pica_ui::{SettingsManager, SettingsPanel, WorkbenchView};

const FOREIGN_CHORD: &str = "ctrl-alt-9";

fn descriptor(id: &str) -> &'static ActionDescriptor {
    registry().descriptor(id).expect("registered action")
}

fn chord(text: &str) -> Chord {
    Chord::parse(text, CURRENT_PLATFORM).expect("valid chord")
}

/// A debug selector that lives as long as the test process.
fn selector(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

/// The chord text of the Save binding, which is built in and cannot move.
fn save_chord() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-s"
    } else {
        "ctrl-s"
    }
}

fn install(path: &Path, cx: &mut App) {
    pica_ui::components::init(cx);
    cx.bind_keys([KeyBinding::new(FOREIGN_CHORD, Minimize, None)]);
    KeybindingsManager::install(KeybindingsStore::load(path), cx);
    pica_ui::keymap::install(cx);
    pica_ui::i18n::assume_system_languages(&["en"], cx);
    SettingsManager::ensure(cx).update(cx, |manager, cx| {
        let mut settings = manager.settings().clone();
        settings.plugins.set_enabled("document_export", true);
        manager.save(settings, cx).expect("enable document export");
    });
}

/// Every chord the live keymap binds to `export`, as normalised text.
fn live_chords(cx: &App) -> Vec<String> {
    cx.key_bindings()
        .borrow()
        .bindings_for_action(&ExportDocument)
        .map(|binding| {
            binding
                .keystrokes()
                .iter()
                .map(|stroke| stroke.inner().unparse(gpui::OperatingSystem::Mac))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

fn palette_shortcut(id: &str, cx: &App) -> Option<String> {
    registry()
        .resolve(id, ActionSurface::CommandPalette, &ActionTarget::NoDocument)
        .expect("palette action")
        .current_shortcut(cx)
}

fn stored(path: &Path) -> Vec<(String, String)> {
    KeybindingsStore::load(path)
        .entries()
        .iter()
        .map(|(id, chord)| (id.clone(), chord.clone()))
        .collect()
}

fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items
        .iter()
        .map(|(id, chord)| ((*id).to_owned(), (*chord).to_owned()))
        .collect()
}

#[gpui::test]
fn a_rebinding_applies_live_persists_and_keeps_foreign_bindings(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("keybindings.toml");
    cx.update(|cx| install(&path, cx));
    cx.update(|cx| {
        let default = KeybindingsManager::global(cx)
            .default_chord(descriptor(EXPORT_DOCUMENT_ID))
            .expect("export has a default");
        assert_eq!(
            palette_shortcut(EXPORT_DOCUMENT_ID, cx),
            Some(default.label())
        );
        KeybindingsManager::assign(
            descriptor(EXPORT_DOCUMENT_ID),
            &chord("alt-shift-x"),
            false,
            cx,
        )
        .expect("free chord");
        assert_eq!(live_chords(cx), ["alt-shift-x"]);
        let pressed = Keystroke::parse("alt-shift-x").expect("keystroke");
        assert!(
            cx.all_bindings_for_input(&[pressed])
                .iter()
                .any(|binding| binding.action().name() == ExportDocument.name()),
            "the new chord reaches the action without a restart"
        );
        assert_eq!(
            palette_shortcut(EXPORT_DOCUMENT_ID, cx).as_deref(),
            Some("Alt+Shift+X")
        );
        let foreign = Keystroke::parse(FOREIGN_CHORD).expect("keystroke");
        assert!(
            cx.all_bindings_for_input(&[foreign])
                .iter()
                .any(|binding| binding.action().name() == Minimize.name()),
            "bindings owned by other libraries survive a rebuild"
        );
    });
    assert_eq!(stored(&path), pairs(&[(EXPORT_DOCUMENT_ID, "alt-shift-x")]));

    cx.update(|cx| {
        KeybindingsManager::reset(descriptor(EXPORT_DOCUMENT_ID), cx).expect("reset");
        let default = KeybindingsManager::global(cx)
            .default_chord(descriptor(EXPORT_DOCUMENT_ID))
            .expect("default");
        assert_eq!(
            palette_shortcut(EXPORT_DOCUMENT_ID, cx),
            Some(default.label())
        );
        assert_eq!(live_chords(cx).len(), 1);
        assert_ne!(live_chords(cx), ["alt-shift-x"]);
    });
    assert!(stored(&path).is_empty());
}

#[gpui::test]
fn conflicts_must_be_resolved_explicitly_and_built_ins_never_give_way(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("keybindings.toml");
    cx.update(|cx| install(&path, cx));
    cx.update(|cx| {
        let export = descriptor(EXPORT_DOCUMENT_ID);
        let settings = descriptor(OPEN_SETTINGS_ID);
        KeybindingsManager::assign(export, &chord("alt-shift-x"), false, cx).expect("free chord");

        let refused = KeybindingsManager::assign(settings, &chord("alt-shift-x"), false, cx);
        assert!(matches!(
            refused,
            Err(AssignError::Conflicts(ref found))
                if matches!(found.as_slice(), [Conflict::Action { id, .. }] if *id == EXPORT_DOCUMENT_ID)
        ));
        assert_eq!(live_chords(cx), ["alt-shift-x"], "nothing changed");

        let built_in = KeybindingsManager::assign(export, &chord(save_chord()), true, cx);
        assert!(matches!(
            built_in,
            Err(AssignError::Conflicts(ref found))
                if matches!(found.as_slice(), [Conflict::Fixed { name }] if name == "Save")
        ));

        KeybindingsManager::assign(settings, &chord("alt-shift-x"), true, cx)
            .expect("explicit replace");
        assert!(live_chords(cx).is_empty(), "the replaced action is unbound");
        assert_eq!(palette_shortcut(EXPORT_DOCUMENT_ID, cx), None);
        assert_eq!(
            palette_shortcut(OPEN_SETTINGS_ID, cx).as_deref(),
            Some("Alt+Shift+X")
        );
        let pressed = Keystroke::parse("alt-shift-x").expect("keystroke");
        assert!(
            cx.all_bindings_for_input(&[pressed])
                .iter()
                .all(|binding| binding.action().name() == OpenSettings.name())
        );
    });
    assert_eq!(
        stored(&path),
        pairs(&[(EXPORT_DOCUMENT_ID, ""), (OPEN_SETTINGS_ID, "alt-shift-x")])
    );
    cx.update(|cx| {
        KeybindingsManager::reset_all(cx).expect("reset all");
        assert_eq!(live_chords(cx).len(), 1);
        assert!(!KeybindingsManager::global(cx).has_overrides());
    });
    assert!(stored(&path).is_empty());
}

#[gpui::test]
fn a_hand_edited_file_is_applied_and_its_bad_entries_are_reported(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("keybindings.toml");
    std::fs::write(
        &path,
        format!(
            "version = 1\n[bindings]\n\
             \"{EXPORT_DOCUMENT_ID}\" = \"alt-shift-x\"\n\
             \"{OPEN_SETTINGS_ID}\" = \"{}\"\n\
             \"editor.nope\" = \"ctrl-j\"\n",
            save_chord()
        ),
    )
    .expect("file");
    cx.update(|cx| install(&path, cx));
    cx.update(|cx| {
        assert_eq!(live_chords(cx), ["alt-shift-x"]);
        let manager = KeybindingsManager::global(cx);
        let problems: Vec<String> = manager
            .problems()
            .iter()
            .map(|problem| pica_ui::keybindings::describe(problem).to_string())
            .collect();
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems.iter().any(|text| text.contains("editor.nope")));
        assert!(problems.iter().any(|text| text.contains("Save")));
        let default = manager
            .default_chord(descriptor(OPEN_SETTINGS_ID))
            .expect("default");
        assert_eq!(
            manager.chord(OPEN_SETTINGS_ID).map(Chord::text),
            Some(default.text()),
            "a conflicting entry leaves the default in place"
        );
    });
}

fn app<'a>(
    path: &Path,
    cx: &'a mut TestAppContext,
) -> (Entity<WorkbenchView>, &'a mut VisualTestContext) {
    cx.update(|cx| install(path, cx));
    let slot: Rc<RefCell<Option<Entity<WorkbenchView>>>> = Rc::default();
    let out = Rc::clone(&slot);
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        pica_ui::components::window_root(view, window, cx)
    });
    let view = slot.borrow_mut().take().expect("workbench built");
    visual.simulate_resize(gpui::size(gpui::px(900.0), gpui::px(700.0)));
    (view, visual)
}

fn keybindings_page(
    view: &Entity<WorkbenchView>,
    cx: &mut VisualTestContext,
) -> Entity<SettingsPanel> {
    view.update_in(cx, |view, window, cx| view.open_settings(window, cx));
    let panel = view.read_with(cx, |view, _| view.settings().clone());
    panel.update(cx, |panel, cx| {
        panel.select_section(SettingsSection::Keybindings, cx);
    });
    cx.update(|window, cx| window.render_frame(cx));
    panel
}

#[gpui::test]
fn the_settings_page_records_a_chord_and_applies_it(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("keybindings.toml");
    let (view, cx) = app(&path, cx);
    let panel = keybindings_page(&view, cx);
    let default = cx.update(|_, cx| palette_shortcut(EXPORT_DOCUMENT_ID, cx).expect("default"));
    assert!(
        cx.debug_bounds(selector(format!(
            "settings-keybinding:{EXPORT_DOCUMENT_ID}:{default}"
        )))
        .is_some(),
        "the row shows the effective shortcut"
    );

    panel.update(cx, |panel, cx| {
        panel.record_keybinding(EXPORT_DOCUMENT_ID, cx);
    });
    cx.simulate_keystrokes("e");
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.recording_keybinding()),
        Some(EXPORT_DOCUMENT_ID),
        "a bare letter is refused and recording continues"
    );
    assert!(panel.read_with(cx, |panel, _| panel.error().is_some()));
    cx.simulate_keystrokes("shift");
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.recording_keybinding()),
        Some(EXPORT_DOCUMENT_ID),
        "a lone modifier is not a chord"
    );

    cx.simulate_keystrokes("alt-shift-x");
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.recording_keybinding()),
        None
    );
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.status().map(str::to_owned)),
        Some("Shortcut saved and applied.".to_owned())
    );
    assert_eq!(stored(&path), pairs(&[(EXPORT_DOCUMENT_ID, "alt-shift-x")]));
    assert_eq!(cx.update(|_, cx| live_chords(cx)), ["alt-shift-x"]);
    cx.update(|window, cx| window.render_frame(cx));
    assert!(
        cx.debug_bounds(selector(format!(
            "settings-keybinding:{EXPORT_DOCUMENT_ID}:Alt+Shift+X"
        )))
        .is_some()
    );
    assert!(
        view.read_with(cx, |view, _| view.export_panel().is_none()),
        "recording never runs the commands whose keys are pressed"
    );
}

#[gpui::test]
fn recording_a_taken_chord_asks_before_replacing_and_escape_cancels(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("keybindings.toml");
    let (view, cx) = app(&path, cx);
    cx.update(|_, cx| {
        KeybindingsManager::assign(
            descriptor(EXPORT_DOCUMENT_ID),
            &chord("alt-shift-x"),
            false,
            cx,
        )
        .expect("free chord");
    });
    let panel = keybindings_page(&view, cx);

    panel.update(cx, |panel, cx| {
        panel.record_keybinding(OPEN_SETTINGS_ID, cx)
    });
    cx.simulate_keystrokes("escape");
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.recording_keybinding()),
        None
    );
    assert_eq!(stored(&path), pairs(&[(EXPORT_DOCUMENT_ID, "alt-shift-x")]));

    panel.update(cx, |panel, cx| {
        panel.record_keybinding(OPEN_SETTINGS_ID, cx)
    });
    cx.simulate_keystrokes("alt-shift-x");
    assert!(panel.read_with(cx, |panel, _| panel.keybinding_conflict_pending()));
    cx.update(|window, cx| window.render_frame(cx));
    let message = cx.update(|_, cx| {
        let found = KeybindingsManager::global(cx)
            .conflicts(descriptor(OPEN_SETTINGS_ID), &chord("alt-shift-x"));
        pica_ui::keybindings::conflict_message("Alt+Shift+X", &found)
    });
    assert!(
        cx.debug_bounds(selector(format!("settings-keybinding-conflict:{message}")))
            .is_some(),
        "the prompt names the action that would lose its shortcut"
    );
    assert_eq!(
        stored(&path),
        pairs(&[(EXPORT_DOCUMENT_ID, "alt-shift-x")]),
        "nothing is taken before the user confirms"
    );

    panel.update(cx, |panel, cx| panel.keep_conflicting_keybinding(cx));
    assert!(!panel.read_with(cx, |panel, _| panel.keybinding_conflict_pending()));
    assert_eq!(stored(&path), pairs(&[(EXPORT_DOCUMENT_ID, "alt-shift-x")]));

    panel.update(cx, |panel, cx| {
        panel.record_keybinding(OPEN_SETTINGS_ID, cx)
    });
    cx.simulate_keystrokes("alt-shift-x");
    panel.update(cx, |panel, cx| panel.replace_conflicting_keybinding(cx));
    assert_eq!(
        stored(&path),
        pairs(&[(EXPORT_DOCUMENT_ID, ""), (OPEN_SETTINGS_ID, "alt-shift-x")])
    );
    assert!(cx.update(|_, cx| live_chords(cx)).is_empty());

    panel.update(cx, |panel, cx| {
        panel.record_keybinding(EXPORT_DOCUMENT_ID, cx)
    });
    cx.simulate_keystrokes(save_chord());
    assert!(
        !panel.read_with(cx, |panel, _| panel.keybinding_conflict_pending()),
        "a built-in chord is refused outright"
    );
    assert!(
        panel
            .read_with(cx, |panel, _| panel.error().map(str::to_owned))
            .is_some_and(|message| message.contains("Save"))
    );

    panel.update(cx, |panel, cx| panel.reset_all_keybindings(cx));
    assert!(stored(&path).is_empty());
    assert_eq!(cx.update(|_, cx| live_chords(cx)).len(), 1);
}

#[gpui::test]
fn the_page_lists_problems_from_the_file_and_stays_searchable(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("keybindings.toml");
    std::fs::write(
        &path,
        "version = 1\n[bindings]\n\"editor.nope\" = \"ctrl-j\"\n",
    )
    .expect("file");
    let (view, cx) = app(&path, cx);
    let panel = keybindings_page(&view, cx);
    assert!(
        cx.debug_bounds("settings-keybinding-problem:Ignored editor.nope: no such command.")
            .is_some()
    );
    let title = descriptor(INSERT_MEDIA_ID).title().to_lowercase();
    panel.update(cx, |panel, cx| panel.set_query(title, cx));
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.visible_sections()),
        [SettingsSection::Keybindings, SettingsSection::Plugins],
        "a plugin command finds its shortcut row and the owning plugin"
    );
}
