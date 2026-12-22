use std::collections::HashMap;

use pica_mcp::{
    DecisionActor, McpError, McpServer, PreviewStatus, ProposalAction, ProposalId,
    ProposalManifest, ProposalState, ReviewDecision,
};
use pica_workbench::review_engine::{
    CollisionAlertSummary, EffectiveVerdict, ReviewVerdict, RiskAssessment, RiskLevel, RiskReason,
    VerdictStore, ViewportReadProgress, content_fingerprint, normalize_workspace_path,
};
use pica_workbench::{ReviewError, ReviewSession};
use rune::{El, Tx, col, el, icon, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit, glyphs};

use crate::i18n::{SIMPLIFIED_CHINESE, current_locale, tr, tr_fmt};
use crate::theme::{TNUM, WorkbenchTheme};
use crate::workbench_editorial::{editorial_section_rule, editorial_status_dot};

use super::state::ReviewState;
use super::types::{DocReviewSnapshot, ReviewCommand};

pub(super) fn capture_doc_snapshot(server: &McpServer, normalized_path: &str) -> DocReviewSnapshot {
    let ws = server.workspace();
    let (content, revision) = ws
        .resolve(normalized_path)
        .ok()
        .and_then(|rel| {
            let doc_id = ws.find_open(&rel)?;
            let doc = ws.document(doc_id)?;
            Some((doc.text().to_string(), Some(doc.revision().get())))
        })
        .unwrap_or_else(|| {
            let disk_text =
                std::fs::read_to_string(ws.root().join(normalized_path)).unwrap_or_default();
            (disk_text, None)
        });
    let fingerprint = if content.is_empty() && revision.is_none() {
        String::new()
    } else {
        content_fingerprint(&content)
    };
    DocReviewSnapshot {
        fingerprint,
        revision,
    }
}

pub(super) fn effective_verdict_for_manifest_in(
    verdicts: &VerdictStore,
    manifest: &ProposalManifest,
    snapshots: &HashMap<String, DocReviewSnapshot>,
) -> EffectiveVerdict {
    let Some(first_path) = manifest.paths.first() else {
        return EffectiveVerdict::Pending;
    };
    let norm = normalize_workspace_path(first_path);
    let (fp, rev) = snapshots
        .get(&norm)
        .map(|snap| {
            let fp = if snap.fingerprint.is_empty() {
                manifest.plan_hash.as_str()
            } else {
                snap.fingerprint.as_str()
            };
            (fp, snap.revision)
        })
        .unwrap_or((manifest.plan_hash.as_str(), None));
    verdicts.effective_verdict(&norm, fp, rev)
}

fn localized_risk_reason(reason: RiskReason) -> &'static str {
    if current_locale() == SIMPLIFIED_CHINESE {
        reason.label_zh()
    } else {
        reason.label_en()
    }
}

pub(super) fn risk_badge_el(risk: RiskAssessment, theme: WorkbenchTheme, kit: &Kit) -> Option<El> {
    let (label, variant) = match risk.level {
        RiskLevel::High => (tr("review.risk_high"), BadgeVariant::Danger),
        RiskLevel::Medium => (tr("review.risk_medium"), BadgeVariant::Warning),
        RiskLevel::Normal => return None,
    };
    let reason = localized_risk_reason(risk.reason);
    Some(
        row()
            .min_w(0.0)
            .shrink()
            .items_center()
            .gap(4.0)
            .child(Badge::new(label).variant(variant).build(kit))
            .child(
                text(reason)
                    .font(theme.caption)
                    .color(theme.muted)
                    .truncate()
                    .min_w(0.0)
                    .shrink(),
            ),
    )
}

