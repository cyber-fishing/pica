//! `pica export-site`: a workspace as a deployable static website.

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use pica_export::{
    BundledEnvironment, CancelToken, ExportEnvironment, ExportTheme, GlossaryExportMode, SiteIssue,
    SiteIssueKind, SiteJob, collect_listed_files, collect_pages, collect_visibility,
    load_workspace_custom_syntax, require_ready,
};
use pica_workspace::{GlossaryVault, WorkspaceConfig, WorkspaceSession};

use super::{Outcome, open_user_settings_if_allowed};
use crate::cli::{ExportSiteArgs, SiteBuildArgs, SiteTheme};
use crate::error::CliError;
use crate::output::{escape_control, write_json_pretty, write_line};

/// The job a site command builds from its shared arguments.
///
/// # Errors
///
/// The workspace-open failure or a page that cannot be read.
pub(super) fn site_job(build: &SiteBuildArgs, output: PathBuf) -> Result<SiteJob, CliError> {
    let session = WorkspaceSession::open_unwatched(&build.workspace, WorkspaceConfig::default())?;
    let title = build.title.clone().unwrap_or_else(|| {
        session.root().file_name().map_or_else(
            || "Pica".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        )
    });
    let store = open_user_settings_if_allowed();
    let settings = store.settings();
    let custom_syntax = load_workspace_custom_syntax(session.root(), &settings.custom_syntax)?;
    let global_glossary_dir = settings.glossary.global_dir_path();
    let workspace_glossary =
        GlossaryVault::load(session.root(), global_glossary_dir.as_deref()).to_entries();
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
        note_css: settings.site_css(),
        custom_syntax,
        workspace_glossary,
        glossary_mode: GlossaryExportMode::default(),
    })
}

/// Builds `job` with the bundled Pandoc.
///
/// # Errors
///
/// A runtime or export failure.
pub(super) fn build(job: &SiteJob) -> Result<pica_export::SiteReport, CliError> {
    let environment = BundledEnvironment::installed();
    let status = environment.status();
    let runtime = require_ready(&status)?;
    Ok(job.run_with_workspace_cache(
        &environment,
        runtime,
        &CancelToken::new(),
        &pica_settings::site_render_cache_dir(),
        &mut |_| {},
    )?)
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
    super::plugins::ensure_plugin_allowed("site_publishing")?;
    let job = site_job(&args.build, args.output.clone())?;
    if args.out.dry_run {
        let plan = job.plan()?;
        if args.out.json {
            let pages: Vec<serde_json::Value> = plan
                .pages
                .iter()
                .map(|page| {
                    serde_json::json!({
                        "source": page.source,
                        "output": page.output,
                    })
                })
                .collect();
            let payload = serde_json::json!({
                "dry_run": true,
                "output": args.output.display().to_string(),
                "pages": pages,
                "generated": plan.generated,
                "hidden": plan.hidden,
                "unclear": plan.unclear,
                "unmatched": plan.unmatched,
            });
            write_json_pretty(out, &payload)?;
            return Ok(Outcome::Success);
        }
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
    let report = build(&job)?;
    if args.out.json {
        let payload = serde_json::json!({
            "dry_run": false,
            "output": args.output.display().to_string(),
            "pages": report.pages,
            "assets": report.assets,
            "bytes": report.bytes,
            "warnings": report.issues.len(),
            "hidden": report.hidden,
            "unmatched": report.unmatched,
        });
        write_json_pretty(out, &payload)?;
        return Ok(Outcome::Success);
    }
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
