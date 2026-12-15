//! Real-time multi-agent collision evaluation, expiration, dismissal, and unified
//! alert notification synchronization (#535).

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use pica_mcp::{AgentTouch, DEFAULT_COLLISION_WINDOW_MS};
use pica_workbench::review_engine::{
    AgentAttribution, CollisionAlertSummary, detect_workspace_collisions, normalize_workspace_path,
};
use rune::Tx;

use crate::i18n::{SIMPLIFIED_CHINESE, current_locale};
use crate::status_chrome::{ToastHost, ToastItem, ToastSeverity};

/// Passive touch-only collision alerts auto-dismiss from the document surface after
/// this duration (while active multi-agent inline-review collisions persist until
/// resolved or manually dismissed).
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
    pub expires_at_ms: Option<u64>,
}

/// Per-window UI state for multi-agent collision dismissal, toast deduplication, and
/// expiration wake tracking.
#[derive(Clone, Debug, Default)]
pub(crate) struct CollisionUiState {
    dismissed: HashMap<String, String>,
    announced: HashMap<String, String>,
    pub(crate) active_doc_has_banner: bool,
    #[cfg(test)]
    pub(crate) clock_override_ms: Option<u64>,
}

impl CollisionUiState {
    /// Current wall-clock epoch milliseconds (overridable in deterministic UI tests).
    #[must_use]
    pub(crate) fn now_ms(&self) -> u64 {
        #[cfg(test)]
        if let Some(ms) = self.clock_override_ms {
            return ms;
        }
        current_epoch_ms()
    }

    /// Manually dismisses the current collision alert occurrence for `doc_path`.
    pub(crate) fn dismiss(&mut self, doc_path: &str, fingerprint: String) {
        let norm = normalize_workspace_path(doc_path);
        self.dismissed.insert(norm, fingerprint);
        self.active_doc_has_banner = false;
    }

    /// Returns `true` when `fingerprint` for `doc_path` was manually dismissed.
    #[must_use]
    pub(crate) fn is_dismissed(&self, doc_path: &str, fingerprint: &str) -> bool {
        let norm = normalize_workspace_path(doc_path);
        self.dismissed
            .get(&norm)
            .is_some_and(|saved| saved == fingerprint)
    }

    /// Polls the active document's collision state:
    /// - surfaces each newly detected collision in the unified Bottom-Right alert stack,
    /// - schedules `tx.wake_at(...)` for the exact remaining expiry duration so the banner
    ///   disappears automatically without manual interaction or restart,
    /// - returns `true` when banner visibility changed (triggering a redraw).
    pub(crate) fn poll_active_doc(
        &mut self,
        doc_path: Option<&str>,
        recent_touches: &[AgentTouch],
        inline_clients: &[String],
        toasts: &mut ToastHost,
        now_secs: f64,
        tx: &mut Tx,
    ) -> bool {
        let now_ms = self.now_ms();
        let active = doc_path.and_then(|path| {
            let alert = evaluate_collision_alert_at(
                path,
                recent_touches,
                inline_clients,
                now_ms,
                DEFAULT_COLLISION_WINDOW_MS,
                Some(PASSIVE_COLLISION_DISPLAY_TTL_MS),
            )?;
            (!self.is_dismissed(path, &alert.fingerprint)).then_some((path, alert))
        });

        let had_banner = self.active_doc_has_banner;
        let has_banner = active.is_some();
        self.active_doc_has_banner = has_banner;
        let mut changed = had_banner != has_banner;

        if let Some((path, alert)) = active {
            let norm = normalize_workspace_path(path);
            let already_announced = self
                .announced
                .get(&norm)
                .is_some_and(|saved| saved == &alert.fingerprint);
            if !already_announced {
                self.announced
                    .insert(norm.clone(), alert.fingerprint.clone());
                let title = if current_locale() == SIMPLIFIED_CHINESE {
                    alert.summary.banner_zh.clone()
                } else {
                    alert.summary.banner_en.clone()
                };
                let severity = if alert.summary.has_peer_write {
                    ToastSeverity::Error
                } else {
                    ToastSeverity::Warning
                };
                toasts.push(
                    Some(format!("agent-collision:{norm}")),
                    ToastItem {
                        severity,
                        title,
                        description: None,
                        action: None,
                        duration_secs: None,
                    },
                    now_secs,
                    Some(tx),
                );
                changed = true;
            }
            if let Some(exp_ms) = alert.expires_at_ms {
                let remaining_ms = exp_ms.saturating_sub(now_ms).max(50);
                tx.wake_at(now_secs + (remaining_ms as f64 / 1_000.0));
            }
        }
        changed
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
    let expires_at_ms = if has_active_inline_collision {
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
        expires_at_ms,
    })
}
