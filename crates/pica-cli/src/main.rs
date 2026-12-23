//! `pica` command-line entry point: delegates to [`pica_cli::run_cli_from_args`].

use std::process::ExitCode;

fn main() -> ExitCode {
    pica_cli::run_cli_from_args(std::env::args_os())
}
