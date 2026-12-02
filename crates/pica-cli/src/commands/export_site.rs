//! `pica export-site`: a workspace as a deployable static website.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use pica_export::{
    BundledEnvironment, CancelToken, ExportEnvironment, ExportTheme, SiteIssue, SiteIssueKind,
    SiteJob, collect_listed_files, collect_pages, collect_visibility, require_ready,
};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};

use super::Outcome;
use crate::cli::{ExportSiteArgs, SiteBuildArgs, SiteTheme};
use crate::error::CliError;
use crate::output::{escape_control, write_line};

/// The job a site command builds from its shared arguments.
///
/// # Errors
///
/// The workspace-open failure or a page that cannot be read.
pub(super) fn site_job(build: &SiteBuildArgs, output: PathBuf) -> Result<SiteJob, CliError> {
    let session = WorkspaceSession::open(&build.workspace, WorkspaceConfig::default())?;
    let title = build.title.clone().unwrap_or_else(|| {
        session.root().file_name().map_or_else(
            || "Pica".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        )
    });
    Ok(SiteJob {
        root: session.root().to_path_buf(),
        pages: collect_pages(&session)?,
        visibility: collect_visibility(&session)?,
        listed_files: collect_listed_files(&session)?,
        output,
        title,
        theme: match build.theme {
            SiteTheme::Light => ExportTheme::Light,
            SiteTheme::Dark => ExportTheme::Dark,
        },
        base_url: build.base_url.clone(),
        nojekyll: !build.no_nojekyll,
        strict: build.strict,
        timeout: Duration::from_secs(build.timeout),
    })
}

/// Builds `job` with the bundled Pandoc.
///
/// # Errors
///
/// A runtime or export failure.
pub(super) fn build(
    job: &SiteJob,
    cache: Option<&Path>,
) -> Result<pica_export::SiteReport, CliError> {
    let environment = BundledEnvironment::installed();
    let status = environment.status();
    let runtime = require_ready(&status)?;
    let cancel = CancelToken::new();
    let report = if let Some(cache) = cache {
        job.run_cached(&environment, runtime, &cancel, cache, &mut |_| {})?
    } else {
        job.run(&environment, runtime, &cancel, &mut |_| {})?
    };
    Ok(report)
}

/// Prints one line per problem the site build found.
///
/// # Errors
///
/// An output failure.
pub(super) fn print_issues(out: &mut dyn Write, issues: &[SiteIssue]) -> Result<(), CliError> {
    for issue in issues {
        let what = match issue.kind {
            SiteIssueKind::BrokenLink => "broken link",
            SiteIssueKind::HiddenTarget => "unpublished target, link kept as text or not copied",
            SiteIssueKind::UnclearVisibility => {
                "front matter publish/draft is unclear, page left out"
            }
            SiteIssueKind::MissingAnchor => "missing heading",
            SiteIssueKind::SkippedResource => "resource left out",
        };
        write_line(
            out,
            &format!(
                "warning: {}: {what}: {}",
                escape_control(&issue.page),
                escape_control(&issue.target)
            ),
        )?;
    }
    Ok(())
}

/// Warns about `.pica-site.toml` entries that name nothing in the workspace.
///
/// # Errors
///
/// An output failure.
pub(super) fn print_unmatched(out: &mut dyn Write, unmatched: &[String]) -> Result<(), CliError> {
    for entry in unmatched {
        write_line(
            out,
            &format!(
                "warning: .pica-site.toml: {} matches nothing in the workspace",
                escape_control(entry)
            ),
        )?;
    }
    Ok(())
}

/// Exports the workspace, or only lists the files with `--dry-run`.
///
/// # Errors
///
/// The workspace-open failure, or an export, output-folder or runtime failure.
pub fn run(args: &ExportSiteArgs, out: &mut dyn Write) -> Result<Outcome, CliError> {
    let job = site_job(&args.build, args.output.clone())?;
    if args.dry_run {
        let plan = job.plan()?;
        for page in &plan.pages {
            write_line(
                out,
                &format!(
                    "{} -> {}",
                    escape_control(&page.source),
                    escape_control(&page.output)
                ),
            )?;
        }
        for file in &plan.generated {
            write_line(out, &format!("(generated) {file}"))?;
        }
        for source in &plan.hidden {
            let unclear = if plan.unclear.contains(source) {
                " (front matter unclear)"
            } else {
                ""
            };
            write_line(
                out,
                &format!("(hidden) {}{unclear}", escape_control(source)),
            )?;
        }
        print_unmatched(out, &plan.unmatched)?;
        if !plan.hidden.is_empty() {
            write_line(out, &format!("{} page(s) not published", plan.hidden.len()))?;
        }
        return Ok(Outcome::Success);
    }
    let report = build(&job, None)?;
    print_issues(out, &report.issues)?;
    print_unmatched(out, &report.unmatched)?;
    write_line(
        out,
        &format!(
            "wrote {} page(s), {} asset(s), {} byte(s) to {} ({} warning(s), {} page(s) not published)",
            report.pages,
            report.assets,
            report.bytes,
            args.output.display(),
            report.issues.len(),
            report.hidden
        ),
    )?;
    Ok(Outcome::Success)
}
