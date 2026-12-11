//! Layer 0 declarative TOML extension pack discovery, validation, hot-reload,
//! external direct-argv action execution, JSONL progress parsing, and
//! immediate memory reclamation on disable.
//!
//! Packs and standalone `action.toml` manifests are discovered from two directories:
//! 1. User packs: `<config_dir>/packs/`
//! 2. Workspace packs: `<workspace>/.pica-packs/` (overrides user pack on ID collision)
//!
//! Security invariants (Issue #502):
//! - Externally discovered/imported packs and actions MUST default to
//!   `enabled = false` until explicitly enabled by the user.
//! - External actions execute strictly via direct `argv` arrays (zero shell
//!   wrappers or string interpolation), optionally pass paths via NUL-delimited
//!   stdin (`nul_paths = true`), parse structured JSONL stdout progress lines,
//!   and terminate the full process group (`SIGTERM -> grace -> SIGKILL` on Unix)
//!   on timeout or cancellation under `#![forbid(unsafe_code)]`.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use pica_settings::{PluginSettings, Settings, SyntaxStylesSettings};

pub use pica_settings::packs::{
    ACTION_MANIFEST_FILE, ActionContext, ActionManifest, DiscoveredPack,
    LAYER0_ALLOWED_PERMISSIONS, PACK_ACTION_DEFAULT_TIMEOUT_MS, PACK_ACTION_MAX_ARGV,
    PACK_ACTION_MAX_ENV, PACK_ACTION_MAX_TIMEOUT_MS, PACK_ACTION_MIN_TIMEOUT_MS,
    PACK_ALLOWED_EXPORT_FORMATS, PACK_MANIFEST_FILE, PACK_MAX_ACTIONS, PACK_MAX_FILE_BYTES,
    PACK_MAX_PER_DIR, PackAction, PackDiscoveryResult, PackError, PackExportPreset, PackLoadIssue,
    PackManifest, PackSnippet, PackSource, PackTemplate, PackThemeOverride, WhenPredicate,
    WorkspaceMode, discover_pack_manifests, ensure_contained_pack_path, user_packs_dir,
    validate_action_argv, workspace_packs_dir,
};

use crate::plugin_json::{PayloadBudget, parse_json_with_budget};
use crate::tasks::{Progress, TaskActor};

/// Maximum stdout bytes retained from a Layer 0 action process (256 KiB).
pub const ACTION_MAX_STDOUT_BYTES: usize = 256 * 1024;
/// Maximum stderr bytes retained from a Layer 0 action process (64 KiB).
pub const ACTION_MAX_STDERR_BYTES: usize = 64 * 1024;
/// Default grace period between `SIGTERM` and `SIGKILL` on Unix.
pub const ACTION_DEFAULT_GRACE_PERIOD: Duration = Duration::from_millis(200);
/// Supervisor poll cadence while monitoring a running Layer 0 action child.
const ACTION_POLL_INTERVAL: Duration = Duration::from_millis(5);
/// Maximum wait for reader threads to drain after the child exits.
const ACTION_PIPE_DRAIN_WAIT: Duration = Duration::from_millis(500);
/// Maximum wait for process-group members to disappear after `SIGKILL`.
#[cfg(unix)]
const GROUP_REAP_WAIT: Duration = Duration::from_secs(2);

/// Summary returned by [`PackRegistry::reload`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PackLoadReport {
    /// Number of valid packs discovered.
    pub loaded: usize,
    /// Rejected pack files with reasons.
    pub rejected: Vec<PackLoadIssue>,
    /// Total wall-clock load time across all scanned packs in milliseconds.
    pub total_load_ms: f64,
    /// Total estimated memory held by enabled packs in bytes.
    pub total_memory_bytes: usize,
}

/// One discovered Layer 0 declarative pack in [`PackRegistry`].
#[derive(Clone, Debug, PartialEq)]
pub struct LoadedPack {
    /// Stable pack identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Version string.
    pub version: String,
    /// User-facing description.
    pub description: String,
    /// Layer tier (`0`).
    pub layer: u8,
    /// Declared Layer 0 permissions.
    pub permissions: Vec<String>,
    /// Origin directory category.
    pub source: PackSource,
    /// Canonical path to the `pica-pack.toml` / `action.toml` file (or synthetic path).
    pub path: PathBuf,
    /// Whether the pack is currently active.
    pub enabled: bool,
    /// Measured load and validation duration in milliseconds.
    pub load_ms: f64,
    /// Estimated resident memory in bytes (`0` when disabled and unloaded).
    pub memory_bytes: usize,
    /// Number of theme/style override blocks when loaded.
    pub has_theme: bool,
    /// Number of snippets declared by this pack.
    pub snippet_count: usize,
    /// Number of templates declared by this pack.
    pub template_count: usize,
    /// Number of export presets declared by this pack.
    pub export_preset_count: usize,
    /// Number of external CLI actions declared by this pack.
    pub action_count: usize,
    /// Active parsed payload (`None` when disabled to release memory immediately).
    manifest: Option<PackManifest>,
}

impl LoadedPack {
    /// Returns the parsed manifest when this pack is enabled and loaded.
    #[must_use]
    pub fn manifest(&self) -> Option<&PackManifest> {
        self.manifest.as_ref()
    }
}

/// Cooperative cancellation token shared with [`execute_action`].
#[derive(Clone, Debug, Default)]
pub struct ActionCancelToken {
    cancelled: Arc<AtomicBool>,
}

