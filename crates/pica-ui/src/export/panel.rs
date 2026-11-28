//! The export panel: its state, its background tasks and its commands. How
//! it looks is in `view.rs`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, PathPromptOptions,
    SharedString, Subscription, Task, Window,
};
use pica_buffer::Revision;
use pica_export::{
    ExportFormat, PandocCheck, PandocEnvironment, PandocReady, PandocStatus, validate_executable,
};
use pica_workspace::DocumentId;

use super::options::{
    ExportOptions, FORMATS, FormatControls, default_output, format_from_value, format_value,
    normalize_output, retarget_output,
};
use super::output::{OutputCheck, inspect, inspect_directory};
use super::state::{Blocker, Check, ExportState, Failure, Run};
use super::target::{TargetState, same_target};
use super::tasks::Latch;
use crate::components::{ConfirmDialog, Select, SelectEvent};
use crate::i18n;
use crate::settings::SettingsManager;

/// What the panel asks of the workbench.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportEvent {
    /// Close the panel.
    Close,
}

/// The non-modal export panel of one workbench window.
pub struct ExportPanel {
    pub(super) environment: Arc<dyn PandocEnvironment>,
    pub(super) settings: Entity<SettingsManager>,
    pub(super) target: TargetState,
    pub(super) options: ExportOptions,
    pub(super) output: PathBuf,
    pub(super) state: ExportState,
    pub(super) settings_error: Option<SharedString>,
    pub(super) focus: FocusHandle,
    pub(super) format_select: Entity<Select>,
    pub(super) engine_select: Option<Entity<Select>>,
    pub(super) check_task: Task<()>,
    pub(super) run_task: Task<()>,
    /// The document the latest export was started for.
    pub(super) run_doc: Option<DocumentId>,
    /// Opens when the latest export's background job has returned.
    pub(super) finished: Option<Arc<Latch>>,
    _format_events: Subscription,
    pub(super) _engine_events: Option<Subscription>,
}

impl EventEmitter<ExportEvent> for ExportPanel {}

impl Drop for ExportPanel {
    /// Closing the panel stops the export it still runs.
    fn drop(&mut self) {
        self.state.cancel();
    }
}

impl ExportPanel {
    /// A panel for `target` that talks to the machine through `environment`.
    /// It starts checking for pandoc at once.
    pub(crate) fn new(
        environment: Arc<dyn PandocEnvironment>,
        settings: Entity<SettingsManager>,
        target: TargetState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let options = ExportOptions::default();
        let format_select = cx.new(|cx| {
            Select::new(
                FORMATS
                    .iter()
                    .map(|(format, key)| (format_value(*format).into(), i18n::tr(key))),
                Some(format_value(options.format)),
                window,
                cx,
            )
        });
        let format_events = cx.subscribe_in(
            &format_select,
            window,
            |this, _, SelectEvent::Changed(value), _, cx| {
                if let Some(format) = format_from_value(value) {
                    this.apply_format(format, cx);
                }
            },
        );
        let mut panel = Self {
            environment,
            settings,
            output: default_output_for(&target, &options),
            target,
            options,
            state: ExportState::new(),
            settings_error: None,
            focus: cx.focus_handle(),
            format_select,
            engine_select: None,
            check_task: Task::ready(()),
            run_task: Task::ready(()),
            run_doc: None,
            finished: None,
            _format_events: format_events,
            _engine_events: None,
        };
        panel.recheck(window, cx);
        panel
    }

    /// Points the panel at another tab. A running export is bound to the
    /// document it captured and carries on; the outcome of a finished one is
    /// forgotten, since it was about another document.
    pub(crate) fn set_target(&mut self, target: TargetState, cx: &mut Context<Self>) {
        if same_target(&self.target, &target) {
            return;
        }
        self.state.clear_outcome();
        self.output = default_output_for(&target, &self.options);
        self.target = target;
        cx.notify();
    }

    /// The format the next export writes.
    #[must_use]
    pub fn format(&self) -> ExportFormat {
        self.options.format
    }

    /// Chooses the format and keeps the drop-down in step.
    pub fn set_format(
        &mut self,
        format: ExportFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.format_select.update(cx, |select, cx| {
            select.set_selected(format_value(format), window, cx)
        });
        self.apply_format(format, cx);
    }

