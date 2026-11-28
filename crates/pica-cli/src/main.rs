//! `pica` command-line entry point: parse, dispatch, map the result to an exit code.

mod askpass;

use std::io::Write;
use std::process::ExitCode;

use clap::Parser;
use pica_cli::Cli;

fn main() -> ExitCode {
    // Git runs this binary as its askpass program for an HTTPS remote. That run
    // answers one prompt and nothing else, so it is checked before any argument
    // is parsed.
    if askpass::requested() {
        return askpass::run(&std::env::args_os().nth(1).unwrap_or_default());
    }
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
