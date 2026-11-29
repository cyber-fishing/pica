//! Name rules and readable errors for the Files panel's create and rename forms.

use gpui::SharedString;
use pica_workspace::{WorkspaceError, WorkspacePath, markdown_name_parts};

use super::CreateKind;
use crate::i18n;

/// The byte range selected when a rename dialog opens: only the stem for
/// Markdown, the whole name for directories and other files.
pub(super) fn rename_selection(from: &WorkspacePath) -> std::ops::Range<usize> {
    let name = from.file_name();
    let end = markdown_name_parts(name)
        .filter(|(stem, _)| !stem.is_empty())
        .map_or(name.len(), |(stem, _)| stem.len());
    0..end
}

/// Warns when a Markdown extension is changed or removed. ASCII-case-only
/// extension changes are harmless and do not trigger a second confirmation.
pub(super) fn markdown_extension_warning(
    from: &WorkspacePath,
    new_name: &str,
) -> Option<SharedString> {
    let (stem, before) = markdown_name_parts(from.file_name())?;
    if stem.is_empty() {
        return None;
    }
    let after = new_name
        .trim()
        .rsplit_once('.')
        .and_then(|(stem, extension)| (!stem.is_empty()).then_some(extension));
    let changed = after.is_none_or(|after| !before.eq_ignore_ascii_case(after));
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
    match markdown_name_parts(name) {
        Some(("", _)) => Err("files.missing_stem"),
        Some(_) => Ok(name.to_owned()),
        None => Ok(format!("{name}.md")),
    }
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
        for missing_stem in [".md", " .mArKdOwN "] {
            assert_eq!(
                validated_name(missing_stem, CreateKind::MarkdownFile),
                Err("files.missing_stem")
            );
        }
        assert_eq!(
            validated_name("  笔记.🙂  ", CreateKind::MarkdownFile).as_deref(),
            Ok("笔记.🙂.md")
        );
    }
}
