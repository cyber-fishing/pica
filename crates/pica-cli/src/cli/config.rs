//! Plugins, style, AI prompts, artifacts, and glossary vault CLI grammar.

use std::path::PathBuf;

use clap::{Args, Subcommand};

use super::{ControlConnArgs, positive};

/// Shared global settings/output/dry-run/IPC flags (`pica plugins`, `pica style`).
#[derive(Clone, Debug, Args)]
pub struct SettingsCommandArgs {
    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,
    /// Preview resulting changes without persisting `settings.toml` or notifying desktop.
    #[arg(long, global = true)]
    pub dry_run: bool,
    /// Override the user config directory containing `settings.toml` (defaults to `PICA_CONFIG_DIR` or platform config dir).
    #[arg(long, global = true, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,
    /// Override the Unix IPC socket directory for live desktop notification.
    #[arg(long, global = true, value_name = "DIR", hide = true)]
    pub ipc_dir: Option<PathBuf>,
}

/// Shared `--workspace` and `--json` flags for glossary subcommands.
#[derive(Clone, Debug, Args)]
pub struct WorkspaceJsonArgs {
    /// Workspace directory containing `.pica-glossary/` (default: current directory).
    #[arg(long, value_name = "DIR", default_value = ".")]
    pub workspace: PathBuf,
    /// Emit machine-readable JSON.
    #[arg(long)]
    pub json: bool,
}

/// Arguments of `pica plugins`.
#[derive(Debug, Args)]
pub struct PluginsArgs {
    /// Shared JSON, dry-run, config directory, and IPC flags.
    #[command(flatten)]
    pub settings: SettingsCommandArgs,
    /// Plugin action to run.
    #[command(subcommand)]
    pub action: PluginsAction,
}

/// Plugin management subcommands (`pica plugins ...`).
#[derive(Debug, Subcommand)]
pub enum PluginsAction {
    /// List official built-in plugins, Layer 0 TOML packs, and Layer 1 sandbox plugins.
    List {
        /// Optional workspace directory to also scan `.pica-packs/`.
        #[arg(long, value_name = "DIR")]
        workspace: Option<PathBuf>,
    },
    /// Enable a plugin or Layer 0 pack in `settings.toml`.
    Enable {
        /// Stable plugin or pack identifier.
        #[arg(value_name = "ID")]
        id: String,
    },
    /// Disable a plugin or Layer 0 pack in `settings.toml`.
    Disable {
        /// Stable plugin or pack identifier.
        #[arg(value_name = "ID")]
        id: String,
    },
    /// Inspect manifest integrity, runtime availability, permissions, contributions, and circuit-breaker health.
    Doctor {
        /// Optional workspace directory to also scan `.pica-packs/` and `.pica-plugins/`.
        #[arg(long, value_name = "DIR")]
        workspace: Option<PathBuf>,
    },
}

/// Arguments of `pica style`.
#[derive(Debug, Args)]
pub struct StyleArgs {
    /// Shared JSON, dry-run, config directory, and IPC flags.
    #[command(flatten)]
    pub settings: SettingsCommandArgs,
    /// Style action to run.
    #[command(subcommand)]
    pub action: StyleAction,
}

/// Declarative style & typography subcommands (`pica style ...`).
#[derive(Debug, Subcommand)]
pub enum StyleAction {
    /// Inspect the active accent palette, font families, and `[styles.*]` overrides.
    Get {
        /// Emit a portable `[styles]` TOML snippet instead of summary text/JSON.
        #[arg(long)]
        toml: bool,
    },
    /// List all curated built-in non-green style presets.
    Presets,
    /// Apply one curated style preset (`default`, `technical`, `academic`, `warm-reading`, `focus-contrast`).
    Preset {
        /// Preset name.
        #[arg(value_name = "NAME")]
        name: String,
    },
    /// Set a single style or typography field (`accent`, `theme`, `typography.<field>`, or `<target>.<property>`).
    Set {
        /// Dotted field path (e.g. `accent`, `strong.color`, `h1.border_left`, `typography.font_family`).
        #[arg(value_name = "KEY")]
        key: String,
        /// Value to assign (pass `default` or `none` to reset an optional override).
        #[arg(value_name = "VALUE")]
        value: String,
    },
    /// Reset one syntax target (e.g. `strong`, `h1`) or all styles & custom fonts back to defaults.
    Reset {
        /// Optional syntax target to reset (omit to reset all styles and accent).
        #[arg(value_name = "TARGET")]
        target: Option<String>,
    },
}

