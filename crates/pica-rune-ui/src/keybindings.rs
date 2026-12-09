//! Rune keybinding host over [`pica_settings::KeybindingsStore`] and
//! [`pica_workbench::keybindings`].
//!
//! Converts live Rune [`KeyEvent`] values into canonical [`KeyChord`]s, resolves
//! user overrides from `keybindings.toml` (with atomic writes and conflict checks),
//! and exposes display labels for menus, the command palette, and Settings.

use std::collections::BTreeMap;

use pica_settings::{KeybindingsIssue, KeybindingsStore, SettingsError};
use pica_workbench::keybindings::{
    BindingConflict, ChordError, FixedBinding, KeyChord, KeyStroke, ResolvedBindings,
    ShortcutPlatform, builtin_fixed_bindings, resolve_bindings,
};
use rune::{Key, KeyEvent};

/// Runtime owner of user keybindings (`keybindings.toml`) and resolved chords.
#[derive(Clone, Debug)]
pub(crate) struct KeybindingsHost {
    store: KeybindingsStore,
    platform: ShortcutPlatform,
    fixed: Vec<FixedBinding>,
    resolved: ResolvedBindings,
}

impl Default for KeybindingsHost {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl KeybindingsHost {
    /// Loads the platform user `keybindings.toml` file.
    #[must_use]
    pub(crate) fn user() -> Self {
        Self::from_store(KeybindingsStore::user(), ShortcutPlatform::CURRENT)
    }

    /// Creates an isolated in-memory keybindings host (for tests).
    #[must_use]
    pub(crate) fn in_memory() -> Self {
        Self::from_store(KeybindingsStore::in_memory(), ShortcutPlatform::CURRENT)
    }

    /// Builds a host from an explicit store and platform.
    #[must_use]
    pub(crate) fn from_store(store: KeybindingsStore, platform: ShortcutPlatform) -> Self {
        let fixed = builtin_fixed_bindings(platform);
        let resolved = resolve_bindings(&store, platform, &fixed);
        Self {
            store,
            platform,
            fixed,
            resolved,
        }
    }

    /// Target shortcut platform.
    #[must_use]
    pub(crate) fn platform(&self) -> ShortcutPlatform {
        self.platform
    }

    /// Current effective chord for `action_id`, or `None` when unbound.
    #[must_use]
    pub(crate) fn chord(&self, action_id: &str) -> Option<&KeyChord> {
        self.resolved.chord(action_id)
    }

    /// Human-readable shortcut label for `action_id`, respecting user overrides.
    #[must_use]
    pub(crate) fn label(&self, action_id: &str) -> Option<String> {
        self.chord(action_id)
            .map(|chord| chord.label(self.platform))
    }

    /// File-level load issues reported by `pica-settings`.
    #[must_use]
    pub(crate) fn file_issues(&self) -> &[KeybindingsIssue] {
        self.store.issues()
    }

    /// Checks whether binding `action_id` to `candidate` would conflict.
    #[must_use]
    pub(crate) fn check_conflict(
        &self,
        action_id: &str,
        candidate: &KeyChord,
    ) -> Option<BindingConflict> {
        self.resolved
            .check_conflict(action_id, candidate, &self.fixed)
    }

    /// Rebinds `action_id` to `candidate` (optionally unbinding a conflicting
    /// rebindable action when `replace_conflict` is `true`) and persists atomically.
    pub(crate) fn rebind(
        &mut self,
        action_id: &str,
        candidate: KeyChord,
        replace_conflict: bool,
    ) -> Result<(), RebindError> {
        candidate
            .validate_user_binding()
            .map_err(RebindError::InvalidChord)?;
        let mut next = self.store.entries().clone();
        if let Some(conflict) = self.check_conflict(action_id, &candidate) {
            match conflict {
                BindingConflict::Builtin { owner } => {
                    return Err(RebindError::BuiltinConflict { owner });
                }
                BindingConflict::Rebindable {
                    action_id: other_id,
                } => {
                    if !replace_conflict {
                        return Err(RebindError::RebindableConflict {
                            action_id: other_id,
                        });
                    }
                    next.insert(other_id, String::new());
                }
            }
        }
        next.insert(action_id.to_owned(), candidate.to_spec());
        self.apply_entries(next).map_err(RebindError::Persist)
    }

    /// Removes the shortcut for `action_id` (sets it to unbound `""`).
    pub(crate) fn unbind(&mut self, action_id: &str) -> Result<(), SettingsError> {
        let mut next = self.store.entries().clone();
        next.insert(action_id.to_owned(), String::new());
        self.apply_entries(next)
    }

    /// Restores `action_id` to its built-in default binding.
    pub(crate) fn reset(&mut self, action_id: &str) -> Result<(), SettingsError> {
        let mut next = self.store.entries().clone();
        next.remove(action_id);
        self.apply_entries(next)
    }

    /// Restores every user keybinding override to defaults.
    pub(crate) fn reset_all(&mut self) -> Result<(), SettingsError> {
        self.apply_entries(BTreeMap::new())
    }

    fn apply_entries(&mut self, next: BTreeMap<String, String>) -> Result<(), SettingsError> {
        self.store.replace(next)?;
        self.resolved = resolve_bindings(&self.store, self.platform, &self.fixed);
        Ok(())
    }

