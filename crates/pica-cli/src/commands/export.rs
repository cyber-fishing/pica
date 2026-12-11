//! `pica export`: single-document and batch Markdown export through Pica's
//! lossless CST and bundled Pandoc/Typst runtime, with unified `--dry-run` and
//! `--json` output contracts.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use pica_buffer::{BufferMetadata, Revision, Rope};
use pica_export::{
    AstOptions, BatchExportReport, BatchExportRequest, BatchItemStatus, BatchMediaLayout,
    BatchOutputLayout, BatchRuntimeCheck, BatchTargetFormat, BatchVisibilityFilter,
    BundledEnvironment, CancelToken, ExportEnvironment, ExportFormat, ExportJob, ExportRequest,
    ExportTheme, FailurePolicy, FlatCollisionPolicy, ImagePolicy, LinkPolicy,
    MarkdownBundleRequest, OutputLayout, PandocDocument, PrepareOptions, SinglePlanRequest,
    default_batch_jobs, export_markdown_bundle, export_markdown_with_glossary,
    load_workspace_custom_syntax, plan_batch_export, plan_single_export,
    prepare_export_with_options, require_ready, run_batch_export, supports_portable_directory,
    to_pandoc_with_glossary,
};
use pica_markdown::{
    CustomSyntaxRuleSet, DialectFlags, ExportDegradeTarget, GlossaryEntry, SyntaxTree,
    degrade_markdown_for_export,
};
use pica_settings::{SettingsStore, user_config_path};
use pica_workspace::GlossaryVault;

use super::Outcome;
use crate::cli::{ExportArgs, LinkPolicyArg, SiteTheme, TargetFormat};
use crate::error::CliError;
use crate::output::{escape_control, write_json_pretty, write_line};

fn batch_format(target: TargetFormat) -> BatchTargetFormat {
    match target {
        TargetFormat::Json => BatchTargetFormat::Json,
        TargetFormat::Html => BatchTargetFormat::Html,
        TargetFormat::Docx => BatchTargetFormat::Docx,
        TargetFormat::Epub => BatchTargetFormat::Epub,
        TargetFormat::Odt => BatchTargetFormat::Odt,
        TargetFormat::Rtf => BatchTargetFormat::Rtf,
        TargetFormat::Latex => BatchTargetFormat::Latex,
        TargetFormat::Typst => BatchTargetFormat::Typst,
        TargetFormat::Pptx => BatchTargetFormat::Pptx,
        TargetFormat::Pdf => BatchTargetFormat::Pdf,
        TargetFormat::Plain => BatchTargetFormat::Plain,
        TargetFormat::Markdown => BatchTargetFormat::Markdown,
    }
}

fn pandoc_format(target: TargetFormat) -> Option<ExportFormat> {
    batch_format(target).as_export_format()
}