/// Arguments of `pica prompt`.
#[derive(Debug, Args)]
pub struct PromptArgs {
    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,
    /// Override the user config directory containing `settings.toml` (defaults to `PICA_CONFIG_DIR` or platform config dir).
    #[arg(long, global = true, value_name = "DIR", hide = true)]
    pub config_dir: Option<PathBuf>,
    /// Prompt template action to run.
    #[command(subcommand)]
    pub action: PromptAction,
}

/// Subcommands under `pica prompt`.
#[derive(Debug, Subcommand)]
pub enum PromptAction {
    /// List all configured AI publish templates with ID, name, description, and target path pattern.
    List,
    /// Output a template's full prompt plus an active Pica enhanced-syntax cheat-sheet.
    Show {
        /// Template slug ID (e.g. `daily-brief`, `tech-research`, `paper-reading`, `meeting-notes`).
        #[arg(value_name = "TEMPLATE")]
        template: String,
        /// Optional workspace directory to inspect active workspace conventions (such as `.pica-glossary.md`).
        #[arg(long, value_name = "DIR")]
        workspace: Option<PathBuf>,
    },
}

/// Arguments of `pica artifact`.
#[derive(Debug, Args)]
pub struct ArtifactArgs {
    /// Shared workspace, write-policy, live/headless, and JSON output flags.
    #[command(flatten)]
    pub conn: ControlConnArgs,
    /// Override the user config directory containing `settings.toml` (defaults to `PICA_CONFIG_DIR` or platform config dir).
    #[arg(long, global = true, value_name = "DIR", hide = true)]
    pub config_dir: Option<PathBuf>,
    /// Artifact action to run.
    #[command(subcommand)]
    pub action: ArtifactAction,
}

/// Subcommands under `pica artifact`.
#[derive(Debug, Subcommand)]
pub enum ArtifactAction {
    /// Validate a Markdown report against a template and publish (or version-update) it into the workspace.
    Publish {
        /// Optional Markdown file to publish (reads from stdin when omitted or `-`).
        #[arg(value_name = "FILE")]
        file: Option<PathBuf>,
        /// Explicitly read Markdown content from standard input.
        #[arg(long)]
        stdin: bool,
        /// Template slug ID configured in Pica Settings (see `pica prompt list`).
        #[arg(long, value_name = "TEMPLATE")]
        template: String,
        /// Optional title override (defaults to frontmatter `title`, first H1, or artifact ID).
        #[arg(long, value_name = "TITLE")]
        title: Option<String>,
        /// Stable artifact ID; publishing again with the same `--id` creates a new tracked revision.
        #[arg(long, value_name = "ARTIFACT_ID")]
        id: Option<String>,
        /// Open the published Markdown note in the running Pica desktop window with a subtle top toast.
        #[arg(long)]
        open: bool,
        /// Validate and preview target path / diff without writing any files or ledger entries.
        #[arg(long)]
        dry_run: bool,
    },
    /// List published artifacts tracked in the workspace ledger with version numbers and paths.
    List,
    /// Open a published artifact by ID in the running Pica desktop window.
    Open {
        /// Artifact ID from `pica artifact list`.
        #[arg(value_name = "ARTIFACT_ID")]
        id: String,
    },
    /// Show the unified text diff between the latest version and the previous version of an artifact.
    Diff {
        /// Artifact ID from `pica artifact list`.
        #[arg(value_name = "ARTIFACT_ID")]
        id: String,
    },
}

