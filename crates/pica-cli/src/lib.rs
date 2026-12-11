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
    ArtifactAction, ArtifactArgs, BackupAction, BackupArgs, CallArgs, CheckArgs, CleanArgs, Cli,
    Command, CommentAction, CommentAddArgs, CommentArgs, CommentListArgs, CommentReplyArgs,
    CommentStatusFilter, CommentThreadArgs, ConflictPolicyArg, ControlConnArgs, DaemonAction,
    DaemonArgs, DocAction, DocArgs, DryRunJsonArgs, ExportArgs, ExportSiteArgs, FormatArgs,
    GlossaryAction, GlossaryAddArgs, GlossaryArgs, GlossaryCheckArgs, GlossaryListArgs,
    GlossaryLookupArgs, GlossaryModeArg, GlossarySearchArgs, IpcOutputArgs, MetadataAction,
    MetadataArgs, ModeArg, OpenArgs, OutputFormat, PluginsAction, PluginsArgs, ProjectionArg,
    PromptAction, PromptArgs, ProposalAction, ProposalArgs, PublishSiteArgs, RangeArgs, SearchArgs,
    SectionOpArg, SettingsCommandArgs, SiteBuildArgs, SiteTheme, StatusArgs, StyleAction,
    StyleArgs, TargetFormat, TextPayloadArgs, UiAction, UiArgs, WatchArgs, WorkspaceJsonArgs,
};
pub use commands::Outcome;
pub use error::CliError;

/// Runs the parsed command line. `input` is read by interactive/stdin commands;
/// `output` receives everything a command prints to standard output.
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
        Command::Status(args) => commands::control::run_status(args, output),
        Command::Daemon(args) => commands::daemon::run(args, output),
        Command::Watch(args) => commands::watch::run(args, output),
        Command::Open(args) => commands::control::run_open(args, output),
        Command::Ui(args) => commands::control::run_ui(args, output),
        Command::Style(args) => commands::style::run(args, output),
        Command::Prompt(args) => commands::prompt::run(args, output),
        Command::Glossary(args) => commands::glossary::run(args, output),
        Command::Artifact(args) => commands::artifact::run(args, input, output),
        Command::Plugins(args) => commands::plugins::run(args, output),
        Command::Doc(args) => commands::control::run_doc(args, input, output),
        Command::Comment(args) => commands::comment::run(args, output),
        Command::Proposal(args) => commands::control::run_proposal(args, output),
        Command::Call(args) => commands::control::run_call(args, output),
        Command::Check(args) => commands::check::run(args, output),
        Command::Format(args) => commands::format::run(args, output),
        Command::Export(args) => commands::export::run(args, output),
        Command::ExportSite(args) => commands::export_site::run(args, output),
        Command::PublishSite(args) => commands::publish_site::run(args, input, output),
        Command::Search(args) => commands::search::run(args, output),
        Command::Backup(args) => commands::backup::run(args, output),
        Command::Media(args) => commands::media::run(args, output),
        Command::Clean(args) => commands::clean::run(args, output),
    }
}
