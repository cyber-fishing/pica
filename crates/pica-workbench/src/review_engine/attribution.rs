//! Agent attribution normalization and multi-agent collision banner formatting.
//!
//! Maps raw `--client`, environment fingerprints (`CLAUDECODE`, `CODEX_SANDBOX`,
//! `CURSOR_TRACE_ID`, `GEMINI_CLI`, `OPENCODE`, `AIDER_MODEL`), and MCP
//! `clientInfo.name` values into clean display labels and [`TaskActor`] origins,
//! and formats [`ConcurrentAgentWarning`] records from `pica-mcp` for desktop UI banners.

use std::collections::BTreeMap;

use pica_mcp::{
    AgentActivityTracker, AgentTouch, ConcurrentAgentWarning, agent_from_env, agent_from_env_lookup,
};

use crate::tasks::TaskActor;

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

/// Maximum UTF-8 scalar count retained for a custom agent display name.
const MAX_DISPLAY_NAME_CHARS: usize = 64;

/// How an AI agent's identity was discovered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AgentSourceKind {
    /// Explicitly supplied via `--client` CLI flag or IPC metadata.
    ExplicitClient,
    /// Inferred from process environment variable fingerprints (`CLAUDECODE`, `CODEX_SANDBOX`, etc.).
    Environment,
    /// Supplied by MCP `initialize` `clientInfo.name`.
    McpClientInfo,
    /// Fallback when no explicit or inferred identity was available.
    #[default]
    Unknown,
}

impl AgentSourceKind {
    /// Stable lowercase identifier for serialization and diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExplicitClient => "explicit_client",
            Self::Environment => "environment",
            Self::McpClientInfo => "mcp_client_info",
            Self::Unknown => "unknown",
        }
    }
}

/// Normalized, UI-ready attribution for an external AI agent or CLI client.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AgentAttribution {
    /// Canonical lowercase slug identifier (e.g. `"claude-code"`, `"codex"`, `"cursor"`).
    pub id: String,
    /// Clean human-readable display label (e.g. `"Claude Code"`, `"Codex"`, `"Cursor"`).
    pub display_name: String,
    /// Discovery channel that produced this identity.
    pub source_kind: AgentSourceKind,
}

impl AgentAttribution {
    /// Fallback attribution used when no specific client name is available.
    #[must_use]
    pub fn unknown() -> Self {
        Self {
            id: "agent".to_owned(),
            display_name: "Agent".to_owned(),
            source_kind: AgentSourceKind::Unknown,
        }
    }

    /// Normalizes a raw client identifier (`--client`, env var name, or MCP
    /// `clientInfo.name`) into a canonical [`AgentAttribution`].
    #[must_use]
    pub fn normalize(raw: &str, source_kind: AgentSourceKind) -> Self {
        let sanitized = sanitize_display_name(raw);
        if sanitized.is_empty() || sanitized.eq_ignore_ascii_case("unknown") {
            return Self {
                id: "agent".to_owned(),
                display_name: "Agent".to_owned(),
                source_kind: AgentSourceKind::Unknown,
            };
        }
        if let Some((id, display_name)) = match_known_agent(&sanitized) {
            return Self {
                id: id.to_owned(),
                display_name: display_name.to_owned(),
                source_kind,
            };
        }
        let slug = slugify_agent_id(&sanitized);
        Self {
            id: slug,
            display_name: sanitized,
            source_kind,
        }
    }

    /// Normalizes an explicit `--client` value.
    #[must_use]
    pub fn from_client(raw: &str) -> Self {
        Self::normalize(raw, AgentSourceKind::ExplicitClient)
    }

    /// Normalizes an MCP `initialize` `clientInfo.name` value.
    #[must_use]
    pub fn from_mcp_client_info(name: &str) -> Self {
        Self::normalize(name, AgentSourceKind::McpClientInfo)
    }

    /// Infers attribution from the current process environment via [`pica_mcp::agent_from_env`].
    #[must_use]
    pub fn from_env() -> Option<Self> {
        agent_from_env().map(|name| Self::normalize(name, AgentSourceKind::Environment))
    }