impl ActionCancelToken {
    /// Creates an active (non-cancelled) token.
    #[must_use]
    pub fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Signals cancellation, causing the running child process group to be terminated.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// Whether cancellation has been requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// Structured progress event parsed from a child stdout JSONL line
/// (`{"progress": 0.4, "message": "..."}` / `{"status": "..."}`).
#[derive(Clone, Debug, PartialEq)]
pub struct ActionProgressEvent {
    /// Optional normalized completion fraction in `0.0..=1.0`.
    pub progress: Option<f32>,
    /// Optional human-readable progress message.
    pub message: Option<String>,
    /// Optional lifecycle status tag (e.g. `"scanning"`, `"done"`).
    pub status: Option<String>,
    /// Optional completed item count.
    pub done: Option<usize>,
    /// Optional total item count.
    pub total: Option<usize>,
}

/// Compact progress payload stored inside [`crate::tasks::Progress::Operation`]
/// so Layer 0 action JSONL events integrate directly with `TaskActor` and
/// `crate::tasks::Registry`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionTaskProgress {
    /// Owning pack identifier.
    pub pack_id: String,
    /// Action identifier.
    pub action_id: String,
    /// Percentage in `0..=100`, if determinate.
    pub percent: Option<u8>,
    /// Human-readable message or status text.
    pub label: String,
}

impl ActionProgressEvent {
    /// Returns the [`TaskActor`] provenance tag representing a Layer 0 action
    /// executed by `pack_id` (compatible with existing `pica-ui` Task Center
    /// badges without breaking exhaustive `TaskActor` matches).
    #[must_use]
    pub fn task_actor(pack_id: &str) -> TaskActor {
        TaskActor::Agent(Some(format!("pack:{pack_id}")))
    }

    /// Converts this JSONL progress event into a [`crate::tasks::Progress`]
    /// snapshot suitable for [`crate::tasks::Registry::report`].
    #[must_use]
    pub fn to_task_progress(
        &self,
        pack_id: &str,
        action_id: &str,
    ) -> Progress<ActionTaskProgress, String> {
        if let (Some(done), Some(total)) = (self.done, self.total) {
            return Progress::Count {
                label: "action",
                done,
                total,
            };
        }
        let percent = self.progress.map(|p| {
            let clamped = p.clamp(0.0, 1.0);
            (clamped * 100.0).round() as u8
        });
        let label = self
            .message
            .clone()
            .or_else(|| self.status.clone())
            .unwrap_or_else(|| action_id.to_owned());
        Progress::Operation(ActionTaskProgress {
            pack_id: pack_id.to_owned(),
            action_id: action_id.to_owned(),
            percent,
            label,
        })
    }
}

/// Parses one newline-delimited stdout line as a structured Layer 0 JSONL
/// progress event. Returns `None` for ordinary non-JSON or unrelated lines.
#[must_use]
pub fn parse_jsonl_progress_line(line: &str) -> Option<ActionProgressEvent> {
    let trimmed = line.trim();
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return None;
    }
    let budget = PayloadBudget {
        max_depth: 8,
        max_nodes: 256,
        max_bytes: 16 * 1024,
    };
    let (value, _) = parse_json_with_budget(trimmed, budget).ok()?;
    let obj = value.as_object()?;

    let progress = obj
        .get("progress")
        .and_then(|v| v.as_f64())
        .filter(|n| n.is_finite())
        .map(|n| (n as f32).clamp(0.0, 1.0));
    let message = obj
        .get("message")
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    let status = obj
        .get("status")
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    let done = obj
        .get("done")
        .and_then(|v| v.as_u64())
        .and_then(|n| usize::try_from(n).ok());
    let total = obj
        .get("total")
        .and_then(|v| v.as_u64())
        .and_then(|n| usize::try_from(n).ok());

    if progress.is_none()
        && message.is_none()
        && status.is_none()
        && done.is_none()
        && total.is_none()
    {
        return None;
    }

    Some(ActionProgressEvent {
        progress,
        message,
        status,
        done,
        total,
    })
}

/// Encodes file paths as NUL-delimited (`\0`) raw bytes for safe stdin passing
/// regardless of spaces, newlines, quotes, CJK, or emoji characters.
#[must_use]
pub fn encode_nul_paths(paths: &[PathBuf]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for path in paths {
        bytes.extend_from_slice(path_to_bytes(path.as_os_str()));
        bytes.push(0);
    }
    bytes
}

fn path_to_bytes(os: &OsStr) -> &[u8] {
    #[cfg(unix)]
    {
        std::os::unix::ffi::OsStrExt::as_bytes(os)
    }
    #[cfg(not(unix))]
    {
        os.as_encoded_bytes()
    }
}

/// Runtime parameters for executing a validated Layer 0 [`PackAction`].
#[derive(Clone, Debug)]
pub struct ActionExecutionRequest {
    /// Working directory for the child process.
    pub cwd: PathBuf,
    /// Target file paths (written to stdin as `\0`-delimited bytes when `action.nul_paths == true`).
    pub paths: Vec<PathBuf>,
    /// Optional raw stdin payload when `action.nul_paths == false`.
    pub extra_stdin: Option<Vec<u8>>,
    /// Additional allowlisted environment overrides (e.g. test `PATH`).
    pub env_overrides: Vec<(String, String)>,
    /// Optional timeout override (otherwise uses `action.effective_timeout_ms()`).
    pub timeout_override: Option<Duration>,
    /// Grace window between `SIGTERM` and `SIGKILL` on Unix.
    pub grace_period: Duration,
    /// Cancellation token.
    pub cancel: ActionCancelToken,
}

impl ActionExecutionRequest {
    /// Creates a new request rooted in `cwd`.
    #[must_use]
    pub fn new(cwd: impl Into<PathBuf>) -> Self {
        Self {
            cwd: cwd.into(),
            paths: Vec::new(),
            extra_stdin: None,
            env_overrides: Vec::new(),
            timeout_override: None,
            grace_period: ACTION_DEFAULT_GRACE_PERIOD,
            cancel: ActionCancelToken::new(),
        }
    }
}

/// Captured output from a completed Layer 0 external action.
#[derive(Clone, Debug, PartialEq)]
pub struct ActionExecutionOutput {
    /// Process exit code (`None` if terminated by signal).
    pub exit_code: Option<i32>,
    /// Bounded raw stdout bytes (capped at [`ACTION_MAX_STDOUT_BYTES`]).
    pub stdout: Vec<u8>,
    /// Bounded raw stderr bytes (capped at [`ACTION_MAX_STDERR_BYTES`]).
    pub stderr: Vec<u8>,
    /// Structured JSONL progress events parsed from stdout.
    pub progress_events: Vec<ActionProgressEvent>,
    /// Elapsed wall-clock duration in milliseconds.
    pub elapsed_ms: f64,
}

