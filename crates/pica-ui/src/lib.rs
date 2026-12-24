//! Desktop UI workbench for Pica.
//!
//! Invoke the binary as `pica-desktop [FOLDER] [MARKDOWN_RELATIVE_PATH]`.
//! `FOLDER` defaults to the current directory; the optional Markdown path is
//! opened relative to that workspace. Use `--` to separate optional
//! headless tooling arguments, for example `-- --snap /tmp/pica.png --settle`.

mod agent_inline_review;
mod app_icon;
mod artifact_panel;
mod async_slot;
#[doc(hidden)]
pub mod bench_support;
mod bookmarks;
mod clipboard;
mod commands;
mod comments_panel;
mod comparison;
mod component_gallery;
mod copilot_spotlight;
mod custom_syntax;
mod definitions;
mod diff_ui;
mod dock;
mod document;
mod document_location;
mod editor_decorations;
mod editor_motion;
mod elevation;
mod export_panel;
mod feishu_panel;
mod files_panel;
mod find;
#[cfg(test)]
mod folder_nav_tests;
mod folders;
#[cfg(test)]
mod full_parity_tests;
mod github_panel;
mod glossary_panel;
mod i18n;
mod inbox_panel;
mod input;
mod input_modality;
mod input_modality_probe;
#[cfg(test)]
mod input_modality_tests;
#[cfg(test)]
mod input_runtime;
#[cfg(test)]
mod interaction_audit_tests;
mod ipc_mcp_host;
mod keybindings;
#[cfg(test)]
mod layout_audit;
mod layout_engine;
mod local_history;
#[cfg(test)]
mod markdown_matrix_tests;
mod media_import;
mod menus;
mod native_export;
mod pdf_viewer;
mod pending_writes;
mod perf_monitor;
#[cfg(test)]
mod perf_tests;
mod persistence;
mod plugin_approval_ui;
mod plugin_runtime;
#[cfg(test)]
mod plugin_runtime_tests;
mod plugins;
mod pointer;
mod pointer_autoscroll;
mod preview_text;
mod problems;
mod publish_panel;
mod quick_open;
mod resource_viewer;
mod review;
#[cfg(test)]
mod review_artifact_tests;
mod rich_editor;
#[cfg(test)]
mod rich_editor_tests;
mod rich_islands;
mod search_host;
mod section_fold;
#[cfg(test)]
mod section_fold_bookmarks_tests;
mod self_test;
mod serve_host;
mod setting_item;
mod settings;
mod settings_host;
mod settings_sections;
mod sidecar_host;
#[cfg(test)]
mod sidecar_ui_tests;
#[cfg(test)]
mod single_host_tests;
mod site_export;
mod site_visibility;
mod slash_menu;
mod spell_host;
mod spell_popover;
#[cfg(test)]
mod spell_ui_tests;
mod starter_guide;
mod state;
#[cfg(test)]
mod state_graph_monkey_tests;
mod status_chrome;
mod style_customizer;
mod sync_panel;
mod syntax_studio;
#[cfg(test)]
mod test_support;
mod text_bounds;
mod theme;
mod tray_host;
#[cfg(test)]
mod ui_behavioral_invariants_tests;
#[cfg(test)]
mod ui_full_audit_tests;
mod ui_kit;
mod ui_kit_dialogs;
mod ui_layers;
mod usage_stats;
mod view;
mod window;
mod workbench_chrome;
mod workbench_editorial;
mod workbench_host;
mod workspace_search;

use std::ffi::OsString;
use std::path::PathBuf;

const USAGE: &str = "Usage: pica-desktop [--serve | --background | --components | --self-test DIR] [--keep-running] [--ipc-dir DIR] [FOLDER_OR_FILE] [RELATIVE_PATH] [-- TOOLING_ARGS]";

struct Launch {
    mode: workbench_host::DesktopHostMode,
    components: bool,
    self_test: Option<PathBuf>,
    keep_running: bool,
    ipc_dir: Option<PathBuf>,
    path: Option<PathBuf>,
    file: Option<String>,
    rune_args: Vec<String>,
}