    /// Pure, testable variant of [`Self::from_env`] accepting a custom lookup function.
    #[must_use]
    pub fn from_env_lookup<F>(lookup: F) -> Option<Self>
    where
        F: Fn(&str) -> Option<String>,
    {
        agent_from_env_lookup(lookup)
            .map(|name| Self::normalize(name, AgentSourceKind::Environment))
    }

    /// Resolves attribution in priority order: explicit `--client` -> MCP `clientInfo.name`
    /// -> process environment fingerprints -> `None`.
    #[must_use]
    pub fn resolve(explicit_client: Option<&str>, mcp_client_info: Option<&str>) -> Option<Self> {
        Self::resolve_with_env(explicit_client, mcp_client_info, |key| {
            std::env::var(key).ok()
        })
    }

    /// Pure variant of [`Self::resolve`] using a custom environment lookup.
    #[must_use]
    pub fn resolve_with_env<F>(
        explicit_client: Option<&str>,
        mcp_client_info: Option<&str>,
        lookup: F,
    ) -> Option<Self>
    where
        F: Fn(&str) -> Option<String>,
    {
        if let Some(raw) = explicit_client
            .map(sanitize_display_name)
            .filter(|name| !name.is_empty() && !name.eq_ignore_ascii_case("unknown"))
        {
            return Some(Self::normalize(&raw, AgentSourceKind::ExplicitClient));
        }
        if let Some(raw) = mcp_client_info
            .map(sanitize_display_name)
            .filter(|name| !name.is_empty() && !name.eq_ignore_ascii_case("unknown"))
        {
            return Some(Self::normalize(&raw, AgentSourceKind::McpClientInfo));
        }
        Self::from_env_lookup(lookup)
    }

    /// Converts this attribution into a [`TaskActor::Agent`] carrying the clean display label.
    #[must_use]
    pub fn to_task_actor(&self) -> TaskActor {
        TaskActor::Agent(Some(self.display_name.clone()))
    }
}

impl From<AgentAttribution> for TaskActor {
    fn from(attr: AgentAttribution) -> Self {
        Self::Agent(Some(attr.display_name))
    }
}

impl From<&AgentAttribution> for TaskActor {
    fn from(attr: &AgentAttribution) -> Self {
        attr.to_task_actor()
    }
}

fn match_known_agent(sanitized: &str) -> Option<(&'static str, &'static str)> {
    let key: String = sanitized
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    match key.as_str() {
        "claudecode" | "claude" | "anthropicclaudecode" | "claudedesktop" => {
            Some(("claude-code", "Claude Code"))
        }
        "codex" | "codexcli" | "codexsandbox" | "openaicodex" => Some(("codex", "Codex")),
        "cursor" | "cursoragent" | "cursoride" | "cursorcli" | "cursortraceid" => {
            Some(("cursor", "Cursor"))
        }
        "geminicli" | "gemini" | "googlegeminicli" => Some(("gemini-cli", "Gemini CLI")),
        "opencode" | "opencodecli" => Some(("opencode", "OpenCode")),
        "aider" | "aidercli" | "aidermodel" => Some(("aider", "Aider")),
        _ => None,
    }
}

fn sanitize_display_name(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_space = false;
    let mut count = 0_usize;
    for ch in raw.trim().chars() {
        if ch.is_control() {
            if !prev_space && !out.is_empty() && count < MAX_DISPLAY_NAME_CHARS {
                out.push(' ');
                prev_space = true;
                count += 1;
            }
            continue;
        }
        if ch.is_whitespace() {
            if !prev_space && !out.is_empty() && count < MAX_DISPLAY_NAME_CHARS {
                out.push(' ');
                prev_space = true;
                count += 1;
            }
            continue;
        }
        if count >= MAX_DISPLAY_NAME_CHARS {
            break;
        }
        out.push(ch);
        prev_space = false;
        count += 1;
    }
    out.trim_end().to_owned()
}

