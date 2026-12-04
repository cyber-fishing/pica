//! Pure resolution of user overrides against the action registry: which chord
//! each action ends up with, who clashes with whom, and which file entries
//! were ignored. No window, GPUI context or file access is involved.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::{KeyBinding, KeyBindingContextPredicate, Keystroke, SharedString};

use super::chord::{Chord, ChordError};
use crate::action_registry::{ActionDescriptor, ActionRegistry};
use crate::keymap::ShortcutPlatform;

type Context = Option<Rc<KeyBindingContextPredicate>>;

/// A built-in binding the user cannot move: its chord and context are claimed.
#[derive(Clone, Debug)]
pub struct FixedClaim {
    name: String,
    strokes: Vec<Keystroke>,
    context: Context,
}

impl FixedClaim {
    /// One claim per binding, named after its action (`pica::SaveAs` is
    /// "Save As").
    #[must_use]
    pub fn from_bindings(bindings: &[KeyBinding]) -> Vec<Self> {
        bindings
            .iter()
            .map(|binding| Self {
                name: humanize(binding.action().name()),
                strokes: binding
                    .keystrokes()
                    .iter()
                    .map(|stroke| stroke.inner().clone())
                    .collect(),
                context: binding.predicate(),
            })
            .collect()
    }
}

fn humanize(action_name: &str) -> String {
    let short = action_name.rsplit("::").next().unwrap_or(action_name);
    let mut words = String::new();
    for (index, character) in short.chars().enumerate() {
        if index > 0 && character.is_uppercase() {
            words.push(' ');
        }
        words.push(character);
    }
    words
}

/// Something already using a chord.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Conflict {
    /// A rebindable registered action, which an explicit replace may unbind.
    Action {
        /// Its stable ID.
        id: &'static str,
        /// Its localised title.
        title: SharedString,
    },
    /// A built-in binding that cannot be taken over.
    Fixed {
        /// What the binding does.
        name: String,
    },
}

impl Conflict {
    /// What the chord is currently used for, for messages.
    #[must_use]
    pub fn name(&self) -> String {
        match self {
            Self::Action { title, .. } => title.to_string(),
            Self::Fixed { name } => name.clone(),
        }
    }
}

/// Why an entry of the keybindings file was ignored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Issue {
    /// The ID is not a registered action.
    UnknownAction {
        /// The ID in the file.
        id: String,
    },
    /// The action exists but does not allow user bindings.
    NotRebindable {
        /// The ID in the file.
        id: String,
    },
    /// The chord text cannot be bound.
    InvalidChord {
        /// The action ID.
        id: String,
        /// The chord text in the file.
        chord: String,
        /// Why it was refused.
        error: ChordError,
    },
    /// The chord is already used by something that is not being unbound.
    Conflict {
        /// The action ID.
        id: String,
        /// The chord text in the file.
        chord: String,
        /// What already uses it.
        with: Vec<String>,
    },
}

/// The outcome of applying overrides: each action's effective chord and every
/// entry that had to be ignored.
#[derive(Clone, Debug, Default)]
pub struct Resolution {
    effective: BTreeMap<&'static str, Option<Chord>>,
    issues: Vec<Issue>,
}

impl Resolution {
    /// The chord in effect for `id`; `None` when it has no shortcut.
    #[must_use]
    pub fn chord(&self, id: &str) -> Option<&Chord> {
        self.effective.get(id)?.as_ref()
    }

    /// The ignored entries.
    #[must_use]
    pub fn issues(&self) -> &[Issue] {
        &self.issues
    }

    /// Every action ID with its effective chord, in ID order.
    pub fn chords(&self) -> impl Iterator<Item = (&'static str, Option<&Chord>)> {
        self.effective
            .iter()
            .map(|(id, chord)| (*id, chord.as_ref()))
    }
}

/// The registry plus the claims it cannot move, for one platform.
pub struct Keyspace {
    registry: &'static ActionRegistry,
    platform: ShortcutPlatform,
    fixed: Vec<FixedClaim>,
}

fn context_of(descriptor: &ActionDescriptor) -> Context {
    descriptor
        .default_binding()?
        .context
        .and_then(|source| KeyBindingContextPredicate::parse(source).ok())
        .map(Rc::new)
}

fn overlap(left: &Context, right: &Context) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => left.is_superset(right) || right.is_superset(left),
        _ => true,
    }
}

