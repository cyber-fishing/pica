//! Risk-first file classification and deterministic review queue sorting.
//!
//! Surfaces high-impact edits (agent instruction files, workspace/plugin
//! configuration, prompt templates, and automation scripts) at the top of
//! multi-file review queues so reviewers inspect sensitive changes first.

use std::cmp::Ordering;

/// Risk tier assigned to a workspace-relative path during review.
///
/// Ordered from lowest (`Normal`) to highest (`High`) so descending sorts place
/// the highest-risk files first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RiskLevel {
    /// Ordinary notes and regular workspace documents.
    #[default]
    Normal = 0,
    /// Prompt/system templates and secondary workspace configuration files.
    Medium = 1,
    /// Agent instruction files, core workspace/plugin configuration, and executable scripts.
    High = 2,
}

impl RiskLevel {
    /// Stable lowercase identifier for serialization, badges, and logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    /// Numeric priority rank (`0` = Normal, `1` = Medium, `2` = High).
    #[must_use]
    pub const fn rank(self) -> u8 {
        self as u8
    }

    /// Returns `true` when the item deserves an elevated risk badge (`High` or `Medium`).
    #[must_use]
    pub const fn is_elevated(self) -> bool {
        !matches!(self, Self::Normal)
    }
}

/// Structured reason explaining why a workspace path received its [`RiskLevel`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RiskReason {
    /// Agent instruction or rule file (`CLAUDE.md`, `AGENTS.md`, `GEMINI.md`, `.cursorrules`, etc.).
    AgentInstructions,
    /// Workspace, plugin, syntax, sync, or build configuration (`settings.toml`, `.pica-syntax.toml`,
    /// `.pica-sync.toml`, `.picaignore`, `.pica-packs/*`, `plugin.toml`, `action.toml`, `Cargo.toml`, etc.).
    WorkspaceConfig,
    /// AI prompt or system-prompt template file (`prompts/*`, `templates/*`, `*prompt*.md`, etc.).
    PromptTemplate,
    /// Automation script or CI workflow (`scripts/*`, `.github/*`, `*.sh`, `*.py`, `*.ps1`, etc.).
    AutomationScript,
    /// Ordinary note or standard workspace document.
    #[default]
    StandardDocument,
}

impl RiskReason {
    /// Stable snake_case identifier for badges, telemetry, and serialization.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AgentInstructions => "agent_instructions",
            Self::WorkspaceConfig => "workspace_config",
            Self::PromptTemplate => "prompt_template",
            Self::AutomationScript => "automation_script",
            Self::StandardDocument => "standard_document",
        }
    }

    /// Short English badge label describing the risk category.
    #[must_use]
    pub const fn label_en(self) -> &'static str {
        match self {
            Self::AgentInstructions => "Agent instructions",
            Self::WorkspaceConfig => "Workspace config",
            Self::PromptTemplate => "Prompt template",
            Self::AutomationScript => "Automation script",
            Self::StandardDocument => "Document",
        }
    }

    /// Short Simplified Chinese badge label describing the risk category.
    #[must_use]
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::AgentInstructions => "Agent 指令",
            Self::WorkspaceConfig => "工作区配置",
            Self::PromptTemplate => "提示词模板",
            Self::AutomationScript => "自动化脚本",
            Self::StandardDocument => "普通文档",
        }
    }
}

/// Risk classification result for one path or multi-file change set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct RiskAssessment {
    /// Overall severity tier (`High`, `Medium`, or `Normal`).
    pub level: RiskLevel,
    /// Structured reason for the assigned risk tier.
    pub reason: RiskReason,
}

impl RiskAssessment {
    /// Creates an explicit [`RiskAssessment`].
    #[must_use]
    pub const fn new(level: RiskLevel, reason: RiskReason) -> Self {
        Self { level, reason }
    }

