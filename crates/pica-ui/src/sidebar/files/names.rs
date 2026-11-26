//! Name rules and readable errors for the Files panel's create and rename forms.

use gpui::SharedString;
use pica_workspace::{WorkspaceError, WorkspacePath};

use super::CreateKind;
use crate::i18n;

/// The byte range selected when a rename dialog opens: only the stem for
/// Markdown, the whole name for directories and other files.
pub(super) fn rename_selection(from: &WorkspacePath) -> std::ops::Range<usize> {
    let name = from.file_name();
    let end = if from.is_markdown() {
        name.rsplit_once('.')
            .map_or(name.len(), |(stem, _)| stem.len())
    } else {
        name.len()
    };
    0..end
}

/// Warns when a Markdown extension is changed or removed. ASCII-case-only
/// extension changes are harmless and do not trigger a second confirmation.
pub(super) fn markdown_extension_warning(
    from: &WorkspacePath,
    new_name: &str,
) -> Option<SharedString> {
    if !from.is_markdown() {
        return None;
    }
    fn extension(name: &str) -> Option<&str> {
        name.rsplit_once('.')
            .and_then(|(stem, extension)| (!stem.is_empty()).then_some(extension))
    }
    let before = extension(from.file_name());
    let after = extension(new_name.trim());
    let changed = match (before, after) {
        (Some(before), Some(after)) => !before.eq_ignore_ascii_case(after),
        (Some(_), None) => true,
        _ => false,
    };
    changed.then(|| i18n::tr("files.rename_extension_warning"))
}

pub(super) fn rename_error(from: &WorkspacePath, error: &WorkspaceError) -> SharedString {
    i18n::text(
        "files.rename_failed",
        &[
            ("path".to_owned(), from.to_string()),
            ("error".to_owned(), error.to_string()),
        ],
        &format!("Cannot rename {from}: {error}"),
    )
}

/// `name` inside `directory`, or at the root when it is `None`.
pub(super) fn join_name(directory: Option<&WorkspacePath>, name: &str) -> String {
    directory.map_or_else(
        || name.to_owned(),
        |directory| format!("{}/{name}", directory.as_str()),
    )
}

/// A create failure as readable text, never the error's `Debug` form (#33).
pub(super) fn create_error(kind: CreateKind, error: &WorkspaceError) -> SharedString {
    i18n::text(
        "files.create_failed",
        &[
            ("kind".to_owned(), kind.noun().to_string()),
            ("error".to_owned(), error.to_string()),
        ],
        &format!("Cannot create {}: {error}", kind.noun()),
    )
}

/// Trims surrounding whitespace, then applies the name rules (#33).
pub(super) fn validated_entry_name(name: &str) -> Result<&str, &'static str> {
    let name = name.trim();
    if name.is_empty() {
        return Err("files.empty_name");
    }
    if matches!(name, "." | "..")
        || name
            .chars()
            .any(|character| matches!(character, '/' | '\\') || character.is_control())
    {
        return Err("files.invalid_name");
    }
    Ok(name)
}

pub(super) fn validated_name(name: &str, kind: CreateKind) -> Result<String, &'static str> {
    let name = validated_entry_name(name)?;
    if kind == CreateKind::Directory {
        return Ok(name.to_owned());
    }
    let markdown = name.rsplit_once('.').is_some_and(|(stem, extension)| {
        !stem.is_empty() && matches!(extension.to_ascii_lowercase().as_str(), "md" | "markdown")
    });
    if name.eq_ignore_ascii_case(".md") || name.eq_ignore_ascii_case(".markdown") {
        return Err("files.missing_stem");
    }
    Ok(if markdown {
        name.to_owned()
    } else {
        format!("{name}.md")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_names_are_validated_without_touching_paths() {
        assert_eq!(
            validated_name("中文 notes", CreateKind::MarkdownFile).as_deref(),
            Ok("中文 notes.md")
        );
        assert_eq!(
            validated_name("README.MARKDOWN", CreateKind::MarkdownFile).as_deref(),
            Ok("README.MARKDOWN")
        );
        assert_eq!(
            validated_name("中文 notes", CreateKind::Directory).as_deref(),
            Ok("中文 notes")
        );
        for invalid in ["", "  ", ".", "..", "../escape", "a/b", "a\\b", "a\0b"] {
            assert!(
                validated_name(invalid, CreateKind::Directory).is_err(),
                "{invalid:?}"
            );
            assert!(
                validated_name(invalid, CreateKind::MarkdownFile).is_err(),
                "{invalid:?}"
            );
        }
        assert!(validated_name(".md", CreateKind::MarkdownFile).is_err());
    }
}