impl Keyspace {
    /// A keyspace over `registry` and the built-in `fixed` claims.
    #[must_use]
    pub fn new(
        registry: &'static ActionRegistry,
        platform: ShortcutPlatform,
        fixed: Vec<FixedClaim>,
    ) -> Self {
        Self {
            registry,
            platform,
            fixed,
        }
    }

    /// The chord an action has without any override.
    #[must_use]
    pub fn default_chord(&self, descriptor: &ActionDescriptor) -> Option<Chord> {
        let binding = descriptor.default_binding()?;
        let text = match self.platform {
            ShortcutPlatform::Mac => binding.mac,
            ShortcutPlatform::Other => binding.other,
        };
        Chord::parse(text, self.platform).ok()
    }

    /// Everything that already uses `chord` where `id` would, given the
    /// current `resolution`.
    #[must_use]
    pub fn conflicts(&self, id: &str, chord: &Chord, resolution: &Resolution) -> Vec<Conflict> {
        let Some(me) = self.registry.descriptor(id) else {
            return Vec::new();
        };
        let context = context_of(me);
        let mut found: Vec<Conflict> = Vec::new();
        for other in self.registry.descriptors() {
            if other.id() == id || !overlap(&context, &context_of(other)) {
                continue;
            }
            let Some(theirs) = resolution.chord(other.id()) else {
                continue;
            };
            if chord.overlaps(theirs.strokes()) {
                found.push(if other.rebindable() {
                    Conflict::Action {
                        id: other.id(),
                        title: other.title(),
                    }
                } else {
                    Conflict::Fixed {
                        name: other.title().to_string(),
                    }
                });
            }
        }
        for claim in &self.fixed {
            let clash = overlap(&context, &claim.context) && chord.overlaps(&claim.strokes);
            let named = |existing: &Conflict| matches!(existing, Conflict::Fixed { name } if *name == claim.name);
            if clash && !found.iter().any(named) {
                found.push(Conflict::Fixed {
                    name: claim.name.clone(),
                });
            }
        }
        found
    }

    /// Applies `entries` (action ID to chord text, empty meaning unbound) over
    /// the defaults. Entries that cannot apply are skipped and reported; an
    /// unbinding always applies first so it can free a chord for another entry.
    #[must_use]
    pub fn resolve(&self, entries: &BTreeMap<String, String>) -> Resolution {
        let mut resolution = Resolution {
            effective: self
                .registry
                .descriptors()
                .iter()
                .map(|descriptor| (descriptor.id(), self.default_chord(descriptor)))
                .collect(),
            issues: Vec::new(),
        };
        for id in entries.keys() {
            match self.registry.descriptor(id) {
                None => resolution
                    .issues
                    .push(Issue::UnknownAction { id: id.clone() }),
                Some(descriptor) if !descriptor.rebindable() => resolution
                    .issues
                    .push(Issue::NotRebindable { id: id.clone() }),
                Some(_) => {}
            }
        }
        let rebindable = |descriptor: &&'static ActionDescriptor| descriptor.rebindable();
        let claimed: Vec<_> = self
            .registry
            .descriptors()
            .iter()
            .filter(rebindable)
            .filter_map(|descriptor| Some((descriptor, entries.get(descriptor.id())?)))
            .collect();
        for (descriptor, text) in &claimed {
            if text.trim().is_empty() {
                resolution.effective.insert(descriptor.id(), None);
            }
        }
        for (descriptor, text) in claimed
            .into_iter()
            .filter(|(_, text)| !text.trim().is_empty())
        {
            let id = descriptor.id();
            match Chord::parse(text, self.platform) {
                Err(error) => resolution.issues.push(Issue::InvalidChord {
                    id: id.to_owned(),
                    chord: text.clone(),
                    error,
                }),
                Ok(chord) => {
                    let conflicts = self.conflicts(id, &chord, &resolution);
                    if conflicts.is_empty() {
                        resolution.effective.insert(id, Some(chord));
                    } else {
                        resolution.issues.push(Issue::Conflict {
                            id: id.to_owned(),
                            chord: text.clone(),
                            with: conflicts.iter().map(Conflict::name).collect(),
                        });
                    }
                }
            }
        }
        resolution
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action_registry::{
        EXPORT_DOCUMENT_ID, INSERT_MEDIA_ID, OPEN_SETTINGS_ID, SHOW_COMMAND_PALETTE_ID,
        TOGGLE_PROJECTION_ID, registry,
    };
    use crate::keymap::{ShortcutPlatform, fixed_bindings_for};

    const PLATFORMS: [ShortcutPlatform; 2] = [ShortcutPlatform::Mac, ShortcutPlatform::Other];

    fn keyspace(platform: ShortcutPlatform) -> Keyspace {
        Keyspace::new(
            registry(),
            platform,
            FixedClaim::from_bindings(&fixed_bindings_for(platform)),
        )
    }

    fn entries(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(id, chord)| ((*id).to_owned(), (*chord).to_owned()))
            .collect()
    }