/// Arguments of `pica glossary`.
#[derive(Debug, Args)]
pub struct GlossaryArgs {
    /// What to do with the glossary vault.
    #[command(subcommand)]
    pub action: GlossaryAction,
}

/// Subcommands under `pica glossary`.
#[derive(Debug, Subcommand)]
pub enum GlossaryAction {
    /// List glossary terms from `.pica-glossary/`, `.pica-glossary.md`, and optional global vault.
    List(GlossaryListArgs),
    /// Search glossary terms across canonical names, aliases, tags, summaries, and personal notes.
    Search(GlossarySearchArgs),
    /// Look up one glossary term by canonical name or alias (returns `mastered` status & full note).
    Lookup(GlossaryLookupArgs),
    /// Create or update a term note inside `<workspace>/.pica-glossary/<slug>.md`.
    Add(GlossaryAddArgs),
    /// Check all `[[term:...]]` references in a Markdown file against document & vault definitions.
    Check(GlossaryCheckArgs),
}

/// Arguments of `pica glossary list`.
#[derive(Debug, Args)]
pub struct GlossaryListArgs {
    /// Shared `--workspace` and `--json` flags.
    #[command(flatten)]
    pub common: WorkspaceJsonArgs,
    /// Filter to terms carrying this tag.
    #[arg(long, value_name = "TAG")]
    pub tag: Option<String>,
    /// Show only terms marked as mastered.
    #[arg(long)]
    pub mastered: bool,
    /// Show only terms not yet mastered.
    #[arg(long)]
    pub unmastered: bool,
    /// Sort by most recently added/updated first.
    #[arg(long)]
    pub recent: bool,
    /// Maximum number of entries to return.
    #[arg(long, value_name = "N", value_parser = positive)]
    pub limit: Option<usize>,
}

/// Arguments of `pica glossary search`.
#[derive(Debug, Args)]
pub struct GlossarySearchArgs {
    /// Search keyword (matches canonical term, aliases, tags, summary, and notes).
    #[arg(value_name = "QUERY")]
    pub query: String,
    /// Shared `--workspace` and `--json` flags.
    #[command(flatten)]
    pub common: WorkspaceJsonArgs,
    /// Maximum number of results to return.
    #[arg(long, value_name = "N", value_parser = positive)]
    pub limit: Option<usize>,
}

/// Arguments of `pica glossary lookup`.
#[derive(Debug, Args)]
pub struct GlossaryLookupArgs {
    /// Canonical term name or alias to look up.
    #[arg(value_name = "TERM")]
    pub term: String,
    /// Shared `--workspace` and `--json` flags.
    #[command(flatten)]
    pub common: WorkspaceJsonArgs,
}

/// Arguments of `pica glossary add`.
#[derive(Debug, Args)]
pub struct GlossaryAddArgs {
    /// Canonical term name.
    #[arg(long, value_name = "TERM")]
    pub term: String,
    /// Concise one-sentence definition.
    #[arg(long, value_name = "SUMMARY")]
    pub summary: String,
    /// Shared `--workspace` and `--json` flags.
    #[command(flatten)]
    pub common: WorkspaceJsonArgs,
    /// Comma-separated (or repeatable) aliases/abbreviations (e.g. `--aliases "KV Cache,键值缓存"`).
    #[arg(long, value_name = "A,B")]
    pub aliases: Vec<String>,
    /// Comma-separated (or repeatable) category tags (e.g. `--tags "llm,inference"`).
    #[arg(long, value_name = "T1,T2")]
    pub tags: Vec<String>,
    /// Workspace-relative source note path(s) where this term appeared (repeatable).
    #[arg(long, value_name = "PATH")]
    pub source: Vec<String>,
    /// Detailed Markdown study notes / examples for the file body.
    #[arg(long, value_name = "TEXT")]
    pub body: Option<String>,
    /// Mark this term as already mastered.
    #[arg(long)]
    pub mastered: bool,
    /// Preview the generated Markdown file and target path without writing to disk.
    #[arg(long)]
    pub dry_run: bool,
}

