//! Framework-agnostic keyboard chord parsing, validation, and user override
//! resolution over [`pica_settings::KeybindingsStore`].

use std::collections::BTreeMap;

use pica_settings::KeybindingsStore;

/// Keyboard shortcut platform convention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutPlatform {
    /// macOS (`Cmd` primary modifier).
    Mac,
    /// Linux and Windows (`Ctrl` primary modifier).
    Other,
}

impl ShortcutPlatform {
    /// Platform of the current binary.
    pub const CURRENT: Self = if cfg!(target_os = "macos") {
        Self::Mac
    } else {
        Self::Other
    };
}

/// One parsed keystroke in a shortcut chord.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct KeyStroke {
    /// Command / Super modifier (`cmd` on macOS).
    pub cmd: bool,
    /// Control modifier (`ctrl`).
    pub ctrl: bool,
    /// Alt / Option modifier (`alt`).
    pub alt: bool,
    /// Shift modifier (`shift`).
    pub shift: bool,
    /// Lowercase normalized key name (`"a"`, `"f10"`, `","`, `"/"`, `"enter"`, …).
    pub key: String,
}

impl KeyStroke {
    /// Formats this keystroke in canonical `keybindings.toml` syntax.
    #[must_use]
    pub fn to_spec(&self) -> String {
        let mut parts = Vec::with_capacity(5);
        if self.ctrl {
            parts.push("ctrl");
        }
        if self.alt {
            parts.push("alt");
        }
        if self.shift {
            parts.push("shift");
        }
        if self.cmd {
            parts.push("cmd");
        }
        parts.push(&self.key);
        parts.join("-")
    }

    /// Formats this keystroke as a human-readable platform shortcut badge.
    #[must_use]
    pub fn label(&self, platform: ShortcutPlatform) -> String {
        let mut out = String::new();
        match platform {
            ShortcutPlatform::Mac => {
                if self.ctrl {
                    out.push('⌃');
                }
                if self.alt {
                    out.push('⌥');
                }
                if self.shift {
                    out.push('⇧');
                }
                if self.cmd {
                    out.push('⌘');
                }
                out.push_str(&pretty_key(&self.key));
            }
            ShortcutPlatform::Other => {
                let mut parts = Vec::new();
                if self.ctrl {
                    parts.push("Ctrl".to_owned());
                }
                if self.alt {
                    parts.push("Alt".to_owned());
                }
                if self.shift {
                    parts.push("Shift".to_owned());
                }
                if self.cmd {
                    parts.push("Super".to_owned());
                }
                parts.push(pretty_key(&self.key));
                out = parts.join("+");
            }
        }
        out
    }

    /// Whether this stroke is a function key (`f1`..=`f24`).
    #[must_use]
    pub fn is_function_key(&self) -> bool {
        self.key
            .strip_prefix('f')
            .and_then(|n| n.parse::<u8>().ok())
            .is_some_and(|n| (1..=24).contains(&n))
    }

    /// Whether this stroke carries a non-Shift modifier (`cmd`, `ctrl`, or `alt`).
    #[must_use]
    pub fn has_command_modifier(&self) -> bool {
        self.cmd || self.ctrl || self.alt
    }
}

fn pretty_key(key: &str) -> String {
    match key {
        "escape" => "Esc".to_owned(),
        "enter" => "Enter".to_owned(),
        "backspace" => "Backspace".to_owned(),
        "delete" => "Del".to_owned(),
        "tab" => "Tab".to_owned(),
        "space" => "Space".to_owned(),
        "left" => "←".to_owned(),
        "right" => "→".to_owned(),
        "up" => "↑".to_owned(),
        "down" => "↓".to_owned(),
        other if other.len() == 1 => other.to_ascii_uppercase(),
        other if other.starts_with('f') && other[1..].chars().all(|c| c.is_ascii_digit()) => {
            other.to_ascii_uppercase()
        }
        other => other.to_owned(),
    }
}

/// Sequence of one or more keystrokes forming a shortcut chord.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct KeyChord {
    /// Ordered keystrokes (typically 1; multi-stroke chords are space-separated).
    pub strokes: Vec<KeyStroke>,
}

/// Reason a chord string or captured keystroke was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChordError {
    /// Empty chord text.
    Empty,
    /// Modifier-only stroke with no key.
    MissingKey,
    /// Printable/navigation key without Ctrl/Alt/Cmd (non-function key).
    NeedsModifier,
    /// Unknown or malformed token.
    InvalidToken(String),
}