    /// Returns the higher-priority assessment between `self` and `other`.
    ///
    /// When both assessments share the same [`RiskLevel`], `AgentInstructions` >
    /// `AutomationScript` > `WorkspaceConfig` > `PromptTemplate` > `StandardDocument`.
    #[must_use]
    pub const fn max_risk(self, other: Self) -> Self {
        if other.level.rank() > self.level.rank() {
            return other;
        }
        if other.level.rank() < self.level.rank() {
            return self;
        }
        if reason_priority(other.reason) > reason_priority(self.reason) {
            other
        } else {
            self
        }
    }
}

const fn reason_priority(reason: RiskReason) -> u8 {
    match reason {
        RiskReason::StandardDocument => 0,
        RiskReason::PromptTemplate => 1,
        RiskReason::WorkspaceConfig => 2,
        RiskReason::AutomationScript => 3,
        RiskReason::AgentInstructions => 4,
    }
}

/// Normalizes a workspace-relative path for deterministic classification and sorting.
///
/// Converts backslashes to `/`, strips leading `./` or `/`, and collapses empty segments.
#[must_use]
pub fn normalize_workspace_path(raw: &str) -> String {
    let trimmed = raw.trim().replace('\\', "/");
    let mut parts = Vec::new();
    for segment in trimmed.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        parts.push(segment);
    }
    parts.join("/")
}

/// Classifies a single workspace-relative path into [`RiskAssessment`].
#[must_use]
pub fn classify_path(path: &str) -> RiskAssessment {
    let normalized = normalize_workspace_path(path);
    if normalized.is_empty() {
        return RiskAssessment::new(RiskLevel::Normal, RiskReason::StandardDocument);
    }
    let segments: Vec<&str> = normalized.split('/').collect();
    let file_name = segments.last().copied().unwrap_or("");
    let file_lower = file_name.to_ascii_lowercase();

    // 1. Agent instruction / behavioral rule files (highest priority, checked before `.github/*`).
    if is_agent_instruction_path(&segments, &file_lower) {
        return RiskAssessment::new(RiskLevel::High, RiskReason::AgentInstructions);
    }

    // 2. High-impact workspace / plugin / syntax / build configuration files.
    if is_high_risk_workspace_config(&segments, &file_lower) {
        return RiskAssessment::new(RiskLevel::High, RiskReason::WorkspaceConfig);
    }

    // 3. Automation scripts and CI workflows.
    if is_automation_script_path(&segments, &file_lower) {
        return RiskAssessment::new(RiskLevel::High, RiskReason::AutomationScript);
    }

    // 4. Prompt / system templates (Medium risk).
    if is_prompt_template_path(&segments, &file_lower) {
        return RiskAssessment::new(RiskLevel::Medium, RiskReason::PromptTemplate);
    }

    // 5. Secondary workspace/project config files (Medium risk).
    if is_medium_risk_workspace_config(&segments, &file_lower) {
        return RiskAssessment::new(RiskLevel::Medium, RiskReason::WorkspaceConfig);
    }

    RiskAssessment::new(RiskLevel::Normal, RiskReason::StandardDocument)
}

/// Classifies a set of workspace-relative paths, returning the highest risk across the set.
#[must_use]
pub fn classify_paths<S: AsRef<str>>(paths: &[S]) -> RiskAssessment {
    let mut best = RiskAssessment::new(RiskLevel::Normal, RiskReason::StandardDocument);
    for path in paths {
        best = best.max_risk(classify_path(path.as_ref()));
    }
    best
}

fn is_agent_instruction_path(segments: &[&str], file_lower: &str) -> bool {
    if matches!(
        file_lower,
        "claude.md"
            | "agents.md"
            | "gemini.md"
            | ".cursorrules"
            | ".clinerules"
            | ".windsurfrules"
            | "copilot-instructions.md"
    ) {
        return true;
    }
    // `.cursor/rules/*`, `.claude/instructions/*`, `.claude/commands/*`
    if has_consecutive_dirs(segments, ".cursor", "rules") {
        return true;
    }
    if has_dir(segments, ".claude") && file_lower.ends_with(".md") {
        return true;
    }
    false
}

