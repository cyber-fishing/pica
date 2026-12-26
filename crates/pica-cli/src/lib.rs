//! The `pica` command-line tool as a library, so every command can be run in
//! tests without spawning a process.
//!
//! See `docs/mcp-server.zh-CN.md` §3 and `docs/architecture.zh-CN.md` §12.

pub mod askpass;
mod cli;
pub mod commands;
mod error;
mod output;

use std::ffi::{OsStr, OsString};
use std::io::{BufRead, Write};
use std::process::ExitCode;

use clap::Parser as _;

pub use cli::{
    ArtifactAction, ArtifactArgs, BackupAction, BackupArgs, CallArgs, CheckArgs, CleanArgs, Cli,
    Command, CommentAction, CommentAddArgs, CommentArgs, CommentListArgs, CommentReplyArgs,
    CommentStatusFilter, CommentThreadArgs, ConflictPolicyArg, ControlConnArgs, DaemonAction,
    DaemonArgs, DocAction, DocArgs, DryRunJsonArgs, ExportArgs, ExportSiteArgs, FormatArgs,
    GlossaryAction, GlossaryAddArgs, GlossaryArgs, GlossaryCheckArgs, GlossaryListArgs,
    GlossaryLookupArgs, GlossaryModeArg, GlossarySearchArgs, IpcOutputArgs, MetadataAction,
    MetadataArgs, ModeArg, OpAction, OpArgs, OpCowAction, OpTestSuite, OpenArgs, OutputFormat,
    PluginsAction, PluginsArgs, ProjectionArg, PromptAction, PromptArgs, ProposalAction,
    ProposalArgs, PublishSiteArgs, RangeArgs, SearchArgs, SectionOpArg, SettingsCommandArgs,
    SiteBuildArgs, SiteTheme, SkillArgs, StatusArgs, StyleAction, StyleArgs, TargetFormat,
    TextPayloadArgs, UiAction, UiArgs, UpdateArgs, VerifyArgs, WatchArgs, WorkspaceJsonArgs,
};
#[cfg(feature = "dev-tools")]
pub use cli::{StateGraphAction, StateGraphArgs, StateGraphTarget};
pub use commands::Outcome;
pub use error::CliError;

