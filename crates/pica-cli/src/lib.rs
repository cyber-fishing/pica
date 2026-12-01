//! The `pica` command-line tool as a library, so every command can be run in
//! tests without spawning a process.
//!
//! See `docs/mcp-server.zh-CN.md` §3 and `docs/architecture.zh-CN.md` §12.

mod cli;
pub mod commands;
mod error;
mod output;

use std::io::{BufRead, Write};

pub use cli::{
    CheckArgs, Cli, Command, ExportArgs, ExportSiteArgs, FormatArgs, McpArgs, ModeArg,
    OutputFormat, PublishSiteArgs, SearchArgs, SiteBuildArgs, SiteTheme, TargetFormat,
};
pub use commands::Outcome;
pub use error::CliError;

/// Runs the parsed command line. `input` is read by `mcp` only; `output`
/// receives everything a command prints to standard output.
///
/// # Errors
///
/// Returns the command's [`CliError`]; the caller reports it and exits with
/// [`CliError::exit_code`].
pub fn run(
    cli: &Cli,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    match &cli.command {
        Command::Mcp(args) => commands::mcp::run(args, input, output),
        Command::Check(args) => commands::check::run(args, output),
        Command::Format(args) => commands::format::run(args, output),
        Command::Export(args) => commands::export::run(args, output),
        Command::ExportSite(args) => commands::export_site::run(args, output),
        Command::PublishSite(args) => commands::publish_site::run(args, input, output),
        Command::Search(args) => commands::search::run(args, output),
    }
}
