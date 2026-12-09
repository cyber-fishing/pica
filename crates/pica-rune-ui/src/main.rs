//! Command-line entry point for the experimental Rune host.

use std::process::ExitCode;

fn main() -> ExitCode {
    // Prewarm GPU device & shaders in parallel with startup per Rune's launch guide.
    rune::prewarm_gpu();
    match pica_rune_ui::run_from(std::env::args_os().skip(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("pica-rune-ui: {error}");
            ExitCode::FAILURE
        }
    }
}
