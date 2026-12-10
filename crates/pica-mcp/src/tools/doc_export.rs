//! `doc_export`: sandboxed CST → Pandoc JSON AST → guarded artifact publication.

use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use pica_export::{
    CancelToken, ExportEnvironment, ExportFormat, ExportRequest, ExportTheme, StagedExport,
    prepare_export, require_ready, stage_export,
};
use pica_workspace::WorkspacePath;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::gate::{DocGate, Opened};
use crate::policy;
use crate::proposal::{ExportAction, ProposalAction, ProposalOutcome, ProposalReview};
use crate::server::WriteMode;

const EXPORT_TIMEOUT: Duration = Duration::from_secs(60);

pub(super) struct DocExport;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    format: String,
    output_path: String,
    #[serde(default = "default_standalone")]
    standalone: bool,
    #[serde(default)]
    theme: ExportThemeArg,
    #[serde(default)]
    overwrite: bool,
    expected_output_fingerprint: Option<String>,
}

const fn default_standalone() -> bool {
    true
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ExportThemeArg {
    #[default]
    Light,
    Dark,
}

impl Tool for DocExport {
    fn name(&self) -> &'static str {
        "doc_export"
    }

    fn description(&self) -> &'static str {
        "Export the current in-memory Markdown through the shared CST to a sandboxed artifact. \
         Creating a new non-Markdown output is immediate in every mode. Existing outputs require \
         overwrite=true; read_only refuses replacement, review_required requests human review, \
         and auto_apply requires expected_output_fingerprint (64 lowercase SHA-256 hex). Pandoc \
         receives only JSON AST. Remote images are omitted and local assets are contained."
    }

    fn input_schema(&self) -> Value {
        let format_names: Vec<_> = ExportFormat::ALL
            .iter()
            .map(|format| format.name())
            .collect();
        object_schema(
            json!({
                "path": { "type": "string" },
                "format": { "type": "string", "enum": format_names },
                "output_path": { "type": "string" },
                "standalone": { "type": "boolean", "default": true },
                "theme": { "type": "string", "enum": ["light", "dark"], "default": "light" },
                "overwrite": { "type": "boolean", "default": false },
                "expected_output_fingerprint": {
                    "type": "string",
                    "pattern": "^[0-9a-f]{64}$",
                    "description": "SHA-256 of the exact existing output bytes; required for auto_apply overwrite"
                }
            }),
            &["path", "format", "output_path"],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::ArtifactWrite
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        match export_intent(&mut ctx.gate, ctx.mode, args)? {
            ExportIntent::Run(action) => apply_export(&mut ctx.gate, &action)
                .map(|outcome| outcome.to_value())
                .map_err(Into::into),
            ExportIntent::Review(action) => {
                let action = ProposalAction::Export(action);
                let review = ProposalReview::capture(&mut ctx.gate, &action)?;
                let id = ctx
                    .proposals
                    .add(ctx.client, ctx.owner.clone(), action, review)?;
                Ok(json!({ "status": "pending_review", "proposal_id": id.get() }))
            }
        }
    }
}

pub(crate) enum ExportIntent {
    Run(ExportAction),
    Review(ExportAction),
}

pub(crate) fn export_intent(
    gate: &mut DocGate<'_>,
    mode: WriteMode,
    args: Value,
) -> Result<ExportIntent, ToolError> {
    let args: Args = parse_args(args)?;
    let action = validate_call(gate, &args)?;
    let Some(current_fingerprint) = action.expected_output_fingerprint.as_deref() else {
        return Ok(ExportIntent::Run(action));
    };
    match mode {
        WriteMode::ReadOnly => Err(policy::write_forbidden().into()),
        WriteMode::ReviewRequired | WriteMode::InlineReview => {
            check_supplied_fingerprint(&args, current_fingerprint)?;
            Ok(ExportIntent::Review(action))
        }
        WriteMode::AutoApply => {
            if args.expected_output_fingerprint.is_none() {
                return Err(ToolFailure::new(
                    ErrorCode::InvalidArgument,
                    "expected_output_fingerprint is required to overwrite in auto_apply mode",
                )
                .into());
            }
            check_supplied_fingerprint(&args, current_fingerprint)?;
            Ok(ExportIntent::Run(action))
        }
    }
}

