//! Application-wide subsystems shared across all native desktop windows.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use pica_github::{Client as GitHubClient, Endpoints as GitHubEndpoints};
use pica_settings::{McpWriteMode, Settings, ThemeSetting};
use pica_workbench::plugins::ids as plugin_ids;
use pica_workbench::quit::QuitConfirmation;
use pica_workbench::state_graph::TransitionTrace;
use pica_workbench::state_graph::g4_runtime::G4Node;
use pica_workbench::state_graph::g5_runtime::G5Node;
use pica_workspace::DocumentId;
use rune::{AppHandle, Waker};

use super::DesktopHostMode;
use crate::agent_inline_review::InlineReviewStore;
use crate::github_panel::{GitHubHostState, LiveGitHubService};
use crate::i18n::LocaleHost;
use crate::ipc_mcp_host::SingleInstanceHost;
use crate::keybindings::{KeybindingsHost, SharedKeybindings};
use crate::perf_monitor::PerfMonitorHandle;
use crate::persistence::SaveFlow;
use crate::rich_islands::RichIslandHub;
use crate::state::WorkbenchState;
use crate::tray_host::TrayHost;
use crate::usage_stats::AppUsageTracker;

const MAX_DESKTOP_EVENTS: usize = 256;

/// Application-wide subsystems shared across all native windows.
pub(crate) struct AppSubsystems {
    /// Active locale state synchronized with `settings.general.language`.
    pub(crate) locale: LocaleHost,
    /// Optional single-instance Unix IPC listener (enabled in desktop runs, `None` in tests).
    pub(crate) single_instance: Option<SingleInstanceHost>,
    /// Shared rich editor islands (RaTeX math, native Mermaid, Tree-sitter highlight, media).
    pub(crate) islands: RichIslandHub,
    /// Shared non-blocking 3-step atomic save runner owned workspace-wide so closing an
    /// auxiliary window never orphans `open.saving == true` (#551).
    pub(crate) save_flow: SaveFlow,
    /// App-wide GitHub OAuth account, device flow, repo creation, and Docs Site publish.
    pub(crate) github: GitHubHostState,
    /// Process-wide shared user keybindings (`keybindings.toml`) synced across windows.
    pub(crate) keybindings: SharedKeybindings,
    /// Rune [`AppHandle`] for dynamic native macOS/Win32 menu bar rebuilds.
    pub(crate) app_handle: Rc<RefCell<Option<AppHandle<WorkbenchState>>>>,
    /// Last native-menu state fingerprint pushed through [`AppHandle::set_menu`].
    pub(crate) last_menu_signature: Option<u64>,
    /// macOS 2-second double-`Cmd+Q` quit confirmation state.
    pub(crate) quit_confirmation: QuitConfirmation<String>,
    /// Last custom `(sans, mono)` font family pair pushed via `Tx::set_font_families`.
    pub(crate) last_font_families: Option<(String, String)>,
    /// Plan A: live in-memory Agent changeset store for inline Keep/Undo review.
    pub(crate) inline_review: InlineReviewStore,
    /// Last non-read-only MCP write mode remembered when engaging the Agent Read-Only Safety Lock.
    pub(crate) last_writable_mcp_mode: McpWriteMode,
    /// Local-only persistent usage duration, daily open frequency, and lifetime line/word tracker.
    pub(crate) usage_tracker: AppUsageTracker,
    /// Last `pending_review_attention` rendered to the macOS Dock / taskbar icon.
    pub(crate) last_app_icon_state: Option<bool>,
    /// Last OS color scheme pushed via [`AppHandle::set_color_scheme`].
    pub(crate) last_color_scheme: Option<ThemeSetting>,
    /// Native OS menu bar / system tray host for Quick Note & Workspace switching.
    pub(crate) tray: TrayHost,
    /// Opt-in live Rune frame & cache performance monitor (`PICA_PERF_MONITOR` / command).
    pub(crate) perf_monitor: PerfMonitorHandle,
    /// Flag set by Rune's `App::on_ready` hook after the first frame is submitted.
    pub(crate) first_frame_ready: Arc<AtomicBool>,
    /// Keep-alive token for Rune's thread-rest cache reclamation hook.
    pub(crate) _rest_hook_token: Option<Arc<RichIslandHub>>,
    /// Active single-host launch mode (`Desktop`, `Background`, or `Serve`).
    pub(crate) host_mode: DesktopHostMode,
    /// CLI-requested close-window keep-alive (`--background` / `--keep-running`).
    pub(crate) force_keep_running: bool,
    /// Whether the primary GUI window is currently shown (false when windowless or hidden).
    pub(crate) main_window_visible: bool,
    /// Logical macOS Dock icon visibility (`false` while idling windowless in background).
    pub(crate) dock_icon_visible: bool,
    /// Number of `App::on_reopen` events handled by this live host.
    pub(crate) reopen_count: u64,
    /// Process/host startup timestamp for status telemetry.
    pub(crate) started_at: Instant,
    /// Monotonic sequence number for host events mirrored to SSE & `daemon_events`.
    pub(crate) latest_event_seq: u64,
    /// Bounded recent host event ring buffer for `daemon_events`.
    pub(crate) desktop_events: VecDeque<(u64, serde_json::Value)>,
    /// Workspace-scoped `G4` persistence state per open document (`#565`).
    pub(crate) doc_persistence_nodes: BTreeMap<DocumentId, G4Node>,
    /// Workspace-scoped `G5` Agent review & collision state (`#565`).
    pub(crate) agent_review_node: G5Node,
    /// Workspace-scoped `G4`/`G5` transition trace ring for bug triage & `pica status` (`#565`).
    pub(crate) graph_trace: TransitionTrace,
}

