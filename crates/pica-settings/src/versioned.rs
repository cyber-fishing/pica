//! Reading a versioned TOML state file without ever damaging a newer or corrupt one.

use std::path::Path;

/// What a state file at the expected schema version holds, or why it is not
/// usable.
pub(crate) enum Versioned {
    /// No file exists at `path` yet; safe to create on save.
    Missing,
    /// The text of a readable valid TOML file at the expected version (or omitting `version`).
    Current(String),
    /// A readable valid TOML file from an older schema version (`found < version`).
    Older(String),
    /// A file written by a newer Pica: it must be left alone.
    Newer,
    /// An existing file that is unreadable or contains invalid TOML: must never be overwritten.
    Corrupt,
}

/// Reads `path` and classifies it against `version`.
pub(crate) fn read_versioned(path: &Path, version: u32) -> Versioned {
    let input = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Versioned::Missing,
        Err(_) => return Versioned::Corrupt,
    };
    let Ok(table) = toml::from_str::<toml::Table>(&input) else {
        return Versioned::Corrupt;
    };
    match table.get("version") {
        None => Versioned::Current(input),
        Some(value) => match value.as_integer() {
            Some(found) if found > i64::from(version) => Versioned::Newer,
            Some(found) if found < i64::from(version) => Versioned::Older(input),
            Some(_) => Versioned::Current(input),
            None => Versioned::Corrupt,
        },
    }
}
