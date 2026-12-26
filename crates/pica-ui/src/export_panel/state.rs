use std::path::{Path, PathBuf};
use std::sync::Arc;

use pica_buffer::Revision;
use pica_export::{
    BundledEnvironment, ExportEnvironment, ExportError, ExportFormat, ExportJob, ExportReport,
    ExportStage, ExportTheme, OutputLayout, ReadyRuntime, RuntimeStatus, contains_emoji_chunks,
};
use pica_workbench::export_model::{
    Blocker, ExportOptions, ExportRun, ExportState, Failure, FormatControls, OutputCheck,
    RuntimeCheck, Unavailable, inspect_output, inspect_portable_directory, normalize_output,
    portable_file_name, retarget_output,
};
use pica_workspace::{DocumentId, WorkspaceSession};
use rune::{TextEdit, Waker};
use rune_kit::SelectState;

use crate::async_slot::{ProgressTaskSlot, TaskSlot, WakerSlot};
use crate::status_chrome::ToastSeverity;
use crate::ui_kit::RevealToast;

use super::EXPORT_TIMEOUT;
use super::messages::{default_output_for, failure_message, terminal_toast};

/// Identifies the active Markdown document targeted by the Export panel.
///
/// Holds only identity and paths — text, syntax tree, and revision are captured
/// copy-on-write when export starts.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ExportTarget {
    /// Document handle inside the workspace session.
    pub doc: DocumentId,
    /// Absolute path of the Markdown source file.
    pub source: PathBuf,
    /// Absolute workspace root used to sandbox portable-export assets.
    pub workspace_root: PathBuf,
    /// Effective global custom syntax rules merged with workspace `.pica-syntax.toml`.
    pub global_custom_syntax: pica_markdown::CustomSyntaxRuleSet,
}

impl ExportTarget {
    /// Directory containing the Markdown source file.
    #[must_use]
    pub(crate) fn directory(&self) -> PathBuf {
        self.source
            .parent()
            .map_or_else(PathBuf::new, Path::to_path_buf)
    }

    /// Document filename stem without its extension.
    #[must_use]
    pub(crate) fn stem(&self) -> String {
        self.source
            .file_stem()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned())
    }

    /// Document display filename.
    #[must_use]
    pub(crate) fn name(&self) -> String {
        self.source
            .file_name()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned())
    }
}

/// Active panel subject: an exportable Markdown document or the reason it is unavailable.
pub(crate) type TargetState = Result<ExportTarget, Unavailable>;

/// Terminal event emitted exactly once per submitted background export run.
///
/// Emitted even when the Export panel was closed while the job ran, so the
/// workbench displays one terminal toast (with a Reveal action on success).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExportTerminalEvent {
    /// Export finished and wrote `output`.
    Succeeded {
        /// Written output file or portable directory.
        output: PathBuf,
        /// Frozen document revision exported.
        revision: Revision,
        /// Local media targets left out during a portable export.
        skipped: Vec<String>,
    },
    /// Export failed with a localized explanation.
    Failed {
        /// Localized failure description.
        message: String,
    },
    /// Export was cancelled before completion.
    Cancelled,
}

/// Visual severity for a terminal export toast (unified with [`ToastSeverity`]).
pub(crate) type ExportToastKind = ToastSeverity;

/// Ready-to-display terminal toast specification derived from an [`ExportTerminalEvent`].
pub(crate) type ExportToast = RevealToast;

/// Result of polling [`ExportPanel`] on the UI thread.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ExportPoll {
    /// Whether any visible panel state changed this frame.
    pub changed: bool,
    /// Terminal events produced by exports that completed since the last poll.
    pub events: Vec<ExportTerminalEvent>,
}

/// Pending single-file overwrite confirmation bound to one document and path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingOverwrite {
    /// Document that triggered the overwrite prompt.
    pub doc: DocumentId,
    /// Target path that already exists on disk.
    pub output: PathBuf,
}