fn slugify_agent_id(display_name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in display_name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "custom-agent".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Overlap granularity of a multi-agent collision, ordered from broadest to tightest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CollisionScope {
    /// Two agents touched different regions of the same document.
    #[default]
    Document = 0,
    /// Two agents touched the same heading section.
    Section = 1,
    /// Two agents touched the exact same CST block fingerprint.
    Block = 2,
}

impl CollisionScope {
    /// Parses `pica-mcp`'s `"block"` / `"section"` / `"document"` overlap tag.
    #[must_use]
    pub fn from_mcp_overlap(raw: &str) -> Self {
        match raw {
            "block" => Self::Block,
            "section" => Self::Section,
            _ => Self::Document,
        }
    }

    /// Canonical lowercase label matching `pica-mcp` responses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Document => "document",
            Self::Section => "section",
            Self::Block => "block",
        }
    }
}

/// UI-ready collision summary aggregated from `pica-mcp` [`ConcurrentAgentWarning`] entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollisionAlertSummary {
    /// Normalized workspace-relative document path.
    pub doc_path: String,
    /// Deduplicated, normalized peer agent display names sorted by priority then name.
    pub peer_agents: Vec<String>,
    /// Tightest overlap granularity among colliding peers (`Block` > `Section` > `Document`).
    pub scope: CollisionScope,
    /// Target block fingerprint (`#idx~fp`) or section slug from the highest-priority collision.
    pub target: Option<String>,
    /// `true` if at least one colliding peer wrote (or proposed writing) to the document.
    pub has_peer_write: bool,
    /// Most recent peer touch timestamp in milliseconds since epoch.
    pub latest_touch_ms: u64,
    /// Concise English alert banner text.
    pub banner_en: String,
    /// Concise Simplified Chinese alert banner text.
    pub banner_zh: String,
}

/// Groups and formats `warnings` by document path into deterministic UI-ready
/// [`CollisionAlertSummary`] banners.
#[must_use]
pub fn summarize_collision_warnings(
    warnings: &[ConcurrentAgentWarning],
) -> Vec<CollisionAlertSummary> {
    let mut grouped: BTreeMap<String, Vec<&ConcurrentAgentWarning>> = BTreeMap::new();
    for warning in warnings {
        let doc = normalize_workspace_path(&warning.doc_path);
        grouped.entry(doc).or_default().push(warning);
    }
    grouped
        .into_iter()
        .filter_map(|(doc_path, items)| build_collision_summary(doc_path, &items))
        .collect()
}

/// Formats a single [`CollisionAlertSummary`] for `doc_path` from `warnings`, if any match.
#[must_use]
pub fn summarize_collision_for_doc(
    doc_path: &str,
    warnings: &[ConcurrentAgentWarning],
) -> Option<CollisionAlertSummary> {
    let target_doc = normalize_workspace_path(doc_path);
    let matched: Vec<&ConcurrentAgentWarning> = warnings
        .iter()
        .filter(|w| normalize_workspace_path(&w.doc_path) == target_doc)
        .collect();
    build_collision_summary(target_doc, &matched)
}

/// Evaluates `recent_touches` (e.g. from `McpServer::recent_agent_touches()`) against
/// a current agent activity on `(doc_path, target)` and produces a collision banner if
/// any peer agent overlapped within `window_ms`.
#[must_use]
pub fn detect_workspace_collisions(
    current_agent: &str,
    doc_path: &str,
    target: Option<&str>,
    recent_touches: &[AgentTouch],
    now_ms: u64,
    window_ms: u64,
) -> Option<CollisionAlertSummary> {
    let normalized_current = AgentAttribution::from_client(current_agent).display_name;
    let normalized_doc = normalize_workspace_path(doc_path);
    let mut tracker = AgentActivityTracker::new(window_ms);
    for touch in recent_touches {
        let mut normalized_touch = touch.clone();
        normalized_touch.doc_path = normalize_workspace_path(&touch.doc_path);
        normalized_touch.agent_name = AgentAttribution::from_client(&touch.agent_name).display_name;
        tracker.record_only(normalized_touch);
    }
    let warnings = tracker.check(&AgentTouch {
        doc_path: normalized_doc.clone(),
        target: target.map(str::to_owned),
        agent_name: normalized_current,
        timestamp_ms: now_ms,
        command: "review".to_owned(),
        is_write: true,
    });
    summarize_collision_for_doc(&normalized_doc, &warnings)
}