impl ActionExecutionOutput {
    /// Whether the child exited cleanly with code `0`.
    #[must_use]
    pub fn success(&self) -> bool {
        self.exit_code == Some(0)
    }
}

/// Failure modes raised by Layer 0 external action execution.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ActionExecutionError {
    /// The target pack or action is disabled (external actions default to disabled).
    #[error("Layer 0 action '{id}' is disabled; enable it explicitly before running")]
    Disabled {
        /// Disabled pack or action identifier.
        id: String,
    },
    /// The action was not found in the registry.
    #[error("unknown Layer 0 action '{pack_id}:{action_id}'")]
    NotFound {
        /// Pack identifier.
        pack_id: String,
        /// Action identifier.
        action_id: String,
    },
    /// The action failed direct-argv or manifest safety validation.
    #[error("Layer 0 action validation failed: {0}")]
    InvalidAction(String),
    /// The action was cancelled and its process group was terminated.
    #[error("Layer 0 action cancelled")]
    Cancelled,
    /// The action exceeded its timeout and its process group was terminated.
    #[error("Layer 0 action timed out after {timeout_ms} ms")]
    Timeout {
        /// Configured timeout in milliseconds.
        timeout_ms: u64,
    },
    /// Spawning or waiting on the child failed.
    #[error("Layer 0 action IO error: {0}")]
    Io(String),
}

/// Executes a validated Layer 0 [`PackAction`] strictly via direct `argv`
/// (never via a shell), forwarding NUL-delimited paths on stdin when enabled,
/// streaming JSONL progress events from stdout, and killing the entire process
/// group (`SIGTERM -> grace -> SIGKILL` on Unix) on timeout or cancellation.
///
/// # Errors
///
/// Returns [`ActionExecutionError`] on validation failure, cancellation,
/// timeout, or OS spawn/IO failure.
pub fn execute_action(
    action: &PackAction,
    request: &ActionExecutionRequest,
    on_progress: &mut dyn FnMut(&ActionProgressEvent),
) -> Result<ActionExecutionOutput, ActionExecutionError> {
    action
        .validate()
        .map_err(|err| ActionExecutionError::InvalidAction(err.to_string()))?;
    validate_action_argv(&action.argv)
        .map_err(|err| ActionExecutionError::InvalidAction(err.to_string()))?;

    if request.cancel.is_cancelled() {
        return Err(ActionExecutionError::Cancelled);
    }

    let timeout = request
        .timeout_override
        .unwrap_or_else(|| Duration::from_millis(action.effective_timeout_ms()));

    let mut command = Command::new(&action.argv[0]);
    command
        .args(&action.argv[1..])
        .current_dir(&request.cwd)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    // Inherit only minimal safe baseline variables needed for resolving binaries/locales.
    for key in [
        "PATH",
        "HOME",
        "USER",
        "LANG",
        "LC_ALL",
        "TMPDIR",
        "TEMP",
        "TMP",
        "SYSTEMROOT",
    ] {
        if let Some(val) = std::env::var_os(key) {
            command.env(key, val);
        }
    }
    for (k, v) in &action.env {
        command.env(k, v);
    }
    for (k, v) in &request.env_overrides {
        command.env(k, v);
    }

    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);

    let started = Instant::now();
    let mut child = command
        .spawn()
        .map_err(|err| ActionExecutionError::Io(format!("spawning '{}': {err}", action.argv[0])))?;

    let stdin_payload = if action.nul_paths {
        Some(encode_nul_paths(&request.paths))
    } else {
        request.extra_stdin.clone()
    };
    if let Some(mut stdin_pipe) = child.stdin.take() {
        if let Some(bytes) = stdin_payload {
            let _ = thread::Builder::new()
                .name("pica-action-stdin".to_owned())
                .spawn(move || {
                    let _ = stdin_pipe.write_all(&bytes);
                });
        } else {
            drop(stdin_pipe);
        }
    }

    let (progress_tx, progress_rx) = mpsc::channel::<ActionProgressEvent>();
    let (stdout_tx, stdout_rx) = mpsc::channel::<Vec<u8>>();
    let parse_progress = action.jsonl_progress;
    if let Some(stdout_pipe) = child.stdout.take() {
        let _ = thread::Builder::new()
            .name("pica-action-stdout".to_owned())
            .spawn(move || {
                let mut reader = BufReader::new(stdout_pipe);
                let mut kept = Vec::new();
                let mut line_buf = Vec::new();
                loop {
                    line_buf.clear();
                    match reader.read_until(b'\n', &mut line_buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let room = ACTION_MAX_STDOUT_BYTES.saturating_sub(kept.len());
                            if room > 0 {
                                kept.extend_from_slice(&line_buf[..n.min(room)]);
                            }
                            if parse_progress
                                && let Ok(line_str) = std::str::from_utf8(&line_buf)
                                && let Some(event) = parse_jsonl_progress_line(line_str)
                            {
                                let _ = progress_tx.send(event);
                            }
                        }
                    }
                }
                let _ = stdout_tx.send(kept);
            });
    } else {
        let _ = stdout_tx.send(Vec::new());
    }

    let (stderr_tx, stderr_rx) = mpsc::channel::<Vec<u8>>();
    if let Some(mut stderr_pipe) = child.stderr.take() {
        let _ = thread::Builder::new()
            .name("pica-action-stderr".to_owned())
            .spawn(move || {
                let mut kept = Vec::new();
                let mut chunk = [0_u8; 4096];
                loop {
                    match stderr_pipe.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let room = ACTION_MAX_STDERR_BYTES.saturating_sub(kept.len());
                            if room > 0 {
                                kept.extend_from_slice(&chunk[..n.min(room)]);
                            }
                        }
                    }
                }
                let _ = stderr_tx.send(kept);
            });
    } else {
        let _ = stderr_tx.send(Vec::new());
    }

    let mut progress_events = Vec::new();
    let status = loop {
        while let Ok(ev) = progress_rx.try_recv() {
            on_progress(&ev);
            progress_events.push(ev);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(err) => {
                terminate_process_group(&mut child, request.grace_period);
                return Err(ActionExecutionError::Io(format!(
                    "waiting for child process: {err}"
                )));
            }
        }
        if request.cancel.is_cancelled() {
            terminate_process_group(&mut child, request.grace_period);
            return Err(ActionExecutionError::Cancelled);
        }
        if started.elapsed() >= timeout {
            terminate_process_group(&mut child, request.grace_period);
            return Err(ActionExecutionError::Timeout {
                timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
            });
        }
        thread::sleep(ACTION_POLL_INTERVAL);
    };

    let stdout = stdout_rx
        .recv_timeout(ACTION_PIPE_DRAIN_WAIT)
        .unwrap_or_default();
    let stderr = stderr_rx
        .recv_timeout(ACTION_PIPE_DRAIN_WAIT)
        .unwrap_or_default();
    while let Ok(ev) = progress_rx.try_recv() {
        on_progress(&ev);
        progress_events.push(ev);
    }

    Ok(ActionExecutionOutput {
        exit_code: status.code(),
        stdout,
        stderr,
        progress_events,
        elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
    })
}

