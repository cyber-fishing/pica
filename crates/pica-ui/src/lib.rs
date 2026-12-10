//! Desktop UI workbench for Pica.
//!
//! Invoke the binary as `pica-desktop [FOLDER] [MARKDOWN_RELATIVE_PATH]`.
//! `FOLDER` defaults to the current directory; the optional Markdown path is
//! opened relative to that workspace. Use `--` to separate optional
//! headless tooling arguments, for example `-- --snap /tmp/pica.png --settle`.

mod agent_inline_review;
mod app_icon;
#[doc(hidden)]
pub mod bench_support;
mod clipboard;
mod commands;
mod comparison;
mod custom_syntax;
mod definitions;
#[allow(dead_code)] // Complete dock/pane API surface exercised by unit tests.
mod dock;
mod document;
mod document_location;
mod editor_decorations;
mod editor_motion;
#[allow(dead_code)] // Complete export panel API surface exercised by unit tests.
mod export_panel;
#[allow(dead_code)] // Complete Feishu sync API surface exercised by unit tests.
mod feishu_panel;
mod files_panel;
mod find;
mod folders;
#[cfg(test)]
mod full_parity_tests;
mod github_panel;
mod glossary_panel;
mod i18n;
mod input;
#[cfg(test)]
mod input_runtime;
mod ipc_mcp_host;
mod keybindings;
#[cfg(test)]
mod layout_audit;
mod layout_engine;
mod local_history;
#[allow(dead_code)] // Complete media import host API exercised by unit tests.
mod media_import;
mod menus;
mod native_export;
#[allow(dead_code)] // Complete PDF reader API surface exercised by unit tests.
mod pdf_viewer;
mod perf_monitor;
#[cfg(test)]
mod perf_tests;
mod persistence;
mod plugins;
mod pointer;
#[allow(dead_code)] // Complete Problems & QuickFix API surface exercised by unit tests.
mod problems;
#[allow(dead_code)] // Complete Publish sidebar & wizard API surface exercised by unit tests.
mod publish_panel;
mod quick_open;
#[allow(dead_code)] // Complete standalone resource viewer API exercised by unit tests.
mod resource_viewer;
#[allow(dead_code)] // Complete Agent Review Center API exercised by unit tests.
mod review;
#[allow(dead_code)] // Complete rich editor islands API surface exercised by unit tests.
mod rich_islands;
mod search_host;
mod settings;
mod settings_host;
mod settings_sections;
mod site_export;
mod site_visibility;
mod state;
#[allow(dead_code)] // Complete status bar, task center, and toast API exercised by unit tests.
mod status_chrome;
mod style_customizer;
mod sync_panel;
mod text_bounds;
mod theme;
mod tray_host;
mod usage_stats;
mod view;
mod window;
mod workbench_chrome;
mod workbench_host;
mod workspace_search;

use std::ffi::OsString;
use std::path::PathBuf;

const USAGE: &str = "Usage: pica-desktop [FOLDER_OR_FILE] [RELATIVE_PATH] [-- TOOLING_ARGS]";

struct Launch {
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

/// Configures Rune's process-wide startup GPU memory policy (`MemoryUsage`)
/// and starts asynchronous GPU/shader prewarming before the first window opens.
///
/// Call this first thing in `main()`. Repeated calls are idempotent, and
/// prewarming is a no-op on platforms without adapter-agnostic prewarm.
pub fn prepare_desktop_startup() {
    rune::set_gpu_memory_policy(rune::GpuMemoryPolicy::MemoryUsage);
    rune::prewarm_gpu();
}

/// Open the requested workspace (or the Welcome screen when launched with no arguments
/// and no recent folders) and run the Pica desktop workbench.
///
/// Passing `--help` or `-h` as the only argument prints usage and returns
/// without opening a window. Workspace, document, and startup failures
/// are returned as human-readable errors.
pub fn run_from(args: impl IntoIterator<Item = OsString>) -> Result<(), String> {
    let Some(launch) = parse_args(args)? else {
        eprintln!("{USAGE}");
        return Ok(());
    };
    rune::set_gpu_memory_policy(rune::GpuMemoryPolicy::MemoryUsage);
    let target = resolve_launch_target(&launch)?;

    // When running interactively (without headless tooling args), acquire the
    // single-instance IPC socket ONCE and hand ownership directly to `WorkbenchState`
    // (avoiding any drop/re-acquire race). If another instance already holds the
    // socket, forward the launch target to it and exit cleanly.
    let single_instance = if launch.rune_args.is_empty() {
        match ipc_mcp_host::SingleInstanceHost::acquire_user() {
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
                if ipc_mcp_host::SingleInstanceHost::forward_launch(&endpoint, forward_path) {
                    return Ok(());
                }
                None
            }
        }
    } else {
        None
    };

