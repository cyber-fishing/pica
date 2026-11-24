//! `pica` command-line entry point: parse, dispatch, map the result to an exit code.

use std::io::Write;
use std::process::ExitCode;

use clap::Parser;
use pica_cli::Cli;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut input = stdin.lock();
    let mut output = stdout.lock();
    let result =
        pica_cli::run(&cli, &mut input, &mut output).and_then(|outcome| match output.flush() {
            Ok(()) => Ok(outcome),
            Err(source) => Err(pica_cli::CliError::io("writing to stdout", source)),
        });
    match result {
        Ok(outcome) => outcome.exit_code(),
        Err(error) => {
            eprintln!("pica: {}", error.one_line());
            error.exit_code()
        }
    }
}