/// Runs the `pica` CLI directly from an explicit `argv` iterator (including `argv[0]`).
///
/// Used both by the standalone `pica` binary and by unified `pica-desktop`
/// single-binary dispatch (`argv[0] == "pica"` or `pica-desktop --cli ...`).
pub fn run_cli_from_args<I, T>(args: I) -> ExitCode
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let args_vec: Vec<OsString> = args.into_iter().map(Into::into).collect();
    if askpass::requested() {
        let prompt = args_vec.get(1).map_or(OsStr::new(""), OsString::as_os_str);
        return askpass::run(prompt);
    }
    let json_flag = args_vec.iter().any(|a| a == "--json");
    let cli = match Cli::try_parse_from(&args_vec) {
        Ok(cli) => cli,
        Err(err) => {
            if !err.use_stderr() {
                let _ = err.print();
                return ExitCode::SUCCESS;
            }
            if json_flag {
                let usage = CliError::Usage(err.to_string().trim().to_owned());
                if let Ok(encoded) = serde_json::to_string_pretty(&usage.json_envelope()) {
                    eprintln!("{encoded}");
                } else {
                    let _ = err.print();
                }
            } else {
                let _ = err.print();
            }
            let code = u8::try_from(err.exit_code()).unwrap_or(2);
            return ExitCode::from(code);
        }
    };
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut input = stdin.lock();
    let mut output = stdout.lock();
    let result = run(&cli, &mut input, &mut output).and_then(|outcome| match output.flush() {
        Ok(()) => Ok(outcome),
        Err(source) => Err(CliError::io("writing to stdout", source)),
    });
    match result {
        Ok(outcome) => outcome.exit_code(),
        Err(error) => {
            if json_flag {
                if let Ok(encoded) = serde_json::to_string_pretty(&error.json_envelope()) {
                    eprintln!("{encoded}");
                } else {
                    eprintln!("pica: {}", error.one_line());
                }
            } else if let Some(hint) = error.hint() {
                eprintln!("pica: {} (hint: {hint})", error.one_line());
            } else {
                eprintln!("pica: {}", error.one_line());
            }
            error.exit_code()
        }
    }
}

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
    if cli.skill {
        return commands::op::run_skill_flag(output);
    }
    let Some(command) = &cli.command else {
        return Err(CliError::Usage(
            "a subcommand is required (run `pica --help`, or `pica skill` if you are an AI agent)"
                .to_owned(),
        ));
    };
    enforce_cli_profile_guard(command)?;
    match command {
        Command::Skill(args) => commands::op::run_skill(args, output),
        Command::Op(args) => commands::op::run(args, input, output),
        Command::Update(args) => commands::update::run(args, output),
        Command::Status(args) => commands::control::run_status(args, output),
        Command::Daemon(args) => commands::daemon::run(args, output),
        Command::Watch(args) => commands::watch::run(args, output),
        Command::Open(args) => commands::open_cmd::run_open(args, output),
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
        Command::Check(args) => commands::check::run(args, input, output),
        Command::Format(args) => commands::format::run(args, input, output),
        Command::Verify(args) => commands::verify::run(args, input, output),
        Command::Export(args) => commands::export::run(args, output),
        Command::ExportSite(args) => commands::export_site::run(args, output),
        Command::PublishSite(args) => commands::publish_site::run(args, input, output),
        Command::Search(args) => commands::search::run(args, output),
        Command::Backup(args) => commands::backup::run(args, output),
        Command::Media(args) => commands::media::run(args, output),
        Command::Clean(args) => commands::clean::run(args, output),
        #[cfg(feature = "dev-tools")]
        Command::StateGraph(args) => commands::state_graph::run(args, output),
    }
}

fn guard_target(path: &std::path::Path) -> Result<(), CliError> {
    pica_settings::check_profile_guard(&pica_settings::ProfileGuardConfig::from_env_for_target(
        path,
    ))?;
    Ok(())
}

fn guard_optional_config_dir(config_dir: Option<&std::path::Path>) -> Result<(), CliError> {
    match config_dir {
        Some(dir) => guard_target(dir),
        None => {
            pica_settings::check_profile_guard(&pica_settings::ProfileGuardConfig::from_env())?;
            Ok(())
        }
    }
}