fn validate_call(gate: &mut DocGate<'_>, args: &Args) -> Result<ExportAction, ToolFailure> {
    let format = ExportFormat::from_name(&args.format).ok_or_else(|| {
        ToolFailure::new(
            ErrorCode::InvalidArgument,
            format!("unsupported export format: {}", args.format),
        )
    })?;
    let theme = match args.theme {
        ExportThemeArg::Light => ExportTheme::Light,
        ExportThemeArg::Dark => ExportTheme::Dark,
    };
    if !args.standalone {
        return Err(ToolFailure::new(
            ErrorCode::InvalidArgument,
            "standalone=false is not supported: generated theme and diagram assets must be embedded",
        ));
    }
    if let Some(expected) = &args.expected_output_fingerprint {
        validate_fingerprint(expected)?;
    }

    let opened = gate.open(&args.path)?;
    let output = gate.workspace.resolve(&args.output_path)?;
    let output_real = validate_output(gate, &opened, &output, format)?;
    let existing = inspect_target(&output, &output_real)?;
    let expected_output_fingerprint = match (existing, args.overwrite) {
        (Some(current), false) => return Err(already_exists(&current)),
        (Some(current), true) => Some(current),
        (None, false) => None,
        (None, true) => {
            if args.expected_output_fingerprint.is_some() {
                return Err(output_changed(
                    "the expected output no longer exists; re-read the target before overwriting",
                ));
            }
            None
        }
    };
    Ok(ExportAction {
        path: opened.path,
        base_revision: opened.revision,
        output_path: output,
        format,
        theme,
        expected_output_fingerprint,
    })
}

fn check_supplied_fingerprint(args: &Args, current: &str) -> Result<(), ToolFailure> {
    if args
        .expected_output_fingerprint
        .as_deref()
        .is_some_and(|expected| expected != current)
    {
        return Err(output_changed(
            "the output fingerprint does not match; re-read the target before overwriting",
        ));
    }
    Ok(())
}

fn validate_fingerprint(fingerprint: &str) -> Result<(), ToolFailure> {
    if fingerprint.len() != 64
        || !fingerprint
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(ToolFailure::new(
            ErrorCode::InvalidArgument,
            "expected_output_fingerprint must be 64 lowercase hexadecimal SHA-256 characters",
        ));
    }
    Ok(())
}

/// Applies a create-new or fingerprint-bound artifact export. Review acceptance
/// enters here only after the server has checked the proposal's plan hash.
pub(crate) fn apply_export(
    gate: &mut DocGate<'_>,
    action: &ExportAction,
) -> Result<ProposalOutcome, ToolFailure> {
    ExportJob::capture(gate, action.clone())?
        .run(gate.export, None)?
        .publish(gate)
}

pub(crate) struct ExportJob {
    action: ExportAction,
    document_dir: PathBuf,
    output_real: PathBuf,
    syntax: pica_markdown::SyntaxTree,
    text: pica_buffer::Rope,
}

impl ExportJob {
    pub(crate) fn capture(
        gate: &mut DocGate<'_>,
        action: ExportAction,
    ) -> Result<Self, ToolFailure> {
        let opened = gate.open_expecting(action.path.as_str(), action.base_revision)?;
        let output_real = validate_output(gate, &opened, &action.output_path, action.format)?;
        check_target_state(
            &action.output_path,
            &output_real,
            action.expected_output_fingerprint.as_deref(),
        )?;
        let document = gate.session(opened.id)?;
        let document_dir = opened
            .path
            .parent()
            .map(|parent| gate.workspace.absolute(&parent))
            .unwrap_or_else(|| gate.workspace.root().to_path_buf());
        Ok(Self {
            action,
            document_dir,
            output_real,
            syntax: document.syntax().clone(),
            text: document.text().clone(),
        })
    }

