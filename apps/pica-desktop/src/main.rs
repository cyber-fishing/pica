//! `pica-desktop [FOLDER_OR_FILE] [RELATIVE_PATH] [-- TOOLING_ARGS]`:
//! opens a folder (or a file's folder, or the Welcome screen) in the
//! Pica desktop workbench. `PICA_THEME=light|dark` overrides the theme at startup,
//! and `PICA_PERF_MONITOR=1|log` enables Rune's live frame performance monitor.

use std::ffi::OsStr;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let is_help = args.len() == 1
        && (args[0].as_os_str() == OsStr::new("--help") || args[0].as_os_str() == OsStr::new("-h"));
    if !is_help {
        // Configure Rune's GPU suballocation policy and kick off asynchronous
        // GPU/shader prewarming before workspace discovery or AppKit startup.
        pica_ui::prepare_desktop_startup();
    }
    match pica_ui::run_from(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("pica-desktop: {error}");
            ExitCode::FAILURE
        }
    }
}
