//! The words of the export panel: every sentence it shows, built from the
//! state it describes.

use gpui::SharedString;
use pica_export::{
    ExecutableProblem, ExportReport, InvalidExecutable, PandocLocation, PandocSource, PandocStatus,
    PdfEngine,
};

use super::state::{Blocker, Check, Failure};
use super::target::Unavailable;
use crate::i18n;

fn arg(name: &str, value: impl ToString) -> (String, String) {
    (name.to_owned(), value.to_string())
}

/// The one-line result of the pandoc check.
pub(crate) fn check_message(check: &Check) -> SharedString {
    match check {
        Check::Checking => i18n::tr("export.status_checking"),
        Check::Done(status) => status_message(status),
    }
}

/// The status portion of a detailed discovery result.
pub(crate) fn status_message(status: &PandocStatus) -> SharedString {
    match status {
        PandocStatus::Available(ready) => i18n::text(
            "export.status_available",
            &[
                arg("version", ready.info.version),
                arg("path", ready.info.path.display()),
            ],
            "Pandoc is available",
        ),
        PandocStatus::NotFound => i18n::tr("export.status_not_found"),
        PandocStatus::Outdated { found } => i18n::text(
            "export.status_outdated",
            &[arg("found", found)],
            "Pandoc is too old",
        ),
        PandocStatus::TimedOut => i18n::tr("export.status_timed_out"),
        PandocStatus::Failed { message } => i18n::text(
            "export.status_failed",
            &[arg("message", message)],
            "Pandoc could not be started",
        ),
    }
}

/// The actual path and discovery source, including when probing failed.
pub(crate) fn location_message(location: &PandocLocation) -> SharedString {
    let source = i18n::tr(match location.source {
        PandocSource::Setting => "export.source_setting",
        PandocSource::Environment => "export.source_environment",
        PandocSource::Path => "export.source_path",
        PandocSource::Fallback => "export.source_fallback",
    });
    i18n::text(
        "export.detected_path",
        &[arg("path", location.path.display()), arg("source", source)],
        "Detected Pandoc path and source",
    )
}

fn invalid_reason(problem: ExecutableProblem) -> SharedString {
    i18n::tr(match problem {
        ExecutableProblem::Missing => "export.invalid_missing",
        ExecutableProblem::NotFile => "export.invalid_not_file",
        ExecutableProblem::NotExecutable => "export.invalid_not_executable",
        ExecutableProblem::Inaccessible => "export.invalid_inaccessible",
    })
}

/// Why a persisted setting was skipped in favor of later discovery sources.
pub(crate) fn fallback_warning(invalid: &InvalidExecutable) -> SharedString {
    i18n::text(
        "export.invalid_configured",
        &[
            arg("path", invalid.path.display()),
            arg("reason", invalid_reason(invalid.problem)),
        ],
        "The configured Pandoc path is invalid; using fallback discovery",
    )
}

/// Why a manually selected file cannot be saved as the Pandoc executable.
pub(crate) fn invalid_executable_message(invalid: &InvalidExecutable) -> SharedString {
    i18n::text(
        "export.invalid_selection",
        &[
            arg("path", invalid.path.display()),
            arg("reason", invalid_reason(invalid.problem)),
        ],
        "The selected Pandoc path is invalid",
    )
}

/// Whether the install instructions go with this check result.
pub(crate) fn needs_install_hint(check: &Check) -> bool {
    matches!(
        check,
        Check::Done(PandocStatus::NotFound | PandocStatus::Outdated { .. })
    )
}

/// Why there is nothing to export.
pub(crate) fn unavailable_message(reason: Unavailable) -> SharedString {
    i18n::tr(match reason {
        Unavailable::NoDocument => "export.unavailable_no_document",
        Unavailable::Pdf => "export.unavailable_pdf",
        Unavailable::Settings => "export.unavailable_settings",
    })
}

/// A sentence for a blocker that the pandoc status line does not already
/// explain.
pub(crate) fn blocker_message(blocker: Blocker) -> Option<SharedString> {
    match blocker {
        Blocker::Target(reason) => Some(unavailable_message(reason)),
        Blocker::NoPdfEngine => Some(i18n::tr("export.pdf_engine_missing")),
        Blocker::Checking | Blocker::Pandoc | Blocker::Busy => None,
    }
}

/// The detected PDF engines as a sentence.
pub(crate) fn engines_message(engines: &[PdfEngine]) -> SharedString {
    let names: Vec<&str> = engines
        .iter()
        .map(|engine| engine.executable_name())
        .collect();
    i18n::text(
        "export.pdf_engine_found",
        &[arg("engines", names.join(", "))],
        "PDF engines found",
    )
}

/// Why an export did not produce a file.
pub(crate) fn failure_message(failure: &Failure) -> SharedString {
    match failure {
        Failure::Cancelled => i18n::tr("export.failed_cancelled"),
        Failure::Timeout => i18n::tr("export.failed_timeout"),
        Failure::NoPdfEngine => i18n::tr("export.pdf_engine_missing"),
        Failure::OutputIsSource => i18n::tr("export.failed_output_is_source"),
        Failure::OutputIsDirectory => i18n::tr("export.failed_output_is_directory"),
        Failure::OutputOccupied => i18n::tr("export.failed_output_occupied"),
        Failure::DocumentClosed => i18n::tr("export.failed_document_closed"),
        Failure::Mermaid { index, message } => i18n::text(
            "export.failed_mermaid",
            &[arg("index", index + 1), arg("message", message)],
            "A diagram could not be rendered",
        ),
        Failure::Pandoc { status, stderr } => i18n::text(
            "export.failed_pandoc",
            &[
                arg(
                    "status",
                    status.map_or_else(|| "signal".to_owned(), |code| code.to_string()),
                ),
                arg("stderr", stderr.trim()),
            ],
            "Pandoc failed",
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