    pub(crate) fn run(
        self,
        environment: &dyn ExportEnvironment,
        cancel: Option<&CancelToken>,
    ) -> Result<PreparedArtifact, ToolFailure> {
        check_cancelled(cancel)?;
        let action = self.action;
        let output_real = self.output_real;
        let prepared = prepare_export(
            &self.syntax,
            &self.text,
            &self.document_dir,
            action.format,
            action.theme,
        )?;
        check_cancelled(cancel)?;
        let status = environment.status();
        let runtime = require_ready(&status)?;
        check_cancelled(cancel)?;
        if let Some(parent) = output_real.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                ToolFailure::new(
                    ErrorCode::IoError,
                    format!("cannot create the export output directory: {error}"),
                )
            })?;
        }
        let staged = stage_export(
            runtime,
            &ExportRequest {
                document: prepared.document(),
                format: action.format,
                output: &output_real,
                standalone: true,
                resource_paths: prepared.resource_paths(),
                stylesheets: prepared.stylesheets(),
                embed_resources: action.format == ExportFormat::Html,
                staging_root: (action.format == ExportFormat::Pdf).then(|| prepared.root()),
                metadata: &[],
                timeout: EXPORT_TIMEOUT,
                cancel,
            },
        )?;
        let bytes = staged.byte_len()?;
        check_cancelled(cancel)?;
        Ok(PreparedArtifact {
            action,
            output_real,
            staged,
            bytes,
            pandoc_version: runtime.pandoc().version.clone(),
        })
    }
}

fn check_cancelled(cancel: Option<&CancelToken>) -> Result<(), ToolFailure> {
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(ToolFailure::new(ErrorCode::Cancelled, "task cancelled"));
    }
    Ok(())
}

pub(crate) struct PreparedArtifact {
    action: ExportAction,
    output_real: PathBuf,
    staged: StagedExport,
    bytes: u64,
    pandoc_version: String,
}

impl PreparedArtifact {
    pub(crate) fn publish_reviewed(
        self,
        gate: &mut DocGate<'_>,
        reviewed: &ProposalAction,
    ) -> Result<ProposalOutcome, ToolFailure> {
        if !matches!(reviewed, ProposalAction::Export(action) if *action == self.action) {
            return Err(ToolFailure::new(
                ErrorCode::PlanHashMismatch,
                "the artifact no longer matches the export proposal",
            ));
        }
        self.publish(gate)
    }

    pub(crate) fn overwrites(&self) -> bool {
        self.action.expected_output_fingerprint.is_some()
    }

    pub(crate) fn publish(self, gate: &mut DocGate<'_>) -> Result<ProposalOutcome, ToolFailure> {
        let Self {
            action,
            output_real,
            staged,
            bytes,
            pandoc_version,
        } = self;
        let opened = gate.open_expecting(action.path.as_str(), action.base_revision)?;
        // Pandoc has finished but nothing is visible yet. Re-resolve every path and
        // compare the exact current target before consuming the staged output.
        let publish_real = validate_output(gate, &opened, &action.output_path, action.format)?;
        check_target_state(
            &action.output_path,
            &publish_real,
            action.expected_output_fingerprint.as_deref(),
        )?;
        if publish_real != output_real {
            return Err(output_changed(
                "the output's real path changed during export; nothing was published",
            ));
        }
        if action.expected_output_fingerprint.is_some() {
            staged.publish()?;
        } else if let Err(error) = staged.publish_new() {
            if matches!(error, pica_export::ExportError::OutputExists { .. }) {
                let current =
                    inspect_target(&action.output_path, &publish_real)?.ok_or_else(|| {
                        output_changed("the output target changed during publication")
                    })?;
                return Err(already_exists(&current));
            }
            return Err(ToolFailure::from(error));
        }

        Ok(ProposalOutcome::Exported {
            path: opened.path,
            revision: opened.revision,
            output_path: action.output_path.clone(),
            format: action.format,
            theme: action.theme,
            pandoc_version,
            bytes,
        })
    }
}

