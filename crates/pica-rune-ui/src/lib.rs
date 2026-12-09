//! Experimental Rune host for Pica.
//!
//! Invoke the binary as `pica-rune-ui [FOLDER] [MARKDOWN_RELATIVE_PATH]`.
//! `FOLDER` defaults to the current directory; the optional Markdown path is
//! opened relative to that workspace. Use `--` to separate optional Rune
//! headless tooling arguments, for example `-- --snap /tmp/pica.png --settle`.

#[doc(hidden)]
pub mod bench_support;
mod clipboard;
mod commands;
mod comparison;
#[allow(dead_code)]
// Complete dock/pane API surface exercised by unit tests and future multi-pane drag wiring.
mod dock;
mod document;
mod document_location;
mod editor_decorations;
mod editor_motion;
#[allow(dead_code)] // Complete export panel API surface exercised by unit tests.
mod export_panel;
#[allow(dead_code)] // Complete Feishu sync API surface exercised by unit tests.
mod feishu_panel;
#[allow(dead_code)] // Complete Files panel API surface exercised by unit tests.
mod files_panel;
mod find;
#[allow(dead_code)] // Complete Folder Browser API surface exercised by unit tests.
mod folders;
#[cfg(test)]
mod full_parity_tests;
#[allow(dead_code)] // Complete Git panel API surface exercised by unit tests.
mod git_panel;
#[allow(dead_code)] // Complete GitHub account & docs publish API surface exercised by unit tests.
mod github_panel;
mod i18n;
mod input;
#[cfg(test)]
mod input_runtime;
#[allow(dead_code)] // Complete multi-window IPC & Live MCP host API exercised by unit tests.
mod ipc_mcp_host;
mod keybindings;
#[cfg(test)]
mod layout_audit;
mod layout_engine;
#[allow(dead_code)] // Complete media import host API exercised by unit tests.
mod media_import;
mod menus;
#[allow(dead_code)] // Complete PDF reader API surface exercised by unit tests.
mod pdf_viewer;
#[cfg(test)]
mod perf_tests;
#[allow(dead_code)] // Complete persistence, autosave, and recovery API exercised by unit tests.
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
#[allow(dead_code)] // Complete static site export API surface exercised by unit tests.
mod site_export;
mod site_visibility;
mod state;
#[allow(dead_code)] // Complete status bar, task center, and toast API exercised by unit tests.
mod status_chrome;
mod style_customizer;
mod theme;
mod view;
mod window;
mod workbench_chrome;
mod workbench_host;
mod workspace_search;

use std::ffi::OsString;
use std::path::PathBuf;

const USAGE: &str = "Usage: pica-rune-ui [FOLDER_OR_FILE] [RELATIVE_PATH] [-- RUNE_TOOLING_ARGS]";

struct Launch {
    path: Option<PathBuf>,
    file: Option<String>,
    rune_args: Vec<String>,
}

enum LaunchTarget {
    Welcome,
    Workspace {
        folder: PathBuf,
        initial_file: Option<String>,
    },
}

/// Open the requested workspace (or the Welcome screen when launched with no arguments
/// and no recent folders) and run its Rune workbench.
///
/// Passing `--help` or `-h` as the only argument prints usage and returns
/// without opening a window. Workspace, document, and Rune startup failures
/// are returned as human-readable errors.
pub fn run_from(args: impl IntoIterator<Item = OsString>) -> Result<(), String> {
    let Some(launch) = parse_args(args)? else {
        eprintln!("{USAGE}");
        return Ok(());
    };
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
                    LaunchTarget::Welcome => None,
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
        .map_err(|error| format!("Rune could not start or continue running: {error}"))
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
            let parent = abs
                .parent()
                .ok_or_else(|| format!("cannot determine parent folder of {}", abs.display()))?
                .to_path_buf();
            let file_name = abs
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| format!("file name is not valid UTF-8: {}", abs.display()))?
                .to_owned();
            return Ok(LaunchTarget::Workspace {
                folder: parent,
                initial_file: Some(file_name),
            });
        }
        return Ok(LaunchTarget::Workspace {
            folder: path.clone(),
            initial_file: None,
        });
    }

    if std::env::var_os("PICA_WELCOME").is_some() {
        return Ok(LaunchTarget::Welcome);
    }

    let app_state = pica_settings::AppState::load(&pica_settings::user_state_path());
    if let Some(recent) = app_state.last_existing() {
        match recent.kind {
            pica_settings::RecentKind::Folder if recent.path.is_dir() => {
                return Ok(LaunchTarget::Workspace {
                    folder: recent.path.clone(),
                    initial_file: None,
                });
            }
            pica_settings::RecentKind::File if recent.path.is_file() => {
                if let (Some(parent), Some(name)) = (
                    recent.path.parent(),
                    recent.path.file_name().and_then(|n| n.to_str()),
                ) {
                    return Ok(LaunchTarget::Workspace {
                        folder: parent.to_path_buf(),
                        initial_file: Some(name.to_owned()),
                    });
                }
            }
            _ => {}
        }
    }
    Ok(LaunchTarget::Welcome)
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
                        .map_err(|_| "Rune tooling arguments must be valid UTF-8".to_owned())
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
    fn single_file_argument_resolves_parent_folder_and_file_name() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("日记.md");
        std::fs::write(&file_path, "# Hi\n").unwrap();
        let launch = parse_args([file_path.as_os_str().to_os_string()])
            .unwrap()
            .unwrap();
        let target = resolve_launch_target(&launch).unwrap();
        match target {
            LaunchTarget::Workspace {
                folder,
                initial_file,
            } => {
                assert_eq!(
                    std::fs::canonicalize(folder).unwrap(),
                    std::fs::canonicalize(dir.path()).unwrap()
                );
                assert_eq!(initial_file.as_deref(), Some("日记.md"));
            }
            LaunchTarget::Welcome => panic!("expected workspace target for single file"),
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