    fn text(resolution: &Resolution, id: &str) -> Option<String> {
        resolution.chord(id).map(Chord::text)
    }

    /// The primary-modifier spelling of the Save chord on `platform`.
    fn save(platform: ShortcutPlatform) -> &'static str {
        match platform {
            ShortcutPlatform::Mac => "cmd-s",
            ShortcutPlatform::Other => "ctrl-s",
        }
    }

    #[test]
    fn without_overrides_every_action_keeps_its_default_and_nothing_is_reported() {
        for platform in PLATFORMS {
            let keyspace = keyspace(platform);
            let resolution = keyspace.resolve(&BTreeMap::new());
            assert!(resolution.issues().is_empty(), "{platform:?}");
            for descriptor in registry().descriptors() {
                let expected = keyspace.default_chord(descriptor);
                assert_eq!(resolution.chord(descriptor.id()), expected.as_ref());
            }
        }
    }

    #[test]
    fn the_registrys_own_defaults_never_conflict_with_the_fixed_bindings() {
        for platform in PLATFORMS {
            let keyspace = keyspace(platform);
            let resolution = keyspace.resolve(&BTreeMap::new());
            for descriptor in registry().descriptors() {
                let Some(chord) = resolution.chord(descriptor.id()) else {
                    continue;
                };
                assert_eq!(
                    keyspace.conflicts(descriptor.id(), chord, &resolution),
                    Vec::new(),
                    "{} on {platform:?}",
                    descriptor.id()
                );
            }
        }
    }

    #[test]
    fn a_valid_override_replaces_the_default_and_an_empty_one_unbinds() {
        for platform in PLATFORMS {
            let resolution = keyspace(platform).resolve(&entries(&[
                (EXPORT_DOCUMENT_ID, "alt-shift-x"),
                (TOGGLE_PROJECTION_ID, ""),
            ]));
            assert_eq!(
                text(&resolution, EXPORT_DOCUMENT_ID).as_deref(),
                Some("alt-shift-x")
            );
            assert_eq!(text(&resolution, TOGGLE_PROJECTION_ID), None);
            assert!(resolution.issues().is_empty());
        }
    }

    #[test]
    fn invalid_unknown_and_fixed_entries_are_reported_and_ignored() {
        let keyspace = keyspace(ShortcutPlatform::Other);
        let resolution = keyspace.resolve(&entries(&[
            (EXPORT_DOCUMENT_ID, "e"),
            (INSERT_MEDIA_ID, "ctrl-"),
            (OPEN_SETTINGS_ID, "ctrl-shift-æ"),
            ("no.such.command", "ctrl-j"),
        ]));
        let default = keyspace.resolve(&BTreeMap::new());
        assert_eq!(
            text(&resolution, EXPORT_DOCUMENT_ID),
            text(&default, EXPORT_DOCUMENT_ID)
        );
        assert_eq!(
            text(&resolution, INSERT_MEDIA_ID),
            text(&default, INSERT_MEDIA_ID)
        );
        assert_eq!(
            text(&resolution, OPEN_SETTINGS_ID).as_deref(),
            Some("ctrl-shift-æ"),
            "a non-ASCII key is a valid chord"
        );
        let expected = [
            Issue::UnknownAction {
                id: "no.such.command".to_owned(),
            },
            Issue::InvalidChord {
                id: EXPORT_DOCUMENT_ID.to_owned(),
                chord: "e".to_owned(),
                error: ChordError::NeedsModifier,
            },
            Issue::InvalidChord {
                id: INSERT_MEDIA_ID.to_owned(),
                chord: "ctrl-".to_owned(),
                error: ChordError::Syntax,
            },
        ];
        assert_eq!(resolution.issues().len(), expected.len());
        for issue in expected {
            assert!(resolution.issues().contains(&issue), "{issue:?}");
        }
    }

    #[test]
    fn a_chord_used_by_another_action_is_a_conflict_not_a_silent_steal() {
        for platform in PLATFORMS {
            let keyspace = keyspace(platform);
            let palette = keyspace
                .default_chord(
                    registry()
                        .descriptor(SHOW_COMMAND_PALETTE_ID)
                        .expect("palette"),
                )
                .expect("palette default");
            let resolution = keyspace.resolve(&entries(&[(EXPORT_DOCUMENT_ID, &palette.text())]));
            assert_eq!(
                resolution.issues(),
                [Issue::Conflict {
                    id: EXPORT_DOCUMENT_ID.to_owned(),
                    chord: palette.text(),
                    with: vec![
                        registry()
                            .descriptor(SHOW_COMMAND_PALETTE_ID)
                            .expect("palette")
                            .title()
                            .to_string()
                    ],
                }],
                "{platform:?}"
            );
            let defaults = keyspace.resolve(&BTreeMap::new());
            assert_eq!(
                text(&resolution, EXPORT_DOCUMENT_ID),
                text(&defaults, EXPORT_DOCUMENT_ID)
            );
        }
    }

    #[test]
    fn unbinding_one_action_frees_its_chord_for_another() {
        let keyspace = keyspace(ShortcutPlatform::Other);
        let palette = keyspace
            .default_chord(
                registry()
                    .descriptor(SHOW_COMMAND_PALETTE_ID)
                    .expect("palette"),
            )
            .expect("default");
        let resolution = keyspace.resolve(&entries(&[
            (SHOW_COMMAND_PALETTE_ID, ""),
            (EXPORT_DOCUMENT_ID, &palette.text()),
        ]));
        assert!(resolution.issues().is_empty(), "{:?}", resolution.issues());
        assert_eq!(text(&resolution, SHOW_COMMAND_PALETTE_ID), None);
        assert_eq!(text(&resolution, EXPORT_DOCUMENT_ID), Some(palette.text()));
    }

    #[test]
    fn built_in_bindings_cannot_be_taken_over_and_are_named() {
        for platform in PLATFORMS {
            let keyspace = keyspace(platform);
            let chord = Chord::parse(save(platform), platform).expect("save chord");
            let defaults = keyspace.resolve(&BTreeMap::new());
            assert_eq!(
                keyspace.conflicts(EXPORT_DOCUMENT_ID, &chord, &defaults),
                [Conflict::Fixed {
                    name: "Save".to_owned()
                }],
                "{platform:?}"
            );
            let resolution = keyspace.resolve(&entries(&[(EXPORT_DOCUMENT_ID, save(platform))]));
            assert!(matches!(
                resolution.issues(),
                [Issue::Conflict { with, .. }] if with == &["Save".to_owned()]
            ));
        }
    }

    #[test]
    fn a_global_chord_conflicts_with_a_deeper_context_that_would_shadow_it() {
        let keyspace = keyspace(ShortcutPlatform::Mac);
        let bold = Chord::parse("cmd-b", ShortcutPlatform::Mac).expect("bold");
        let defaults = keyspace.resolve(&BTreeMap::new());
        let found = keyspace.conflicts(OPEN_SETTINGS_ID, &bold, &defaults);
        assert_eq!(
            found,
            [Conflict::Fixed {
                name: "Toggle Bold".to_owned()
            }]
        );
    }

    #[test]
    fn a_leading_keystroke_of_a_multi_stroke_chord_still_clashes() {
        let keyspace = keyspace(ShortcutPlatform::Other);
        let defaults = keyspace.resolve(&BTreeMap::new());
        let export = keyspace
            .default_chord(registry().descriptor(EXPORT_DOCUMENT_ID).expect("export"))
            .expect("default");
        let sequence = Chord::parse(
            &format!("{} ctrl-k", export.text()),
            ShortcutPlatform::Other,
        )
        .expect("sequence");
        assert_eq!(
            keyspace.conflicts(OPEN_SETTINGS_ID, &sequence, &defaults),
            [Conflict::Action {
                id: EXPORT_DOCUMENT_ID,
                title: registry()
                    .descriptor(EXPORT_DOCUMENT_ID)
                    .expect("export")
                    .title(),
            }]
        );
    }

    #[test]
    fn an_action_never_conflicts_with_its_own_current_chord() {
        let keyspace = keyspace(ShortcutPlatform::Other);
        let defaults = keyspace.resolve(&BTreeMap::new());
        let own = defaults.chord(EXPORT_DOCUMENT_ID).expect("default").clone();
        assert_eq!(
            keyspace.conflicts(EXPORT_DOCUMENT_ID, &own, &defaults),
            Vec::new()
        );
    }

    #[test]
    fn humanised_action_names_read_as_words() {
        assert_eq!(humanize("pica::SaveAs"), "Save As");
        assert_eq!(humanize("pica_editor::ToggleBold"), "Toggle Bold");
        assert_eq!(humanize("Quit"), "Quit");
    }
}
