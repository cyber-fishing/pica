//! Agent skill injection, capability discovery, ephemeral CoW mock test suite,
//! and Copy-on-Write branch operations (`pica op ...`).

use std::path::PathBuf;

use clap::{Args, Subcommand, ValueEnum};

use super::ControlConnArgs;

/// Arguments of `pica op`.
#[derive(Debug, Args)]
pub struct OpArgs {
    /// Operator / Agent integration action to run.
    #[command(subcommand)]
    pub action: OpAction,
}

/// Built-in mock test suite filter for `pica op test` / `pica op mock`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum OpTestSuite {
    /// Run every built-in skill, CoW isolation, merge, conflict, and unified review test.
    #[default]
    All,
    /// Verify the emitted `SKILL.md` contract against the live command registry.
    Skill,
    /// Verify Copy-on-Write branch isolation (zero disk or live buffer mutation).
    Cow,
    /// Verify multi-agent 3-way / N-branch merge and conflict resolution.
    Merge,
    /// Verify unified single-surface inline review routing (no split queue).
    Review,
}

/// Arguments of `pica skill` (and `pica op skill`).
#[derive(Clone, Debug, Default, Args)]
pub struct SkillArgs {
    /// Emit structured JSON instead of raw Markdown (includes exact version & schema fingerprint).
    #[arg(long)]
    pub json: bool,
    /// Optional target directory to write `SKILL.md` into (e.g. `.claude/skills/pica`).
    #[arg(long, value_name = "DIR")]
    pub install: Option<PathBuf>,
    /// Preview the install target and content metadata without writing files.
    #[arg(long)]
    pub dry_run: bool,
    /// Assert this CLI matches the expected Pica version (e.g. `1.0.4` or `v1.0.4`);
    /// exits non-zero when a cached skill is bound to a different version.
    #[arg(long, value_name = "VERSION")]
    pub expect_version: Option<String>,
}

/// Subcommands under `pica op`.
#[derive(Debug, Subcommand)]
pub enum OpAction {
    /// Emit or install the canonical version-pinned `SKILL.md` for AI Agents
    /// (same source of truth as `pica skill` and `pica --skill`).
    Skill(SkillArgs),
    /// Emit the live machine-readable capability & CoW schema manifest.
    Capabilities {
        /// Emit formatted JSON (default when piped; pass explicitly for guaranteed JSON).
        #[arg(long)]
        json: bool,
    },
    /// Run the built-in ephemeral CoW mock test suite (or a custom JSON scenario)
    /// without ever mutating real user files on disk.
    #[command(visible_alias = "mock")]
    Test {
        /// Which built-in verification suite to execute (ignored when `--scenario` is set).
        #[arg(long, value_enum, default_value_t = OpTestSuite::All)]
        suite: OpTestSuite,
        /// Optional JSON scenario file path (or `-` to read scenario JSON from stdin).
        #[arg(long, value_name = "FILE")]
        scenario: Option<PathBuf>,
        /// Emit structured JSON test results.
        #[arg(long)]
        json: bool,
    },
    /// Inspect, open, merge, or discard live Agent Copy-on-Write branches.
    Cow {
        /// Live control-plane connection options.
        #[command(flatten)]
        conn: ControlConnArgs,
        /// CoW branch action.
        #[command(subcommand)]
        action: OpCowAction,
    },
}

/// Live Copy-on-Write branch subcommands (`pica op cow ...`).
#[derive(Debug, Subcommand)]
pub enum OpCowAction {
    /// List active Agent CoW branches and preview 3-way merge conflicts.
    Status,
    /// Open or reuse an isolated CoW branch for this Agent.
    Begin {
        /// Optional human-readable label for the branch.
        #[arg(long)]
        label: Option<String>,
        /// Always open a fresh branch even if this client already has one.
        #[arg(long)]
        new_branch: bool,
    },
    /// 3-way / N-branch merge one or all CoW branches into unified inline review.
    Merge {
        /// Specific branch ID to merge (omit to merge all active branches).
        #[arg(long)]
        branch_id: Option<u64>,
        /// Preview merge outcome and conflicts without mutating documents.
        #[arg(long)]
        dry_run: bool,
    },
    /// Discard one or all CoW branches without modifying live buffers or disk.
    Discard {
        /// Specific branch ID to discard (omit to discard caller's active branch).
        #[arg(long)]
        branch_id: Option<u64>,
    },
}
