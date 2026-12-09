//! `pica-desktop [FOLDER_OR_FILE] [RELATIVE_PATH] [-- RUNE_TOOLING_ARGS]`:
//! opens a folder (or a file's folder, or the Welcome screen) in the Rune-powered
//! Pica workbench. `PICA_THEME=light|dark` overrides the theme at startup.

use std::process::ExitCode;

fn main() -> ExitCode {
    match pica_rune_ui::run_from(std::env::args_os().skip(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("pica-desktop: {error}");
            ExitCode::FAILURE
        }
    }
}
