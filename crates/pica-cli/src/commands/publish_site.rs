//! `pica publish-site`: build the site, show what a publish would change, and
//! push it to a Git branch only after an explicit confirmation.
//!
//! Git runs through `pica-git` (no shell, allow-listed environment, hooks off).
//! The commit is made in a private clone under Pica's data folder; the
//! workspace's own repository is only asked for the URL of `origin`.

use std::io::{BufRead, Write};
use std::path::Path;

use pica_export::{DocsAppearance, dress_file};
use pica_git::{
    CancelToken, GitConfig, PublishOutcome, PublishPlan, PublishRequest, Publisher, PushCommand,
    Repo, github_pages_url, redact_credentials,
};

use super::Outcome;
use super::export_site::{build, print_issues, print_unmatched, site_job};
use crate::cli::PublishSiteArgs;
use crate::error::CliError;
use crate::output::{escape_control, write_json_pretty, write_line};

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
    super::plugins::ensure_plugin_allowed("site_publishing")?;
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
    if args.list_sites {
        return run_list_sites(&publisher, &cache, &remote, args, &cancel, out);
    }
    if args.unpublish {
        return run_unpublish(&publisher, &cache, &remote, args, &cancel, input, out);
    }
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
    let report = build(&job)?;
    if !args.out.json {
        print_issues(out, &report.issues)?;
        print_unmatched(out, &report.unmatched)?;
    }

    let mut plan = publisher.plan(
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
    keep_appearance(&publisher, &mut plan, args.build.title.is_none(), &cancel)?;
    if args.out.dry_run {
        if args.out.json {
            let payload = serde_json::json!({
                "dry_run": true,
                "pushed": false,
                "remote": plan.remote,
                "branch": plan.branch,
                "subdir": plan.subdir,
                "replaces_history": plan.replaces_history,
                "added": plan.added,
                "modified": plan.modified,
                "removed": plan.removed,
                "empty": plan.is_empty(),
            });
            write_json_pretty(out, &payload)?;
        } else {
            print_plan(out, &plan)?;
            write_line(out, "dry-run: nothing was pushed")?;
        }
        return Ok(Outcome::Success);
    }
    if !args.out.json {
        print_plan(out, &plan)?;
    }
    if plan.is_empty() {
        if args.out.json {
            let payload = serde_json::json!({
                "dry_run": false,
                "pushed": false,
                "nothing_to_publish": true,
                "remote": plan.remote,
                "branch": plan.branch,
            });
            write_json_pretty(out, &payload)?;
        } else {
            write_line(out, "nothing to publish: the remote already has this site")?;
        }
        return Ok(Outcome::Success);
    }
    if !args.yes && !confirmed(input, out)? {
        return Err(CliError::Usage(
            "not confirmed; nothing was pushed (use --yes to push without asking)".to_owned(),
        ));
    }
    match publisher.push(&plan, &cancel, None)? {
        PublishOutcome::NothingToPublish => {
            if args.out.json {
                let payload = serde_json::json!({
                    "dry_run": false,
                    "pushed": false,
                    "nothing_to_publish": true,
                    "remote": plan.remote,
                    "branch": plan.branch,
                });
                write_json_pretty(out, &payload)?;
            } else {
                write_line(out, "nothing to publish: the remote already has this site")?;
            }
        }
        PublishOutcome::Published(done) => {
            let (added, changed, removed) = done.counts;
            if args.out.json {
                let payload = serde_json::json!({
                    "dry_run": false,
                    "pushed": true,
                    "commit": done.commit,
                    "branch": done.branch,
                    "remote": done.remote,
                    "added": added,
                    "changed": changed,
                    "removed": removed,
                    "site_url": build_args.base_url,
                });
                write_json_pretty(out, &payload)?;
            } else {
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
    }
    Ok(Outcome::Success)
}

fn run_list_sites(
    publisher: &Publisher,
    cache: &Path,
    remote: &str,
    args: &PublishSiteArgs,
    cancel: &CancelToken,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let sites = publisher.list_published_sites(cache, remote, &args.branch, None, cancel)?;
    let redacted = redact_credentials(remote);
    if args.out.json {
        let sites_json: Vec<serde_json::Value> = sites
            .iter()
            .map(|site| {
                serde_json::json!({
                    "folder": site.folder,
                    "title": site.title,
                    "pages_count": site.pages_count,
                    "file_count": site.files.len(),
                    "files": site.files,
                    "has_site_json": site.has_site_json,
                })
            })
            .collect();
        let payload = serde_json::json!({
            "remote": redacted,
            "branch": args.branch,
            "sites": sites_json,
        });
        write_json_pretty(out, &payload)?;
    } else {
        write_line(out, &format!("remote:  {}", escape_control(&redacted)))?;
        write_line(out, &format!("branch:  {}", escape_control(&args.branch)))?;
        if sites.is_empty() {
            write_line(out, "no Pica-published sites found on this branch")?;
        } else {
            for site in &sites {
                let folder = site
                    .folder
                    .as_deref()
                    .map(escape_control)
                    .unwrap_or_else(|| "<root>".to_owned());
                let title = site
                    .title
                    .as_deref()
                    .map(escape_control)
                    .unwrap_or_else(|| "-".to_owned());
                let pages = site
                    .pages_count
                    .map_or_else(|| "-".to_owned(), |n| n.to_string());
                write_line(
                    out,
                    &format!(
                        "  {folder}  title={title}  pages={pages}  files={}",
                        site.files.len()
                    ),
                )?;
            }
        }
    }
    Ok(Outcome::Success)
}

/// Applies the theme, and unless `--title` was given the name, chosen for this
/// site in the GitHub Manager, so publishing again does not reset them.
fn keep_appearance(
    publisher: &Publisher,
    plan: &mut PublishPlan,
    rename: bool,
    cancel: &CancelToken,
) -> Result<(), CliError> {
    let Some(text) = publisher.appearance(plan)? else {
        return Ok(());
    };
    let Ok(looks) = DocsAppearance::parse(&text) else {
        return Ok(());
    };
    let site = plan.subdir.clone();
    let title = looks.title_of(site.as_deref()).filter(|_| rename);
    let css = looks.stylesheet(site.as_deref());
    publisher.edit_published(
        plan,
        None,
        &mut |folder, path, text| {
            (folder == site.as_deref())
                .then(|| dress_file(path, text, title, &css))
                .flatten()
        },
        cancel,
    )?;
    Ok(())
}

fn run_unpublish(
    publisher: &Publisher,
    cache: &Path,
    remote: &str,
    args: &PublishSiteArgs,
    cancel: &CancelToken,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let paths = if args.unpublish_paths.is_empty() {
        None
    } else {
        Some(args.unpublish_paths.as_slice())
    };
    let plan = publisher.plan_delete_published(
        cache,
        remote,
        &args.branch,
        args.subdir.as_deref(),
        paths,
        None,
        cancel,
    )?;
    if args.out.dry_run {
        if args.out.json {
            let payload = serde_json::json!({
                "action": "unpublish",
                "dry_run": true,
                "pushed": false,
                "remote": plan.remote,
                "branch": plan.branch,
                "subdir": plan.subdir,
                "added": plan.added,
                "modified": plan.modified,
                "removed": plan.removed,
                "empty": plan.is_empty(),
            });
            write_json_pretty(out, &payload)?;
        } else {
            print_plan(out, &plan)?;
            write_line(out, "dry-run: nothing was pushed")?;
        }
        return Ok(Outcome::Success);
    }
    if !args.out.json {
        print_plan(out, &plan)?;
    }
    if plan.is_empty() {
        if args.out.json {
            let payload = serde_json::json!({
                "action": "unpublish",
                "dry_run": false,
                "pushed": false,
                "nothing_to_unpublish": true,
                "remote": plan.remote,
                "branch": plan.branch,
                "subdir": plan.subdir,
            });
            write_json_pretty(out, &payload)?;
        } else {
            write_line(
                out,
                "nothing to unpublish: no matching Pica-published files found",
            )?;
        }
        return Ok(Outcome::Success);
    }
    if !args.yes && !confirmed(input, out)? {
        return Err(CliError::Usage(
            "not confirmed; nothing was pushed (use --yes to push without asking)".to_owned(),
        ));
    }
    match publisher.push(&plan, cancel, None)? {
        PublishOutcome::NothingToPublish => {
            if args.out.json {
                let payload = serde_json::json!({
                    "action": "unpublish",
                    "dry_run": false,
                    "pushed": false,
                    "nothing_to_unpublish": true,
                    "remote": plan.remote,
                    "branch": plan.branch,
                    "subdir": plan.subdir,
                });
                write_json_pretty(out, &payload)?;
            } else {
                write_line(
                    out,
                    "nothing to unpublish: no matching Pica-published files found",
                )?;
            }
        }
        PublishOutcome::Published(done) => {
            let (added, changed, removed) = done.counts;
            if args.out.json {
                let payload = serde_json::json!({
                    "action": "unpublish",
                    "dry_run": false,
                    "pushed": true,
                    "commit": done.commit,
                    "branch": done.branch,
                    "remote": done.remote,
                    "subdir": plan.subdir,
                    "added": added,
                    "changed": changed,
                    "removed": removed,
                });
                write_json_pretty(out, &payload)?;
            } else {
                write_line(
                    out,
                    &format!(
                        "unpublished {} on {} of {} (+{added} ~{changed} -{removed})",
                        done.commit.chars().take(12).collect::<String>(),
                        done.branch,
                        done.remote
                    ),
                )?;
            }
        }
    }
    Ok(Outcome::Success)
}

/// Reads the saved push command from user settings (#222), falling back to
/// `git push` when the file is absent or unreadable.
fn saved_push_command() -> PushCommand {
    match super::open_user_settings_if_allowed()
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
