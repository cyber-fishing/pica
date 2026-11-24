//! `pica-desktop [PATH]`: opens a folder (or a file's folder) in the Pica
//! workbench. `PICA_THEME=light|dark` picks the theme.

use std::path::PathBuf;
use std::process::ExitCode;

use pica_ui::{ThemeChoice, launch};

fn main() -> ExitCode {
    let target = std::env::args_os().nth(1).map(PathBuf::from);
    let theme = ThemeChoice::from_setting(std::env::var("PICA_THEME").ok().as_deref());
    match launch(target.as_deref(), theme) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("pica-desktop: {error}");
            ExitCode::FAILURE
        }
    }
}
