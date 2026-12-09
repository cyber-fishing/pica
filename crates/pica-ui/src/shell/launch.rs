//! Starting the application: resolving the command-line target, installing
//! the theme, keys and menus, and opening the workbench window.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{
    AnyWindowHandle, App, AppContext, Context, Entity, Global, Window, WindowOptions, px, size,
};
use pica_ipc::{Endpoint, IpcClient, SingleInstance};
use pica_settings::{AppState, KeybindingsStore, SettingsStore, user_data_dir, user_state_path};
use pica_workspace::RecoveryStore;

use super::{ShellError, WorkbenchView, app_actions, app_state, frame};
use crate::components;
use crate::keybindings::KeybindingsManager;
use crate::keymap;
use crate::settings::SettingsManager;
use crate::theme::Theme;

/// Which built-in theme to start with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeChoice {
    /// The light theme.
    #[default]
    Light,
    /// The dark theme.
    Dark,
}

impl ThemeChoice {
    /// Reads a `PICA_THEME` value: `dark` (any case) selects the dark theme,
    /// everything else, including no value, the light one.
    #[must_use]
    pub fn from_setting(value: Option<&str>) -> Self {
        match value {
            Some(value) if value.eq_ignore_ascii_case("dark") => Self::Dark,
            _ => Self::Light,
        }
    }

    /// A fresh semantic token set for this built-in choice.
    #[must_use]
    pub fn theme(self) -> Theme {
        match self {
            Self::Light => Theme::light(),
            Self::Dark => Theme::dark(),
        }
    }

    /// The value used by `PICA_THEME` and by the future persisted settings.
    #[must_use]
    pub const fn as_setting(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    /// The other built-in theme.
    #[must_use]
    pub const fn toggled(self) -> Self {
        match self {
            Self::Light => Self::Dark,
            Self::Dark => Self::Light,
        }
    }

    /// The selected built-in theme, defaulting to light before installation.
    #[must_use]
    pub fn current(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_default()
    }

    /// Installs the semantic tokens and selection, then refreshes every open
    /// window so all chrome and canvases observe the same theme epoch.
    pub fn install(self, cx: &mut App) {
        self.theme().install(cx);
        cx.set_global(self);
        cx.refresh_windows();
    }

    /// Switches every open window between Light and Dark and returns the new
    /// selection for the settings layer to persist later.
    pub fn toggle(cx: &mut App) -> Self {
        let choice = Self::current(cx).toggled();
        choice.install(cx);
        choice
    }
}

impl Global for ThemeChoice {}

/// What the command line asks to open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchTarget {
    /// The workspace root.
    pub root: PathBuf,
    /// The file to open in it, relative to `root`.
    pub file: Option<String>,
}

/// Resolves the optional command-line path: a folder becomes the workspace; a
/// file opens its parent folder as the workspace and the file in it.
///
/// # Errors
///
/// Returns [`ShellError::Path`] when the path does not exist or cannot be
/// expressed as a workspace.
pub fn resolve_target(arg: Option<&Path>) -> Result<Option<LaunchTarget>, ShellError> {
    let Some(arg) = arg else { return Ok(None) };
    let bad = |reason: String| ShellError::Path {
        path: arg.to_path_buf(),
        reason,
    };
    let path = arg.canonicalize().map_err(|error| bad(error.to_string()))?;
    if path.is_dir() {
        return Ok(Some(LaunchTarget {
            root: path,
            file: None,
        }));
    }
    let root = path
        .parent()
        .ok_or_else(|| bad("it has no parent folder".to_owned()))?
        .to_path_buf();
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| bad("its name is not valid UTF-8".to_owned()))?
        .to_owned();
    Ok(Some(LaunchTarget {
        root,
        file: Some(name),
    }))
}

/// The workspace-relative name of the target's file when it lies inside
/// `root`, however deep: such a file opens as a tab of that workspace. `None`
/// for a folder target, a file elsewhere, or a name that is not UTF-8.
#[must_use]
pub(super) fn file_within(root: &Path, target: &LaunchTarget) -> Option<String> {
    let file = target.file.as_deref()?;
    let folder = target.root.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for part in folder.components() {
        parts.push(part.as_os_str().to_str()?);
    }
    parts.push(file);
    Some(parts.join("/"))
}

