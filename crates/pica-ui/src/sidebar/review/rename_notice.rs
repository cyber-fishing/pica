//! Human-readable state of a rename whose reference updates did not all land.

use gpui::SharedString;
use pica_mcp::{ProposalManifest, ProposalOutcome};

/// Names the reference updates that failed after the entry had already moved.
/// `None` for every other outcome, including a rename that fully applied.
pub(super) fn partial_notice(outcome: &ProposalOutcome) -> Option<SharedString> {
    let ProposalOutcome::Renamed {
        updates,
        remaining: Some(_),
        ..
    } = outcome
    else {
        return None;
    };
    let failed: Vec<&str> = updates
        .iter()
        .filter(|update| update.apply_error.is_some())
        .map(|update| update.path.as_str())
        .collect();
    let args = [
        ("failed".to_owned(), failed.len().to_string()),
        ("total".to_owned(), updates.len().to_string()),
        ("paths".to_owned(), failed.join(", ")),
    ];
    Some(crate::i18n::text(
        "review.rename_partial",
        &args,
        &format!(
            "Moved, but {} of {} link updates failed: {}",
            failed.len(),
            updates.len(),
            failed.join(", ")
        ),
    ))
}

/// Warns that the rename plan could not scan some Markdown files.
pub(super) fn skipped_notice(manifest: &ProposalManifest) -> Option<SharedString> {
    if manifest.skipped.is_empty() {
        return None;
    }
    let paths = manifest.skipped.join(", ");
    Some(crate::i18n::text(
        "review.rename_skipped",
        &[("paths".to_owned(), paths.clone())],
        &format!("Links in unreadable files are not updated: {paths}"),
    ))
}
