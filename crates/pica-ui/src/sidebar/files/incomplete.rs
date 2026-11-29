//! Confirmation for a rename whose reference plan could not scan every
//! Markdown file (#127). Confirming runs the same plan/apply path with the
//! incomplete plan explicitly accepted.

use std::path::PathBuf;

use gpui::{Context, SharedString, Window};
use pica_workspace::WorkspacePath;

use super::FilesPanel;
use super::moves::move_error;
use crate::components::{ConfirmDialog, ToastKind, toast};
use crate::i18n;

/// Skipped files named in the dialog before the rest is summarised.
const LISTED: usize = 10;

/// The skipped files, one per line, capped at [`LISTED`] with a trailing
/// "and N more".
pub(super) fn skipped_summary(skipped: &[PathBuf]) -> String {
    let mut lines: Vec<String> = skipped
        .iter()
        .take(LISTED)
        .map(|path| path.display().to_string())
        .collect();
    let more = skipped.len().saturating_sub(LISTED);
    if more > 0 {
        lines.push(
            i18n::text(
                "files.rename_incomplete_more",
                &[("count".to_owned(), more.to_string())],
                &format!("and {more} more"),
            )
            .to_string(),
        );
    }
    lines.join("\n")
}

impl FilesPanel {
    /// Asks whether to rename although `skipped` files could not be scanned
    /// for links. Confirming repeats the rename with the incomplete plan
    /// accepted; cancelling changes nothing.
    pub(super) fn confirm_incomplete_rename(
        &mut self,
        from: &WorkspacePath,
        relative: &str,
        skipped: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let files = cx.entity();
        let (from, relative) = (from.clone(), relative.to_owned());
        let title = i18n::tr("files.rename_incomplete_title");
        let message = i18n::text(
            "files.rename_incomplete_message",
            &[("files".to_owned(), skipped_summary(skipped))],
            &format!(
                "These files could not be read, so links in them will not be updated:\n{}",
                skipped_summary(skipped)
            ),
        );
        window.focus(&self.focus_handle, cx);
        ConfirmDialog::new(title, message)
            .confirm_label(i18n::tr("files.rename_incomplete_confirm"))
            .open(window, cx, move |window, cx| {
                files.update(cx, |this, cx| {
                    this.relocate_confirmed(&from, &relative, window, cx);
                });
            });
    }

    fn relocate_confirmed(
        &mut self,
        from: &WorkspacePath,
        relative: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.relocate(from, relative, true, cx) {
            Ok(to) => {
                self.select_path(&to);
                self.reveal(&to, cx);
                cx.emit(super::FilesEvent::Renamed {
                    from: from.clone(),
                    to,
                });
            }
            Err(error) => {
                self.tree.refresh(self.model.read(cx).session());
                let message: SharedString = move_error(from, &error);
                toast(window, cx, ToastKind::Error, message);
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_is_capped_and_counts_the_rest() {
        let skipped: Vec<PathBuf> = (0..13)
            .map(|n| PathBuf::from(format!("坏 {n} 🙂.md")))
            .collect();
        let summary = skipped_summary(&skipped);
        assert_eq!(summary.lines().count(), 11);
        assert!(summary.contains("坏 9 🙂.md"));
        assert!(!summary.contains("坏 10 🙂.md"));
        // Locale selection is process-wide and other unit tests change it.
        // Check the exact translated line for every shipped locale instead of
        // assuming this parallel test happens to observe English.
        let expected = i18n::LOCALES.map(|locale| {
            let template = crate::_rust_i18n_try_translate(locale, "files.rename_incomplete_more")
                .expect("shipped translation");
            i18n::fill(&template, &[("count".to_owned(), "3".to_owned())])
        });
        assert!(
            expected.iter().any(|line| summary.ends_with(line)),
            "{summary}"
        );
    }

    #[test]
    fn short_lists_have_no_summary_line() {
        let summary = skipped_summary(&[PathBuf::from("a.md")]);
        assert_eq!(summary, "a.md");
    }
}