fn is_high_risk_workspace_config(segments: &[&str], file_lower: &str) -> bool {
    if matches!(
        file_lower,
        "settings.toml"
            | ".pica-syntax.toml"
            | ".pica-sync.toml"
            | ".pica-site.toml"
            | ".pica-publish.toml"
            | ".pica-lint.toml"
            | ".picaignore"
            | "plugin.toml"
            | "pica-pack.toml"
            | "action.toml"
            | "cargo.toml"
            | ".mcp.json"
            | "mcp.json"
    ) {
        return true;
    }
    if file_lower.ends_with(".pica-pack.toml") {
        return true;
    }
    if has_dir(segments, ".pica-packs") {
        return true;
    }
    if has_dir(segments, ".claude") && file_lower.ends_with(".json") {
        return true;
    }
    false
}

fn is_automation_script_path(segments: &[&str], file_lower: &str) -> bool {
    if has_dir(segments, "scripts")
        || has_dir(segments, ".github")
        || has_dir(segments, ".githooks")
        || has_dir(segments, ".husky")
    {
        return true;
    }
    if matches!(file_lower, "makefile" | "justfile") {
        return true;
    }
    has_any_extension(
        file_lower,
        &[
            ".sh", ".bash", ".zsh", ".fish", ".py", ".ps1", ".psm1", ".bat", ".cmd",
        ],
    )
}

fn is_prompt_template_path(segments: &[&str], file_lower: &str) -> bool {
    if has_dir(segments, "prompts")
        || has_dir(segments, ".pica-prompts")
        || has_dir(segments, "prompt-templates")
        || has_dir(segments, "prompt_templates")
        || has_dir(segments, "system-prompts")
    {
        return true;
    }
    if file_lower == "skill.md" || file_lower.ends_with(".prompt") {
        return true;
    }
    let stem = file_lower
        .rsplit_once('.')
        .map_or(file_lower, |(stem, _)| stem);
    let has_prompt_token = stem
        .split(['-', '_', '.', ' '])
        .any(|token| matches!(token, "prompt" | "prompts"));
    if has_prompt_token {
        return true;
    }
    if has_dir(segments, "templates")
        && has_any_extension(
            file_lower,
            &[".md", ".txt", ".prompt", ".hbs", ".jinja", ".j2"],
        )
    {
        return true;
    }
    false
}

fn is_medium_risk_workspace_config(segments: &[&str], file_lower: &str) -> bool {
    if matches!(
        file_lower,
        ".gitignore"
            | ".editorconfig"
            | "package.json"
            | "pyproject.toml"
            | "tsconfig.json"
            | "dockerfile"
            | "docker-compose.yml"
            | "docker-compose.yaml"
    ) {
        return true;
    }
    if file_lower == ".env" || file_lower.starts_with(".env.") {
        return true;
    }
    // Any other top-level or hidden `.pica-*` config TOML.
    if file_lower.starts_with(".pica-") && file_lower.ends_with(".toml") {
        return true;
    }
    // Top-level `.toml` config files outside docs/notes.
    if segments.len() == 1 && file_lower.ends_with(".toml") {
        return true;
    }
    false
}

fn has_dir(segments: &[&str], target: &str) -> bool {
    // Only directory segments (everything except the final filename).
    segments.len() > 1
        && segments[..segments.len() - 1]
            .iter()
            .any(|seg| seg.eq_ignore_ascii_case(target))
}

fn has_consecutive_dirs(segments: &[&str], first: &str, second: &str) -> bool {
    if segments.len() < 3 {
        return false;
    }
    segments[..segments.len() - 1]
        .windows(2)
        .any(|pair| pair[0].eq_ignore_ascii_case(first) && pair[1].eq_ignore_ascii_case(second))
}

fn has_any_extension(file_lower: &str, exts: &[&str]) -> bool {
    exts.iter().any(|ext| file_lower.ends_with(ext))
}

/// Borrowed sort key for generic review queue ordering via [`sort_review_queue_by`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReviewSortKey<'a> {
    /// Risk tier (sorted descending: `High` -> `Medium` -> `Normal`).
    pub risk: RiskLevel,
    /// Whether this item still needs a review decision (`true` sorts ahead of `false`).
    pub is_pending: bool,
    /// Normalized workspace-relative path (sorted ascending for deterministic order).
    pub doc_path: &'a str,
    /// Last updated timestamp in milliseconds since epoch (newer first on same path).
    pub updated_at_ms: u64,
    /// Stable secondary key (ascending tie-breaker).
    pub key: &'a str,
}