pub(super) fn verdict_badge_el(effective: &EffectiveVerdict, kit: &Kit) -> Option<El> {
    match effective {
        EffectiveVerdict::Pending => None,
        EffectiveVerdict::Active {
            verdict: ReviewVerdict::Approved,
            ..
        } => Some(
            Badge::new(tr("review.verdict_approved"))
                .variant(BadgeVariant::Success)
                .build(kit)
                .key("agent-verdict-approved"),
        ),
        EffectiveVerdict::Active {
            verdict: ReviewVerdict::Dismissed,
            ..
        } => Some(
            Badge::new(tr("review.verdict_dismissed"))
                .variant(BadgeVariant::Neutral)
                .build(kit)
                .key("agent-verdict-dismissed"),
        ),
        EffectiveVerdict::Active {
            verdict: ReviewVerdict::Pending,
            ..
        } => None,
        EffectiveVerdict::Invalidated { .. } => Some(
            Badge::new(tr("review.verdict_invalidated"))
                .variant(BadgeVariant::Warning)
                .build(kit)
                .key("agent-verdict-invalidated"),
        ),
    }
}

pub(super) fn verify_review(
    server: &mut McpServer,
    id: ProposalId,
    expected_plan_hash: &str,
    review: &ReviewSession,
) -> Result<(), ReviewError> {
    let manifest = server
        .review_manifests()
        .into_iter()
        .find(|m| m.id == id)
        .ok_or(McpError::ProposalNotFound(id))?;
    if manifest.plan_hash != expected_plan_hash {
        return Err(McpError::PlanHashMismatch(id).into());
    }
    if matches!(manifest.status, PreviewStatus::Stale { .. }) {
        return Err(ReviewError::Stale(id));
    }
    if !review.is_complete_for(id, expected_plan_hash) {
        return Err(ReviewError::ReviewIncomplete(id));
    }
    Ok(())
}

pub(super) fn base_revision_of(server: &McpServer, id: ProposalId) -> Option<u64> {
    match &server.proposals().find(|p| p.id == id)?.action {
        ProposalAction::Edits { base_revision, .. } => Some(base_revision.get()),
        ProposalAction::Export(action) => Some(action.base_revision.get()),
        ProposalAction::Create { .. } | ProposalAction::Rename { .. } => None,
    }
}

pub(super) fn review_error_text(error: &ReviewError) -> String {
    match error {
        ReviewError::ReviewIncomplete(_) => tr("review.incomplete"),
        ReviewError::Stale(_) => tr("review.stale_reason"),
        ReviewError::Mcp(error) => error.to_string(),
    }
}

pub(super) fn status_badge(status: &PreviewStatus) -> (String, BadgeVariant) {
    match status {
        PreviewStatus::Ready => (tr("review.ready"), BadgeVariant::Success),
        PreviewStatus::Stale { .. } => (tr("review.stale"), BadgeVariant::Warning),
        PreviewStatus::FileOperation => (tr("review.file_operation"), BadgeVariant::Subtle),
    }
}

pub(super) fn wrap_label() -> &'static str {
    if current_locale() == SIMPLIFIED_CHINESE {
        "自动换行"
    } else {
        "Wrap"
    }
}