impl KeyChord {
    /// Parses a `keybindings.toml` chord string such as `"cmd-shift-e"` or `"ctrl-k ctrl-s"`.
    pub fn parse(input: &str) -> Result<Self, ChordError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(ChordError::Empty);
        }
        let mut strokes = Vec::new();
        for part in trimmed.split_whitespace() {
            strokes.push(parse_stroke(part)?);
        }
        if strokes.is_empty() {
            return Err(ChordError::Empty);
        }
        Ok(Self { strokes })
    }

    /// Validates that a user-recorded chord cannot shadow bare typing.
    pub fn validate_user_binding(&self) -> Result<(), ChordError> {
        let Some(first) = self.strokes.first() else {
            return Err(ChordError::Empty);
        };
        if !first.has_command_modifier() && !first.is_function_key() {
            return Err(ChordError::NeedsModifier);
        }
        Ok(())
    }

    /// Serializes back to canonical `keybindings.toml` text.
    #[must_use]
    pub fn to_spec(&self) -> String {
        self.strokes
            .iter()
            .map(KeyStroke::to_spec)
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Formats for display on `platform`.
    #[must_use]
    pub fn label(&self, platform: ShortcutPlatform) -> String {
        self.strokes
            .iter()
            .map(|stroke| stroke.label(platform))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Whether two chords overlap (identical or one is a prefix of the other).
    #[must_use]
    pub fn overlaps(&self, other: &Self) -> bool {
        let shared = self.strokes.len().min(other.strokes.len());
        shared > 0 && self.strokes[..shared] == other.strokes[..shared]
    }
}

fn parse_stroke(token: &str) -> Result<KeyStroke, ChordError> {
    let mut cmd = false;
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut key: Option<String> = None;

    // Handle trailing `-` key such as `cmd--` or `ctrl--`.
    let mut rest = token;
    if let Some(prefix) = token.strip_suffix("--") {
        rest = prefix;
        key = Some("-".to_owned());
    }

    for part in rest.split('-') {
        if part.is_empty() {
            return Err(ChordError::InvalidToken(token.to_owned()));
        }
        let lower = part.to_ascii_lowercase();
        match lower.as_str() {
            "cmd" | "super" | "meta" | "secondary" => cmd = true,
            "ctrl" | "control" => ctrl = true,
            "alt" | "opt" | "option" => alt = true,
            "shift" => shift = true,
            _ => {
                if key.is_some() {
                    return Err(ChordError::InvalidToken(token.to_owned()));
                }
                key = Some(normalize_key(&lower));
            }
        }
    }

    let Some(key) = key else {
        return Err(ChordError::MissingKey);
    };
    if matches!(key.as_str(), "cmd" | "ctrl" | "alt" | "shift" | "super") {
        return Err(ChordError::MissingKey);
    }
    Ok(KeyStroke {
        cmd,
        ctrl,
        alt,
        shift,
        key,
    })
}

fn normalize_key(lower: &str) -> String {
    match lower {
        "esc" => "escape".to_owned(),
        "return" => "enter".to_owned(),
        "del" => "delete".to_owned(),
        "plus" => "+".to_owned(),
        "minus" => "-".to_owned(),
        "comma" => ",".to_owned(),
        "slash" => "/".to_owned(),
        other => other.to_owned(),
    }
}

/// Whether two optional key contexts overlap.
#[must_use]
pub fn contexts_conflict(left: Option<&str>, right: Option<&str>) -> bool {
    match (left, right) {
        (None, _) | (_, None) => true,
        (Some(a), Some(b)) => a == b,
    }
}

/// Fixed non-rebindable built-in shortcut reservation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FixedBinding {
    /// Human-readable label or i18n key of the built-in shortcut.
    pub owner: String,
    /// Reserved chord.
    pub chord: KeyChord,
    /// Optional key context (`None` = global).
    pub context: Option<String>,
}

/// Conflict found when validating a user override or candidate shortcut.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BindingConflict {
    /// Collides with another rebindable action ID (may be replaced on confirmation).
    Rebindable {
        /// Conflicting action ID.
        action_id: String,
    },
    /// Collides with a fixed built-in shortcut (cannot be overridden).
    Builtin {
        /// Owner label of the fixed shortcut.
        owner: String,
    },
}

/// Diagnostic issue reported while resolving `keybindings.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindingIssue {
    /// Action ID from the file.
    pub action_id: String,
    /// Human-readable reason.
    pub reason: String,
}

/// Effective shortcuts after applying defaults and validated user overrides.
#[derive(Clone, Debug, Default)]
pub struct ResolvedBindings {
    chords: BTreeMap<String, Option<KeyChord>>,
    issues: Vec<BindingIssue>,
}

impl ResolvedBindings {
    /// Effective chord for `action_id`, or `None` if unbound.
    #[must_use]
    pub fn chord(&self, action_id: &str) -> Option<&KeyChord> {
        self.chords.get(action_id).and_then(Option::as_ref)
    }