/// Terminates the child and, on Unix, its entire process group using
/// `SIGTERM -> grace -> SIGKILL`, strictly obeying `#![forbid(unsafe_code)]`.
fn terminate_process_group(child: &mut Child, grace: Duration) {
    #[cfg(unix)]
    {
        let pgid = child.id();
        // Phase 1: polite SIGTERM to the entire process group (-pgid).
        let _ = send_group_signal("TERM", pgid);
        let grace_deadline = Instant::now() + grace;
        let mut leader_reaped = false;
        while Instant::now() < grace_deadline {
            if !leader_reaped && matches!(child.try_wait(), Ok(Some(_))) {
                leader_reaped = true;
            }
            if leader_reaped && !process_group_alive(pgid) {
                return;
            }
            thread::sleep(ACTION_POLL_INTERVAL);
        }

        // Phase 2: forceful SIGKILL to the entire process group (-pgid) + direct fallback.
        let _ = send_group_signal("KILL", pgid);
        let _ = child.kill();
        if !leader_reaped {
            let _ = child.wait();
        }
        let reap_deadline = Instant::now() + GROUP_REAP_WAIT;
        while process_group_alive(pgid) && Instant::now() < reap_deadline {
            thread::sleep(ACTION_POLL_INTERVAL);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = grace;
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(unix)]
fn send_group_signal(signal: &str, pgid: u32) -> bool {
    let target = format!("-{pgid}");
    let flag = format!("-{signal}");
    for bin in ["/bin/kill", "/usr/bin/kill", "kill"] {
        if let Ok(status) = Command::new(bin)
            .args([flag.as_str(), "--", target.as_str()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            return status.success();
        }
    }
    false
}

#[cfg(unix)]
fn process_group_alive(pgid: u32) -> bool {
    send_group_signal("0", pgid)
}

/// UI-framework-free manager for Layer 0 declarative extension packs and actions.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PackRegistry {
    packs: Vec<LoadedPack>,
    issues: Vec<PackLoadIssue>,
}

impl PackRegistry {
    /// Creates an empty Layer 0 pack registry.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            packs: Vec::new(),
            issues: Vec::new(),
        }
    }

    /// Scans user (`<config_dir>/packs/`) and workspace (`<workspace>/.pica-packs/`)
    /// directories via the single-source [`discover_pack_manifests`] engine.
    ///
    /// Security invariant: externally discovered packs and actions default to
    /// `enabled = false` until explicitly enabled in `plugins` (`<pack.id> = true`).
    pub fn reload(
        &mut self,
        config_dir: Option<&Path>,
        workspace_root: Option<&Path>,
        plugins: &PluginSettings,
    ) -> PackLoadReport {
        let total_start = Instant::now();
        let discovery = discover_pack_manifests(config_dir, workspace_root);
        let mut packs = Vec::with_capacity(discovery.packs.len());
        for item in discovery.packs {
            let enabled = plugins.explicit_enabled(&item.manifest.id).unwrap_or(false);
            packs.push(build_loaded_pack(
                item.manifest,
                item.source,
                item.path,
                enabled,
                item.load_ms,
            ));
        }

        self.packs = packs;
        self.issues = discovery.issues.clone();

        let total_memory_bytes = self.total_memory_bytes();
        PackLoadReport {
            loaded: self.packs.len(),
            rejected: discovery.issues,
            total_load_ms: total_start.elapsed().as_secs_f64() * 1000.0,
            total_memory_bytes,
        }
    }

    /// Registers a validated pack manifest directly in memory (useful for tests
    /// and headless previews).
    pub fn register_in_memory(
        &mut self,
        manifest: PackManifest,
        source: PackSource,
        path: PathBuf,
        enabled: bool,
    ) {
        let loaded = build_loaded_pack(manifest, source, path, enabled, 0.05);
        if let Some(existing) = self.packs.iter_mut().find(|p| p.id == loaded.id) {
            *existing = loaded;
        } else {
            self.packs.push(loaded);
            self.packs.sort_by(|a, b| a.id.cmp(&b.id));
        }
    }

    /// Imports an external Layer 0 pack or standalone `action.toml` manifest
    /// with the mandatory default-disabled security policy (`enabled = false`).
    pub fn import_pack(&mut self, mut manifest: PackManifest, source: PackSource, path: PathBuf) {
        for action in &mut manifest.actions {
            action.enabled = false;
        }
        self.register_in_memory(manifest, source, path, false);
    }

    /// Enables or disables a discovered pack immediately.
    ///
    /// Disabling drops the parsed [`PackManifest`] payload and sets
    /// `memory_bytes = 0` immediately. Re-enabling reloads the manifest from
    /// disk so edits on disk take effect without restarting Pica.
    ///
    /// # Errors
    ///
    /// Returns [`PackError`] if re-enabling fails to re-read or re-validate the
    /// manifest file on disk.
    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<bool, PackError> {
        let Some(pack) = self.packs.iter_mut().find(|p| p.id == id) else {
            return Ok(false);
        };
        if !enabled {
            pack.enabled = false;
            pack.manifest = None;
            pack.memory_bytes = 0;
            return Ok(true);
        }
        pack.enabled = true;
        if pack.manifest.is_none() && pack.path.is_file() {
            let start = Instant::now();
            let mut manifest = PackManifest::load_pack_or_action_file(&pack.path)?;
            for action in &mut manifest.actions {
                action.enabled = true;
            }
            pack.load_ms = start.elapsed().as_secs_f64() * 1000.0;
            pack.memory_bytes = manifest.estimated_memory_bytes();
            pack.has_theme = manifest.theme.as_ref().is_some_and(|t| !t.is_empty());
            pack.snippet_count = manifest.snippets.len();
            pack.template_count = manifest.templates.len();
            pack.export_preset_count = manifest.export_presets.len();
            pack.action_count = manifest.actions.len();
            pack.manifest = Some(manifest);
        } else if let Some(manifest) = &mut pack.manifest {
            for action in &mut manifest.actions {
                action.enabled = true;
            }
            pack.memory_bytes = manifest.estimated_memory_bytes();
        }
        Ok(true)
    }

    /// All discovered packs in deterministic ID order.
    #[must_use]
    pub fn packs(&self) -> &[LoadedPack] {
        &self.packs
    }

    /// Looks up one discovered pack by its stable ID.
    #[must_use]
    pub fn pack(&self, id: &str) -> Option<&LoadedPack> {
        self.packs.iter().find(|p| p.id == id)
    }

    /// Non-fatal validation or path errors from the latest [`Self::reload`].
    #[must_use]
    pub fn issues(&self) -> &[PackLoadIssue] {
        &self.issues
    }

    /// Total estimated resident memory in bytes across all enabled packs.
    #[must_use]
    pub fn total_memory_bytes(&self) -> usize {
        self.packs.iter().map(|p| p.memory_bytes).sum()
    }

    /// Returns all active snippets across enabled packs (`(pack_id, snippet)`).
    #[must_use]
    pub fn active_snippets(&self) -> Vec<(&str, &PackSnippet)> {
        let mut out = Vec::new();
        for pack in &self.packs {
            if pack.enabled
                && let Some(manifest) = &pack.manifest
            {
                for snippet in &manifest.snippets {
                    out.push((pack.id.as_str(), snippet));
                }
            }
        }
        out
    }

    /// Returns all active document templates across enabled packs.
    #[must_use]
    pub fn active_templates(&self) -> Vec<(&str, &PackTemplate)> {
        let mut out = Vec::new();
        for pack in &self.packs {
            if pack.enabled
                && let Some(manifest) = &pack.manifest
            {
                for template in &manifest.templates {
                    out.push((pack.id.as_str(), template));
                }
            }
        }
        out
    }

    /// Returns all active export presets across enabled packs.
    #[must_use]
    pub fn active_export_presets(&self) -> Vec<(&str, &PackExportPreset)> {
        let mut out = Vec::new();
        for pack in &self.packs {
            if pack.enabled
                && let Some(manifest) = &pack.manifest
            {
                for preset in &manifest.export_presets {
                    out.push((pack.id.as_str(), preset));
                }
            }
        }
        out
    }

    /// Returns all active external CLI actions across enabled packs.
    #[must_use]
    pub fn active_actions(&self) -> Vec<(&str, &PackAction)> {
        let mut out = Vec::new();
        for pack in &self.packs {
            if pack.enabled
                && let Some(manifest) = &pack.manifest
            {
                for action in &manifest.actions {
                    if action.enabled {
                        out.push((pack.id.as_str(), action));
                    }
                }
            }
        }
        out
    }

    /// Returns active external CLI actions whose `[when]` predicate matches `ctx`.
    #[must_use]
    pub fn matching_actions(&self, ctx: &ActionContext) -> Vec<(&str, &PackAction)> {
        self.active_actions()
            .into_iter()
            .filter(|(_, action)| ctx.matches(&action.when))
            .collect()
    }

    /// Executes an enabled action belonging to `pack_id`, refusing execution
    /// if the pack or action is still disabled.
    ///
    /// # Errors
    ///
    /// Returns [`ActionExecutionError::Disabled`] if the pack or action has not
    /// been explicitly enabled, [`ActionExecutionError::NotFound`] if missing,
    /// or any execution error from [`execute_action`].
    pub fn execute_pack_action(
        &self,
        pack_id: &str,
        action_id: &str,
        request: &ActionExecutionRequest,
        on_progress: &mut dyn FnMut(&ActionProgressEvent),
    ) -> Result<ActionExecutionOutput, ActionExecutionError> {
        let Some(pack) = self.pack(pack_id) else {
            return Err(ActionExecutionError::NotFound {
                pack_id: pack_id.to_owned(),
                action_id: action_id.to_owned(),
            });
        };
        if !pack.enabled {
            return Err(ActionExecutionError::Disabled {
                id: format!("{pack_id}:{action_id}"),
            });
        }
        let Some(manifest) = pack.manifest() else {
            return Err(ActionExecutionError::Disabled {
                id: format!("{pack_id}:{action_id}"),
            });
        };
        let Some(action) = manifest.actions.iter().find(|a| a.id == action_id) else {
            return Err(ActionExecutionError::NotFound {
                pack_id: pack_id.to_owned(),
                action_id: action_id.to_owned(),
            });
        };
        if !action.enabled {
            return Err(ActionExecutionError::Disabled {
                id: format!("{pack_id}:{action_id}"),
            });
        }
        execute_action(action, request, on_progress)
    }

    /// Applies theme and syntax style overrides from all enabled packs onto
    /// `settings`, returning how many packs contributed theme overrides.
    pub fn apply_active_theme_overrides(&self, settings: &mut Settings) -> usize {
        let mut applied = 0;
        for pack in &self.packs {
            if !pack.enabled {
                continue;
            }
            let Some(theme) = pack.manifest.as_ref().and_then(|m| m.theme.as_ref()) else {
                continue;
            };
            if theme.is_empty() {
                continue;
            }
            if let Some(base) = theme.base {
                settings.appearance.theme = base;
            }
            if let Some(accent) = theme.accent {
                settings.appearance.accent = accent;
            }
            merge_syntax_styles(&mut settings.styles, &theme.styles);
            applied += 1;
        }
        applied
    }
}

