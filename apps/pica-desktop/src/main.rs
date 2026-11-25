//! `pica-desktop [PATH]`: opens a folder (or a file's folder) in the Pica
//! workbench. `PICA_THEME=light|dark` picks the theme.

use std::path::PathBuf;
use std::process::ExitCode;

use pica_settings::SettingsStore;
use pica_ui::{ThemeChoice, launch};

fn main() -> ExitCode {
    let target = std::env::args_os().nth(1).map(PathBuf::from);
    let mut store = SettingsStore::user();
    if std::env::var_os("PICA_THEME").is_some() {
        let theme = ThemeChoice::from_setting(std::env::var("PICA_THEME").ok().as_deref());
        let mut settings = store.settings().clone();
        settings.appearance.theme = theme.into();
        if let Err(error) = store.set_runtime(settings) {
            eprintln!("pica-desktop: {error}");
            return ExitCode::FAILURE;
        }
    }
    match launch(target.as_deref(), store) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("pica-desktop: {error}");
            ExitCode::FAILURE
        }
    }
}