fn build_collision_summary(
    doc_path: String,
    items: &[&ConcurrentAgentWarning],
) -> Option<CollisionAlertSummary> {
    if items.is_empty() {
        return None;
    }
    let mut sorted = items.to_vec();
    sorted.sort_by(|left, right| {
        CollisionScope::from_mcp_overlap(right.overlap)
            .cmp(&CollisionScope::from_mcp_overlap(left.overlap))
            .then_with(|| right.is_write.cmp(&left.is_write))
            .then_with(|| right.last_touched_ms.cmp(&left.last_touched_ms))
            .then_with(|| left.agent.cmp(&right.agent))
    });

    let primary = sorted.first().copied()?;
    let scope = CollisionScope::from_mcp_overlap(primary.overlap);
    let target = primary.target.clone();
    let has_peer_write = sorted.iter().any(|w| w.is_write);
    let latest_touch_ms = sorted
        .iter()
        .map(|w| w.last_touched_ms)
        .max()
        .unwrap_or(primary.last_touched_ms);

    let mut peer_agents = Vec::new();
    for warning in &sorted {
        let label = AgentAttribution::from_client(&warning.agent).display_name;
        if !peer_agents.contains(&label) {
            peer_agents.push(label);
        }
    }

    let (banner_en, banner_zh) = format_collision_banners(
        &doc_path,
        &peer_agents,
        scope,
        target.as_deref(),
        has_peer_write,
    );

    Some(CollisionAlertSummary {
        doc_path,
        peer_agents,
        scope,
        target,
        has_peer_write,
        latest_touch_ms,
        banner_en,
        banner_zh,
    })
}

fn format_collision_banners(
    doc_path: &str,
    peers: &[String],
    scope: CollisionScope,
    target: Option<&str>,
    has_peer_write: bool,
) -> (String, String) {
    let peers_en = join_peers(peers, ", ", " and ");
    let peers_zh = peers.join("、");
    let verb_en = if has_peer_write {
        "also edited"
    } else {
        "recently accessed"
    };
    let verb_zh = if has_peer_write {
        "近期也编辑了"
    } else {
        "近期也访问了"
    };

    let banner_en = match (scope, target) {
        (CollisionScope::Block, Some(t)) => {
            format!("Concurrent edit warning: {peers_en} {verb_en} block {t} in {doc_path}")
        }
        (CollisionScope::Section, Some(t)) => {
            format!("Concurrent edit warning: {peers_en} {verb_en} section '{t}' in {doc_path}")
        }
        _ => format!("Concurrent edit warning: {peers_en} {verb_en} {doc_path}"),
    };
    let banner_zh = match (scope, target) {
        (CollisionScope::Block, Some(t)) => {
            format!("多 Agent 碰撞提醒：{peers_zh} {verb_zh} {doc_path} 的区块 {t}")
        }
        (CollisionScope::Section, Some(t)) => {
            format!("多 Agent 碰撞提醒：{peers_zh} {verb_zh} {doc_path} 的章节「{t}」")
        }
        _ => format!("多 Agent 碰撞提醒：{peers_zh} {verb_zh} {doc_path}"),
    };
    (banner_en, banner_zh)
}

fn join_peers(peers: &[String], sep: &str, last_sep: &str) -> String {
    match peers {
        [] => "Another agent".to_owned(),
        [one] => one.clone(),
        [first, second] => format!("{first}{last_sep}{second}"),
        many => {
            let (head, tail) = many.split_at(many.len() - 1);
            format!("{}{last_sep}{}", head.join(sep), tail[0])
        }
    }
}