/// Runs the application until the last window closes, using the loaded user
/// settings for every window. Environment theme selection is handled by the
/// desktop entry point before the store is passed here.
///
/// # Errors
///
/// Returns the first error that kept the requested folder or file from
/// opening; the window then still shows the empty state.
pub fn launch(arg: Option<&Path>, store: SettingsStore) -> Result<(), ShellError> {
    let target = resolve_target(arg)?;
    let state_path = user_state_path();
    #[cfg(unix)]
    let instance = {
        let endpoint = Endpoint::user()?;
        match SingleInstance::acquire(endpoint.clone())? {
            Some(instance) => Some(instance),
            None => {
                if let Some(path) = arg {
                    IpcClient::open(path.to_path_buf(), &endpoint)?;
                } else {
                    IpcClient::activate(&endpoint)?;
                }
                return Ok(());
            }
        }
    };
    #[cfg(not(unix))]
    let instance: Option<SingleInstance> = None;
    let failure: Rc<RefCell<Option<ShellError>>> = Rc::new(RefCell::new(None));
    let sink = Rc::clone(&failure);
    let (open_url_sender, mut open_url_receiver): (
        super::open_urls::OpenUrlSender,
        super::open_urls::OpenUrlReceiver,
    ) = futures::channel::mpsc::unbounded();
    let application = components::application();
    // LaunchServices may deliver openURLs: while the application is finishing
    // its launch. Registering only inside `run` would lose that native event.
    application.on_open_urls(move |urls| {
        let _ = open_url_sender.unbounded_send(urls);
    });
    application.run(move |cx: &mut App| {
        components::init(cx);
        crate::media::install_default_backend(cx);
        let state = AppState::load(&state_path);
        let (target, restored_from) = match target {
            Some(target) => (Some(target), None),
            None => match last_target(&state) {
                Some((place, target)) => (Some(target), Some(place)),
                None => (None, None),
            },
        };
        app_state::install(state, Some(state_path), cx);
        SettingsManager::install(store, cx);
        KeybindingsManager::install(KeybindingsStore::user(), cx);
        keymap::install(cx);
        app_actions::install_app_actions(cx);
        let github = std::sync::Arc::new(crate::github::LiveGitHub::production());
        crate::github::install(github.clone(), github, cx);
        // A focused workbench handles `Quit` itself (it asks about unsaved
        // work); every other `Quit` is routed to the workbench's question.
        super::install_quit(cx, |cx| cx.quit());
        cx.on_app_quit(|cx| {
            app_state::persist(cx);
            super::quit::stop_exports(cx);
            async {}
        })
        .detach();
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let options = WindowOptions {
            window_bounds: Some(frame::initial_bounds(cx)),
            window_min_size: Some(size(px(frame::MIN_SIZE.0), px(frame::MIN_SIZE.1))),
            ..WindowOptions::default()
        };
        let opened = components::open_window(options, cx, |window, cx| {
            let view = cx.new(|cx| {
                let mut view = WorkbenchView::new(window, cx);
                view.enable_recovery(RecoveryStore::new(user_data_dir().join("recovery")), cx);
                view.enable_session_restore(user_data_dir().join("sessions"));
                // The frame is written out when the application quits.
                cx.observe_window_bounds(window, |_, window, cx| {
                    app_state::remember_window(frame::current_frame(window), cx);
                })
                .detach();
                view
            });
            if let Some(target) = &target {
                let result = view.update(cx, |view, cx| view.enter_target(target, window, cx));
                if let Err(error) = result {
                    view.update(cx, |view, cx| view.report(error.to_string(), cx));
                    match &restored_from {
                        // Reopening the last place was never asked for: forget
                        // it and start normally.
                        Some(place) => app_state::forget_recent(place, cx),
                        None => *sink.borrow_mut() = Some(error),
                    }
                }
            }
            view
        });
        match opened {
            Ok((window, view)) => {
                let window = WorkbenchWindow::new(window, view);
                let pending = super::open_urls::drain_pending(&mut open_url_receiver);
                super::open_urls::open_batch(&window, &pending, cx);
                super::open_urls::serve(open_url_receiver, window.clone(), cx);
                watch_files(window.clone(), cx);
                #[cfg(unix)]
                if let Some(instance) = instance {
                    serve_ipc(instance, window, cx);
                }
                #[cfg(not(unix))]
                {
                    let _ = (instance, &window);
                }
            }
            Err(error) => {
                eprintln!("cannot open a window: {error}");
                cx.quit();
            }
        }
        cx.activate(true);
    });
    match failure.take() {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// The place to reopen when nothing was asked for: the most recent folder or
/// file that still exists, with the recent entry it came from. A place that no
/// longer resolves is skipped.
fn last_target(state: &AppState) -> Option<(PathBuf, LaunchTarget)> {
    let entry = state.last_existing()?;
    let target = resolve_target(Some(&entry.path)).ok().flatten()?;
    Some((entry.path.clone(), target))
}

/// A workbench window: the platform window and the [`WorkbenchView`] in it.
///
/// Every Pica window's root is the component layer's `WindowRoot` (dialogs,
/// menus and toasts draw in it), so the workbench is reached through its
/// entity rather than through a typed window handle.
#[derive(Clone)]
pub struct WorkbenchWindow {
    window: AnyWindowHandle,
    view: gpui::WeakEntity<WorkbenchView>,
}

impl WorkbenchWindow {
    /// Pairs a window with the workbench view it shows.
    #[must_use]
    pub fn new(window: AnyWindowHandle, view: Entity<WorkbenchView>) -> Self {
        Self {
            window,
            view: view.downgrade(),
        }
    }

    /// Chooses a live workbench for work that outlives the initial window.
    pub(super) fn route(&self, workspace: Option<&Path>, cx: &mut App) -> Option<Self> {
        let active = cx.active_window().map(|window| window.window_id());
        let mut workbenches = super::quit::live_workbenches(cx);
        workbenches.sort_by_key(|(window, _)| {
            let window = window.window_id();
            (Some(window) != active, window != self.window.window_id())
        });
        if let Some(workspace) = workspace
            && let Some((window, view)) = workbenches.iter().find(|(_, view)| {
                view.read(cx)
                    .model()
                    .is_some_and(|model| model.read(cx).session().root() == workspace)
            })
        {
            return Some(Self::new(*window, view.clone()));
        }
        workbenches
            .into_iter()
            .next()
            .map(|(window, view)| Self::new(window, view))
    }

    /// Chooses the exact workspace, or the workspace containing a target file.
    pub(super) fn route_target(&self, target: &LaunchTarget, cx: &mut App) -> Option<Self> {
        let active = cx.active_window().map(|window| window.window_id());
        let mut workbenches = super::quit::live_workbenches(cx);
        workbenches.sort_by_key(|(window, _)| {
            let window = window.window_id();
            (Some(window) != active, window != self.window.window_id())
        });
        workbenches
            .into_iter()
            .find(|(_, view)| {
                view.read(cx).model().is_some_and(|model| {
                    let root = model.read(cx).session().root();
                    root == target.root || file_within(root, target).is_some()
                })
            })
            .map(|(window, view)| Self::new(window, view))
    }

    /// Runs `update` on the workbench in this window's foreground context.
    ///
    /// # Errors
    ///
    /// Returns an error when the window has been closed.
    pub fn update<R>(
        &self,
        cx: &mut impl AppContext,
        update: impl FnOnce(&mut WorkbenchView, &mut Window, &mut Context<WorkbenchView>) -> R,
    ) -> gpui::Result<R> {
        let view = self.view.clone();
        self.window.update(cx, move |_, window, cx| {
            view.update(cx, |view, cx| update(view, window, cx))
        })?
    }
}

/// Applies native file events to `window` every 100 ms. Disk state is
/// otherwise only re-read when the window becomes active.
pub(super) fn watch_files(window: WorkbenchWindow, cx: &mut App) {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(100))
                .await;
            let alive = window
                .update(cx, |view, window, cx| {
                    view.poll_file_events(window, cx);
                })
                .is_ok();
            if !alive {
                break;
            }
        }
    })
    .detach();
}