    /// All non-fatal issues collected during resolution.
    #[must_use]
    pub fn issues(&self) -> &[BindingIssue] {
        &self.issues
    }

    /// Looks up the first action whose chord matches `candidate` on the current table.
    #[must_use]
    pub fn action_for_chord(&self, candidate: &KeyChord) -> Option<&str> {
        self.chords.iter().find_map(|(id, chord)| {
            chord
                .as_ref()
                .filter(|bound| *bound == candidate)
                .map(|_| id.as_str())
        })
    }

    /// Returns whether any effective multi-stroke chord starts with `prefix`
    /// and expects at least one further stroke.
    #[must_use]
    pub fn has_prefix(&self, prefix: &[KeyStroke]) -> bool {
        if prefix.is_empty() {
            return false;
        }
        self.chords.values().flatten().any(|chord| {
            chord.strokes.len() > prefix.len() && chord.strokes[..prefix.len()] == *prefix
        })
    }

    /// Checks whether binding `action_id` to `candidate` conflicts with existing
    /// effective bindings or fixed built-in shortcuts.
    #[must_use]
    pub fn check_conflict(
        &self,
        action_id: &str,
        candidate: &KeyChord,
        fixed: &[FixedBinding],
    ) -> Option<BindingConflict> {
        let context = crate::actions::action_by_id(action_id)
            .and_then(|spec| spec.default_binding)
            .and_then(|binding| binding.context);
        for builtin in fixed {
            if builtin.chord.overlaps(candidate)
                && contexts_conflict(context, builtin.context.as_deref())
            {
                return Some(BindingConflict::Builtin {
                    owner: builtin.owner.clone(),
                });
            }
        }
        for (other_id, bound) in &self.chords {
            if other_id == action_id {
                continue;
            }
            let Some(other_chord) = bound else { continue };
            let other_ctx = crate::actions::action_by_id(other_id)
                .and_then(|spec| spec.default_binding)
                .and_then(|binding| binding.context);
            if other_chord.overlaps(candidate) && contexts_conflict(context, other_ctx) {
                return Some(BindingConflict::Rebindable {
                    action_id: other_id.clone(),
                });
            }
        }
        None
    }
}

/// Resolves all registered action bindings against user overrides in `store`.
///
/// Unbinding entries (`""`) are applied before new bindings so swapping two
/// commands' shortcuts succeeds cleanly.
#[must_use]
pub fn resolve_bindings(
    store: &KeybindingsStore,
    platform: ShortcutPlatform,
    fixed: &[FixedBinding],
) -> ResolvedBindings {
    let mut resolved = ResolvedBindings::default();
    for spec in crate::actions::ACTIONS {
        let default_chord = spec
            .default_binding
            .and_then(|binding| KeyChord::parse(binding.chord(platform)).ok());
        resolved.chords.insert(spec.id.to_owned(), default_chord);
    }

    // Pass 1: apply explicit unbinds first.
    for (id, value) in store.entries() {
        let Some(spec) = crate::actions::action_by_id(id) else {
            resolved.issues.push(BindingIssue {
                action_id: id.clone(),
                reason: "unknown action ID".to_owned(),
            });
            continue;
        };
        if !spec.rebindable {
            resolved.issues.push(BindingIssue {
                action_id: id.clone(),
                reason: "shortcut cannot be rebound".to_owned(),
            });
            continue;
        }
        if value.trim().is_empty() {
            resolved.chords.insert(id.clone(), None);
        }
    }

    // Pass 2: validate and apply non-empty overrides.
    for (id, value) in store.entries() {
        if value.trim().is_empty() {
            continue;
        }
        let Some(spec) = crate::actions::action_by_id(id) else {
            continue;
        };
        if !spec.rebindable {
            continue;
        }
        let chord = match KeyChord::parse(value) {
            Ok(chord) => chord,
            Err(_) => {
                resolved.issues.push(BindingIssue {
                    action_id: id.clone(),
                    reason: format!("invalid shortcut syntax: {value}"),
                });
                continue;
            }
        };
        if chord.validate_user_binding().is_err() {
            resolved.issues.push(BindingIssue {
                action_id: id.clone(),
                reason: format!("shortcut requires a command modifier: {value}"),
            });
            continue;
        }
        if let Some(conflict) = resolved.check_conflict(id, &chord, fixed) {
            let reason = match conflict {
                BindingConflict::Rebindable { action_id } => {
                    format!("conflicts with {action_id}")
                }
                BindingConflict::Builtin { owner } => {
                    format!("conflicts with built-in shortcut {owner}")
                }
            };
            resolved.issues.push(BindingIssue {
                action_id: id.clone(),
                reason,
            });
            continue;
        }
        resolved.chords.insert(id.clone(), Some(chord));
    }

    resolved
}