/// Per-window state machine and background worker host for single-document Export.
pub(crate) struct ExportPanel {
    pub(super) open: bool,
    pub(super) show_help: bool,
    pub(super) retired: bool,
    pub(super) check_started: bool,
    pub(super) environment: Arc<dyn ExportEnvironment>,
    pub(super) target: TargetState,
    pub(super) options: ExportOptions,
    pub(super) output: PathBuf,
    pub(super) output_edit: TextEdit,
    pub(super) assets_dir_edit: TextEdit,
    pub(super) split_media_by_kind: bool,
    pub(super) format_picker: SelectState,
    pub(super) state: ExportState,
    pub(super) pending_overwrite: Option<PendingOverwrite>,
    pub(super) emoji: Option<(DocumentId, Revision, bool)>,
    pub(super) last_report: Option<ExportReport>,
    pub(super) waker: WakerSlot,
    pub(super) check_task: TaskSlot<(u64, RuntimeStatus)>,
    pub(super) run_task:
        ProgressTaskSlot<(u64, ExportStage), (u64, Result<ExportReport, ExportError>)>,
}

impl Default for ExportPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ExportPanel {
    fn drop(&mut self) {
        self.state.cancel();
    }
}

impl ExportPanel {
    /// Creates a closed Export panel backed by the bundled installation runtime.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::with_environment(Arc::new(BundledEnvironment::installed()))
    }

    /// Creates a closed Export panel backed by an explicit [`ExportEnvironment`].
    #[must_use]
    pub(crate) fn with_environment(environment: Arc<dyn ExportEnvironment>) -> Self {
        let waker = WakerSlot::new();
        Self {
            open: false,
            show_help: false,
            retired: false,
            check_started: false,
            environment,
            target: Err(Unavailable::NoDocument),
            options: ExportOptions::default(),
            output: PathBuf::new(),
            output_edit: TextEdit::new(""),
            assets_dir_edit: TextEdit::new("assets"),
            split_media_by_kind: false,
            format_picker: SelectState::default(),
            state: ExportState::new(),
            pending_overwrite: None,
            emoji: None,
            last_report: None,
            check_task: TaskSlot::with_waker(waker.clone()),
            run_task: ProgressTaskSlot::with_waker(waker.clone()),
            waker,
        }
    }

    /// Installs the Rune [`Waker`] so worker stage/completion messages wake `poll`.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker.install(waker);
    }

    /// Whether the panel UI is currently open.
    #[must_use]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Opens the Export panel for `target` and verifies the runtime if not yet checked.
    pub(crate) fn open(&mut self, target: TargetState) {
        self.retired = false;
        self.open = true;
        self.show_help = false;
        self.set_target(target);
        if !self.check_started {
            self.verify_runtime(false);
        }
    }

    /// Hides the Export panel without cancelling any in-flight background export.
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.show_help = false;
        self.format_picker.close();
        self.pending_overwrite = None;
    }

    pub(super) const fn show_help(&self) -> bool {
        self.show_help
    }

    pub(super) fn toggle_help(&mut self) {
        self.show_help = !self.show_help;
    }

    /// Points the panel at another active tab without disturbing a running export.
    pub(crate) fn set_target(&mut self, target: TargetState) {
        if self.target == target {
            return;
        }
        self.state.clear_outcome();
        self.pending_overwrite = None;
        let next = default_output_for(&target, &self.options);
        self.set_output_internal(next);
        self.target = target;
    }

    /// Currently selected target format.
    #[must_use]
    pub(crate) fn format(&self) -> ExportFormat {
        self.options.format
    }

    /// Format-dependent option toggles applicable to the current format.
    #[must_use]
    pub(crate) fn controls(&self) -> FormatControls {
        self.options.controls()
    }

    /// Whether the next export writes a portable folder with `assets/`.
    #[must_use]
    pub(crate) fn is_portable(&self) -> bool {
        self.options.effective_portable()
    }

    /// Current destination file or directory path.
    #[must_use]
    pub(crate) fn output(&self) -> &Path {
        &self.output
    }

    /// Latest runtime verification state.
    #[must_use]
    pub(crate) fn check(&self) -> &RuntimeCheck {
        self.state.check()
    }

    /// Verified ready runtime, when available.
    #[must_use]
    pub(crate) fn ready(&self) -> Option<&ReadyRuntime> {
        match self.state.check() {
            RuntimeCheck::Done(RuntimeStatus::Ready(ready)) => Some(ready),
            _ => None,
        }
    }

    /// Current export run lifecycle state.
    #[must_use]
    pub(crate) fn run(&self) -> &ExportRun {
        self.state.run()
    }

    /// Whether an export is currently running in the background.
    #[must_use]
    pub(crate) fn is_running(&self) -> bool {
        self.state.is_running()
    }

    /// Pending overwrite confirmation prompt, if awaiting user approval.
    #[must_use]
    pub(crate) fn pending_overwrite(&self) -> Option<&PendingOverwrite> {
        self.pending_overwrite.as_ref()
    }

    /// Whether the format picker dropdown popup is currently open.
    #[must_use]
    pub(crate) fn format_picker_is_open(&self) -> bool {
        self.format_picker.is_open()
    }

    /// Whether the currently selected format + layout needs the bundled Pandoc runtime.
    /// Pure-Rust portable Markdown bundles (`OutputLayout::PortableMarkdownBundle`)
    /// run losslessly with zero Pandoc dependency.
    #[must_use]
    pub(crate) fn needs_pandoc_runtime(&self) -> bool {
        !(self.options.effective_portable() && self.options.format == ExportFormat::Markdown)
    }

    /// Current reason an export cannot be started, if any.
    #[must_use]
    pub(crate) fn blocker(&self) -> Option<Blocker> {
        let target = self.target.as_ref().map(|_| ()).map_err(|reason| *reason);
        let blocker = self.state.blocker(target);
        if !self.needs_pandoc_runtime()
            && matches!(blocker, Some(Blocker::Checking | Blocker::Runtime))
        {
            return None;
        }
        blocker
    }

    /// Switches target format and retargets the suggested output path.
    pub(crate) fn set_format(&mut self, format: ExportFormat) {
        if format == self.options.format {
            return;
        }
        let was_portable = self.options.effective_portable();
        let old = self.options.format;
        self.options.format = format;
        let next = if self.options.effective_portable() != was_portable {
            default_output_for(&self.target, &self.options)
        } else if was_portable {
            self.output.clone()
        } else {
            retarget_output(&self.output, old, format)
        };
        self.set_output_internal(next);
        self.pending_overwrite = None;
        self.state.clear_outcome();
    }

    /// Sets the light or dark export theme.
    pub(crate) fn set_theme(&mut self, theme: ExportTheme) {
        self.options.theme = theme;
    }

    /// Sets the `--standalone` option for formats that support fragments.
    pub(crate) fn set_standalone(&mut self, standalone: bool) {
        self.options.standalone = standalone;
    }

    /// Sets the HTML `--embed-resources` option.
    pub(crate) fn set_embed_resources(&mut self, embed: bool) {
        self.options.embed_resources = embed;
    }

    /// Switches between single-file output and a portable folder with `assets/`.
    pub(crate) fn set_portable(&mut self, portable: bool) {
        if self.options.portable == portable {
            return;
        }
        self.options.portable = portable;
        let next = default_output_for(&self.target, &self.options);
        self.set_output_internal(next);
        self.pending_overwrite = None;
        self.state.clear_outcome();
    }

    /// Sets the destination path, normalizing its extension for single-file exports.
    pub(crate) fn set_output(&mut self, output: &Path) {
        let next = if self.options.effective_portable() {
            output.to_path_buf()
        } else {
            normalize_output(output, self.options.format)
        };
        self.set_output_internal(next);
        self.pending_overwrite = None;
        self.state.clear_outcome();
    }

    /// Synchronizes `self.output` from user typing in the path field.
    pub(crate) fn sync_output_from_edit(&mut self) {
        self.output = PathBuf::from(self.output_edit.text.trim());
        self.pending_overwrite = None;
        self.state.clear_outcome();
    }

    /// Dismisses a pending overwrite prompt without starting the export.
    pub(crate) fn cancel_overwrite(&mut self) {
        self.pending_overwrite = None;
    }

    /// Re-verifies the bundled export runtime from scratch (Retry).
    pub(crate) fn recheck(&mut self) {
        if !self.retired {
            self.verify_runtime(true);
        }
    }

    /// Scans the active document once per `(DocumentId, Revision)` for emoji
    /// when PDF format is selected.
    pub(crate) fn refresh_pdf_emoji(&mut self, workspace: &WorkspaceSession) -> bool {
        if self.options.format != ExportFormat::Pdf {
            return false;
        }
        let Ok(target) = &self.target else {
            return false;
        };
        let Some(document) = workspace.document(target.doc) else {
            return false;
        };
        let key = (target.doc, document.revision());
        if let Some((doc, revision, found)) = self.emoji
            && (doc, revision) == key
        {
            return found;
        }
        let found = contains_emoji_chunks(document.text().chunks());
        self.emoji = Some((key.0, key.1, found));
        found
    }

    /// Cached PDF emoji detection result for pure view rendering.
    #[must_use]
    pub(crate) fn pdf_has_emoji(&self) -> bool {
        self.options.format == ExportFormat::Pdf
            && self.target.as_ref().is_ok_and(|target| {
                self.emoji
                    .is_some_and(|(doc, _, found)| doc == target.doc && found)
            })
    }

    /// Validates output safety and starts a single-document export.
    pub(crate) fn start_export(&mut self, workspace: &WorkspaceSession) -> bool {
        self.start_checked(false, workspace)
    }

    /// Confirms replacing an existing output file if document and path are unchanged.
    pub(crate) fn confirm_overwrite(&mut self, workspace: &WorkspaceSession) -> bool {
        let Some(asked) = self.pending_overwrite.take() else {
            return false;
        };
        let unchanged = self
            .target
            .as_ref()
            .is_ok_and(|target| target.doc == asked.doc)
            && self.output == asked.output;
        unchanged && self.start_checked(true, workspace)
    }

    /// Signals cancellation to the currently running background export, if any.
    pub(crate) fn cancel_export(&self) {
        self.state.cancel();
    }

    /// Drains background worker messages on the UI thread, emitting at most one
    /// [`ExportTerminalEvent`] per submitted export run.
    pub(crate) fn poll(&mut self) -> ExportPoll {
        let mut out = ExportPoll::default();
        if let Some((generation, status)) = self.check_task.poll()
            && self.state.finish_check(generation, status)
        {
            out.changed = true;
        }
        let run_poll = self.run_task.poll();
        if let Some((generation, stage)) = run_poll.progress
            && self.state.set_stage(generation, stage)
        {
            out.changed = true;
        }
        if let Some((generation, result)) = run_poll.finished
            && self.state.finish_run(generation, result)
        {
            out.changed = true;
            if let Some(event) = self.record_terminal_event() {
                out.events.push(event);
            }
        }
        out
    }

    /// Converts a terminal event into a localized toast specification with a Reveal action.
    #[must_use]
    pub(crate) fn toast_for(&self, event: &ExportTerminalEvent) -> ExportToast {
        terminal_toast(event, self.last_report.as_ref())
    }

    fn set_output_internal(&mut self, output: PathBuf) {
        self.output_edit = TextEdit::new(output.to_string_lossy().into_owned());
        self.output = output;
    }

    fn verify_runtime(&mut self, force: bool) {
        self.check_started = true;
        let generation = self.state.begin_check();
        let environment = Arc::clone(&self.environment);
        let spawned = self.check_task.start("pica-export-runtime-check", move || {
            let status = if force {
                environment.recheck()
            } else {
                environment.status()
            };
            (generation, status)
        });
        if let Err(error) = spawned {
            let _ = self.state.finish_check(
                generation,
                RuntimeStatus::Missing {
                    what: format!("could not verify export runtime: {error}"),
                },
            );
        }
    }

    fn start_checked(&mut self, confirmed: bool, workspace: &WorkspaceSession) -> bool {
        if self.retired || self.blocker().is_some() {
            return false;
        }
        if self.output.as_os_str().is_empty() {
            self.state.reject(Failure::OutputIsDirectory);
            return false;
        }
        let Ok(target) = self.target.clone() else {
            return false;
        };
        let check = if self.options.effective_portable() {
            inspect_portable_directory(&self.output)
        } else {
            let normalized = normalize_output(&self.output, self.options.format);
            if normalized != self.output {
                self.set_output_internal(normalized);
            }
            inspect_output(&self.output, &target.source)
        };
        let rejection = match check {
            OutputCheck::IsSource => Some(Failure::OutputIsSource),
            OutputCheck::IsDirectory => Some(Failure::OutputIsDirectory),
            OutputCheck::Occupied => Some(Failure::OutputOccupied),
            OutputCheck::Replaces if !confirmed => {
                self.pending_overwrite = Some(PendingOverwrite {
                    doc: target.doc,
                    output: self.output.clone(),
                });
                return false;
            }
            OutputCheck::Replaces | OutputCheck::Free => None,
        };
        if let Some(failure) = rejection {
            self.state.reject(failure);
            return false;
        }
        self.begin_export(&target, workspace)
    }

    fn begin_export(&mut self, target: &ExportTarget, workspace: &WorkspaceSession) -> bool {
        let needs_runtime = self.needs_pandoc_runtime();
        let ready = if needs_runtime {
            let Some(ready) = self.ready().cloned() else {
                return false;
            };
            Some(ready)
        } else {
            None
        };
        let Some(job) = self.capture(target, workspace) else {
            self.state.reject(Failure::DocumentClosed);
            return false;
        };
        let Some((generation, cancel)) = self.state.begin_run(target.name(), job.revision) else {
            return false;
        };
        let environment = Arc::clone(&self.environment);
        let spawned = self
            .run_task
            .start("pica-document-export", None, move |progress| {
                let result = if let Some(ready) = ready.as_ref() {
                    job.run(&*environment, ready, &cancel, &mut |stage| {
                        progress.report((generation, stage));
                    })
                } else {
                    job.run_markdown_bundle(&mut |stage| {
                        progress.report((generation, stage));
                    })
                    .unwrap_or_else(|| {
                        Err(ExportError::RuntimeUnavailable {
                            detail: "bundled export runtime is not ready".to_owned(),
                        })
                    })
                };
                (generation, result)
            });
        if let Err(error) = spawned {
            self.run_task.inject_result((
                generation,
                Err(ExportError::Io {
                    context: "starting export worker".to_owned(),
                    source: error,
                }),
            ));
            return false;
        }
        true
    }

    fn capture(&self, target: &ExportTarget, workspace: &WorkspaceSession) -> Option<ExportJob> {
        let document = workspace.document(target.doc)?;
        let workspace_glossary =
            pica_workspace::GlossaryVault::load(&target.workspace_root, None).to_entries();
        Some(ExportJob {
            tree: document.syntax().clone(),
            source: document.text().clone(),
            revision: document.revision(),
            document_dir: target.directory(),
            resource_root: Some(target.workspace_root.clone()),
            format: self.options.format,
            theme: self.options.theme,
            standalone: self.options.effective_standalone(),
            embed_resources: self.options.effective_embed(),
            output: self.output.clone(),
            layout: if self.options.effective_portable() {
                if self.options.format == ExportFormat::Markdown {
                    let assets_dir = self.assets_dir_edit.text.trim();
                    OutputLayout::PortableMarkdownBundle {
                        file_name: portable_file_name(&target.stem(), self.options.format),
                        resource_root: target.workspace_root.clone(),
                        assets_dir: if assets_dir.is_empty() {
                            "assets".to_owned()
                        } else {
                            assets_dir.to_owned()
                        },
                        split_by_kind: self.split_media_by_kind,
                        media_base_url: None,
                        public_url_profile: None,
                    }
                } else {
                    OutputLayout::PortableDirectory {
                        file_name: portable_file_name(&target.stem(), self.options.format),
                        resource_root: target.workspace_root.clone(),
                    }
                }
            } else {
                OutputLayout::SingleFile
            },
            timeout: EXPORT_TIMEOUT,
            custom_syntax: crate::custom_syntax::effective_custom_syntax(
                &target.global_custom_syntax,
                &crate::custom_syntax::load_workspace_custom_syntax(&target.workspace_root),
            ),
            workspace_glossary,
            glossary_mode: pica_export::GlossaryExportMode::default(),
        })
    }

    fn record_terminal_event(&mut self) -> Option<ExportTerminalEvent> {
        match self.state.run() {
            ExportRun::Succeeded(report) => {
                let report = report.clone();
                let event = ExportTerminalEvent::Succeeded {
                    output: report.output.clone(),
                    revision: report.revision,
                    skipped: report.skipped.clone(),
                };
                self.last_report = Some(report);
                Some(event)
            }
            ExportRun::Failed(Failure::Cancelled) => Some(ExportTerminalEvent::Cancelled),
            ExportRun::Failed(failure) => Some(ExportTerminalEvent::Failed {
                message: failure_message(failure),
            }),
            ExportRun::Idle | ExportRun::Running { .. } | ExportRun::Rejected(_) => None,
        }
    }
}