enum LaunchTarget {
    Welcome,
    QuickNote,
    SingleFile {
        file: PathBuf,
    },
    Workspace {
        folder: PathBuf,
        initial_file: Option<String>,
    },
}

/// Returns `true` when `args` request an interactive GUI launch that benefits
/// from asynchronous GPU/shader prewarming (returns `false` for `--help`,
/// `--serve`, and windowless `--background` launches).
#[must_use]
pub fn should_prewarm_gpu(args: &[OsString]) -> bool {
    let head = match args.iter().position(|a| a == "--") {
        Some(idx) => &args[..idx],
        None => args,
    };
    !head.iter().any(|arg| {
        arg == "--help"
            || arg == "-h"
            || arg == "--serve"
            || arg == "--background"
            || arg == "--self-test"
            || arg.to_str().is_some_and(|s| s.starts_with("--self-test="))
    })
}

/// Configures Rune's process-wide startup GPU memory policy (`MemoryUsage`)
/// and starts asynchronous GPU/shader prewarming before the first window opens.
///
/// Call this first thing in `main()`. Repeated calls are idempotent, and
/// prewarming is a no-op on platforms without adapter-agnostic prewarm.
pub fn prepare_desktop_startup() {
    rune::set_gpu_memory_policy(rune::GpuMemoryPolicy::MemoryUsage);
    if !rune::is_headless() {
        rune::ImageCache::set_gpu_budget(Some(rune::GpuBudget {
            resident: 96 * 1024 * 1024,
            volatile: 32 * 1024 * 1024,
        }));
    }
    rune::prewarm_gpu();
}

fn enforce_desktop_profile_guard(launch: &Launch) -> Result<(), String> {
    let mut guard_cfg = pica_settings::ProfileGuardConfig::from_env();
    if !launch.rune_args.is_empty() {
        guard_cfg = guard_cfg.with_headless_or_visual_test(true);
    }
    pica_settings::check_profile_guard(&guard_cfg).map_err(|err| err.to_string())?;
    if let Some(ref target) = launch.path {
        pica_settings::check_profile_guard(&guard_cfg.clone().with_target_dir(target))
            .map_err(|err| err.to_string())?;
    }
    Ok(())
}

