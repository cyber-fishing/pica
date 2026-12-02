//! `pica publish-site`: build the site, show what a publish would change, and
//! push it to a Git branch only after an explicit confirmation.
//!
//! Git runs through `pica-git` (no shell, allow-listed environment, hooks off).
//! The commit is made in a private clone under Pica's data folder; the
//! workspace's own repository is only asked for the URL of `origin`.

use std::io::{BufRead, Write};

use pica_git::{
    CancelToken, GitConfig, PublishOutcome, PublishPlan, PublishRequest, Publisher, PushCommand,
    Repo, github_pages_url,
};

use super::Outcome;
use super::export_site::{build, print_issues, print_unmatched, site_job};
use crate::cli::PublishSiteArgs;
use crate::error::CliError;
use crate::output::{escape_control, write_line};

/// The most paths listed per kind of change.
const LISTED: usize = 50;

/// Builds and publishes the site.
///
/// # Errors
///
/// A usage error without a remote or without confirmation, and any site
/// export or Git failure (authentication errors say to sign in with git in a
/// terminal).
pub fn run(
    args: &PublishSiteArgs,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let config = GitConfig::system().with_push(saved_push_command());
    let cancel = CancelToken::new();
    let remote = match &args.remote {
        Some(remote) => remote.clone(),
        None => workspace_remote(&config, args, &cancel)?,
    };
    let cache = args
        .cache_dir
        .clone()
        .unwrap_or_else(|| pica_settings::user_data_dir().join("publish"));
    let publisher = Publisher::new(config);
    let scratch = tempfile::tempdir()
        .map_err(|source| CliError::io("cannot create a scratch folder", source))?;
    let site_dir = scratch.path().join("site");
    publisher.check_target(
        &PublishRequest {
            site: &site_dir,
            cache: &cache,
            url: &remote,
            branch: &args.branch,
            subdir: args.subdir.as_deref(),
            replace_history: args.replace_history,
        },
        &cancel,
    )?;

    let mut build_args = args.build.clone();
    if build_args.base_url.is_none() {
        build_args.base_url = github_pages_url(&remote);
    }
    let job = site_job(&build_args, site_dir)?;
    let report = build(&job, Some(&pica_settings::site_render_cache_dir()))?;
    print_issues(out, &report.issues)?;
    print_unmatched(out, &report.unmatched)?;

    let plan = publisher.plan(
        &PublishRequest {
            site: &report.output,
            cache: &cache,
            url: &remote,
            branch: &args.branch,
            subdir: args.subdir.as_deref(),
            replace_history: args.replace_history,
        },
        &cancel,
        None,
    )?;
    print_plan(out, &plan)?;
    if plan.is_empty() {
        write_line(out, "nothing to publish: the remote already has this site")?;
        return Ok(Outcome::Success);
    }
    if !args.yes && !confirmed(input, out)? {
        return Err(CliError::Usage(
            "not confirmed; nothing was pushed (use --yes to push without asking)".to_owned(),
        ));
    }
    match publisher.push(&plan, &cancel, None)? {
        PublishOutcome::NothingToPublish => {
            write_line(out, "nothing to publish: the remote already has this site")?;
        }
        PublishOutcome::Published(done) => {
            let (added, changed, removed) = done.counts;
            write_line(
                out,
                &format!(
                    "published {} to {} of {} (+{added} ~{changed} -{removed})",
                    done.commit.chars().take(12).collect::<String>(),
                    done.branch,
                    done.remote
                ),
            )?;
            if let Some(url) = &build_args.base_url {
                write_line(out, &format!("site address: {url}"))?;
            }
        }
    }
    Ok(Outcome::Success)
}

/// Reads the saved push command from user settings (#222), falling back to
/// `git push` when the file is absent or unreadable.
fn saved_push_command() -> PushCommand {
    match pica_settings::SettingsStore::user()
        .settings()
        .git
        .push_command
    {
        pica_settings::PushCommand::Push => PushCommand::Push,
        pica_settings::PushCommand::SendPack => PushCommand::SendPack,
    }
}

/// `origin` of the repository around the workspace.
fn workspace_remote(
    config: &GitConfig,
    args: &PublishSiteArgs,
    cancel: &CancelToken,
) -> Result<String, CliError> {
    let repo = Repo::discover(config, &args.build.workspace, cancel)?.ok_or_else(|| {
        CliError::Usage("the workspace is not in a Git repository; pass --remote <URL>".to_owned())
    })?;
    Ok(repo.publish_remote_url(cancel)?)
}

fn print_plan(out: &mut dyn Write, plan: &PublishPlan) -> Result<(), CliError> {
    let folder = plan
        .subdir
        .as_deref()
        .map(|dir| format!(" (folder {})", escape_control(dir)))
        .unwrap_or_default();
    write_line(out, &format!("remote:  {}", escape_control(&plan.remote)))?;
    write_line(
        out,
        &format!("branch:  {}{folder}", escape_control(&plan.branch)),
    )?;
    write_line(
        out,
        &format!(
            "files:   {} to add, {} to change, {} to remove",
            plan.added.len(),
            plan.modified.len(),
            plan.removed.len()
        ),
    )?;
    if plan.replaces_history {
        write_line(out, "history: the remote history will be REPLACED")?;
    }
    for (mark, paths) in [
        ("+", &plan.added),
        ("~", &plan.modified),
        ("-", &plan.removed),
    ] {
        for path in paths.iter().take(LISTED) {
            write_line(out, &format!("  {mark} {}", escape_control(path)))?;
        }
        if paths.len() > LISTED {
            write_line(
                out,
                &format!("  {mark} … and {} more", paths.len() - LISTED),
            )?;
        }
    }
    Ok(())
}

/// Asks once and reads one line; only `y` or `yes` pushes.
fn confirmed(input: &mut dyn BufRead, out: &mut dyn Write) -> Result<bool, CliError> {
    write_line(out, "push this? [y/N]")?;
    out.flush()
        .map_err(|source| CliError::io("writing to stdout", source))?;
    let mut line = String::new();
    input
        .read_line(&mut line)
        .map_err(|source| CliError::io("reading the confirmation", source))?;
    Ok(matches!(
        line.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}