    fn apply_format(&mut self, format: ExportFormat, cx: &mut Context<Self>) {
        if format == self.options.format {
            return;
        }
        let was_portable = self.options.effective_portable();
        let old = self.options.format;
        self.options.format = format;
        self.output = if self.options.effective_portable() != was_portable {
            default_output_for(&self.target, &self.options)
        } else if was_portable {
            self.output.clone()
        } else {
            retarget_output(&self.output, old, format)
        };
        self.state.clear_outcome();
        cx.notify();
    }

    /// Chooses between one file and a portable folder with the document and
    /// its media. The suggested output follows, since a folder and a file are
    /// named differently.
    pub fn set_portable(&mut self, portable: bool, cx: &mut Context<Self>) {
        if self.options.portable == portable {
            return;
        }
        self.options.portable = portable;
        self.output = default_output_for(&self.target, &self.options);
        self.state.clear_outcome();
        cx.notify();
    }

    /// Whether the next export writes a portable folder.
    #[must_use]
    pub fn is_portable(&self) -> bool {
        self.options.effective_portable()
    }

    /// The controls the current format has.
    #[must_use]
    pub fn controls(&self) -> FormatControls {
        self.options.controls()
    }

    /// The file the next export writes.
    #[must_use]
    pub fn output(&self) -> &Path {
        &self.output
    }

    /// Sets the output file, giving it the format's extension if it has none.
    pub fn set_output(&mut self, output: &Path, cx: &mut Context<Self>) {
        self.output = if self.options.effective_portable() {
            output.to_path_buf()
        } else {
            normalize_output(output, self.options.format)
        };
        self.state.clear_outcome();
        cx.notify();
    }