pub(super) fn render_decisions(
    decisions: &[ReviewDecision],
    theme: WorkbenchTheme,
    _kit: &Kit,
) -> El {
    let mut section = col()
        .key("agent-review-decisions")
        .w_full()
        .pt(8.0)
        .gap(4.0)
        .child(editorial_section_rule(
            tr("review.recent_decisions"),
            Some(decisions.len()),
            None,
            theme,
        ));

    for decision in decisions {
        let (status_key, status_color) = if decision.save_failed {
            ("review.decision_save_failed", theme.warning)
        } else {
            match decision.state {
                ProposalState::Accepted => ("review.decision_accepted", theme.saved),
                ProposalState::PartiallyApplied => ("review.decision_partial", theme.warning),
                ProposalState::Rejected => ("review.decision_rejected", theme.muted),
                ProposalState::Pending => ("review.decision_pending", theme.accent),
            }
        };
        let actor = match &decision.actor {
            DecisionActor::Human => tr("review.decision_human"),
            DecisionActor::Reviewer { client, principal } => {
                let id_short: String = principal.chars().take(8).collect();
                tr_fmt!("review.decision_reviewer", client => client.clone(), id => id_short.clone())
            }
        };
        let author = tr_fmt!("review.decision_author", author => decision.author.clone());
        let mut card = col()
            .key(format!("agent-review-decision-{}", decision.id.get()))
            .w_full()
            .px(6.0)
            .py(10.0)
            .gap(4.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.4))
            .child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .child(
                        row()
                            .items_center()
                            .gap(6.0)
                            .child(editorial_status_dot(status_color))
                            .child(
                                text(tr(status_key))
                                    .font(theme.caption_strong)
                                    .color(status_color)
                                    .single_line(),
                            ),
                    )
                    .child(
                        text(format!("#{}", decision.id.get()))
                            .font(theme.mono_xs.features(TNUM))
                            .color(theme.muted),
                    ),
            );
        if let Some(path) = &decision.path {
            card = card.child(
                text(path.clone())
                    .font(theme.ui_strong)
                    .color(theme.ink)
                    .truncate(),
            );
        }
        card = card
            .child(
                text(author)
                    .font(theme.detail)
                    .color(theme.muted)
                    .truncate(),
            )
            .child(text(actor).font(theme.detail).color(theme.muted).truncate());
        if let Some(reason) = &decision.reason {
            card = card.child(
                text(reason.clone())
                    .font(theme.detail)
                    .color(theme.muted)
                    .wrap_anywhere(),
            );
        }
        section = section.child(card);
    }
    section
}

