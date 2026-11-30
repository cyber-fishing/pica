//! The words of the export panel: every sentence it shows, built from the
//! state it describes.

use gpui::SharedString;
use pica_export::{ExportReport, RuntimeStatus};

use super::state::{Blocker, Check, Failure};
use super::target::Unavailable;
use crate::i18n;

fn arg(name: &str, value: impl ToString) -> (String, String) {
    (name.to_owned(), value.to_string())
}

/// The one-line health of the bundled runtime.
pub(crate) fn check_message(check: &Check) -> SharedString {
    match check {
        Check::Checking => i18n::tr("export.runtime_checking"),
        Check::Done(status) => status_message(status),
    }
}

/// The status line for a finished check: both pinned versions when ready,
/// otherwise what is wrong.
pub(crate) fn status_message(status: &RuntimeStatus) -> SharedString {
    let with_detail = |key: &str, detail: &str, fallback: &str| {
        i18n::text(key, &[arg("detail", detail)], fallback)
    };
    match status {
        RuntimeStatus::Ready(ready) => i18n::text(
            "export.runtime_ready",
            &[
                arg("pandoc", &ready.pandoc().version),
                arg("typst", &ready.typst().version),
            ],
            "Bundled export runtime ready",
        ),
        RuntimeStatus::Missing { what } => with_detail(
            "export.runtime_missing",
            what,
            "The bundled export runtime is missing",
        ),
        RuntimeStatus::Corrupt { what } => with_detail(
            "export.runtime_corrupt",
            what,
            "The bundled export runtime is damaged",
        ),
        RuntimeStatus::Incompatible { what } => with_detail(
            "export.runtime_incompatible",
            what,
            "The bundled export runtime does not match this version of Pica",
        ),
    }
}

/// Whether the reinstall instructions go with this check result. They are the
/// only remedy: there is no path to choose and nothing to download.
pub(crate) fn needs_repair_hint(check: &Check) -> bool {
    matches!(check, Check::Done(status) if status.ready().is_none())
}

/// Why there is nothing to export.
pub(crate) fn unavailable_message(reason: Unavailable) -> SharedString {
    i18n::tr(match reason {
        Unavailable::NoDocument => "export.unavailable_no_document",
        Unavailable::Pdf => "export.unavailable_pdf",
        Unavailable::Resource => "export.unavailable_resource",
        Unavailable::Settings => "export.unavailable_settings",
    })
}

/// A sentence for a blocker that the runtime status line does not already
/// explain.
pub(crate) fn blocker_message(blocker: Blocker) -> Option<SharedString> {
    match blocker {
        Blocker::Target(reason) => Some(unavailable_message(reason)),
        Blocker::Checking | Blocker::Runtime | Blocker::Busy => None,
    }
}

/// Why an export did not produce a file.
pub(crate) fn failure_message(failure: &Failure) -> SharedString {
    match failure {
        Failure::Cancelled => i18n::tr("export.failed_cancelled"),
        Failure::Timeout => i18n::tr("export.failed_timeout"),
        Failure::OutputIsSource => i18n::tr("export.failed_output_is_source"),
        Failure::OutputIsDirectory => i18n::tr("export.failed_output_is_directory"),
        Failure::OutputOccupied => i18n::tr("export.failed_output_occupied"),
        Failure::DocumentClosed => i18n::tr("export.failed_document_closed"),
        Failure::Mermaid { index, message } => i18n::text(
            "export.failed_mermaid",
            &[arg("index", index + 1), arg("message", message)],
            "A diagram could not be rendered",
        ),
        Failure::Runtime(detail) => i18n::text(
            "export.failed_runtime",
            &[arg("detail", detail)],
            "The bundled export runtime cannot be used",
        ),
        Failure::Converter {
            tool,
            status,
            stderr,
        } => i18n::text(
            "export.failed_converter",
            &[
                arg("tool", tool),
                arg(
                    "status",
                    status.map_or_else(|| "signal".to_owned(), |code| code.to_string()),
                ),
                arg("stderr", stderr.trim()),
            ],
            "A converter failed",
        ),
        Failure::Other(message) => i18n::text(
            "export.failed_other",
            &[arg("message", message)],
            "The export failed",
        ),
    }
}

/// The success sentence: which revision went where, and for a portable
/// directory how many media files came with it and what was left out.
pub(crate) fn success_message(report: &ExportReport) -> SharedString {
    let args = [
        arg("revision", report.revision.get()),
        arg("path", report.output.display()),
        arg("assets", report.assets),
        arg("skipped", report.skipped.len()),
    ];
    let key = match (report.portable, report.skipped.is_empty()) {
        (false, _) => "export.done",
        (true, true) => "export.done_portable",
        (true, false) => "export.done_portable_skipped",
    };
    i18n::text(key, &args, "Exported")
}

/// The note that the document moved on after an export.
pub(crate) fn edited_since_message(current: u64) -> SharedString {
    i18n::text(
        "export.done_edited_since",
        &[arg("current", current)],
        "The document has changed since",
    )
}