fn build_loaded_pack(
    mut manifest: PackManifest,
    source: PackSource,
    path: PathBuf,
    enabled: bool,
    load_ms: f64,
) -> LoadedPack {
    for action in &mut manifest.actions {
        action.enabled = enabled;
    }
    let memory_bytes = if enabled {
        manifest.estimated_memory_bytes()
    } else {
        0
    };
    let has_theme = manifest.theme.as_ref().is_some_and(|t| !t.is_empty());
    let snippet_count = manifest.snippets.len();
    let template_count = manifest.templates.len();
    let export_preset_count = manifest.export_presets.len();
    let action_count = manifest.actions.len();
    LoadedPack {
        id: manifest.id.clone(),
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        description: manifest.description.clone(),
        layer: manifest.layer,
        permissions: manifest.permissions.clone(),
        source,
        path,
        enabled,
        load_ms,
        memory_bytes,
        has_theme,
        snippet_count,
        template_count,
        export_preset_count,
        action_count,
        manifest: enabled.then_some(manifest),
    }
}

fn merge_syntax_styles(dst: &mut SyntaxStylesSettings, src: &SyntaxStylesSettings) {
    macro_rules! merge_inline {
        ($field:ident) => {
            if let Some(v) = &src.$field.color {
                dst.$field.color = Some(v.clone());
            }
            if let Some(v) = &src.$field.background {
                dst.$field.background = Some(v.clone());
            }
            if let Some(v) = src.$field.font_scale {
                dst.$field.font_scale = Some(v);
            }
            if let Some(v) = src.$field.weight {
                dst.$field.weight = Some(v);
            }
            if let Some(v) = src.$field.italic {
                dst.$field.italic = Some(v);
            }
            if let Some(v) = src.$field.underline {
                dst.$field.underline = Some(v);
            }
            if let Some(v) = src.$field.radius {
                dst.$field.radius = Some(v);
            }
        };
    }
    macro_rules! merge_block {
        ($field:ident) => {
            if let Some(v) = &src.$field.color {
                dst.$field.color = Some(v.clone());
            }
            if let Some(v) = &src.$field.background {
                dst.$field.background = Some(v.clone());
            }
            if let Some(v) = &src.$field.accent_color {
                dst.$field.accent_color = Some(v.clone());
            }
            if let Some(v) = src.$field.font_scale {
                dst.$field.font_scale = Some(v);
            }
            if let Some(v) = src.$field.weight {
                dst.$field.weight = Some(v);
            }
            if let Some(v) = src.$field.italic {
                dst.$field.italic = Some(v);
            }
            if let Some(v) = src.$field.line_height {
                dst.$field.line_height = Some(v);
            }
            if let Some(v) = src.$field.margin_top {
                dst.$field.margin_top = Some(v);
            }
            if let Some(v) = src.$field.margin_bottom {
                dst.$field.margin_bottom = Some(v);
            }
            if let Some(v) = src.$field.padding_x {
                dst.$field.padding_x = Some(v);
            }
            if let Some(v) = src.$field.padding_y {
                dst.$field.padding_y = Some(v);
            }
            if let Some(v) = src.$field.border_left {
                dst.$field.border_left = Some(v);
            }
            if let Some(v) = src.$field.border_bottom {
                dst.$field.border_bottom = Some(v);
            }
            if let Some(v) = src.$field.radius {
                dst.$field.radius = Some(v);
            }
        };
    }

    merge_inline!(strong);
    merge_inline!(emphasis);
    merge_inline!(inline_code);
    merge_inline!(link);
    merge_inline!(strikethrough);
    merge_inline!(highlight);

    merge_block!(h1);
    merge_block!(h2);
    merge_block!(h3);
    merge_block!(h4);
    merge_block!(paragraph);
    merge_block!(quote);
    merge_block!(callout);
    merge_block!(code_block);
    merge_block!(table);
    merge_block!(math_block);
    merge_block!(thematic_break);
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_settings::{AccentPalette, ThemeSetting};

    const PACK_A: &str = r###"
id = "pack.nordic-ink"
name = "Nordic Ink"
version = "1.0.0"
description = "Clean dark editorial theme with snippet and PDF preset."
layer = 0
permissions = ["theme", "styles", "snippets", "templates", "export_presets"]

[theme]
base = "dark"
accent = "cyan"

[theme.styles.h1]
color = "#7FD8F5"
font_scale = 2.0

[[snippets]]
trigger = "adr"
title = "Architecture Decision"
body = "## Context\n\n## Decision\n\n## Consequences\n"

[[templates]]
id = "weekly-review"
title = "Weekly Review"
filename_pattern = "weekly-review.md"
body = "# Weekly Review\n\n- Highlights\n"

[[export_presets]]
id = "clean-pdf"
title = "Clean PDF"
format = "pdf"
theme = "minimal"
standalone = true
toc = false
"###;

    #[test]
    fn external_packs_default_disabled_and_hot_reload_under_1mb_when_enabled() {
        let cfg = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();

        let user_pack_dir = cfg.path().join("packs/nordic-ink");
        std::fs::create_dir_all(&user_pack_dir).unwrap();
        std::fs::write(user_pack_dir.join(PACK_MANIFEST_FILE), PACK_A).unwrap();

        let ws_pack_dir = ws.path().join(".pica-packs/nordic-ink");
        std::fs::create_dir_all(&ws_pack_dir).unwrap();
        std::fs::write(
            ws_pack_dir.join(PACK_MANIFEST_FILE),
            PACK_A.replace("version = \"1.0.0\"", "version = \"1.1.0\""),
        )
        .unwrap();

        // Also place a malformed pack to ensure strict rejection without breaking valid packs.
        let bad_dir = ws.path().join(".pica-packs/bad-pack");
        std::fs::create_dir_all(&bad_dir).unwrap();
        std::fs::write(
            bad_dir.join(PACK_MANIFEST_FILE),
            "id = \"pack.bad\"\nname = \"Bad\"\nversion = \"1.0.0\"\nlayer = 1\n",
        )
        .unwrap();

        // 1. Default-disabled invariant on fresh discovery.
        let mut registry = PackRegistry::new();
        let report = registry.reload(Some(cfg.path()), Some(ws.path()), &PluginSettings::new());
        assert_eq!(report.loaded, 1);
        assert_eq!(report.rejected.len(), 1);
        assert_eq!(report.total_memory_bytes, 0);
        let pack = registry.pack("pack.nordic-ink").expect("discovered pack");
        assert_eq!(pack.version, "1.1.0", "workspace pack overrides user pack");
        assert_eq!(pack.source, PackSource::Workspace);
        assert!(
            !pack.enabled,
            "externally discovered packs MUST default to disabled"
        );
        assert_eq!(pack.memory_bytes, 0);
        assert!(registry.active_snippets().is_empty());

        // 2. Explicitly enabling hot-loads under 1 MB.
        assert!(registry.set_enabled("pack.nordic-ink", true).unwrap());
        let pack = registry.pack("pack.nordic-ink").expect("enabled pack");
        assert!(pack.enabled);
        assert!(pack.memory_bytes > 0 && pack.memory_bytes < 1024 * 1024);
        assert_eq!(registry.active_snippets().len(), 1);
        assert_eq!(registry.active_templates().len(), 1);
        assert_eq!(registry.active_export_presets().len(), 1);

        // Apply theme overrides immediately.
        let mut settings = Settings::default();
        assert_eq!(registry.apply_active_theme_overrides(&mut settings), 1);
        assert_eq!(settings.appearance.theme, ThemeSetting::Dark);
        assert_eq!(settings.appearance.accent, AccentPalette::Cyan);
        assert_eq!(settings.styles.h1.color.as_deref(), Some("#7FD8F5"));

        // Disabling immediately frees memory and removes active contributions.
        assert!(registry.set_enabled("pack.nordic-ink", false).unwrap());
        assert_eq!(registry.total_memory_bytes(), 0);
        assert!(registry.active_snippets().is_empty());
        assert!(registry.active_templates().is_empty());
        assert!(registry.active_export_presets().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escaping_pack_root() {
        let cfg = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let escaped_file = outside.path().join("pica-pack.toml");
        std::fs::write(&escaped_file, PACK_A).unwrap();

        let pack_dir = cfg.path().join("packs/escaped");
        std::fs::create_dir_all(&pack_dir).unwrap();
        std::os::unix::fs::symlink(&escaped_file, pack_dir.join(PACK_MANIFEST_FILE)).unwrap();

        let mut registry = PackRegistry::new();
        let report = registry.reload(Some(cfg.path()), None, &PluginSettings::new());
        assert_eq!(report.loaded, 0);
        assert_eq!(report.rejected.len(), 1);
        assert!(report.rejected[0].reason.contains("escapes"));
    }

    #[test]
    fn parses_jsonl_progress_lines_and_maps_to_task_actor_progress() {
        let p1 = parse_jsonl_progress_line(r#"{"progress": 0.4, "message": "Indexing notes"}"#)
            .expect("valid progress line");
        assert_eq!(p1.progress, Some(0.4));
        assert_eq!(p1.message.as_deref(), Some("Indexing notes"));
        let task_progress = p1.to_task_progress("pack.tools", "index");
        assert_eq!(
            task_progress,
            Progress::Operation(ActionTaskProgress {
                pack_id: "pack.tools".to_owned(),
                action_id: "index".to_owned(),
                percent: Some(40),
                label: "Indexing notes".to_owned(),
            })
        );
        assert_eq!(
            ActionProgressEvent::task_actor("pack.tools"),
            TaskActor::Agent(Some("pack:pack.tools".to_owned()))
        );

        let p2 = parse_jsonl_progress_line(r#"{"status": "completed"}"#).expect("status line");
        assert_eq!(p2.status.as_deref(), Some("completed"));

        let p3 = parse_jsonl_progress_line(r#"{"done": 3, "total": 10}"#).expect("counted line");
        assert_eq!(
            p3.to_task_progress("pack.tools", "batch"),
            Progress::Count {
                label: "action",
                done: 3,
                total: 10,
            }
        );

        assert!(parse_jsonl_progress_line("plain stdout text").is_none());
        assert!(parse_jsonl_progress_line(r#"{"unrelated": 123}"#).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn executes_direct_argv_action_with_nul_paths_and_jsonl_progress() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let helper = dir.path().join("pica-test-action.py");
        std::fs::write(
            &helper,
            r#"#!/usr/bin/env python3
import json, sys
raw = sys.stdin.buffer.read()
parts = [p.decode('utf-8') for p in raw.split(b'\0') if p]
print(json.dumps({"progress": 0.5, "message": f"received {len(parts)} files"}), flush=True)
print(json.dumps({"status": "done", "progress": 1.0}), flush=True)
for idx, p in enumerate(parts):
    print(f"PATH[{idx}]={p}", flush=True)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();

        let manifest_toml = format!(
            r#"
id = "action.inspect-paths"
name = "Inspect Paths"
version = "1.0.0"
description = "Reads NUL-delimited paths and emits JSONL progress."
argv = ["{}"]
nul_paths = true
jsonl_progress = true
timeout_ms = 5000

[when]
extensions = ["md"]
workspace_mode = "workspace"
"#,
            helper.display()
        );
        let ws = tempfile::tempdir().unwrap();
        let action_dir = ws.path().join(".pica-packs/inspect");
        std::fs::create_dir_all(&action_dir).unwrap();
        std::fs::write(action_dir.join(ACTION_MANIFEST_FILE), &manifest_toml).unwrap();

        let mut registry = PackRegistry::new();
        let report = registry.reload(None, Some(ws.path()), &PluginSettings::new());
        assert_eq!(report.loaded, 1);
        assert!(report.rejected.is_empty());

        // Must fail while disabled!
        let mut req = ActionExecutionRequest::new(ws.path());
        req.paths = vec![
            PathBuf::from("dir with spaces/笔记 文件.md"),
            PathBuf::from("line\nbreak/quote'\"doc.md"),
        ];
        let err = registry
            .execute_pack_action("action.inspect-paths", "inspect-paths", &req, &mut |_| {})
            .unwrap_err();
        assert!(matches!(err, ActionExecutionError::Disabled { .. }));

        // Explicitly enable, then check `[when]` predicate matching and execute!
        assert!(registry.set_enabled("action.inspect-paths", true).unwrap());
        let matching_ctx = ActionContext {
            extension: Some("md".to_owned()),
            workspace_mode: WorkspaceMode::Workspace,
            ..ActionContext::default()
        };
        assert_eq!(registry.matching_actions(&matching_ctx).len(), 1);
        let non_matching_ctx = ActionContext {
            extension: Some("pdf".to_owned()),
            workspace_mode: WorkspaceMode::Workspace,
            ..ActionContext::default()
        };
        assert!(registry.matching_actions(&non_matching_ctx).is_empty());

        let mut streamed = Vec::new();
        let output = registry
            .execute_pack_action("action.inspect-paths", "inspect-paths", &req, &mut |ev| {
                streamed.push(ev.clone());
            })
            .expect("action executes cleanly");
        assert!(output.success());
        assert_eq!(streamed.len(), 2);
        assert_eq!(output.progress_events.len(), 2);
        assert_eq!(streamed[0].progress, Some(0.5));
        assert_eq!(streamed[0].message.as_deref(), Some("received 2 files"));
        assert_eq!(streamed[1].status.as_deref(), Some("done"));

        let stdout_str = String::from_utf8_lossy(&output.stdout);
        assert!(stdout_str.contains("PATH[0]=dir with spaces/笔记 文件.md"));
        assert!(stdout_str.contains("PATH[1]=line\nbreak/quote'\"doc.md"));
    }

    #[cfg(unix)]
    #[test]
    fn timeout_and_cancel_kill_entire_process_group_including_grandchildren() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let marker_timeout = dir.path().join("grandchild-survived-timeout");
        let marker_cancel = dir.path().join("grandchild-survived-cancel");

        // Helper script spawns a background grandchild that ignores SIGTERM and
        // would write a marker file after 1.2s if the process group were NOT SIGKILLed.
        let helper = dir.path().join("spawn-stubborn-group.py");
        std::fs::write(
            &helper,
            r#"#!/usr/bin/env python3
import signal, subprocess, sys, time
marker = sys.argv[1]
signal.signal(signal.SIGTERM, signal.SIG_IGN)
child_code = (
    "import pathlib, signal, sys, time; "
    "signal.signal(signal.SIGTERM, signal.SIG_IGN); "
    "time.sleep(1.2); "
    "pathlib.Path(sys.argv[1]).write_text('alive')"
)
subprocess.Popen([sys.executable, "-c", child_code, marker])
time.sleep(30)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();

        // 1. Timeout kills both parent and SIGTERM-ignoring grandchild via SIGTERM -> grace -> SIGKILL.
        let action_timeout = PackAction {
            id: "hang-timeout".to_owned(),
            title: "Hang Timeout".to_owned(),
            description: None,
            argv: vec![
                helper.display().to_string(),
                marker_timeout.display().to_string(),
            ],
            when: WhenPredicate::default(),
            nul_paths: false,
            jsonl_progress: false,
            timeout_ms: Some(150),
            env: std::collections::BTreeMap::new(),
            enabled: true,
        };
        let mut req = ActionExecutionRequest::new(dir.path());
        req.grace_period = Duration::from_millis(80);
        let err = execute_action(&action_timeout, &req, &mut |_| {}).unwrap_err();
        assert!(
            matches!(err, ActionExecutionError::Timeout { .. }),
            "{err:?}"
        );

        // 2. Cancellation kills both parent and grandchild.
        let action_cancel = PackAction {
            id: "hang-cancel".to_owned(),
            title: "Hang Cancel".to_owned(),
            description: None,
            argv: vec![
                helper.display().to_string(),
                marker_cancel.display().to_string(),
            ],
            when: WhenPredicate::default(),
            nul_paths: false,
            jsonl_progress: false,
            timeout_ms: Some(10_000),
            env: std::collections::BTreeMap::new(),
            enabled: true,
        };
        let mut req_cancel = ActionExecutionRequest::new(dir.path());
        req_cancel.grace_period = Duration::from_millis(80);
        let token = req_cancel.cancel.clone();
        let canceller = thread::spawn(move || {
            thread::sleep(Duration::from_millis(120));
            token.cancel();
        });
        let cancel_err = execute_action(&action_cancel, &req_cancel, &mut |_| {}).unwrap_err();
        canceller.join().unwrap();
        assert!(
            matches!(cancel_err, ActionExecutionError::Cancelled),
            "{cancel_err:?}"
        );

        // Wait past the grandchild's 1.2s timer and confirm neither marker was created.
        thread::sleep(Duration::from_millis(1500));
        assert!(
            !marker_timeout.exists(),
            "grandchild survived process-group timeout kill!"
        );
        assert!(
            !marker_cancel.exists(),
            "grandchild survived process-group cancel kill!"
        );
    }
}