pub(super) fn render_review_collision_banner<S: 'static>(
    collision: &CollisionAlertSummary,
    theme: WorkbenchTheme,
    kit: &rune_kit::Kit,
    on_dismiss: impl Fn(&mut S, &mut rune::Tx) + 'static,
) -> El {
    let banner = if current_locale() == SIMPLIFIED_CHINESE {
        collision.banner_zh.clone()
    } else {
        collision.banner_en.clone()
    };
    let family = if collision.has_peer_write {
        crate::theme::CalloutFamily::Danger
    } else {
        crate::theme::CalloutFamily::Warning
    };
    let (tone, bg) = theme.callout_colors(family);
    let dismiss_label = tr("status.notice_dismiss");
    let close_btn = rune_kit::IconButton::new(&glyphs::CLOSE)
        .variant(rune_kit::IconButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .label(dismiss_label)
        .build(kit)
        .on_press(on_dismiss)
        .key("agent-review-collision-dismiss")
        .shrink_by(0.0);
    row()
        .key("agent-review-collision-banner")
        .role("status")
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(6.0)
        .gap(6.0)
        .items_center()
        .fill(bg)
        .border_sides([0.0, 0.0, 0.0, 2.0], tone.alpha(0.65))
        .child(
            icon(&glyphs::WARNING, 13.0)
                .shrink_by(0.0)
                .color(tone)
                .a11y_hidden(),
        )
        .child(
            text(banner)
                .grow(1.0)
                .min_w(0.0)
                .font(theme.detail)
                .color(tone)
                .wrap_anywhere(),
        )
        .child(close_btn)
}

pub(super) fn render_viewport_read_bar(
    progress: &ViewportReadProgress,
    theme: WorkbenchTheme,
) -> El {
    let percent = (progress.ratio * 100.0).round().clamp(0.0, 100.0) as u32;
    let label = if progress.fully_read {
        tr_fmt!("review.viewport_read_complete", total => progress.total_units)
    } else {
        tr_fmt!(
            "review.viewport_read_progress",
            read => progress.read_units,
            total => progress.total_units,
            percent => percent
        )
    };
    let bar_fill = if progress.fully_read {
        theme.saved
    } else {
        theme.accent
    };
    let frac = progress.ratio.clamp(0.0, 1.0);
    col()
        .key("agent-viewport-read-progress")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(
            text(label)
                .font(theme.caption)
                .color(if progress.fully_read {
                    theme.saved
                } else {
                    theme.muted
                })
                .wrap_anywhere(),
        )
        .child(
            row()
                .w_full()
                .h(4.0)
                .radius(2.0)
                .fill(theme.rule.alpha(0.35))
                .child(el().h(4.0).grow(frac).min_w(0.0).radius(2.0).fill(bar_fill))
                .child(el().h(4.0).grow(1.0 - frac).min_w(0.0)),
        )
}

pub(super) fn render_rereview_queue<S: 'static>(
    panel: &ReviewState,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_command: impl Fn(&mut S, ReviewCommand, &mut Tx) + Clone + 'static,
) -> El {
    let mut section = col()
        .key("agent-rereview-queue")
        .w_full()
        .min_w(0.0)
        .pt(6.0)
        .gap(6.0)
        .child(
            text(tr("review.rereview_queue_title"))
                .font(theme.detail)
                .color(theme.muted),
        );
    for (idx, item) in panel.rereview_queue.iter().enumerate() {
        let verdict = panel.effective_verdict_for_rereview(item);
        let (path_open, path_approve, path_dismiss, path_rm) = (
            item.path.clone(),
            item.path.clone(),
            item.path.clone(),
            item.path.clone(),
        );
        let (cmd_open, cmd_approve, cmd_dismiss, cmd_rm) = (
            on_command.clone(),
            on_command.clone(),
            on_command.clone(),
            on_command.clone(),
        );
        let mut badge_row = row()
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .items_center()
            .gap(6.0);
        if let Some(ver) = item.version {
            badge_row = badge_row.child(
                Badge::new(format!("v{ver}"))
                    .variant(BadgeVariant::Accent)
                    .mono()
                    .build(kit),
            );
        }
        if let Some(rb) = risk_badge_el(item.risk, theme, kit) {
            badge_row = badge_row.child(rb);
        }
        if let Some(vb) = verdict_badge_el(&verdict, kit) {
            badge_row = badge_row.child(vb);
        }
        let actions_row = row()
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .items_center()
            .gap(4.0)
            .child(
                Button::new(tr("review.mark_reviewed"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        cmd_approve(
                            s,
                            ReviewCommand::MarkRereviewVerdict {
                                path: path_approve.clone(),
                                verdict: ReviewVerdict::Approved,
                            },
                            tx,
                        )
                    })
                    .build(kit)
                    .key(format!("rereview-approve-{idx}")),
            )
            .child(
                Button::new(tr("review.mark_dismissed"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        cmd_dismiss(
                            s,
                            ReviewCommand::MarkRereviewVerdict {
                                path: path_dismiss.clone(),
                                verdict: ReviewVerdict::Dismissed,
                            },
                            tx,
                        )
                    })
                    .build(kit)
                    .key(format!("rereview-dismiss-{idx}")),
            )
            .child(
                Button::new(tr("review.rereview_open_doc"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        cmd_open(s, ReviewCommand::OpenRereview(path_open.clone()), tx)
                    })
                    .build(kit)
                    .key(format!("rereview-open-{idx}")),
            )
            .child(
                Button::new(tr("review.rereview_remove"))
                    .variant(ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        cmd_rm(s, ReviewCommand::RemoveRereview(path_rm.clone()), tx)
                    })
                    .build(kit)
                    .key(format!("rereview-remove-{idx}")),
            );
        section = section.child(
            col()
                .key(format!("agent-rereview-item-{idx}"))
                .w_full()
                .min_w(0.0)
                .px(4.0)
                .py(9.0)
                .gap(4.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.55))
                .child(
                    text(item.title.clone())
                        .font(theme.ui_strong)
                        .color(theme.ink)
                        .wrap_anywhere(),
                )
                .child(
                    text(item.path.clone())
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere(),
                )
                .child(badge_row)
                .child(actions_row),
        );
    }
    section
}
