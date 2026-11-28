//! User-level key bindings (#139): the persisted overrides, their resolution
//! against the action registry, and the live keymap they produce.
//!
//! Only registered, rebindable actions can be remapped (ADR 0005); IME and
//! deep key-context rules are unchanged because a user chord keeps the
//! action's own key context. Overrides live in `keybindings.toml` beside the
//! settings file and apply immediately, without a restart.

mod chord;
mod issues;
mod resolve;

use std::collections::BTreeMap;

use gpui::{App, Global};
use pica_settings::{KeybindingsIssue, KeybindingsStore, SettingsError};

use crate::action_registry::{ActionDescriptor, registry};
use crate::keymap::{CURRENT_PLATFORM, apply_keymap, fixed_bindings_for};

pub use chord::{Chord, ChordError, same_stroke};
pub use issues::{chord_error, conflict_message, describe};
pub use resolve::{Conflict, FixedClaim, Issue, Keyspace, Resolution};

/// Why an assignment was not made. Nothing changed in either case.
#[derive(Debug)]
pub enum AssignError {
    /// The chord is used elsewhere. Only registered actions can be replaced,
    /// and only when the caller asks for it; built-in bindings never can.
    Conflicts(Vec<Conflict>),
    /// The overrides file could not be written.
    Save(SettingsError),
}

/// The application-wide overrides and the chords they resolve to.
pub struct KeybindingsManager {
    store: KeybindingsStore,
    keyspace: Keyspace,
    resolution: Resolution,
}

impl Global for KeybindingsManager {}

impl KeybindingsManager {
    /// Installs `store` as the application-wide source. The keymap itself is
    /// built from it by [`crate::keymap::install`].
    pub fn install(store: KeybindingsStore, cx: &mut App) {
        let platform = CURRENT_PLATFORM;
        let keyspace = Keyspace::new(
            registry(),
            platform,
            FixedClaim::from_bindings(&fixed_bindings_for(platform)),
        );
        let resolution = keyspace.resolve(store.entries());
        cx.set_global(Self {
            store,
            keyspace,
            resolution,
        });
    }

    /// Installs an isolated in-memory store unless one is already installed.
    /// The desktop launcher installs the user's file first.
    pub fn ensure(cx: &mut App) {
        if !cx.has_global::<Self>() {
            Self::install(KeybindingsStore::in_memory(), cx);
        }
    }

    /// The installed manager.
    ///
    /// # Panics
    ///
    /// Panics if neither [`Self::install`] nor [`Self::ensure`] ran, which
    /// [`crate::keymap::install`] guarantees.
    #[must_use]
    pub fn global(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    /// The installed manager, if any.
    #[must_use]
    pub fn try_global(cx: &App) -> Option<&Self> {
        cx.try_global::<Self>()
    }

    /// What the file says is wrong, in the order a person should read it.
    #[must_use]
    pub fn problems(&self) -> Vec<Problem> {
        self.store
            .issues()
            .iter()
            .cloned()
            .map(Problem::File)
            .chain(self.resolution.issues().iter().cloned().map(Problem::Entry))
            .collect()
    }

    /// The file overrides are stored in, if the store persists.
    #[must_use]
    pub fn path(&self) -> Option<&std::path::Path> {
        self.store.path()
    }

    /// The chord in effect for `id`; `None` when the action has no shortcut.
    #[must_use]
    pub fn chord(&self, id: &str) -> Option<&Chord> {
        self.resolution.chord(id)
    }

    /// The chord an action has without any override.
    #[must_use]
    pub fn default_chord(&self, descriptor: &ActionDescriptor) -> Option<Chord> {
        self.keyspace.default_chord(descriptor)
    }

    /// Whether the file holds an entry for `id` (even one that was ignored),
    /// which a reset removes.
    #[must_use]
    pub fn is_customised(&self, id: &str) -> bool {
        self.store.entries().contains_key(id)
    }

    /// Whether any override exists.
    #[must_use]
    pub fn has_overrides(&self) -> bool {
        !self.store.entries().is_empty()
    }

    /// Everything that already uses `chord` where `descriptor` would.
    #[must_use]
    pub fn conflicts(&self, descriptor: &ActionDescriptor, chord: &Chord) -> Vec<Conflict> {
        self.keyspace
            .conflicts(descriptor.id(), chord, &self.resolution)
    }

    /// The effective chords, for building the live keymap.
    pub(crate) fn resolution(&self) -> &Resolution {
        &self.resolution
    }

    /// Binds `descriptor` to `chord` and applies it at once. With `replace`,
    /// registered actions that use the chord lose their shortcut.
    ///
    /// # Errors
    ///
    /// [`AssignError::Conflicts`] when the chord is used elsewhere and cannot
    /// or may not be taken over; [`AssignError::Save`] when the file cannot be
    /// written.
    pub fn assign(
        descriptor: &ActionDescriptor,
        chord: &Chord,
        replace: bool,
        cx: &mut App,
    ) -> Result<(), AssignError> {
        let conflicts = Self::global(cx).conflicts(descriptor, chord);
        let blocked = conflicts.iter().any(|conflict| match conflict {
            Conflict::Fixed { .. } => true,
            Conflict::Action { .. } => !replace,
        });
        if blocked {
            return Err(AssignError::Conflicts(conflicts));
        }
        let is_default = Self::global(cx).default_chord(descriptor).as_ref() == Some(chord);
        Self::commit(cx, |entries| {
            for conflict in &conflicts {
                if let Conflict::Action { id, .. } = conflict {
                    entries.insert((*id).to_owned(), String::new());
                }
            }
            if is_default {
                entries.remove(descriptor.id());
            } else {
                entries.insert(descriptor.id().to_owned(), chord.text());
            }
        })
        .map_err(AssignError::Save)
    }

    /// Removes the shortcut of `descriptor`.
    ///
    /// # Errors
    ///
    /// Returns the write failure; nothing changed.
    pub fn unbind(descriptor: &ActionDescriptor, cx: &mut App) -> Result<(), SettingsError> {
        Self::commit(cx, |entries| {
            entries.insert(descriptor.id().to_owned(), String::new());
        })
    }

    /// Returns `descriptor` to its default chord.
    ///
    /// # Errors
    ///
    /// Returns the write failure; nothing changed.
    pub fn reset(descriptor: &ActionDescriptor, cx: &mut App) -> Result<(), SettingsError> {
        Self::commit(cx, |entries| {
            entries.remove(descriptor.id());
        })
    }

    /// Returns every action to its default chord.
    ///
    /// # Errors
    ///
    /// Returns the write failure; nothing changed.
    pub fn reset_all(cx: &mut App) -> Result<(), SettingsError> {
        Self::commit(cx, BTreeMap::clear)
    }

    fn commit(
        cx: &mut App,
        edit: impl FnOnce(&mut BTreeMap<String, String>),
    ) -> Result<(), SettingsError> {
        let manager = cx.global_mut::<Self>();
        let mut next = manager.store.entries().clone();
        edit(&mut next);
        manager.store.replace(next)?;
        manager.resolution = manager.keyspace.resolve(manager.store.entries());
        apply_keymap(cx);
        Ok(())
    }
}

/// One thing wrong with the user's keybindings, ready to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// The file as a whole or one value in it could not be used.
    File(KeybindingsIssue),
    /// An entry was understood but ignored.
    Entry(Issue),
}