/// Enforces the Debug / headless / automation profile safety guard before any
/// CLI command touches default real user configuration or data directories.
fn enforce_cli_profile_guard(command: &Command) -> Result<(), CliError> {
    match command {
        Command::Skill(args) => match (&args.install, args.dry_run) {
            (Some(dir), false) => guard_target(dir),
            _ => Ok(()),
        },
        Command::Op(args) => match &args.action {
            OpAction::Skill(skill_args) => match (&skill_args.install, skill_args.dry_run) {
                (Some(dir), false) => guard_target(dir),
                _ => Ok(()),
            },
            OpAction::Capabilities { .. } | OpAction::Test { .. } => Ok(()),
            OpAction::Cow { conn, .. } => guard_target(&conn.workspace),
        },
        Command::Style(args) => guard_optional_config_dir(args.settings.config_dir.as_deref()),
        Command::Plugins(args) => {
            guard_optional_config_dir(args.settings.config_dir.as_deref())?;
            if let PluginsAction::List {
                workspace: Some(ws),
            }
            | PluginsAction::Doctor {
                workspace: Some(ws),
            } = &args.action
            {
                guard_target(ws)?;
            }
            Ok(())
        }
        Command::Prompt(args) => {
            guard_optional_config_dir(args.config_dir.as_deref())?;
            if let PromptAction::Show {
                workspace: Some(ws),
                ..
            } = &args.action
            {
                guard_target(ws)?;
            }
            Ok(())
        }
        Command::PublishSite(args) => {
            guard_optional_config_dir(args.cache_dir.as_deref())?;
            guard_target(&args.build.workspace)
        }
        Command::Daemon(args) => {
            if let Some(ref ipc_dir) = args.ipc_dir {
                guard_target(ipc_dir)?;
            }
            let ws = match &args.action {
                DaemonAction::Start { workspace }
                | DaemonAction::Status { workspace }
                | DaemonAction::Serve { workspace } => workspace.as_deref(),
                DaemonAction::Stop => None,
            };
            if let Some(dir) = ws {
                guard_target(dir)?;
            }
            let has_env_ipc = std::env::var_os("PICA_IPC_DIR").is_some_and(|v| !v.is_empty());
            if args.ipc_dir.is_none() && ws.is_none() && !has_env_ipc {
                pica_settings::check_profile_guard(&pica_settings::ProfileGuardConfig::from_env())?;
            }
            Ok(())
        }
        Command::Artifact(args) => {
            if let Some(ref cfg) = args.config_dir {
                guard_target(cfg)?;
            }
            guard_target(&args.conn.workspace)
        }
        Command::Update(args) => args.download.as_deref().map_or(Ok(()), guard_target),
        Command::Status(args) => guard_target(&args.workspace),
        Command::Watch(args) => guard_target(&args.workspace),
        Command::Open(args) => {
            let (path, _) = commands::open_cmd::split_target_anchor(&args.target);
            guard_target(&path)
        }
        Command::Ui(args) => guard_target(&args.conn.workspace),
        Command::Doc(args) => guard_target(&args.conn.workspace),
        Command::Proposal(args) => guard_target(&args.conn.workspace),
        Command::Call(args) => guard_target(&args.conn.workspace),
        Command::Glossary(args) => {
            let ws = match &args.action {
                GlossaryAction::List(sub) => &sub.common.workspace,
                GlossaryAction::Search(sub) => &sub.common.workspace,
                GlossaryAction::Lookup(sub) => &sub.common.workspace,
                GlossaryAction::Add(sub) => &sub.common.workspace,
                GlossaryAction::Check(sub) => &sub.common.workspace,
            };
            guard_target(ws)
        }
        Command::Comment(args) => {
            if let Some(ref ws) = args.workspace {
                guard_target(ws)?;
            }
            Ok(())
        }
        Command::Check(args) => {
            if args.stdin {
                Ok(())
            } else {
                guard_target(&args.workspace)
            }
        }
        Command::Format(args) => {
            if args.stdin {
                Ok(())
            } else {
                guard_target(&args.workspace)
            }
        }
        Command::Verify(args) => {
            if args.stdin {
                Ok(())
            } else {
                guard_target(&args.workspace)
            }
        }
        Command::Export(args) => {
            if let Some(ref ws) = args.workspace {
                guard_target(ws)?;
            }
            for input in &args.inputs {
                guard_target(input)?;
            }
            if let Some(ref out) = args.output {
                guard_target(out)?;
            }
            if let Some(ref out_dir) = args.output_dir {
                guard_target(out_dir)?;
            }
            Ok(())
        }
        Command::ExportSite(args) => guard_target(&args.build.workspace),
        Command::Search(args) => guard_target(&args.workspace),
        Command::Backup(args) => guard_target(&args.workspace),
        Command::Media(args) => guard_target(&args.workspace),
        Command::Clean(args) => guard_target(&args.workspace),
        #[cfg(feature = "dev-tools")]
        Command::StateGraph(args) => match &args.action {
            StateGraphAction::Verify { .. } => Ok(()),
            StateGraphAction::Mermaid { plugin, .. } => {
                if let Some(path) = plugin {
                    guard_target(path)?;
                }
                Ok(())
            }
            StateGraphAction::VerifyPlugin { path, .. } => guard_target(path),
            StateGraphAction::Live {
                workspace, ipc_dir, ..
            } => {
                if let Some(dir) = ipc_dir {
                    guard_target(dir)?;
                }
                guard_target(workspace)
            }
            StateGraphAction::UiMatrix { write } => {
                if let Some(path) = write {
                    guard_target(path)?;
                }
                Ok(())
            }
        },
    }
}