/// Default list of built-in non-rebindable workbench shortcuts reserved on `platform`.
#[must_use]
pub fn builtin_fixed_bindings(platform: ShortcutPlatform) -> Vec<FixedBinding> {
    let primary = match platform {
        ShortcutPlatform::Mac => "cmd",
        ShortcutPlatform::Other => "ctrl",
    };
    let mut specs: Vec<(&str, String, Option<&str>)> = vec![
        ("Save", format!("{primary}-s"), None),
        ("Save As", format!("{primary}-shift-s"), None),
        ("Close Tab", format!("{primary}-w"), None),
        ("Close Pane", format!("{primary}-shift-w"), None),
        ("Split Right", format!("{primary}-\\"), None),
        ("Focus Next Pane", format!("{primary}-alt-right"), None),
        ("Quick Open", format!("{primary}-p"), None),
        ("Toggle Sidebar", format!("{primary}-shift-b"), None),
        ("Notifications", format!("{primary}-shift-n"), None),
        ("Reopen Closed Tab", format!("{primary}-shift-t"), None),
        ("Previous Tab", format!("{primary}-shift-["), None),
        ("Next Tab", format!("{primary}-shift-]"), None),
        ("New File", format!("{primary}-n"), None),
        ("Open Folder", format!("{primary}-o"), None),
        ("Open File", format!("{primary}-shift-o"), None),
        ("Rename", "f2".to_owned(), None),
        ("Quit", format!("{primary}-q"), None),
        ("Zoom In", format!("{primary}-="), None),
        ("Zoom Out", format!("{primary}--"), None),
        ("Actual Size", format!("{primary}-0"), None),
        ("Undo", format!("{primary}-z"), Some("EditorView")),
        ("Redo", format!("{primary}-shift-z"), Some("EditorView")),
        ("Copy", format!("{primary}-c"), Some("EditorView")),
        ("Cut", format!("{primary}-x"), Some("EditorView")),
        ("Paste", format!("{primary}-v"), Some("EditorView")),
        ("Select All", format!("{primary}-a"), Some("EditorView")),
        ("Bold", format!("{primary}-b"), Some("EditorView")),
        ("Italic", format!("{primary}-i"), Some("EditorView")),
        ("Inline Code", format!("{primary}-e"), Some("EditorView")),
    ];
    match platform {
        ShortcutPlatform::Mac => {
            specs.push(("Go Back", "cmd-[".to_owned(), None));
            specs.push(("Go Forward", "cmd-]".to_owned(), None));
        }
        ShortcutPlatform::Other => {
            specs.push(("Go Back", "alt-left".to_owned(), None));
            specs.push(("Go Forward", "alt-right".to_owned(), None));
        }
    }
    for digit in 1..=9 {
        specs.push(("Switch Tab", format!("{primary}-{digit}"), None));
    }
    specs
        .iter()
        .filter_map(|(owner, spec, ctx)| {
            KeyChord::parse(spec).ok().map(|chord| FixedBinding {
                owner: (*owner).to_owned(),
                chord,
                context: ctx.map(str::to_owned),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_formats_and_validates_chords() {
        let chord = KeyChord::parse("cmd-shift-e").expect("valid");
        assert_eq!(chord.to_spec(), "shift-cmd-e");
        assert_eq!(chord.label(ShortcutPlatform::Mac), "⇧⌘E");
        assert!(chord.validate_user_binding().is_ok());

        let bare = KeyChord::parse("a").expect("parsed");
        assert_eq!(bare.validate_user_binding(), Err(ChordError::NeedsModifier));

        let fn_key = KeyChord::parse("f2").expect("parsed");
        assert!(fn_key.validate_user_binding().is_ok());

        let minus = KeyChord::parse("ctrl--").expect("minus key");
        assert_eq!(minus.strokes[0].key, "-");
    }

    #[test]
    fn rejects_builtin_conflicts_and_allows_rebindable_overrides() {
        let mut store = KeybindingsStore::in_memory();
        let mut next = BTreeMap::new();
        next.insert(
            crate::actions::OPEN_SETTINGS_ID.to_owned(),
            "ctrl-s".to_owned(),
        );
        next.insert(
            crate::actions::NEW_WINDOW_ID.to_owned(),
            "ctrl-alt-n".to_owned(),
        );
        store.replace(next).expect("replace");
        let fixed = builtin_fixed_bindings(ShortcutPlatform::Other);
        let resolved = resolve_bindings(&store, ShortcutPlatform::Other, &fixed);
        assert_eq!(resolved.issues().len(), 1);
        assert_eq!(
            resolved.chord(crate::actions::NEW_WINDOW_ID),
            Some(&KeyChord::parse("ctrl-alt-n").expect("valid"))
        );
    }
}
