//! Experimental Rune host for Pica.
//!
//! Invoke the binary as `pica-rune-ui [FOLDER] [MARKDOWN_RELATIVE_PATH]`.
//! `FOLDER` defaults to the current directory; the optional Markdown path is
//! opened relative to that workspace. Use `--` to separate optional Rune
//! headless tooling arguments, for example `-- --snap /tmp/pica.png --settle`.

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
#[allow(dead_code)] // Complete media import host API exercised by unit tests.
mod media_import;
mod menus;
#[allow(dead_code)] // Complete PDF reader API surface exercised by unit tests.
mod pdf_viewer;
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
mod theme;
mod view;
mod window;
mod workbench_chrome;
mod workbench_host;
mod workspace_search;

use std::ffi::OsString;
use std::path::PathBuf;

const USAGE: &str = "Usage: pica-rune-ui [FOLDER] [MARKDOWN_RELATIVE_PATH] [-- RUNE_TOOLING_ARGS]";

struct Launch {
    folder: PathBuf,
    markdown: Option<String>,
    rune_args: Vec<String>,
}

/// Open the requested workspace and run its Rune workbench.
///
/// Passing `--help` or `-h` as the only argument prints usage and returns
/// without opening a window. Workspace, document, and Rune startup failures
/// are returned as human-readable errors.
pub fn run_from(args: impl IntoIterator<Item = OsString>) -> Result<(), String> {
    let Some(launch) = parse_args(args)? else {
        eprintln!("{USAGE}");
        return Ok(());
    };

    // When running interactively (without headless tooling args), forward to an
    // existing desktop instance if one already holds the single-instance socket.
    if launch.rune_args.is_empty()
        && let Err(endpoint) = ipc_mcp_host::SingleInstanceHost::acquire_user()
    {
        let target = launch
            .markdown
            .as_ref()
            .map(|rel| launch.folder.join(rel))
            .or_else(|| Some(launch.folder.clone()));
        if ipc_mcp_host::SingleInstanceHost::forward_launch(&endpoint, target) {
            return Ok(());
        }
    }

    let mut state = state::WorkbenchState::open(&launch.folder).map_err(|error| {
        format!(
            "could not open workspace {}: {error}",
            launch.folder.display()
        )
    })?;
    if let Some(relative) = launch.markdown {
        state
            .open_markdown(&relative)
            .map_err(|error| format!("could not open Markdown document {relative:?}: {error}"))?;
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
            pica_settings::MarkdownViewMode::Live => pica_editor::ProjectionPolicy::LiveWysiwyg,
            pica_settings::MarkdownViewMode::Source => pica_editor::ProjectionPolicy::RawSource,
        };
        use state::WindowHost as _;
        let _ = state.route(state::MAIN_WINDOW_KEY, |w| w.set_projection(default_policy));
    }
    window::app(state)
        .args(launch.rune_args)
        .try_run()
        .map_err(|error| format!("Rune could not start or continue running: {error}"))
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

    let folder = args
        .first()
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    let markdown = args
        .get(1)
        .map(|path| {
            path.clone()
                .into_string()
                .map_err(|_| "the Markdown-relative path must be valid UTF-8".to_owned())
        })
        .transpose()?;
    Ok(Some(Launch {
        folder,
        markdown,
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
        assert_eq!(launch.folder, PathBuf::from("notes"));
        assert_eq!(launch.markdown.as_deref(), Some("中文🙂.md"));
        assert_eq!(launch.rune_args, ["--snap", "frame.png", "--settle"]);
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