/// Arguments of `pica glossary check`.
#[derive(Debug, Args)]
pub struct GlossaryCheckArgs {
    /// Markdown file to validate.
    #[arg(value_name = "FILE")]
    pub file: PathBuf,
    /// Shared `--workspace` and `--json` flags.
    #[command(flatten)]
    pub common: WorkspaceJsonArgs,
}

/// Target built-in host subgraph selector for `pica state-graph mermaid`.
#[cfg(feature = "dev-tools")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum StateGraphTarget {
    /// All six canonical host subgraphs (`G1`–`G6`).
    #[default]
    All,
    /// `G1`: Window session mode & active primary surface.
    G1,
    /// `G2`: Overlay stack z-order & focus arbitration.
    G2,
    /// `G3`: Editor micro-interactions (IME, pointer selection, drag, table).
    G3,
    /// `G4`: Document persistence, crash recovery, conflict & staged open.
    G4,
    /// `G5`: Agent collaboration, write modes, inline review & collision expiry.
    G5,
    /// `G6`: Plugin dormant/approval/execution/circuit-breaker lifecycle.
    G6,
}

/// Arguments of `pica state-graph`.
#[cfg(feature = "dev-tools")]
#[derive(Debug, Args)]
pub struct StateGraphArgs {
    /// State-graph diagnostic action to run.
    #[command(subcommand)]
    pub action: StateGraphAction,
}

/// State-graph verification, Mermaid export, plugin linting, and live trace subcommands.
#[cfg(feature = "dev-tools")]
#[derive(Debug, Subcommand)]
pub enum StateGraphAction {
    /// Verify Tarjan strong connectivity (`SCC == 1`) and `S1`–`S8` store policies on all host subgraphs (`G1`–`G6`).
    Verify {
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Export zero-drift Mermaid `flowchart TD` diagrams from the compiled `G1`–`G6` specs or a plugin manifest.
    Mermaid {
        /// Built-in host subgraph to render (`all`, `g1`..`g6`). Ignored when `--plugin` is set.
        #[arg(long, value_enum, default_value_t = StateGraphTarget::All)]
        graph: StateGraphTarget,
        /// Optional path to a third-party plugin directory or `plugin.toml` to render instead of host specs.
        #[arg(long, value_name = "PATH")]
        plugin: Option<PathBuf>,
    },
    /// Offline-verify a third-party plugin's `plugin.toml` `[state_graph]` (Tarjan `SCC == 1`, permissions, slots, approval gates).
    VerifyPlugin {
        /// Path to a plugin directory containing `plugin.toml`, or directly to a `plugin.toml` file.
        #[arg(value_name = "PATH")]
        path: PathBuf,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
        /// Also print the validated Mermaid `flowchart TD` diagram (human text mode).
        #[arg(long)]
        mermaid: bool,
    },
    /// Query the running Pica desktop for live `G1`–`G6` active nodes and recent transition traces.
    Live {
        /// Workspace directory hint (default: current directory).
        #[arg(long, value_name = "DIR", default_value = ".")]
        workspace: PathBuf,
        /// Override the Unix IPC socket directory (for tests/isolated profiles).
        #[arg(long, value_name = "DIR", hide = true)]
        ipc_dir: Option<PathBuf>,
        /// Maximum trace lines printed per group (`window_g1_g2_g3`, `workspace_g4_g5`, `plugin_g6`).
        #[arg(long, default_value_t = 12, value_parser = positive)]
        tail: usize,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Export the canonical UI Action Matrix (`docs/ui-action-matrix.zh-CN.md`) from `pica-workbench::ui_mirror`.
    UiMatrix {
        /// Optional output path to write the Markdown table (prints to stdout when omitted).
        #[arg(long, value_name = "PATH")]
        write: Option<PathBuf>,
    },
}