impl AppSubsystems {
    /// Initializes application-wide subsystems.
    pub(crate) fn new(
        settings: &Settings,
        isolated: bool,
        single_instance: Option<SingleInstanceHost>,
    ) -> Self {
        let locale = if isolated {
            LocaleHost::isolated(settings.general.language)
        } else {
            LocaleHost::new(settings.general.language)
        };

        let github = if isolated {
            let mut gh = GitHubHostState::new(Arc::new(LiveGitHubService::memory_only(
                GitHubClient::new(GitHubEndpoints::github()),
                None,
            )));
            gh.set_github_manager_enabled(settings.plugins.enabled(plugin_ids::GITHUB_MANAGER));
            gh
        } else {
            let mut gh = GitHubHostState::production();
            gh.set_site_publishing_enabled(settings.plugins.enabled(plugin_ids::SITE_PUBLISHING));
            gh.set_github_manager_enabled(settings.plugins.enabled(plugin_ids::GITHUB_MANAGER));
            gh
        };
        let single_instance = if isolated {
            single_instance
        } else {
            single_instance.or_else(|| SingleInstanceHost::acquire_user().ok())
        };
        let keybindings = if isolated {
            KeybindingsHost::shared_in_memory()
        } else {
            KeybindingsHost::shared_user()
        };

        Self {
            locale,
            single_instance,
            islands: RichIslandHub::new(),
            save_flow: SaveFlow::new(),
            github,
            keybindings,
            app_handle: Rc::new(RefCell::new(None)),
            last_menu_signature: None,
            quit_confirmation: QuitConfirmation::default(),
            last_font_families: None,
            inline_review: InlineReviewStore::default(),
            last_writable_mcp_mode: match settings.mcp.write_mode {
                McpWriteMode::ReadOnly => McpWriteMode::InlineReview,
                other => other,
            },
            usage_tracker: AppUsageTracker::load(isolated),
            last_app_icon_state: None,
            last_color_scheme: None,
            tray: TrayHost::new(),
            perf_monitor: PerfMonitorHandle::from_env(isolated),
            first_frame_ready: Arc::new(AtomicBool::new(false)),
            _rest_hook_token: None,
            host_mode: DesktopHostMode::Desktop,
            force_keep_running: false,
            main_window_visible: true,
            dock_icon_visible: true,
            reopen_count: 0,
            started_at: Instant::now(),
            latest_event_seq: 0,
            desktop_events: VecDeque::new(),
            doc_persistence_nodes: BTreeMap::new(),
            agent_review_node: if settings.mcp.write_mode == McpWriteMode::ReadOnly {
                G5Node::ReadOnlyLocked
            } else {
                G5Node::IdleWritable
            },
            graph_trace: TransitionTrace::default(),
        }
    }

    /// Appends a sanitized host event to the ring buffer and publishes it on
    /// `/v1/events` SSE if the local HTTP server is running.
    pub(crate) fn publish_host_event(
        &mut self,
        workspace: Option<&Path>,
        event_name: &str,
        extra: serde_json::Value,
    ) {
        self.latest_event_seq = self.latest_event_seq.saturating_add(1);
        let seq = self.latest_event_seq;
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0_u64, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let clean_extra = pica_ipc::redact_sensitive_json(&extra);
        let mut obj = serde_json::Map::new();
        obj.insert("seq".to_owned(), serde_json::json!(seq));
        obj.insert("event".to_owned(), serde_json::json!(event_name));
        obj.insert("source".to_owned(), serde_json::json!("desktop"));
        obj.insert(
            "host_mode".to_owned(),
            serde_json::json!(self.host_mode.as_str()),
        );
        obj.insert("timestamp_ms".to_owned(), serde_json::json!(ts));
        if let Some(ws) = workspace {
            obj.insert(
                "workspace".to_owned(),
                serde_json::json!(ws.display().to_string()),
            );
        }
        if let Some(map) = clean_extra.as_object() {
            for (k, v) in map {
                obj.insert(k.clone(), v.clone());
            }
        }
        let payload = serde_json::Value::Object(obj);
        if self.desktop_events.len() >= MAX_DESKTOP_EVENTS {
            self.desktop_events.pop_front();
        }
        self.desktop_events.push_back((seq, payload.clone()));
        if let Some(ref ipc) = self.single_instance
            && let Ok(sse_event) = pica_ipc::SseEvent::json(event_name, &payload)
        {
            let _ = ipc.publish_sse_event(sse_event.with_id(seq.to_string()));
        }
    }

    /// Installs the Rune [`Waker`] into app-level background hosts.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        if let Some(ref ipc) = self.single_instance {
            ipc.install_waker(waker.clone());
        }
        self.islands.install_waker(waker.clone());
        self.save_flow.install_waker(waker.clone());
        self.github.set_waker(waker.clone());
        self.tray.install_waker(waker);
    }
}
