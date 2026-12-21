//! Real-time multi-agent collision evaluation and G5 conflict state tracking.
//!
//! With Copy-on-Write branches and 3-way Markdown auto-merge enabled, passive
//! reads and disjoint multi-agent edits never surface noisy collision banners
//! or warning toasts inside the live document editor. Only real unresolved
//! merge conflicts transition G5 into `CollisionAlertActive` (and render in the
//! unified in-editor conflict cards).

use std::time::{SystemTime, UNIX_EPOCH};

use pica_mcp::AgentTouch;
use pica_workbench::review_engine::{
    AgentAttribution, CollisionAlertSummary, detect_workspace_collisions, normalize_workspace_path,
};

/// Passive touch-only collision alerts auto-dismiss from legacy proposal views
/// after this duration.
pub(crate) const PASSIVE_COLLISION_DISPLAY_TTL_MS: u64 = 15_000;

/// Evaluated collision alert with deterministic expiry and occurrence identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ActiveCollisionAlert {
    /// Formatted collision summary (EN/ZH copy, peers, severity).
    pub summary: CollisionAlertSummary,
    /// Stable occurrence fingerprint (normalized path + sorted peers + latest touch timestamp +
    /// active inline clients) so dismissing hides this alert without suppressing future ones.
    pub fingerprint: String,
    /// Wall-clock epoch timestamp (ms) when this alert naturally expires (`None` while held
    /// open by unresolved multi-agent inline-review hunks).
    #[cfg(test)]
    pub expires_at_ms: Option<u64>,
}

/// Per-window tracker synchronizing unresolved multi-agent merge conflict
/// transitions with the G5 runtime state graph (no passive banner/toast spam).
#[derive(Clone, Debug, Default)]
pub(crate) struct CollisionUiState {
    /// Whether unresolved multi-agent CoW merge conflicts were active on the last poll.
    pub(crate) had_active_conflicts: bool,
}

impl CollisionUiState {
    /// Synchronizes `has_conflicts` with `G5` transition events.
    pub(crate) fn sync_conflicts(
        &mut self,
        has_conflicts: bool,
    ) -> Option<pica_workbench::state_graph::g5_runtime::G5Event> {
        let prev = self.had_active_conflicts;
        self.had_active_conflicts = has_conflicts;
        if !prev && has_conflicts {
            Some(pica_workbench::state_graph::g5_runtime::G5Event::MultiAgentCollision)
        } else if prev && !has_conflicts {
            Some(pica_workbench::state_graph::g5_runtime::G5Event::DismissOrExpire5m)
        } else {
            None
        }
    }
}

/// Returns current wall-clock Unix epoch time in milliseconds.
#[must_use]
pub(crate) fn current_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Deterministic collision helper using explicit `now_ms` and `window_ms`
/// (without passive display TTL clamping).
#[cfg(test)]
#[must_use]
pub(crate) fn collision_alert_for_doc_at(
    doc_path: &str,
    recent_touches: &[AgentTouch],
    inline_clients: &[String],
    now_ms: u64,
    window_ms: u64,
) -> Option<CollisionAlertSummary> {
    evaluate_collision_alert_at(
        doc_path,
        recent_touches,
        inline_clients,
        now_ms,
        window_ms,
        None,
    )
    .map(|alert| alert.summary)
}

/// Evaluates a collision alert for `doc_path` at `now_ms` with explicit detection window
/// `window_ms` and optional UI passive-display TTL `passive_display_ttl_ms`.
#[must_use]
pub(crate) fn evaluate_collision_alert_at(
    doc_path: &str,
    recent_touches: &[AgentTouch],
    inline_clients: &[String],
    now_ms: u64,
    window_ms: u64,
    passive_display_ttl_ms: Option<u64>,
) -> Option<ActiveCollisionAlert> {
    let target_doc = normalize_workspace_path(doc_path);

    // 1. Keep only non-expired touches for `target_doc` relative to real `now_ms`.
    let mut matching: Vec<AgentTouch> = recent_touches
        .iter()
        .filter(|touch| {
            normalize_workspace_path(&touch.doc_path) == target_doc
                && now_ms.saturating_sub(touch.timestamp_ms) < window_ms
        })
        .cloned()
        .collect();

    // 2. Normalize active unresolved inline-review clients and anchor them to `now_ms`.
    let mut distinct_inline: Vec<String> = Vec::new();
    for raw_client in inline_clients {
        let normalized = AgentAttribution::from_client(raw_client).display_name;
        if !distinct_inline
            .iter()
            .any(|existing| existing == &normalized)
        {
            distinct_inline.push(normalized);
        }
    }
    let has_active_inline_collision = distinct_inline.len() >= 2;

    let max_historical_ts = matching
        .iter()
        .map(|touch| touch.timestamp_ms)
        .max()
        .unwrap_or(0);

    for normalized in &distinct_inline {
        let mut updated = false;
        for touch in &mut matching {
            if AgentAttribution::from_client(&touch.agent_name).display_name == *normalized {
                touch.timestamp_ms = touch.timestamp_ms.max(now_ms);
                touch.is_write = true;
                updated = true;
            }
        }
        if !updated {
            matching.push(AgentTouch {
                doc_path: target_doc.clone(),
                target: None,
                agent_name: normalized.clone(),
                timestamp_ms: now_ms,
                command: "doc_apply_edits".to_owned(),
                is_write: true,
            });
        }
    }

    let latest = matching
        .iter()
        .max_by_key(|touch| touch.timestamp_ms)?
        .clone();
    let latest_norm = AgentAttribution::from_client(&latest.agent_name).display_name;

    let summary = detect_workspace_collisions(
        &latest.agent_name,
        &target_doc,
        latest.target.as_deref(),
        &matching,
        now_ms,
        window_ms,
    )?;

    // 3. Compute exact expiry: active multi-agent inline reviews stay open until resolved
    //    or manually dismissed; otherwise expire once the newest peer ages out of `window_ms`
    //    (and for passive touch-only alerts, also honor the shorter UI display TTL).
    let _expires_at_ms = if has_active_inline_collision {
        None
    } else {
        let peer_max_ts = matching
            .iter()
            .filter(|touch| {
                let norm = AgentAttribution::from_client(&touch.agent_name).display_name;
                norm != latest_norm && !distinct_inline.iter().any(|c| c == &norm)
            })
            .map(|touch| touch.timestamp_ms)
            .max()
            .unwrap_or(max_historical_ts);
        let window_expiry = peer_max_ts.saturating_add(window_ms);
        let expiry = match passive_display_ttl_ms {
            Some(ttl) if distinct_inline.is_empty() && max_historical_ts > 0 => {
                window_expiry.min(max_historical_ts.saturating_add(ttl))
            }
            _ => window_expiry,
        };
        if now_ms >= expiry {
            return None;
        }
        Some(expiry)
    };

    let mut peers = summary.peer_agents.clone();
    peers.sort();
    distinct_inline.sort();
    let fingerprint = format!(
        "{target_doc}|{}|{}|{}",
        peers.join(","),
        distinct_inline.join(","),
        max_historical_ts
    );

    Some(ActiveCollisionAlert {
        summary,
        fingerprint,
        #[cfg(test)]
        expires_at_ms: _expires_at_ms,
    })
}