/// Canonical review queue entry pairing a workspace path with its risk assessment
/// and pending status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewQueueItem {
    /// Unique identifier for this queue item (e.g. doc path or `"proposal:42"`).
    pub key: String,
    /// Normalized workspace-relative document path.
    pub doc_path: String,
    /// Risk classification computed for the affected file(s).
    pub risk: RiskAssessment,
    /// `true` when the item is still pending review (including invalidated verdicts).
    pub is_pending: bool,
    /// Creation or last-update epoch timestamp in milliseconds.
    pub updated_at_ms: u64,
}

impl ReviewQueueItem {
    /// Builds a [`ReviewQueueItem`] for a single workspace-relative path.
    #[must_use]
    pub fn from_path(
        key: impl Into<String>,
        doc_path: impl AsRef<str>,
        is_pending: bool,
        updated_at_ms: u64,
    ) -> Self {
        let normalized = normalize_workspace_path(doc_path.as_ref());
        let risk = classify_path(&normalized);
        Self {
            key: key.into(),
            doc_path: normalized,
            risk,
            is_pending,
            updated_at_ms,
        }
    }

    /// Builds a [`ReviewQueueItem`] spanning multiple paths (e.g. a batch or rename
    /// proposal), pinning its risk to the highest-risk path in `paths`.
    #[must_use]
    pub fn from_paths<S: AsRef<str>>(
        key: impl Into<String>,
        paths: &[S],
        is_pending: bool,
        updated_at_ms: u64,
    ) -> Self {
        let primary = paths
            .first()
            .map(|p| normalize_workspace_path(p.as_ref()))
            .unwrap_or_default();
        let risk = classify_paths(paths);
        Self {
            key: key.into(),
            doc_path: primary,
            risk,
            is_pending,
            updated_at_ms,
        }
    }

    /// Extracts the deterministic [`ReviewSortKey`] for this item.
    #[must_use]
    pub fn sort_key(&self) -> ReviewSortKey<'_> {
        ReviewSortKey {
            risk: self.risk.level,
            is_pending: self.is_pending,
            doc_path: &self.doc_path,
            updated_at_ms: self.updated_at_ms,
            key: &self.key,
        }
    }
}

/// Compares two [`ReviewSortKey`] values in risk-first review queue order:
/// 1. [`RiskLevel`] descending (`High` -> `Medium` -> `Normal`)
/// 2. `is_pending` descending (`true` before `false`)
/// 3. `doc_path` ascending (deterministic lexicographical workspace path order)
/// 4. `updated_at_ms` descending (most recently touched first on identical path)
/// 5. `key` ascending (final deterministic tie-breaker)
#[must_use]
pub fn compare_review_sort_keys(left: &ReviewSortKey<'_>, right: &ReviewSortKey<'_>) -> Ordering {
    right
        .risk
        .cmp(&left.risk)
        .then_with(|| right.is_pending.cmp(&left.is_pending))
        .then_with(|| left.doc_path.cmp(right.doc_path))
        .then_with(|| right.updated_at_ms.cmp(&left.updated_at_ms))
        .then_with(|| left.key.cmp(right.key))
}

/// Sorts `items` in-place in deterministic risk-first order:
/// `High` -> `Medium` -> `Normal`, pending-first, then path ascending / timestamp descending.
pub fn sort_review_queue(items: &mut [ReviewQueueItem]) {
    items.sort_by(|left, right| compare_review_sort_keys(&left.sort_key(), &right.sort_key()));
}

/// Sorts an arbitrary slice of host review items in deterministic risk-first order
/// using `extract` to project each item into a [`ReviewSortKey`].
pub fn sort_review_queue_by<T, F>(items: &mut [T], extract: F)
where
    F: Fn(&T) -> ReviewSortKey<'_>,
{
    items.sort_by(|left, right| compare_review_sort_keys(&extract(left), &extract(right)));
}