    /// Matches a live Rune [`KeyEvent`] against all effective registered actions.
    #[must_use]
    pub(crate) fn match_action(&self, event: &KeyEvent) -> Option<&str> {
        let stroke = key_event_to_stroke(event, self.platform)?;
        let chord = KeyChord {
            strokes: vec![stroke],
        };
        self.resolved.action_for_chord(&chord)
    }
}

/// Error returned when recording or saving a user keybinding override.
#[derive(Debug)]
pub(crate) enum RebindError {
    /// Chord failed safety validation (e.g. bare letter).
    InvalidChord(ChordError),
    /// Collides with a non-rebindable built-in shortcut.
    BuiltinConflict { owner: String },
    /// Collides with another rebindable action and caller did not confirm replacement.
    RebindableConflict { action_id: String },
    /// Atomic write to `keybindings.toml` failed.
    Persist(SettingsError),
}

/// Converts a Rune [`KeyEvent`] into a canonical [`KeyStroke`] for matching or recording.
#[must_use]
pub(crate) fn key_event_to_stroke(
    event: &KeyEvent,
    platform: ShortcutPlatform,
) -> Option<KeyStroke> {
    let key = match &event.key {
        Key::Command(ch) => ch.to_ascii_lowercase().to_string(),
        Key::Text(text) => {
            let mut chars = text.chars();
            let ch = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            if ch == ' ' {
                "space".to_owned()
            } else {
                ch.to_ascii_lowercase().to_string()
            }
        }
        Key::Enter => "enter".to_owned(),
        Key::Escape => "escape".to_owned(),
        Key::Tab => "tab".to_owned(),
        Key::Backspace => "backspace".to_owned(),
        Key::Delete => "delete".to_owned(),
        Key::Left => "left".to_owned(),
        Key::Right => "right".to_owned(),
        Key::Up => "up".to_owned(),
        Key::Down => "down".to_owned(),
        Key::Home => "home".to_owned(),
        Key::End => "end".to_owned(),
        Key::PageUp => "pageup".to_owned(),
        Key::PageDown => "pagedown".to_owned(),
        Key::Function(n) => format!("f{n}"),
        _ => return None,
    };

    // On Linux/Windows, Rune's `Key::Command` sets both `mods.cmd` and `mods.ctrl`
    // for Ctrl shortcuts; normalize so `ctrl` is the canonical primary on Other.
    let (cmd, ctrl) = match platform {
        ShortcutPlatform::Mac => (event.mods.cmd, event.mods.ctrl),
        ShortcutPlatform::Other => {
            let is_ctrl =
                event.mods.ctrl || (matches!(event.key, Key::Command(_)) && event.mods.cmd);
            (event.mods.logo, is_ctrl)
        }
    };

    Some(KeyStroke {
        cmd,
        ctrl,
        alt: event.mods.alt,
        shift: event.mods.shift,
        key,
    })
}

/// Builds a Rune [`rune::Shortcut`] from a [`KeyStroke`] for native menu items.
#[must_use]
pub(crate) fn stroke_to_rune_shortcut(stroke: &KeyStroke) -> Option<rune::Shortcut> {
    let mut parts = Vec::new();
    if stroke.cmd {
        parts.push("Cmd");
    }
    if stroke.ctrl {
        parts.push("Ctrl");
    }
    if stroke.alt {
        parts.push("Alt");
    }
    if stroke.shift {
        parts.push("Shift");
    }
    let key_upper = stroke.key.to_ascii_uppercase();
    parts.push(&key_upper);
    let spec = parts.join("+");
    spec.parse().ok()
}

/// Converts a recorded [`rune::Shortcut`] into a canonical [`KeyChord`].
#[must_use]
pub(crate) fn rune_shortcut_to_chord(
    shortcut: &rune::Shortcut,
    platform: ShortcutPlatform,
) -> Option<KeyChord> {
    let raw = shortcut.to_string();
    let normalized = raw
        .split('+')
        .map(|part| match part.trim().to_ascii_lowercase().as_str() {
            "cmd" | "super" | "meta" | "command" => match platform {
                ShortcutPlatform::Mac => "cmd".to_owned(),
                ShortcutPlatform::Other => "ctrl".to_owned(),
            },
            "control" | "ctrl" => "ctrl".to_owned(),
            "option" | "alt" => "alt".to_owned(),
            "shift" => "shift".to_owned(),
            "return" | "enter" => "enter".to_owned(),
            "esc" | "escape" => "escape".to_owned(),
            other => other.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("-");
    KeyChord::parse(&normalized).ok()
}

/// Builds a [`rune::Shortcut`] from a single-stroke [`KeyChord`] for `ShortcutRecorderState`.
#[must_use]
pub(crate) fn chord_to_rune_shortcut(chord: &KeyChord) -> Option<rune::Shortcut> {
    if chord.strokes.len() != 1 {
        return None;
    }
    stroke_to_rune_shortcut(&chord.strokes[0])
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mods;

    #[test]
    fn matches_rebound_action_and_rejects_builtin_conflict() {
        let mut host =
            KeybindingsHost::from_store(KeybindingsStore::in_memory(), ShortcutPlatform::Other);
        let save_conflict = host.rebind(
            pica_workbench::actions::OPEN_SETTINGS_ID,
            KeyChord::parse("ctrl-s").expect("chord"),
            false,
        );
        assert!(matches!(
            save_conflict,
            Err(RebindError::BuiltinConflict { .. })
        ));

        host.rebind(
            pica_workbench::actions::NEW_WINDOW_ID,
            KeyChord::parse("ctrl-alt-n").expect("chord"),
            false,
        )
        .expect("rebind succeeds");

        let event = KeyEvent {
            key: Key::Command('n'),
            mods: Mods {
                cmd: true,
                ctrl: true,
                alt: true,
                shift: false,
                logo: false,
            },
        };
        assert_eq!(
            host.match_action(&event),
            Some(pica_workbench::actions::NEW_WINDOW_ID)
        );
    }
}