    /// Asks for the output file with the platform's save panel.
    pub fn choose_output(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let directory = self
            .output
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let name = self
            .output
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        let picked = cx.prompt_for_new_path(&directory, name.as_deref());
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = picked.await else {
                return;
            };
            this.update(cx, |this, cx| this.set_output(&path, cx)).ok();
        })
        .detach();
    }

    /// The result of the latest pandoc check.
    #[must_use]
    pub fn check(&self) -> &Check {
        self.state.check()
    }

    /// Discovery details for the latest completed check.
    #[must_use]
    pub fn pandoc_details(&self) -> Option<&PandocCheck> {
        self.state.details()
    }

    /// A rejected manual selection or settings persistence failure.
    #[must_use]
    pub fn settings_error(&self) -> Option<&str> {
        self.settings_error.as_ref().map(SharedString::as_ref)
    }

    /// Chooses a user-level Pandoc executable, saves it, and immediately
    /// checks it without restarting the application.
    pub fn choose_pandoc(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(i18n::tr("export.choose_pandoc")),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                this.set_pandoc_from_picker(path, window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn set_pandoc_from_picker(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(invalid) = validate_executable(&path) {
            self.settings_error = Some(super::messages::invalid_executable_message(&invalid));
            cx.notify();
            return;
        }
        let Some(value) = path.to_str() else {
            self.settings_error = Some(i18n::tr("export.pandoc_path_not_utf8"));
            cx.notify();
            return;
        };
        let previous = self.settings.read(cx).settings().clone();
        let changed = previous.export.pandoc_path != value;
        let mut next = previous;
        next.export.pandoc_path = value.to_owned();
        match self
            .settings
            .update(cx, |settings, cx| settings.save(next, cx))
        {
            Ok(_) => {
                self.settings_error = None;
                // A real change is announced through SettingsManager and the
                // workbench re-checks every open export. Selecting the same
                // path emits no change, so this panel re-checks it directly.
                if !changed {
                    self.recheck(window, cx);
                }
            }
            Err(error) => self.settings_error = Some(error.to_string().into()),
        }
        cx.notify();
    }

    /// The pandoc found by the latest check, when there is one.
    #[must_use]
    pub fn ready(&self) -> Option<&PandocReady> {
        match self.state.check() {
            Check::Done(PandocStatus::Available(ready)) => Some(ready),
            _ => None,
        }
    }

    /// Sets the light or dark export palette.
    pub fn set_theme(&mut self, theme: pica_export::ExportTheme, cx: &mut Context<Self>) {
        self.options.theme = theme;
        cx.notify();
    }

    /// Sets the standalone option (shown for some formats only).
    pub fn set_standalone(&mut self, standalone: bool, cx: &mut Context<Self>) {
        self.options.standalone = standalone;
        cx.notify();
    }

    /// Sets the embed-resources option (HTML only).
    pub fn set_embed_resources(&mut self, embed: bool, cx: &mut Context<Self>) {
        self.options.embed_resources = embed;
        cx.notify();
    }

    /// What keeps the Export button disabled, if anything.
    #[must_use]
    pub fn blocker(&self) -> Option<Blocker> {
        let target = self.target.as_ref().map(|_| ()).map_err(|reason| *reason);
        self.state.blocker(target, self.options.format)
    }

    /// Whether an export is running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.state.is_running()
    }

    /// The running, finished or failed export.
    #[must_use]
    pub fn run(&self) -> &Run {
        self.state.run()
    }

    /// The revision of the document the panel would export now.
    pub(super) fn current_revision(&self, cx: &App) -> Option<Revision> {
        let target = self.target.as_ref().ok()?;
        if self.run_doc != Some(target.doc) {
            return None;
        }
        target
            .model
            .read(cx)
            .document(target.doc)
            .map(|document| document.revision())
    }

    /// Starts the export after the checks that need no confirmation. An
    /// existing output is replaced only after the user confirms.
    pub fn start_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_checked(false, window, cx);
    }

    /// Inspects the output and starts the export. `confirmed` means the user
    /// agreed to replace the file that is there.
    fn start_checked(&mut self, confirmed: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.blocker().is_some() {
            return;
        }
        let Ok(target) = &self.target else {
            return;
        };
        let check = if self.options.effective_portable() {
            inspect_directory(&self.output)
        } else {
            self.output = normalize_output(&self.output, self.options.format);
            inspect(&self.output, &target.source)
        };
        let rejection = match check {
            OutputCheck::IsSource => Some(Failure::OutputIsSource),
            OutputCheck::IsDirectory => Some(Failure::OutputIsDirectory),
            OutputCheck::Occupied => Some(Failure::OutputOccupied),
            OutputCheck::Replaces if !confirmed => {
                self.confirm_replace(window, cx);
                return;
            }
            OutputCheck::Replaces | OutputCheck::Free => None,
        };
        match rejection {
            Some(failure) => {
                self.state.reject(failure);
                cx.notify();
            }
            None => self.begin_export(window, cx),
        }
    }

    /// Asks before replacing. The answer applies to the document and the file
    /// that were asked about: if either changed while the dialog was open
    /// (another tab, another output), nothing is exported.
    fn confirm_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(target) = &self.target else {
            return;
        };
        let asked = (target.doc, self.output.clone());
        let this = cx.weak_entity();
        let name = self
            .output
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        ConfirmDialog::new(
            i18n::tr("export.overwrite_title"),
            i18n::text(
                "export.overwrite_message",
                &[("name".to_owned(), name)],
                "Replace the existing file?",
            ),
        )
        .confirm_label(i18n::tr("export.overwrite_confirm"))
        .danger()
        .open(window, cx, move |window, cx| {
            this.update(cx, |this, cx| {
                let unchanged = this
                    .target
                    .as_ref()
                    .is_ok_and(|target| target.doc == asked.0)
                    && this.output == asked.1;
                if unchanged {
                    this.start_checked(true, window, cx);
                }
            })
            .ok();
        });
    }

    /// Stops the running export. Its process is killed and its temporary
    /// files are removed; the panel then shows it as cancelled.
    pub fn cancel_export(&mut self) {
        self.state.cancel();
    }

    /// Shows the written file in the platform's file manager.
    pub fn reveal_output(&self, cx: &App) {
        if let Run::Succeeded(report) = self.state.run() {
            cx.reveal_path(&report.output);
        }
    }
}

fn default_output_for(target: &TargetState, options: &ExportOptions) -> PathBuf {
    match target {
        Ok(target) => default_output(&target.directory(), &target.stem(), options),
        Err(_) => PathBuf::new(),
    }
}