/// Open the requested workspace (or the Welcome screen when launched with no arguments
/// and no recent folders) and run the Pica desktop workbench.
///
/// Supports single-host service flags:
/// - `--serve`: pure headless single-host daemon (never initializes AppKit / GUI window).
/// - `--background`: starts Rune in windowless keep-alive mode, hiding the macOS Dock
///   icon until reopened or activated over IPC.
/// - `--keep-running`: opens the GUI normally and keeps the host warm when the last
///   window closes.
///
/// Passing `--help` or `-h` prints usage and returns without opening a window or
/// touching user profile directories. Workspace, profile-guard, document, and startup
/// failures are returned as human-readable errors.
pub fn run_from(args: impl IntoIterator<Item = OsString>) -> Result<(), String> {
    let Some(launch) = parse_args(args)? else {
        eprintln!("{USAGE}");
        return Ok(());
    };
    if launch.components {
        rune::set_gpu_memory_policy(rune::GpuMemoryPolicy::MemoryUsage);
        return component_gallery::run_gallery(launch.rune_args);
    }
    if let Some(dir) = &launch.self_test {
        return self_test::run_self_test(dir);
    }
    enforce_desktop_profile_guard(&launch)?;

    if launch.mode == workbench_host::DesktopHostMode::Serve {
        if !launch.rune_args.is_empty() {
            return Err(format!(
                "--serve runs purely headless without Rune tooling arguments\n{USAGE}"
            ));
        }
        let endpoint = match &launch.ipc_dir {
            Some(dir) => pica_ipc::Endpoint::new(dir.clone()),
            None => pica_ipc::Endpoint::user()
                .map_err(|err| format!("could not resolve single-host IPC directory: {err}"))?,
        };
        let initial_ws = launch.path.as_ref().map(|p| {
            if p.is_file() {
                p.parent()
                    .map_or_else(|| p.clone(), std::path::Path::to_path_buf)
            } else {
                p.clone()
            }
        });
        return serve_host::run_headless_serve(endpoint, initial_ws.as_deref());
    }

    rune::set_gpu_memory_policy(rune::GpuMemoryPolicy::MemoryUsage);
    let target = resolve_launch_target(&launch)?;

    // When running interactively (without headless tooling args), acquire the
    // single-instance IPC socket ONCE and hand ownership directly to `WorkbenchState`
    // (avoiding any drop/re-acquire race). If another instance already holds the
    // socket, forward the launch target to it and exit cleanly.
    let single_instance = if launch.rune_args.is_empty() {
        let acquire_res = match &launch.ipc_dir {
            Some(dir) => ipc_mcp_host::SingleInstanceHost::acquire_endpoint(
                pica_ipc::Endpoint::new(dir.clone()),
            ),
            None => ipc_mcp_host::SingleInstanceHost::acquire_user(),
        };
        match acquire_res {
            Ok(host) => Some(host),
            Err(endpoint) => {
                let forward_path = match &target {
                    LaunchTarget::Welcome | LaunchTarget::QuickNote => None,
                    LaunchTarget::SingleFile { file } => Some(file.clone()),
                    LaunchTarget::Workspace {
                        folder,
                        initial_file,
                    } => Some(
                        initial_file
                            .as_ref()
                            .map_or_else(|| folder.clone(), |rel| folder.join(rel)),
                    ),
                };
                if launch.mode == workbench_host::DesktopHostMode::Background {
                    // `--background` is idempotent when a single host is already running:
                    // warm the requested workspace without forcing a GUI window open.
                    if let Some(ws) = forward_path {
                        let _ = pica_ipc::IpcClient::command(
                            &endpoint,
                            Some(ws),
                            "daemon_warm",
                            serde_json::json!({}),
                            Some("pica-desktop".to_owned()),
                            None,
                        );
                    }
                    return Ok(());
                }
                if ipc_mcp_host::SingleInstanceHost::forward_launch(&endpoint, forward_path) {
                    return Ok(());
                }
                None
            }
        }
    } else {
        None
    };

    let mut state = match target {
        LaunchTarget::Welcome => state::WorkbenchState::open_welcome_with_ipc(single_instance)
            .map_err(|error| format!("could not open welcome screen: {error}"))?,
        LaunchTarget::QuickNote => state::WorkbenchState::open_quick_note_with_ipc(single_instance)
            .map_err(|error| format!("could not start quick note: {error}"))?,
        LaunchTarget::SingleFile { file } => {
            let mut state =
                state::WorkbenchState::open_single_file_with_ipc(&file, single_instance)
                    .map_err(|error| format!("could not open file {}: {error}", file.display()))?;
            if !launch.rune_args.is_empty()
                && let Some(relative) = state
                    .windows
                    .get_mut(state::MAIN_WINDOW_KEY)
                    .and_then(|w| w.sub.pending_initial_file.take())
            {
                open_initial_file_headless(&mut state, relative)?;
            }
            state
        }
        LaunchTarget::Workspace {
            folder,
            initial_file,
        } => {
            let mut state = state::WorkbenchState::open_with_ipc(&folder, single_instance)
                .map_err(|error| {
                    format!("could not open workspace {}: {error}", folder.display())
                })?;
            if let Some(relative) = initial_file {
                // Interactive desktop launches defer opening initial files until after
                // Frame 1 (`on_app_ready` -> staged async open) so large Markdown files
                // never block `main` before `App::run()`. Headless tooling runs keep
                // synchronous open so Frame 1 snapshots immediately show the document.
                if launch.rune_args.is_empty() {
                    if let Some(w) = state.windows.get_mut(state::MAIN_WINDOW_KEY) {
                        w.sub.pending_initial_file = Some(relative);
                    }
                } else {
                    open_initial_file_headless(&mut state, relative)?;
                }
            }
            state
        }
    };
    state.app.host_mode = launch.mode;
    state.app.force_keep_running =
        launch.keep_running || launch.mode == workbench_host::DesktopHostMode::Background;
    if launch.mode == workbench_host::DesktopHostMode::Background {
        state.app.main_window_visible = false;
        state.app.dock_icon_visible = false;
    }
    window::app(state)
        .args(launch.rune_args)
        .try_run()
        .map_err(|error| format!("Pica could not start or continue running: {error}"))
}

