//! Reading a versioned TOML state file without ever damaging a newer one.

use std::path::Path;

/// What a state file at the expected schema version holds, or why it is not
/// usable.
pub(crate) enum Versioned {
    /// The text of a readable file written at exactly the expected version.
    Current(String),
    /// A file written by a newer Pica: it must be left alone.
    Newer,
    /// Missing, unreadable, corrupt or from an older schema: load as empty.
    Unusable,
}

/// Reads `path` and classifies it against `version`.
pub(crate) fn read_versioned(path: &Path, version: u32) -> Versioned {
    let Ok(input) = std::fs::read_to_string(path) else {
        return Versioned::Unusable;
    };
    let found = toml::from_str::<toml::Table>(&input)
        .ok()
        .and_then(|table| table.get("version")?.as_integer());
    match found {
        Some(found) if found > i64::from(version) => Versioned::Newer,
        Some(found) if found != i64::from(version) => Versioned::Unusable,
        _ => Versioned::Current(input),
    }
}
