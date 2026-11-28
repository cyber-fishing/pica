//! One user-chosen key chord: parsing, the rules that keep it safe to bind,
//! normalised text for the file, and a readable label.

use gpui::{Keystroke, OperatingSystem};

use crate::keymap::ShortcutPlatform;

/// Why a chord cannot be bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChordError {
    /// There is nothing to bind.
    Empty,
    /// A keystroke is not valid GPUI key syntax, or is a bare modifier.
    Syntax,
    /// A printable key with no Ctrl, Alt or Cmd would steal ordinary typing.
    NeedsModifier,
}

/// A validated sequence of one or more keystrokes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chord {
    strokes: Vec<Keystroke>,
    platform: ShortcutPlatform,
}

fn os(platform: ShortcutPlatform) -> OperatingSystem {
    match platform {
        ShortcutPlatform::Mac => OperatingSystem::Mac,
        ShortcutPlatform::Other => OperatingSystem::Linux,
    }
}

const BARE_MODIFIERS: [&str; 5] = ["shift", "control", "alt", "platform", "function"];

fn is_function_key(key: &str) -> bool {
    key.strip_prefix('f')
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

fn check(stroke: &Keystroke) -> Result<(), ChordError> {
    if stroke.key.is_empty()
        || stroke.key_char.is_some()
        || BARE_MODIFIERS.contains(&stroke.key.as_str())
    {
        return Err(ChordError::Syntax);
    }
    let modifiers = &stroke.modifiers;
    let safe = modifiers.control
        || modifiers.alt
        || modifiers.platform
        || modifiers.function
        || is_function_key(&stroke.key);
    if safe {
        Ok(())
    } else {
        Err(ChordError::NeedsModifier)
    }
}

impl Chord {
    /// Parses GPUI chord text such as `cmd-shift-e` or `ctrl-k ctrl-s`.
    ///
    /// # Errors
    ///
    /// Returns why the text cannot be bound.
    pub fn parse(source: &str, platform: ShortcutPlatform) -> Result<Self, ChordError> {
        let strokes = source
            .split_whitespace()
            .map(|part| {
                Keystroke::parse_with_os(part, os(platform)).map_err(|_| ChordError::Syntax)
            })
            .collect::<Result<Vec<_>, _>>()?;
        Self::from_strokes(strokes, platform)
    }

    /// A chord of the one keystroke the user just pressed.
    ///
    /// # Errors
    ///
    /// Returns why the keystroke cannot be bound.
    pub fn from_keystroke(
        stroke: &Keystroke,
        platform: ShortcutPlatform,
    ) -> Result<Self, ChordError> {
        let plain = Keystroke {
            key_char: None,
            ..stroke.clone()
        };
        Self::from_strokes(vec![plain], platform)
    }

    fn from_strokes(
        strokes: Vec<Keystroke>,
        platform: ShortcutPlatform,
    ) -> Result<Self, ChordError> {
        if strokes.is_empty() {
            return Err(ChordError::Empty);
        }
        strokes.iter().try_for_each(check)?;
        Ok(Self { strokes, platform })
    }

    /// The normalised text stored in `keybindings.toml`.
    #[must_use]
    pub fn text(&self) -> String {
        self.strokes
            .iter()
            .map(|stroke| stroke.unparse(os(self.platform)))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The compact human-readable form, for example `Cmd+Shift+E`.
    #[must_use]
    pub fn label(&self) -> String {
        self.strokes
            .iter()
            .map(|stroke| stroke_label(stroke, self.platform))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Whether pressing one chord would also start, finish or shadow the other:
    /// they are equal, or one is a leading part of the other.
    #[must_use]
    pub fn overlaps(&self, other: &[Keystroke]) -> bool {
        self.strokes
            .iter()
            .zip(other)
            .all(|(left, right)| same_stroke(left, right))
    }

    /// The keystrokes, in press order.
    #[must_use]
    pub fn strokes(&self) -> &[Keystroke] {
        &self.strokes
    }
}

/// Whether two keystrokes press the same key with the same modifiers,
/// ignoring the text a layout would type.
#[must_use]
pub fn same_stroke(left: &Keystroke, right: &Keystroke) -> bool {
    left.modifiers == right.modifiers && left.key == right.key
}

fn stroke_label(stroke: &Keystroke, platform: ShortcutPlatform) -> String {
    let modifiers = &stroke.modifiers;
    let mut parts: Vec<String> = Vec::new();
    if modifiers.function {
        parts.push("Fn".to_owned());
    }
    if modifiers.control {
        parts.push("Ctrl".to_owned());
    }
    if modifiers.platform {
        parts.push(
            match platform {
                ShortcutPlatform::Mac => "Cmd",
                ShortcutPlatform::Other => "Super",
            }
            .to_owned(),
        );
    }
    if modifiers.alt {
        parts.push("Alt".to_owned());
    }
    if modifiers.shift {
        parts.push("Shift".to_owned());
    }
    let key = &stroke.key;
    parts.push(if key.chars().count() == 1 {
        key.to_uppercase()
    } else {
        let mut chars = key.chars();
        chars
            .next()
            .map(|first| first.to_uppercase().chain(chars).collect())
            .unwrap_or_default()
    });
    parts.join("+")
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: ShortcutPlatform = ShortcutPlatform::Mac;
    const OTHER: ShortcutPlatform = ShortcutPlatform::Other;

    #[test]
    fn chords_normalise_to_gpui_text_and_a_readable_label() {
        let chord = Chord::parse("shift-cmd-e", MAC).expect("chord");
        assert_eq!(chord.text(), "cmd-shift-e");
        assert_eq!(chord.label(), "Cmd+Shift+E");
        let chord = Chord::parse("ctrl-k  ctrl-s", OTHER).expect("two strokes");
        assert_eq!(chord.text(), "ctrl-k ctrl-s");
        assert_eq!(chord.label(), "Ctrl+K Ctrl+S");
        assert_eq!(Chord::parse("cmd-,", MAC).expect("comma").label(), "Cmd+,");
        assert_eq!(Chord::parse("cmd--", MAC).expect("minus").label(), "Cmd+-");
        assert_eq!(
            Chord::parse("alt-left", OTHER).expect("arrow").label(),
            "Alt+Left"
        );
    }

    #[test]
    fn unsafe_or_malformed_chords_are_refused_with_a_reason() {
        for (source, error) in [
            ("", ChordError::Empty),
            ("   ", ChordError::Empty),
            ("cmd-", ChordError::Syntax),
            ("cmd-a->b", ChordError::Syntax),
            ("shift", ChordError::Syntax),
            ("ctrl-shift", ChordError::Syntax),
            ("e", ChordError::NeedsModifier),
            ("shift-e", ChordError::NeedsModifier),
            ("ctrl-e e", ChordError::NeedsModifier),
            ("space", ChordError::NeedsModifier),
        ] {
            assert_eq!(Chord::parse(source, OTHER), Err(error), "{source:?}");
        }
        assert!(Chord::parse("f5", OTHER).is_ok());
        assert!(Chord::parse("shift-f12", OTHER).is_ok());
    }

    #[test]
    fn a_recorded_keystroke_ignores_the_typed_character() {
        let stroke = Keystroke {
            key_char: Some("é".to_owned()),
            ..Keystroke::parse_with_os("alt-e", os(MAC)).expect("stroke")
        };
        let chord = Chord::from_keystroke(&stroke, MAC).expect("chord");
        assert_eq!(chord.text(), "alt-e");
    }

    #[test]
    fn overlap_means_equal_or_a_leading_part() {
        let single = Chord::parse("ctrl-k", OTHER).expect("single");
        let double = Chord::parse("ctrl-k ctrl-s", OTHER).expect("double");
        let other = Chord::parse("ctrl-j", OTHER).expect("other");
        assert!(single.overlaps(double.strokes()));
        assert!(double.overlaps(single.strokes()));
        assert!(single.overlaps(single.strokes()));
        assert!(!single.overlaps(other.strokes()));
    }
}
