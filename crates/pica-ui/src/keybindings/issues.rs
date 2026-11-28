//! Localised wording for keybinding problems and conflicts.

use gpui::SharedString;
use pica_settings::KeybindingsIssue;

use super::Problem;
use super::chord::ChordError;
use super::resolve::{Conflict, Issue};
use crate::i18n;

fn with(key: &str, args: &[(&str, String)], fallback: &str) -> SharedString {
    let args: Vec<(String, String)> = args
        .iter()
        .map(|(name, value)| ((*name).to_owned(), value.clone()))
        .collect();
    i18n::text(key, &args, fallback)
}

/// Why a chord cannot be bound.
#[must_use]
pub fn chord_error(error: ChordError) -> SharedString {
    i18n::tr(match error {
        ChordError::Empty => "keybindings.error_empty",
        ChordError::Syntax => "keybindings.error_syntax",
        ChordError::NeedsModifier => "keybindings.error_needs_modifier",
    })
}

/// A sentence naming what already uses `chord`.
#[must_use]
pub fn conflict_message(chord: &str, conflicts: &[Conflict]) -> SharedString {
    let names = conflicts
        .iter()
        .map(Conflict::name)
        .collect::<Vec<_>>()
        .join(", ");
    let fixed = conflicts
        .iter()
        .any(|conflict| matches!(conflict, Conflict::Fixed { .. }));
    with(
        if fixed {
            "keybindings.conflict_fixed"
        } else {
            "keybindings.conflict_action"
        },
        &[("chord", chord.to_owned()), ("names", names.clone())],
        &format!("{chord} is already used by {names}."),
    )
}

/// One line describing a problem in the keybindings file.
#[must_use]
pub fn describe(problem: &Problem) -> SharedString {
    match problem {
        Problem::File(issue) => match issue {
            KeybindingsIssue::Unreadable(detail) => with(
                "keybindings.file_unreadable",
                &[("detail", detail.clone())],
                detail,
            ),
            KeybindingsIssue::Corrupt(detail) => with(
                "keybindings.file_corrupt",
                &[("detail", detail.clone())],
                detail,
            ),
            KeybindingsIssue::UnsupportedVersion(found) => with(
                "keybindings.file_version",
                &[("found", found.clone())],
                found,
            ),
            KeybindingsIssue::NotText { id } => {
                with("keybindings.entry_not_text", &[("id", id.clone())], id)
            }
        },
        Problem::Entry(issue) => match issue {
            Issue::UnknownAction { id } => {
                with("keybindings.entry_unknown", &[("id", id.clone())], id)
            }
            Issue::NotRebindable { id } => {
                with("keybindings.entry_fixed", &[("id", id.clone())], id)
            }
            Issue::InvalidChord { id, chord, error } => with(
                "keybindings.entry_invalid",
                &[
                    ("id", id.clone()),
                    ("chord", chord.clone()),
                    ("reason", chord_error(*error).to_string()),
                ],
                id,
            ),
            Issue::Conflict {
                id,
                chord,
                with: names,
            } => with(
                "keybindings.entry_conflict",
                &[
                    ("id", id.clone()),
                    ("chord", chord.clone()),
                    ("names", names.join(", ")),
                ],
                id,
            ),
        },
    }
}