fn export_theme(theme: SiteTheme) -> ExportTheme {
    match theme {
        SiteTheme::Light => ExportTheme::Light,
        SiteTheme::Dark => ExportTheme::Dark,
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn is_batch_mode(args: &ExportArgs) -> bool {
    args.all
        || args.output_dir.is_some()
        || args.inputs.len() > 1
        || args.inputs.first().is_some_and(|p| p.is_dir())
        || args.flat
        || args.collision.is_some()
        || args.exclude_drafts
        || args.only_published
        || !args.tags.is_empty()
        || !args.include.is_empty()
        || !args.exclude.is_empty()
        || args.jobs.is_some()
        || args.incremental
        || args.overwrite
        || args.continue_on_error
        || args.fail_fast
        || args.per_note_assets
        || args.shared_assets_dir.is_some()
}

/// Runs `pica export` in single-file or batch mode.
///
/// # Errors
///
/// Returns a usage, read, decode, output, or [`pica_export::ExportError`] failure.
pub fn run(args: &ExportArgs, out: &mut dyn Write) -> Result<Outcome, CliError> {
    super::plugins::ensure_plugin_allowed("document_export")?;
    if !args.all && args.inputs.is_empty() {
        return Err(CliError::Usage(
            "provide one or more input paths, or pass --all with --workspace <DIR>".to_owned(),
        ));
    }
    if is_batch_mode(args) {
        run_batch(args, out)
    } else {
        run_single(args, out)
    }
}

struct LoadedExportContext {
    custom_syntax: CustomSyntaxRuleSet,
    glossary: Vec<GlossaryEntry>,
}

fn load_export_context(
    workspace: Option<&Path>,
    fallback_root: &Path,
) -> Result<LoadedExportContext, CliError> {
    let store = SettingsStore::load(user_config_path());
    let settings = store.settings();
    let global_glossary_dir = settings.glossary.global_dir_path();
    let root = workspace.unwrap_or(fallback_root);
    let custom_syntax = load_workspace_custom_syntax(root, &settings.custom_syntax)?;
    let glossary = if workspace.is_some()
        || root.join(pica_workspace::GLOSSARY_VAULT_DIR).is_dir()
        || root.join(pica_workspace::LEGACY_GLOSSARY_FILE).is_file()
        || global_glossary_dir.as_deref().is_some_and(Path::is_dir)
    {
        GlossaryVault::load(root, global_glossary_dir.as_deref()).to_entries()
    } else {
        Vec::new()
    };
    Ok(LoadedExportContext {
        custom_syntax,
        glossary,
    })
}

fn run_single(args: &ExportArgs, out: &mut dyn Write) -> Result<Outcome, CliError> {
    let started = Instant::now();
    let input = &args.inputs[0];
    let target_fmt = batch_format(args.to);
    if args.allow_remote_images && args.to != TargetFormat::Json {
        return Err(CliError::Usage(
            "--allow-remote-images only applies to --to json; converted formats never \
             fetch remote images"
                .to_owned(),
        ));
    }
    if args.to != TargetFormat::Json && args.output.is_none() {
        return Err(CliError::Usage(
            "--output <OUTPUT> is required for every format except json".to_owned(),
        ));
    }
    if args.to == TargetFormat::Json && args.output.is_none() && args.out.json && !args.out.dry_run
    {
        return Err(CliError::Usage(
            "--json report conflicts with writing Pandoc JSON AST to stdout; pass -o <OUTPUT> or --dry-run"
                .to_owned(),
        ));
    }

    let document_dir = match input.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let ctx = load_export_context(args.workspace.as_deref(), document_dir)?;
    let environment = BundledEnvironment::installed();
    let strict = args.strict || args.link_policy == Some(LinkPolicyArg::Strict);

    if args.out.dry_run || strict {
        let plan_report = plan_single_export(
            &SinglePlanRequest {
                input,
                workspace_root: args.workspace.as_deref(),
                output: args.output.as_deref(),
                format: target_fmt,
                portable: args.portable,
                assets_dir: &args.assets_dir,
                media_base_url: args.media_base_url.as_deref(),
                custom_syntax: &ctx.custom_syntax,
                workspace_glossary: &ctx.glossary,
                glossary_mode: args.glossary_mode.map(Into::into),
                strict,
            },
            &environment,
        )?;
        if args.out.dry_run {
            return emit_report(&plan_report, args.out.json, out);
        }
    }

    let (tree, rope) = load_single(input)?;
    let Some(format) = pandoc_format(args.to) else {
        let (active_tree, active_rope) = degrade_for_target(
            &tree,
            &rope,
            &ctx.custom_syntax,
            ExportDegradeTarget::Markdown,
        );
        let options = AstOptions {
            images: if args.allow_remote_images {
                ImagePolicy::AllowRemote
            } else {
                ImagePolicy::LocalOnly
            },
            glossary_mode: args.glossary_mode.map(Into::into).unwrap_or_default(),
            ..AstOptions::default()
        };
        let document = to_pandoc_with_glossary(&active_tree, &active_rope, &options, &ctx.glossary);
        let bytes = write_json_ast(&document, args.output.as_deref(), out)?;
        if args.out.json
            && let Some(output) = args.output.as_deref()
        {
            let report = BatchExportReport::single_exported(
                input,
                output,
                "json",
                BatchRuntimeCheck::not_required(),
                bytes,
                0,
                elapsed_ms(started),
            );
            write_json_pretty(out, &report)?;
        }
        return Ok(Outcome::Success);
    };

    let output = args.output.as_deref().ok_or_else(|| {
        CliError::Usage("--output <OUTPUT> is required for every format except json".to_owned())
    })?;

    if format == ExportFormat::Markdown {
        return run_single_markdown(
            args,
            input,
            document_dir,
            output,
            &tree,
            &rope,
            &ctx,
            started,
            out,
        );
    }

    let status = environment.status();
    let runtime = require_ready(&status)?;
    let runtime_check = BatchRuntimeCheck::from_status(&status);
    let theme = export_theme(args.theme);

    if args.portable {
        if !supports_portable_directory(format) {
            return Err(CliError::Usage(
                "--portable is only supported for markdown, html, latex, and typst".to_owned(),
            ));
        }
        let resource_root = args.workspace.as_deref().unwrap_or(document_dir);
        let stem = input
            .file_stem()
            .and_then(|n| n.to_str())
            .unwrap_or("document");
        let file_name = format!("{stem}.{}", format.default_extension());
        let job = ExportJob {
            tree,
            source: rope,
            revision: Revision::default(),
            document_dir: document_dir.to_path_buf(),
            format,
            theme,
            standalone: args.standalone,
            embed_resources: false,
            output: output.to_path_buf(),
            layout: OutputLayout::PortableDirectory {
                file_name: file_name.clone(),
                resource_root: resource_root.to_path_buf(),
            },
            timeout: Duration::from_secs(args.timeout),
            custom_syntax: ctx.custom_syntax,
        };
        let report = job.run(&environment, runtime, &CancelToken::new(), &mut |_| {})?;
        if args.out.json {
            let json = BatchExportReport::single_exported(
                input,
                &report.output.join(&file_name),
                format.name(),
                runtime_check,
                report.bytes,
                report.assets,
                elapsed_ms(started),
            );
            write_json_pretty(out, &json)?;
        }
        return Ok(Outcome::Success);
    }

    let prepared = prepare_export_with_options(
        &tree,
        &rope,
        document_dir,
        format,
        theme,
        &PrepareOptions {
            custom_syntax: Some(&ctx.custom_syntax),
            workspace_glossary: &ctx.glossary,
            glossary_mode: args.glossary_mode.map(Into::into).unwrap_or_default(),
            resource_root: args.workspace.as_deref(),
        },
    )?;
    let mut resource_paths = vec![document_dir.to_path_buf()];
    if let Some(ws) = args.workspace.as_deref() {
        resource_paths.push(ws.to_path_buf());
    }
    resource_paths.extend_from_slice(prepared.resource_paths());
    environment.run(
        runtime,
        &ExportRequest {
            document: prepared.document(),
            format,
            output,
            standalone: args.standalone,
            resource_paths: &resource_paths,
            stylesheets: prepared.stylesheets(),
            embed_resources: format == ExportFormat::Html && args.standalone,
            staging_root: (format == ExportFormat::Pdf).then(|| prepared.root()),
            metadata: &[],
            timeout: Duration::from_secs(args.timeout),
            cancel: None,
        },
    )?;
    if args.out.json {
        let bytes = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
        let report = BatchExportReport::single_exported(
            input,
            output,
            format.name(),
            runtime_check,
            bytes,
            0,
            elapsed_ms(started),
        );
        write_json_pretty(out, &report)?;
    }
    Ok(Outcome::Success)
}

#[allow(clippy::too_many_arguments)]
fn run_single_markdown(
    args: &ExportArgs,
    input: &Path,
    document_dir: &Path,
    output: &Path,
    tree: &SyntaxTree,
    rope: &Rope,
    ctx: &LoadedExportContext,
    started: Instant,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let (mut active_tree, mut active_rope) = degrade_for_target(
        tree,
        rope,
        &ctx.custom_syntax,
        ExportDegradeTarget::Markdown,
    );
    if let Some(mode) = args.glossary_mode.map(Into::into) {
        let rendered =
            export_markdown_with_glossary(&active_tree, &active_rope, &ctx.glossary, mode);
        active_rope = Rope::from(rendered.as_str());
        active_tree = SyntaxTree::parse(&active_rope, DialectFlags::pica());
    }
    if args.portable {
        let resource_root = args.workspace.as_deref().unwrap_or(document_dir);
        let file_name = input
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("document.md");
        let report = export_markdown_bundle(&MarkdownBundleRequest {
            tree: &active_tree,
            source: &active_rope,
            revision: Revision::default(),
            document_dir,
            resource_root,
            output_dir: output,
            file_name,
            assets_dir: &args.assets_dir,
            split_by_kind: args.split_media_by_kind,
            media_base_url: args.media_base_url.as_deref(),
            public_url_profile: args.public_url_profile.as_deref(),
            custom_syntax: None,
        })?;
        if args.out.json {
            let json = BatchExportReport::single_exported(
                input,
                &report.output.join(file_name),
                "markdown",
                BatchRuntimeCheck::not_required(),
                report.bytes,
                report.assets,
                elapsed_ms(started),
            );
            write_json_pretty(out, &json)?;
        } else {
            write_line(
                out,
                &format!(
                    "Exported {} ({} media assets copied, {} bytes).",
                    report.output.display(),
                    report.assets,
                    report.bytes
                ),
            )?;
        }
        return Ok(Outcome::Success);
    }
    let text = active_rope.to_string();
    write_atomic(output, text.as_bytes())
        .map_err(|source| CliError::io(format!("cannot write {}", output.display()), source))?;
    if args.out.json {
        let json = BatchExportReport::single_exported(
            input,
            output,
            "markdown",
            BatchRuntimeCheck::not_required(),
            text.len() as u64,
            0,
            elapsed_ms(started),
        );
        write_json_pretty(out, &json)?;
    }
    Ok(Outcome::Success)
}

fn run_batch(args: &ExportArgs, out: &mut dyn Write) -> Result<Outcome, CliError> {
    let started = Instant::now();
    let Some(output_dir) = args.output_dir.as_deref().or(args.output.as_deref()) else {
        return Err(CliError::Usage(
            "--output-dir <DIR> is required for batch export".to_owned(),
        ));
    };
    let workspace_root = resolve_batch_workspace(args)?;
    let ctx = load_export_context(Some(&workspace_root), &workspace_root)?;

    let mut req = BatchExportRequest::new(
        workspace_root,
        output_dir.to_path_buf(),
        batch_format(args.to),
    );
    req.inputs = args.inputs.clone();
    req.all = args.all;
    req.layout = if args.flat {
        BatchOutputLayout::Flat {
            collision: args
                .collision
                .map(Into::into)
                .unwrap_or(FlatCollisionPolicy::Error),
        }
    } else {
        BatchOutputLayout::Mirror
    };
    req.portable = args.portable;
    req.media_layout = if args.per_note_assets {
        BatchMediaLayout::PerNoteAssets {
            dir: args.assets_dir.clone(),
        }
    } else {
        BatchMediaLayout::SharedAssetsDir {
            dir: args
                .shared_assets_dir
                .clone()
                .unwrap_or_else(|| args.assets_dir.clone()),
        }
    };
    req.split_media_by_kind = args.split_media_by_kind;
    req.media_base_url = args.media_base_url.clone();
    req.public_url_profile = args.public_url_profile.clone();
    req.standalone = args.standalone;
    req.theme = export_theme(args.theme);
    req.allow_remote_images = args.allow_remote_images;
    req.glossary_mode = args.glossary_mode.map(Into::into);
    req.workspace_glossary = ctx.glossary;
    req.custom_syntax = ctx.custom_syntax;
    req.link_policy = args
        .link_policy
        .map(Into::into)
        .unwrap_or(LinkPolicy::Rewrite);
    req.strict = args.strict;
    req.visibility = if args.only_published {
        BatchVisibilityFilter::OnlyPublished
    } else if args.exclude_drafts {
        BatchVisibilityFilter::ExcludeDrafts
    } else {
        BatchVisibilityFilter::All
    };
    req.tags = args.tags.clone();
    req.include_globs = args.include.clone();
    req.exclude_globs = args.exclude.clone();
    req.jobs = args.jobs.unwrap_or_else(default_batch_jobs);
    req.timeout = Duration::from_secs(args.timeout);
    req.incremental = args.incremental;
    req.overwrite = args.overwrite;
    req.failure_policy = if args.fail_fast {
        FailurePolicy::FailFast
    } else {
        FailurePolicy::ContinueOnError
    };

    let environment = BundledEnvironment::installed();
    if args.out.dry_run {
        let plan = plan_batch_export(&req, &environment)?;
        let report = plan.to_dry_run_report(elapsed_ms(started));
        return emit_report(&report, args.out.json, out);
    }
    let report = run_batch_export(&req, &environment, &CancelToken::new(), &mut |_| {})?;
    emit_report(&report, args.out.json, out)
}

fn resolve_batch_workspace(args: &ExportArgs) -> Result<PathBuf, CliError> {
    if let Some(ws) = &args.workspace {
        return Ok(ws.clone());
    }
    if args.all {
        return Ok(PathBuf::from("."));
    }
    let mut dirs = Vec::with_capacity(args.inputs.len());
    for input in &args.inputs {
        let real = std::fs::canonicalize(input)
            .map_err(|source| CliError::io(format!("cannot read {}", input.display()), source))?;
        dirs.push(if real.is_dir() {
            real
        } else {
            real.parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."))
        });
    }
    let common = common_ancestor_dir(&dirs);
    if common.parent().is_none() {
        return Err(CliError::Usage(
            "inputs do not share a common workspace directory; pass --workspace <DIR>".to_owned(),
        ));
    }
    Ok(common)
}

fn common_ancestor_dir(dirs: &[PathBuf]) -> PathBuf {
    let Some(first) = dirs.first() else {
        return PathBuf::from(".");
    };
    let mut prefix: Vec<_> = first.components().collect();
    for dir in &dirs[1..] {
        let comps: Vec<_> = dir.components().collect();
        let len = prefix
            .iter()
            .zip(comps.iter())
            .take_while(|(a, b)| a == b)
            .count();
        prefix.truncate(len);
    }
    prefix.into_iter().collect()
}

fn emit_report(
    report: &BatchExportReport,
    as_json: bool,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    if as_json {
        write_json_pretty(out, report)?;
    } else if report.dry_run {
        for item in &report.items {
            let tag = match item.status {
                BatchItemStatus::Skipped => " (skip)",
                BatchItemStatus::Planned => "",
                BatchItemStatus::Exported => " (exported)",
                BatchItemStatus::Failed => " (failed)",
            };
            write_line(
                out,
                &format!(
                    "{} -> {}{tag}",
                    escape_control(&item.source),
                    escape_control(&item.output)
                ),
            )?;
        }
        print_warnings(report, out)?;
        let rt = if !report.runtime.required {
            "not required"
        } else if report.runtime.ready {
            "ready"
        } else {
            "unavailable"
        };
        write_line(
            out,
            &format!(
                "dry-run ({}): {} total, {} skipped, {} warning(s), runtime: {rt}",
                report.format,
                report.summary.total,
                report.summary.skipped,
                report.warnings.len(),
            ),
        )?;
    } else {
        print_warnings(report, out)?;
        for item in &report.items {
            if let Some(err) = &item.error {
                write_line(
                    out,
                    &format!(
                        "error: {}: {}",
                        escape_control(&item.source),
                        escape_control(err)
                    ),
                )?;
            }
        }
        write_line(
            out,
            &format!(
                "exported {} note(s) ({} skipped, {} failed, {} asset(s), {} bytes) to {}",
                report.summary.exported,
                report.summary.skipped,
                report.summary.failed,
                report.summary.assets_copied,
                report.summary.total_bytes,
                escape_control(&report.output_dir),
            ),
        )?;
    }
    Ok(if report.summary.failed > 0 {
        Outcome::Problems
    } else {
        Outcome::Success
    })
}

fn print_warnings(report: &BatchExportReport, out: &mut dyn Write) -> Result<(), CliError> {
    for w in &report.warnings {
        write_line(
            out,
            &format!(
                "warning: {}: {}",
                escape_control(&w.source),
                escape_control(&w.message)
            ),
        )?;
    }
    Ok(())
}

fn degrade_for_target(
    tree: &SyntaxTree,
    rope: &Rope,
    custom_syntax: &CustomSyntaxRuleSet,
    target: ExportDegradeTarget,
) -> (SyntaxTree, Rope) {
    if !custom_syntax.has_enabled_rules() {
        return (tree.clone(), rope.clone());
    }
    let degraded = degrade_markdown_for_export(tree, rope, custom_syntax, target);
    let next_rope = Rope::from(degraded.as_str());
    let next_tree = SyntaxTree::parse(&next_rope, tree.dialect());
    (next_tree, next_rope)
}

fn load_single(input: &Path) -> Result<(SyntaxTree, Rope), CliError> {
    let bytes = std::fs::read(input)
        .map_err(|source| CliError::io(format!("cannot read {}", input.display()), source))?;
    let (rope, _) = BufferMetadata::decode(&bytes).map_err(|source| CliError::Decode {
        path: input.to_path_buf(),
        source,
    })?;
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    Ok((tree, rope))
}

fn write_json_ast(
    document: &PandocDocument,
    output: Option<&Path>,
    out: &mut dyn Write,
) -> Result<u64, CliError> {
    let json = document.to_json();
    let len = json.len() as u64;
    match output {
        Some(path) => write_atomic(path, json.as_bytes())
            .map_err(|source| CliError::io(format!("cannot write {}", path.display()), source))?,
        None => write_line(out, &json)?,
    }
    Ok(len)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]

    use clap::ValueEnum;

    use super::*;

    #[test]
    fn cli_names_map_to_all_export_formats_and_the_json_ast() {
        let mut converted = Vec::new();
        for &target in TargetFormat::value_variants() {
            let Some(value) = target.to_possible_value() else {
                panic!("missing CLI value for {target:?}");
            };
            if let Some(format) = pandoc_format(target) {
                assert_eq!(value.get_name(), format.name());
                converted.push(format);
            } else {
                assert_eq!(target, TargetFormat::Json);
                assert_eq!(value.get_name(), "json");
            }
        }
        assert_eq!(converted.len(), ExportFormat::ALL.len());
        assert!(
            ExportFormat::ALL
                .iter()
                .all(|format| converted.contains(format))
        );
    }
}