fn validate_output(
    gate: &DocGate<'_>,
    opened: &Opened,
    output: &WorkspacePath,
    format: ExportFormat,
) -> Result<PathBuf, ToolFailure> {
    if output == &opened.path {
        return Err(ToolFailure::new(
            ErrorCode::InvalidArgument,
            "the export output cannot overwrite its source document",
        ));
    }
    if has_git_component(Path::new(output.as_str())) {
        return Err(ToolFailure::new(
            ErrorCode::InvalidPath,
            "export outputs cannot be written inside .git",
        ));
    }
    let extension = Path::new(output.as_str())
        .extension()
        .and_then(|extension| extension.to_str())
        .and_then(ExportFormat::from_extension);
    if extension != Some(format) {
        return Err(ToolFailure::new(
            ErrorCode::InvalidArgument,
            format!(
                "output_path must have the .{} extension for {}",
                format.default_extension(),
                format.as_pandoc_writer()
            ),
        ));
    }
    let real = gate.workspace.sandboxed_real_path(output)?;
    if real
        .strip_prefix(gate.workspace.root())
        .is_ok_and(has_git_component)
    {
        return Err(ToolFailure::new(
            ErrorCode::InvalidPath,
            "export outputs cannot resolve inside .git",
        ));
    }
    if let Some(id) = gate.workspace.find_open(output) {
        if id == opened.id {
            return Err(ToolFailure::new(
                ErrorCode::InvalidArgument,
                "the export output aliases its source document",
            ));
        }
        return Err(ToolFailure::new(
            ErrorCode::DocumentOpen,
            format!("the export output aliases an open document: {output}"),
        ));
    }
    Ok(real)
}

fn has_git_component(path: &Path) -> bool {
    path.components()
        .any(|component| component.as_os_str() == ".git")
}

fn check_target_state(
    output: &WorkspacePath,
    real: &Path,
    expected: Option<&str>,
) -> Result<(), ToolFailure> {
    let current = inspect_target(output, real)?;
    match (expected, current) {
        (None, None) => Ok(()),
        (None, Some(current)) => Err(already_exists(&current)),
        (Some(_), None) => Err(output_changed(
            "the expected output disappeared during export; nothing was published",
        )),
        (Some(expected), Some(current)) if expected == current => Ok(()),
        (Some(_), Some(_)) => Err(output_changed(
            "the output changed during export; nothing was published",
        )),
    }
}

/// Returns the current fingerprint for an existing regular artifact. Existing
/// Markdown and non-file targets are never valid export overwrites.
fn inspect_target(output: &WorkspacePath, real: &Path) -> Result<Option<String>, ToolFailure> {
    let metadata = match std::fs::metadata(real) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(ToolFailure::new(
                ErrorCode::IoError,
                format!("cannot inspect the export output: {error}"),
            ));
        }
    };
    if !metadata.is_file() {
        return Err(ToolFailure::new(
            ErrorCode::InvalidPath,
            "output_path is not a regular file",
        ));
    }
    let real_is_markdown = real
        .extension()
        .and_then(|extension| extension.to_str())
        .and_then(ExportFormat::from_extension)
        == Some(ExportFormat::Markdown);
    if output.is_markdown() || real_is_markdown {
        return Err(ToolFailure::new(
            ErrorCode::AlreadyExists,
            "refusing to overwrite an existing Markdown document",
        ));
    }
    fingerprint_file(real).map(Some)
}

fn fingerprint_file(path: &Path) -> Result<String, ToolFailure> {
    let mut file = File::open(path).map_err(|error| {
        ToolFailure::new(
            ErrorCode::IoError,
            format!("cannot read the export output fingerprint: {error}"),
        )
    })?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|error| {
            ToolFailure::new(
                ErrorCode::IoError,
                format!("cannot read the export output fingerprint: {error}"),
            )
        })?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn already_exists(current_fingerprint: &str) -> ToolFailure {
    ToolFailure::new(
        ErrorCode::AlreadyExists,
        "the export output already exists; pass overwrite=true and verify its fingerprint",
    )
    .with("current_output_fingerprint", current_fingerprint)
}

fn output_changed(message: &'static str) -> ToolFailure {
    ToolFailure::new(ErrorCode::DiskConflict, message)
}
