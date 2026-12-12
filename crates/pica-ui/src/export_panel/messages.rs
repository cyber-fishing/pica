use std::path::PathBuf;

use pica_export::{ExportReport, ExportStage, RuntimeStatus};
use pica_workbench::export_model::{
    ExportOptions, Failure, RuntimeCheck, Unavailable, default_output,
};

use crate::i18n;

use super::state::{ExportTerminalEvent, ExportToast, ExportToastKind, TargetState};

pub(super) fn default_output_for(target: &TargetState, options: &ExportOptions) -> PathBuf {
    match target {
        Ok(target) => default_output(&target.directory(), &target.stem(), options),
        Err(_) => PathBuf::new(),
    }
}

/// Localized one-line summary of the bundled runtime check.
#[must_use]
pub(crate) fn check_message(check: &RuntimeCheck) -> String {
    match check {
        RuntimeCheck::Checking => i18n::tr("export.runtime_checking"),
        RuntimeCheck::Done(status) => status_message(status),
    }
}

/// Localized status text for a completed runtime check.
#[must_use]
pub(crate) fn status_message(status: &RuntimeStatus) -> String {
    match status {
        RuntimeStatus::Ready(ready) => i18n::tr_fmt!(
            "export.runtime_ready",
            pandoc => &ready.pandoc().version,
            typst => &ready.typst().version
        ),
        RuntimeStatus::Missing { what } => i18n::tr_fmt!("export.runtime_missing", detail => what),
        RuntimeStatus::Corrupt { what } => i18n::tr_fmt!("export.runtime_corrupt", detail => what),
        RuntimeStatus::Incompatible { what } => {
            i18n::tr_fmt!("export.runtime_incompatible", detail => what)
        }
    }
}

/// Whether the reinstall repair hint accompanies this runtime check result.
#[must_use]
pub(crate) fn needs_repair_hint(check: &RuntimeCheck) -> bool {
    matches!(check, RuntimeCheck::Done(status) if status.ready().is_none())
}

/// Localized explanation for why the active tab cannot be exported.
#[must_use]
pub(crate) fn unavailable_message(reason: Unavailable) -> String {
    i18n::tr(match reason {
        Unavailable::NoDocument => "export.unavailable_no_document",
        Unavailable::Pdf => "export.unavailable_pdf",
        Unavailable::Resource => "export.unavailable_resource",
        Unavailable::Settings => "export.unavailable_settings",
    })
}

/// Localized label for a running [`ExportStage`].
#[must_use]
pub(crate) fn stage_message(stage: ExportStage) -> String {
    i18n::tr(match stage {
        ExportStage::Preparing => "export.task_preparing",
        ExportStage::Converting => "export.task_converting",
    })
}

/// Localized success sentence for a completed [`ExportReport`].
#[must_use]
pub(crate) fn success_message(report: &ExportReport) -> String {
    let key = match (report.portable, report.skipped.is_empty()) {
        (false, _) => "export.done",
        (true, true) => "export.done_portable",
        (true, false) => "export.done_portable_skipped",
    };
    i18n::tr_fmt!(
        key,
        revision => report.revision.get(),
        path => report.output.display(),
        assets => report.assets,
        skipped => report.skipped.len()
    )
}

/// Localized explanation for a structured export [`Failure`].
#[must_use]
pub(crate) fn failure_message(failure: &Failure) -> String {
    match failure {
        Failure::Cancelled => i18n::tr("export.failed_cancelled"),
        Failure::Timeout => i18n::tr("export.failed_timeout"),
        Failure::OutputIsSource => i18n::tr("export.failed_output_is_source"),
        Failure::OutputIsDirectory => i18n::tr("export.failed_output_is_directory"),
        Failure::OutputOccupied => i18n::tr("export.failed_output_occupied"),
        Failure::DocumentClosed => i18n::tr("export.failed_document_closed"),
        Failure::Mermaid { index, message } => {
            i18n::tr_fmt!("export.failed_mermaid", index => index + 1, message => message)
        }
        Failure::Runtime(detail) => i18n::tr_fmt!("export.failed_runtime", detail => detail),
        Failure::Converter {
            tool,
            status,
            stderr,
        } => {
            i18n::tr_fmt!("export.failed_converter", tool => tool, status => status.map_or_else(|| "signal".to_owned(), |c| c.to_string()), stderr => stderr.trim())
        }
        Failure::Other(message) => i18n::tr_fmt!("export.failed_other", message => message),
    }
}

/// Builds a terminal toast specification matching desktop `export.reveal` behavior.
#[must_use]
pub(crate) fn terminal_toast(
    event: &ExportTerminalEvent,
    report: Option<&ExportReport>,
) -> ExportToast {
    match event {
        ExportTerminalEvent::Succeeded {
            output,
            revision,
            skipped,
        } => {
            let message = match report {
                Some(r) if r.output == *output && r.revision == *revision => success_message(r),
                _ => {
                    let key = if skipped.is_empty() {
                        "export.done"
                    } else {
                        "export.done_portable_skipped"
                    };
                    i18n::tr_fmt!(
                        key,
                        revision => revision.get(),
                        path => output.display(),
                        assets => 0usize,
                        skipped => skipped.len()
                    )
                }
            };
            ExportToast {
                kind: ExportToastKind::Success,
                message,
                reveal_path: Some(output.clone()),
                reveal_label: Some(i18n::tr("export.reveal")),
            }
        }
        ExportTerminalEvent::Cancelled => ExportToast {
            kind: ExportToastKind::Info,
            message: failure_message(&Failure::Cancelled),
            reveal_path: None,
            reveal_label: None,
        },
        ExportTerminalEvent::Failed { message } => ExportToast {
            kind: ExportToastKind::Error,
            message: message.clone(),
            reveal_path: None,
            reveal_label: None,
        },
    }
}