/// Serves secondary-launch and Live MCP connections while a workbench is open.
/// Socket waits run on the background executor; document work runs in the
/// window's foreground context.
#[cfg(unix)]
pub fn serve_ipc(instance: SingleInstance, window: WorkbenchWindow, cx: &mut App) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use gpui::AsyncApp;
    use pica_ipc::{ClientKind, Request, Response};
    use pica_mcp::{LiveAgent, LiveMessage};
    use pica_settings::{AgentRole, RegisteredAgent};

    fn failure(code: &str, error: impl std::fmt::Display) -> Response {
        Response::Error {
            code: code.to_owned(),
            message: error.to_string(),
        }
    }

    fn authorize(
        window: &WorkbenchWindow,
        root: &Path,
        secret: &str,
        cx: &mut AsyncApp,
    ) -> Option<RegisteredAgent> {
        let window = cx.update(|cx| window.route(Some(root), cx))?;
        window
            .update(cx, |view, _, cx| {
                let open = view.open.as_ref()?;
                let settings = &view.settings_manager().read(cx).settings().mcp;
                if !super::desktop_plugins::LIVE_MCP.enabled(cx)
                    || open.model.read(cx).session().root() != root
                {
                    return None;
                }
                settings.credentials.authenticate(secret).cloned()
            })
            .ok()
            .flatten()
    }

    async fn dispatch(
        window: &WorkbenchWindow,
        kind: ClientKind,
        workspace: Option<PathBuf>,
        session: u64,
        binding: Option<&RegisteredAgent>,
        request: Request,
        cx: &mut AsyncApp,
    ) -> Option<Response> {
        if kind == ClientKind::Desktop
            && let Request::Open { path } = &request
        {
            let target = match resolve_target(Some(path)) {
                Ok(Some(target)) => target,
                Ok(None) => return Some(failure("open_failed", "no path was supplied")),
                Err(error) => return Some(failure("open_failed", error)),
            };
            if let Some(host) = cx.update(|cx| window.route_target(&target, cx)) {
                return Some(
                    match host.update(cx, |view, window, cx| view.open_ipc_path(path, window, cx)) {
                        Ok(Ok(())) => Response::Opened,
                        Ok(Err(error)) => failure("open_failed", error),
                        Err(error) => failure("open_failed", error),
                    },
                );
            }
            return Some(
                match cx.update(|cx| {
                    super::workbench_windows::open_independent_window(Some(target), cx)
                }) {
                    Ok(host) => match host.update(cx, |_, window, _| window.activate_window()) {
                        Ok(()) => Response::Opened,
                        Err(error) => failure("open_failed", error),
                    },
                    Err(error) => failure("open_failed", error),
                },
            );
        }
        let window = cx.update(|cx| window.route(workspace.as_deref(), cx))?;
        let response = match request {
            Request::Activate if kind == ClientKind::Desktop => window
                .update(cx, |_, window, _| window.activate_window())
                .ok()
                .map(|()| Response::Opened)?,
            Request::Open { path } if kind == ClientKind::Desktop => window
                .update(cx, |view, window, cx| view.open_ipc_path(&path, window, cx))
                .ok()?
                .map_or_else(|error| failure("open_failed", error), |()| Response::Opened),
            Request::Mcp { message } if kind == ClientKind::Mcp => {
                let result = window.update(cx, |view, window, cx| {
                    let settings = &view.settings_manager().read(cx).settings().mcp;
                    if !super::desktop_plugins::LIVE_MCP.enabled(cx) {
                        let message = "Live MCP is disabled in Settings → Official Plugins";
                        view.report_live_ipc_error(message, cx);
                        return Err(failure("mcp_disabled", message));
                    }
                    let Some(open) = view.open.as_ref() else {
                        let error = ShellError::NoWorkspace;
                        view.report_live_ipc_error(&error.to_string(), cx);
                        return Err(failure("live_mcp_failed", error));
                    };
                    let root = open.model.read(cx).session().root();
                    if workspace.as_deref() != Some(root) {
                        let message = "the Live MCP workspace is not the desktop workspace";
                        view.report_live_ipc_error(message, cx);
                        return Err(Response::Error {
                            code: "workspace_mismatch".to_owned(),
                            message: message.to_owned(),
                        });
                    }
                    let agent = live_agent(binding, settings);
                    let model = open.model.clone();
                    match view.defer_live_ipc(session, agent, &message, window, cx) {
                        Ok(message) => Ok((model, message)),
                        Err(error) => {
                            view.report_live_ipc_error(&error.to_string(), cx);
                            Err(failure("live_mcp_failed", error))
                        }
                    }
                });
                match result.ok()? {
                    Err(response) => response,
                    Ok((_, LiveMessage::Response(message))) => Response::Mcp { message },
                    Ok((model, LiveMessage::Diagnostics(scan))) => {
                        let task = start_scan(&model, TaskKind::Check, "tasks.workspace_check", cx);
                        let report = task
                            .run(cx, move |cancel, progress| {
                                scan.run_cancellable(cancel, |update| progress.report(update))
                            })
                            .await;
                        let message = cx.update(|cx| {
                            if task.finish(Completion::Succeeded, String::new(), cx) {
                                pica_mcp::McpServer::cancel_live_diagnostics(report)
                            } else {
                                model.update(cx, |model, _| model.complete_live_diagnostics(report))
                            }
                        });
                        Response::Mcp {
                            message: Some(message),
                        }
                    }
                    Ok((model, LiveMessage::Search(search))) => {
                        let task =
                            start_scan(&model, TaskKind::Search, "tasks.workspace_search", cx);
                        let result = task
                            .run(cx, move |cancel, progress| {
                                search.run_cancellable(cancel, |update| progress.report(update))
                            })
                            .await;
                        finish_read(task, result, cx)
                    }
                    Ok((model, LiveMessage::Export(export))) => {
                        let cancel = pica_export::CancelToken::new();
                        let stop = cancel.clone();
                        let title = export.title().to_owned();
                        let task = cx.update(|cx| {
                            TaskHandle::start(
                                model.read(cx).task_center(),
                                TaskKind::Export,
                                Scope::Plugin(super::desktop_plugins::LIVE_MCP.id),
                                title,
                                Progress::Indeterminate,
                                move || stop.cancel(),
                                cx,
                            )
                        });
                        let stop = cancel.clone();
                        let completed = cx
                            .background_executor()
                            .spawn(async move { export.run(&stop) })
                            .await;
                        let result = window.update(cx, |view, _, cx| {
                            let Some(agent) = current_live_agent(view, &model, binding, cx)
                                .filter(|_| !cancel.is_cancelled())
                            else {
                                return (completed.cancel(), Completion::Cancelled, String::new());
                            };
                            let (response, error) = model.update(cx, |model, cx| {
                                model.complete_live_export(session, agent, completed, cx)
                            });
                            match error {
                                Some(error) => (response, Completion::Failed, error),
                                None => (response, Completion::Succeeded, String::new()),
                            }
                        });
                        if let Some(task) = task {
                            let (outcome, message) = result.as_ref().map_or(
                                (Completion::Cancelled, String::new()),
                                |(_, outcome, message)| (*outcome, message.clone()),
                            );
                            cx.update(|cx| task.finish_simple(outcome, message, cx));
                        }
                        Response::Mcp {
                            message: Some(result.ok()?.0),
                        }
                    }
                    Ok((model, LiveMessage::Rename(rename))) => {
                        let task =
                            start_scan(&model, TaskKind::Check, "tasks.rename_references", cx);
                        let completed = task
                            .run(cx, move |cancel, progress| {
                                rename.run(cancel, |status| progress.report(status))
                            })
                            .await;
                        let cancel = task.cancel.clone();
                        let result = window.update(cx, |view, _, cx| {
                            if let Some(agent) = current_live_writer(view, &model, binding, cx)
                                && !cancel.is_cancelled()
                            {
                                let (response, succeeded) = model.update(cx, |model, cx| {
                                    model.complete_live_rename(session, &agent, completed, cx)
                                });
                                return (
                                    response,
                                    if succeeded {
                                        Completion::Succeeded
                                    } else {
                                        Completion::Failed
                                    },
                                );
                            }
                            cancel.cancel();
                            (completed.cancel(), Completion::Cancelled)
                        });
                        let outcome = result
                            .as_ref()
                            .map_or(Completion::Cancelled, |(_, outcome)| *outcome);
                        cx.update(|cx| task.finish_reported(outcome, String::new(), cx));
                        Response::Mcp {
                            message: Some(result.ok()?.0),
                        }
                    }
                    Ok((model, LiveMessage::Fixes(batch))) => {
                        run_live_fixes(&window, &model, session, binding, batch, cx).await
                    }
                    Ok((model, LiveMessage::Index(index))) => {
                        let task = start_scan(&model, TaskKind::Index, "tasks.workspace_index", cx);
                        let result = task
                            .run(cx, move |cancel, progress| {
                                index.run_cancellable(cancel, |update| progress.report(update))
                            })
                            .await;
                        finish_read(task, result, cx)
                    }
                }
            }
            Request::Activate | Request::Open { .. } | Request::Mcp { .. } => Response::Error {
                code: "wrong_client_kind".to_owned(),
                message: "the request does not match the handshaken client role".to_owned(),
            },
        };
        Some(response)
    }

    use crate::task_center::{Completion, Progress, Scope, TaskHandle, TaskKind, scan::ScanTask};

    fn live_agent(
        binding: Option<&RegisteredAgent>,
        settings: &pica_settings::McpSettings,
    ) -> LiveAgent {
        match binding {
            None => LiveAgent::Anonymous,
            Some(agent) if settings.credentials.is_current(agent) => match agent.role() {
                AgentRole::Author => LiveAgent::Author(agent.principal().to_owned()),
                AgentRole::Reviewer => LiveAgent::Reviewer(agent.principal().to_owned()),
            },
            Some(_) => LiveAgent::Revoked,
        }
    }

    fn current_live_agent(
        view: &WorkbenchView,
        model: &gpui::Entity<crate::model::WorkspaceModel>,
        binding: Option<&RegisteredAgent>,
        cx: &App,
    ) -> Option<LiveAgent> {
        let settings = &view.settings_manager().read(cx).settings().mcp;
        if !super::desktop_plugins::LIVE_MCP.enabled(cx) || view.model() != Some(model) {
            return None;
        }
        let agent = live_agent(binding, settings);
        (agent != LiveAgent::Revoked).then_some(agent)
    }

    fn current_live_writer(
        view: &WorkbenchView,
        model: &gpui::Entity<crate::model::WorkspaceModel>,
        binding: Option<&RegisteredAgent>,
        cx: &App,
    ) -> Option<LiveAgent> {
        current_live_agent(view, model, binding, cx)
            .filter(|agent| !matches!(agent, LiveAgent::Reviewer(_)))
    }

    async fn run_live_fixes(
        window: &WorkbenchWindow,
        model: &gpui::Entity<crate::model::WorkspaceModel>,
        session: u64,
        binding: Option<&RegisteredAgent>,
        mut batch: pica_mcp::LiveFixBatch,
        cx: &mut gpui::AsyncApp,
    ) -> Response {
        let cancel = pica_workspace::ScanCancel::new();
        let stop = cancel.clone();
        let total = batch.file_count();
        let title = crate::i18n::tr("tasks.workspace_fix").to_string();
        let task = cx.update(|cx| {
            TaskHandle::start(
                model.read(cx).task_center(),
                TaskKind::Check,
                Scope::Plugin(super::desktop_plugins::LIVE_MCP.id),
                title,
                Progress::Count {
                    label: "tasks.files",
                    done: 0,
                    total,
                },
                move || stop.cancel(),
                cx,
            )
        });
        let mut done = 0;
        let mut failed = 0;
        while !cancel.is_cancelled() {
            let Some(file) = batch.next_file() else { break };
            let captured =
                cx.update(|cx| model.update(cx, |model, cx| model.capture_live_fix(file, cx)));
            let result = match captured {
                Err(error) => error,
                Ok(work) => {
                    let stop = cancel.clone();
                    let prepared = cx
                        .background_executor()
                        .spawn(async move { work.run(&stop) })
                        .await;
                    let Some(fix) = prepared.filter(|_| !cancel.is_cancelled()) else {
                        break;
                    };
                    let committed = window.update(cx, |view, _, cx| {
                        let agent = current_live_writer(view, model, binding, cx)?;
                        Some(model.update(cx, |model, cx| {
                            model.complete_live_fix(session, &agent, fix, cx)
                        }))
                    });
                    let Ok(Some(committed)) = committed else {
                        cancel.cancel();
                        break;
                    };
                    committed
                }
            };
            if result["status"] == "failed" {
                failed += 1;
            }
            batch.report(result);
            done += 1;
            if let Some(task) = &task {
                cx.update(|cx| {
                    task.report(
                        Progress::Count {
                            label: "tasks.files",
                            done,
                            total,
                        },
                        cx,
                    )
                });
            }
        }
        let cancelled = cancel.is_cancelled();
        if let Some(task) = task {
            let outcome = if cancelled {
                Completion::Cancelled
            } else if failed > 0 {
                Completion::Failed
            } else {
                Completion::Succeeded
            };
            let message = format!("{done}/{total}");
            cx.update(|cx| task.finish_simple(outcome, message, cx));
        }
        Response::Mcp {
            message: Some(batch.complete(cancelled)),
        }
    }

    fn start_scan(
        model: &gpui::Entity<crate::model::WorkspaceModel>,
        kind: TaskKind,
        title: &'static str,
        cx: &gpui::AsyncApp,
    ) -> ScanTask {
        cx.update(|cx| {
            ScanTask::start(
                model.read(cx).task_center(),
                kind,
                Scope::Plugin(super::desktop_plugins::LIVE_MCP.id),
                title,
                cx,
            )
        })
    }

    fn finish_read(
        task: ScanTask,
        result: pica_mcp::LiveReadResponse,
        cx: &gpui::AsyncApp,
    ) -> Response {
        let outcome = if result.succeeded() {
            Completion::Succeeded
        } else {
            Completion::Failed
        };
        let cancelled = cx.update(|cx| task.finish(outcome, String::new(), cx));
        Response::Mcp {
            message: Some(result.complete(cancelled)),
        }
    }

    let next_session = Arc::new(AtomicU64::new(1));
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(20))
                .await;
            if !cx.update(|cx| window.route(None, cx).is_some()) {
                break;
            }
            let pending = match instance.try_accept_pending() {
                Ok(Some(pending)) => pending,
                Ok(None) => continue,
                Err(_) => continue,
            };
            let window = window.clone();
            let session = next_session.fetch_add(1, Ordering::Relaxed);
            cx.spawn(async move |cx| {
                use futures::StreamExt;

                type PendingResponse = std::sync::mpsc::SyncSender<Option<pica_ipc::Response>>;
                let (requests, mut incoming) = futures::channel::mpsc::unbounded::<(
                    ClientKind,
                    Option<PathBuf>,
                    Request,
                    PendingResponse,
                )>();
                let (handshake, challenge) = futures::channel::oneshot::channel();
                std::thread::spawn(move || {
                    let Ok(mut connection) = pending.handshake_with(|root, secret| {
                        let (respond, accepted) = std::sync::mpsc::sync_channel(1);
                        handshake
                            .send((root.to_path_buf(), secret, respond))
                            .is_ok()
                            && accepted.recv().unwrap_or(false)
                    }) else {
                        return;
                    };
                    let kind = connection.kind();
                    let workspace = connection.workspace().map(Path::to_path_buf);
                    while let Ok(Some(request)) = connection.receive() {
                        let (respond, response) = std::sync::mpsc::sync_channel(1);
                        if requests
                            .unbounded_send((kind, workspace.clone(), request, respond))
                            .is_err()
                        {
                            break;
                        }
                        // Only this dedicated socket thread waits. GPUI's
                        // foreground and background executors stay available
                        // for other clients and for asynchronous render work.
                        let Ok(Some(response)) = response.recv() else {
                            break;
                        };
                        if connection.respond(&response).is_err() {
                            break;
                        }
                    }
                });
                let binding = match challenge.await {
                    Ok((root, secret, respond)) => {
                        let binding = authorize(&window, &root, &secret, cx);
                        let _ = respond.send(binding.is_some());
                        binding
                    }
                    Err(_) => None,
                };
                let mut bound_workspace = None;
                while let Some((kind, workspace, request, respond)) = incoming.next().await {
                    if bound_workspace.is_none() && kind == ClientKind::Mcp {
                        bound_workspace.clone_from(&workspace);
                    }
                    let response = dispatch(
                        &window,
                        kind,
                        workspace,
                        session,
                        binding.as_ref(),
                        request,
                        cx,
                    )
                    .await;
                    let stop = response.is_none();
                    let _ = respond.send(response);
                    if stop {
                        break;
                    }
                }
                if let Some(root) = bound_workspace.as_deref()
                    && let Some(window) = cx.update(|cx| window.route(Some(root), cx))
                {
                    let _ = window.update(cx, |view, _, cx| {
                        if view
                            .model()
                            .is_some_and(|model| root == model.read(cx).session().root())
                        {
                            view.end_live_ipc(session, cx);
                        }
                    });
                }
            })
            .detach();
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_argument_means_the_empty_state() {
        assert_eq!(resolve_target(None).expect("no error"), None);
    }

    #[test]
    fn a_folder_becomes_the_workspace() {
        let dir = tempfile::tempdir().expect("temp dir");
        let target = resolve_target(Some(dir.path()))
            .expect("resolved")
            .expect("some");
        assert_eq!(target.root, dir.path().canonicalize().expect("canonical"));
        assert_eq!(target.file, None);
    }

    #[test]
    fn a_file_opens_its_parent_folder_and_itself() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("笔记 1.md");
        std::fs::write(&file, "# hi").expect("write");
        let target = resolve_target(Some(&file))
            .expect("resolved")
            .expect("some");
        assert_eq!(target.root, dir.path().canonicalize().expect("canonical"));
        assert_eq!(target.file.as_deref(), Some("笔记 1.md"));
    }

    #[test]
    fn the_last_target_is_the_newest_place_that_still_exists() {
        let dir = tempfile::tempdir().expect("temp dir");
        let folder = dir.path().join("笔记 本");
        std::fs::create_dir(&folder).expect("folder");
        let mut state = AppState::default();
        state.push_recent(folder.clone(), pica_settings::RecentKind::Folder);
        state.push_recent(dir.path().join("gone"), pica_settings::RecentKind::Folder);
        let (place, target) = last_target(&state).expect("a place");
        assert_eq!(place, folder);
        assert_eq!(target.root, folder.canonicalize().expect("canonical"));
        assert_eq!(last_target(&AppState::default()), None);
    }

    #[test]
    fn app_state_persists_through_a_real_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("state.toml");
        let mut state = AppState::default();
        state.push_recent(dir.path().join("日记"), pica_settings::RecentKind::Folder);
        state.save(&path).expect("save");
        assert_eq!(AppState::load(&path), state);
    }

    #[test]
    fn a_nested_file_is_within_the_workspace_root() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().canonicalize().expect("canonical");
        let nested = root.join("日记 本/二〇二六");
        std::fs::create_dir_all(&nested).expect("dirs");
        std::fs::write(nested.join("今天 🙂.md"), "# hi").expect("write");
        std::fs::write(root.join("top.md"), "# hi").expect("write");
        let target = |path: &Path| resolve_target(Some(path)).expect("resolved").expect("some");
        assert_eq!(
            file_within(&root, &target(&nested.join("今天 🙂.md"))).as_deref(),
            Some("日记 本/二〇二六/今天 🙂.md")
        );
        assert_eq!(
            file_within(&root, &target(&root.join("top.md"))).as_deref(),
            Some("top.md")
        );
        let other = tempfile::tempdir().expect("other");
        std::fs::write(other.path().join("x.md"), "x").expect("write");
        assert_eq!(
            file_within(&root, &target(&other.path().join("x.md"))),
            None
        );
        assert_eq!(file_within(&root, &target(&nested)), None);
    }

    #[test]
    fn a_missing_path_is_an_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        let error = resolve_target(Some(&dir.path().join("nope"))).expect_err("missing");
        assert!(matches!(error, ShellError::Path { .. }));
    }

    #[test]
    fn the_theme_setting_is_case_insensitive_and_defaults_to_light() {
        assert_eq!(ThemeChoice::from_setting(Some("Dark")), ThemeChoice::Dark);
        assert_eq!(ThemeChoice::from_setting(Some("light")), ThemeChoice::Light);
        assert_eq!(ThemeChoice::from_setting(Some("???")), ThemeChoice::Light);
        assert_eq!(ThemeChoice::from_setting(None), ThemeChoice::Light);
        assert_eq!(ThemeChoice::Dark.as_setting(), "dark");
        assert_eq!(ThemeChoice::Light.as_setting(), "light");
        assert_eq!(ThemeChoice::Light.toggled(), ThemeChoice::Dark);
        assert_eq!(ThemeChoice::Dark.toggled(), ThemeChoice::Light);
    }
}