    let state = match target {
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
                let is_md = state
                    .workspace
                    .resolve(&relative)
                    .map(|p| p.is_markdown())
                    .unwrap_or(false);
                if is_md {
                    let id = state.open_markdown(&relative).map_err(|error| {
                        format!("could not open Markdown document {relative:?}: {error}")
                    })?;
                    let default_policy = match state
                        .windows
                        .get(state::MAIN_WINDOW_KEY)
                        .map(|w| {
                            w.settings_panel
                                .applied_settings()
                                .editor
                                .default_markdown_view
                        })
                        .unwrap_or_default()
                    {
                        pica_settings::MarkdownViewMode::Live => {
                            pica_editor::ProjectionPolicy::LiveWysiwyg
                        }
                        pica_settings::MarkdownViewMode::Source => {
                            pica_editor::ProjectionPolicy::RawSource
                        }
                        pica_settings::MarkdownViewMode::Reading => {
                            pica_editor::ProjectionPolicy::Reading
                        }
                    };
                    use state::WindowHost as _;
                    let _ = state.route(state::MAIN_WINDOW_KEY, |w| {
                        w.set_projection(default_policy);
                        if let Some(pane) = w.window.sub.dock.active_mut() {
                            pane.open_tab(crate::dock::PaneTab::Document(id), false, None);
                        }
                    });
                } else if let Some(w) = state.windows.get_mut(state::MAIN_WINDOW_KEY) {
                    w.sub.pending_initial_file = Some(relative);
                }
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
                    let is_md = state
                        .workspace
                        .resolve(&relative)
                        .map(|p| p.is_markdown())
                        .unwrap_or(false);
                    if is_md {
                        let id = state.open_markdown(&relative).map_err(|error| {
                            format!("could not open Markdown document {relative:?}: {error}")
                        })?;
                        let default_policy = match state
                            .windows
                            .get(state::MAIN_WINDOW_KEY)
                            .map(|w| {
                                w.settings_panel
                                    .applied_settings()
                                    .editor
                                    .default_markdown_view
                            })
                            .unwrap_or_default()
                        {
                            pica_settings::MarkdownViewMode::Live => {
                                pica_editor::ProjectionPolicy::LiveWysiwyg
                            }
                            pica_settings::MarkdownViewMode::Source => {
                                pica_editor::ProjectionPolicy::RawSource
                            }
                            pica_settings::MarkdownViewMode::Reading => {
                                pica_editor::ProjectionPolicy::Reading
                            }
                        };
                        use state::WindowHost as _;
                        let _ = state.route(state::MAIN_WINDOW_KEY, |w| {
                            w.set_projection(default_policy);
                            if let Some(pane) = w.window.sub.dock.active_mut() {
                                pane.open_tab(crate::dock::PaneTab::Document(id), false, None);
                            }
                        });
                    } else if let Some(w) = state.windows.get_mut(state::MAIN_WINDOW_KEY) {
                        w.sub.pending_initial_file = Some(relative);
                    }
                }
            }
            state
        }
    };
    window::app(state)
        .args(launch.rune_args)
        .try_run()
        .map_err(|error| format!("Pica could not start or continue running: {error}"))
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
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        return Ok(None);
    }
    if args.len() > 2 {
        return Err(format!("too many arguments\n{USAGE}"));
    }

    let path = args.first().map(PathBuf::from);
    let file = args
        .get(1)
        .map(|p| {
            p.clone()
                .into_string()
                .map_err(|_| "the relative file path must be valid UTF-8".to_owned())
        })
        .transpose()?;
    Ok(Some(Launch {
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