fn open_initial_file_headless(
    state: &mut state::WorkbenchState,
    relative: String,
) -> Result<(), String> {
    let is_md = state
        .workspace
        .resolve(&relative)
        .map(|p| p.is_markdown())
        .unwrap_or(false);
    if is_md {
        let id = state
            .open_markdown(&relative)
            .map_err(|error| format!("could not open Markdown document {relative:?}: {error}"))?;
        let default_policy =
            workbench_host::default_markdown_projection(state, state::MAIN_WINDOW_KEY, None);
        use state::WindowHost as _;
        let _ = state.route(state::MAIN_WINDOW_KEY, |w| {
            w.set_projection(default_policy);
            if let Some(pid) = w.window.active_pane_id(id) {
                w.initialize_body_caret(id, pid);
            }
        });
    } else if let Some(w) = state.windows.get_mut(state::MAIN_WINDOW_KEY) {
        w.sub.pending_initial_file = Some(relative);
    }
    Ok(())
}

fn resolve_launch_target(launch: &Launch) -> Result<LaunchTarget, String> {
    if let Some(path) = &launch.path {
        if let Some(rel) = &launch.file {
            return Ok(LaunchTarget::Workspace {
                folder: path.clone(),
                initial_file: Some(rel.clone()),
            });
        }
        if path.is_file() {
            let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.clone());
            return Ok(LaunchTarget::SingleFile { file: abs });
        }
        return Ok(LaunchTarget::Workspace {
            folder: path.clone(),
            initial_file: None,
        });
    }

    if std::env::var_os("PICA_WELCOME").is_some() {
        return Ok(LaunchTarget::Welcome);
    }

    let settings = pica_settings::SettingsStore::user();
    match settings.settings().general.launch_behavior {
        pica_settings::LaunchBehavior::Launcher => Ok(LaunchTarget::Welcome),
        pica_settings::LaunchBehavior::QuickNote => Ok(LaunchTarget::QuickNote),
        pica_settings::LaunchBehavior::ResumeLast => {
            let app_state = pica_settings::AppState::load(&pica_settings::user_state_path());
            if let Some(folder) = app_state.last_existing_workspace() {
                return Ok(LaunchTarget::Workspace {
                    folder: folder.path.clone(),
                    initial_file: None,
                });
            }
            if let Some(recent) = app_state.last_existing()
                && recent.kind == pica_settings::RecentKind::File
                && recent.path.is_file()
            {
                return Ok(LaunchTarget::SingleFile {
                    file: recent.path.clone(),
                });
            }
            Ok(LaunchTarget::Welcome)
        }
    }
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Option<Launch>, String> {
    let mut args: Vec<OsString> = args.into_iter().collect();
    let separator = args.iter().position(|arg| arg == "--");
    let rune_args = separator
        .map(|separator| {
            args[separator + 1..]
                .iter()
                .map(|arg| {
                    arg.clone()
                        .into_string()
                        .map_err(|_| "Desktop tooling arguments must be valid UTF-8".to_owned())
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_default();
    args.truncate(separator.unwrap_or(args.len()));

    let mut serve = false;
    let mut background = false;
    let mut components = false;
    let mut self_test = None;
    let mut keep_running = false;
    let mut ipc_dir = None;
    let mut positional: Vec<OsString> = Vec::new();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--help" || arg == "-h" {
            return Ok(None);
        }
        if arg == "--components" {
            components = true;
            continue;
        }
        if arg == "--self-test" {
            let value = iter
                .next()
                .ok_or_else(|| format!("--self-test requires an empty directory path\n{USAGE}"))?;
            self_test = Some(PathBuf::from(value));
            continue;
        }
        if arg == "--serve" {
            serve = true;
            continue;
        }
        if arg == "--background" {
            background = true;
            continue;
        }
        if arg == "--keep-running" {
            keep_running = true;
            continue;
        }
        if arg == "--ipc-dir" {
            let value = iter
                .next()
                .ok_or_else(|| format!("--ipc-dir requires a directory path\n{USAGE}"))?;
            ipc_dir = Some(PathBuf::from(value));
            continue;
        }
        if let Some(s) = arg.to_str() {
            if let Some(rest) = s.strip_prefix("--self-test=") {
                if rest.is_empty() {
                    return Err(format!(
                        "--self-test requires an empty directory path\n{USAGE}"
                    ));
                }
                self_test = Some(PathBuf::from(rest));
                continue;
            }
            if let Some(rest) = s.strip_prefix("--ipc-dir=") {
                if rest.is_empty() {
                    return Err(format!("--ipc-dir requires a directory path\n{USAGE}"));
                }
                ipc_dir = Some(PathBuf::from(rest));
                continue;
            }
            if s.starts_with("--") {
                return Err(format!("unknown flag `{s}`\n{USAGE}"));
            }
        }
        positional.push(arg);
    }

    if serve && background {
        return Err(format!(
            "--serve and --background cannot be used together\n{USAGE}"
        ));
    }
    if positional.len() > 2 {
        return Err(format!("too many arguments\n{USAGE}"));
    }

    let mode = if serve {
        workbench_host::DesktopHostMode::Serve
    } else if background {
        workbench_host::DesktopHostMode::Background
    } else {
        workbench_host::DesktopHostMode::Desktop
    };
    let path = positional.first().map(PathBuf::from);
    let file = positional
        .get(1)
        .map(|p| {
            p.clone()
                .into_string()
                .map_err(|_| "the relative file path must be valid UTF-8".to_owned())
        })
        .transpose()?;
    Ok(Some(Launch {
        mode,
        components,
        self_test,
        keep_running,
        ipc_dir,
        path,
        file,
        rune_args,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooling_arguments_are_separate_from_pica_paths() {
        let launch = parse_args([
            OsString::from("notes"),
            OsString::from("中文🙂.md"),
            OsString::from("--"),
            OsString::from("--snap"),
            OsString::from("frame.png"),
            OsString::from("--settle"),
        ])
        .unwrap()
        .unwrap();
        assert_eq!(launch.path, Some(PathBuf::from("notes")));
        assert_eq!(launch.file.as_deref(), Some("中文🙂.md"));
        assert_eq!(launch.rune_args, ["--snap", "frame.png", "--settle"]);
    }

    #[test]
    fn single_file_argument_resolves_to_standalone_single_file_mode() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("日记.md");
        std::fs::write(&file_path, "# Hi\n").unwrap();
        let launch = parse_args([file_path.as_os_str().to_os_string()])
            .unwrap()
            .unwrap();
        let target = resolve_launch_target(&launch).unwrap();
        match target {
            LaunchTarget::SingleFile { file } => {
                assert_eq!(
                    std::fs::canonicalize(file).unwrap(),
                    std::fs::canonicalize(&file_path).unwrap()
                );
            }
            other => panic!(
                "expected SingleFile target for single file, got {:?}",
                matches!(other, LaunchTarget::Welcome)
            ),
        }
    }

    #[test]
    fn tooling_arguments_still_require_a_valid_pica_path_list() {
        assert!(
            parse_args([
                OsString::from("a"),
                OsString::from("b"),
                OsString::from("c")
            ])
            .is_err()
        );
        assert!(parse_args([OsString::from("--help")]).unwrap().is_none());
    }
}
