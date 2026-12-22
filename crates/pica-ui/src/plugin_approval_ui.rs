//! `DecisionCard` + `SettleGuard` high-risk permission approval modal and
//! keyring/proxy outbound HTTPS secret injection for external plugins (Issue #502).
//!
//! # Security & UI Invariants
//! 1. **Visual fact/claim isolation**: Host-verified facts (plugin ID, canonical
//!    bundle path, SHA-256 content hash, exact requested directories/domains/commands/secrets,
//!    and content-hash-changed warning) are boxed separately from the plugin's
//!    untrusted self-description from `plugin.toml`.
//! 2. **Accidental-approval protection (`SettleGuard`)**: For [`SETTLE_GUARD_MS`]
//!    (450 ms) after opening, the Approve button and `Enter` key are locked so
//!    in-flight typing or rapid `Enter` presses cannot accidentally grant
//!    high-risk permissions. `Escape` and Deny remain immediately active.
//! 3. **Zero `.backdrop_blur(...)`**: Every card and modal container is strictly
//!    opaque/tonal using [`crate::ui_kit`].
//! 4. **Zero-leak `{{secret:name}}` proxy**: Plaintext secrets are looked up
//!    from [`KeyringSecretVault`] (or an injected [`SecretVault`]) strictly
//!    inside host memory and scrubbed from responses before returning to JS.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pica_workbench::plugin_security::{
    ApprovalReason, ManifestPermissionRequest, PluginApprovalRecord, PluginApprovalStore,
    PluginSecurityError, TrustDecision,
};
use rune::{El, Key, KeyEvent, Tx, col, el, row, spacer, text};

use crate::i18n::{tr, tr_fmt};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{Tone, action_chip_tx, notice_banner, status_badge, sunken_card};

/// Mandatory anti-accidental-approval settle delay after opening a `DecisionCard`.
pub(crate) const SETTLE_GUARD_MS: u64 = 450;
/// Stable element keys for `DecisionCard` layout audit and interaction tests.
pub(crate) const APPROVAL_OVERLAY_KEY: &str = "plugin-approval-overlay";
pub(crate) const APPROVAL_CARD_KEY: &str = "plugin-approval-decision-card";
pub(crate) const APPROVAL_VERIFIED_KEY: &str = "plugin-approval-verified-facts";
pub(crate) const APPROVAL_SELF_DESC_KEY: &str = "plugin-approval-self-desc";
pub(crate) const APPROVAL_HASH_BANNER_KEY: &str = "plugin-approval-hash-changed-banner";
pub(crate) const APPROVAL_APPROVE_BTN_KEY: &str = "plugin-approval-approve-btn";
pub(crate) const APPROVAL_DENY_BTN_KEY: &str = "plugin-approval-deny-btn";

/// Keyboard action produced by inspecting a key press while [`PluginApprovalModalState`] is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ApprovalKeyAction {
    /// Dismiss and deny immediately (`Escape`).
    Deny,
    /// Confirm and persist approval (`Enter` after [`SettleGuard`] has elapsed).
    Approve,
    /// `Enter` pressed during the settle window — consumed and blocked!
    BlockedBySettleGuard,
    /// Unrelated key event.
    Ignored,
}

/// Time-based confirmation guard locking Approve / `Enter` for [`SETTLE_GUARD_MS`]
/// after a high-risk permission modal opens.
///
/// Supports both real wall-clock [`Instant`] and Rune's deterministic virtual
/// frame clock (`now: f64`) so headless UI tests run deterministically without
/// sleeping.
#[derive(Clone, Debug)]
pub(crate) struct SettleGuard {
    opened_at: Instant,
    opened_clock_secs: Option<f64>,
    last_clock_secs: Option<f64>,
    duration: Duration,
    was_settled: bool,
}

impl SettleGuard {
    /// Starts a new 450 ms settle guard at the optional Rune frame clock `now_clock`.
    #[must_use]
    pub(crate) fn new(now_clock: Option<f64>) -> Self {
        Self::with_duration(now_clock, Duration::from_millis(SETTLE_GUARD_MS))
    }

    /// Starts a settle guard with a custom `duration`.
    #[must_use]
    pub(crate) fn with_duration(now_clock: Option<f64>, duration: Duration) -> Self {
        Self {
            opened_at: Instant::now(),
            opened_clock_secs: now_clock,
            last_clock_secs: now_clock,
            duration,
            was_settled: duration.is_zero(),
        }
    }

    /// Advances the virtual frame clock; returns `true` when settle status
    /// changed (e.g. countdown ticked or became settled) so UI can refresh.
    pub(crate) fn tick_clock(&mut self, now_clock: f64) -> bool {
        let prev_rem = self.remaining_ms();
        if self.opened_clock_secs.is_none() {
            self.opened_clock_secs = Some(now_clock);
        }
        self.last_clock_secs = Some(now_clock);
        let next_rem = self.remaining_ms();
        let now_settled = next_rem == 0;
        let transitioned = now_settled && !self.was_settled;
        self.was_settled = now_settled;
        transitioned || (prev_rem / 50 != next_rem / 50)
    }

    /// Remaining locked milliseconds before Approve / `Enter` unlocks (`0` = unlocked).
    #[must_use]
    pub(crate) fn remaining_ms(&self) -> u64 {
        let elapsed = if let (Some(start), Some(cur)) =
            (self.opened_clock_secs, self.last_clock_secs)
            && cur.is_finite()
            && start.is_finite()
        {
            Duration::from_secs_f64((cur - start).max(0.0))
        } else {
            self.opened_at.elapsed()
        };
        let remaining = self.duration.saturating_sub(elapsed);
        u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX)
    }

    /// Returns `true` strictly once the full settle window has elapsed.
    #[must_use]
    pub(crate) fn is_settled(&self) -> bool {
        self.remaining_ms() == 0
    }
}

/// Active state for Pica's `DecisionCard` plugin permission approval modal.
#[derive(Clone, Debug)]
pub(crate) struct PluginApprovalModalState {
    /// Host-verified plugin identifier.
    pub(crate) plugin_id: String,
    /// Self-declared manifest name (untrusted).
    pub(crate) plugin_name: String,
    /// Self-declared manifest description (untrusted).
    pub(crate) plugin_description: String,
    /// Host-verified canonical plugin bundle directory.
    pub(crate) plugin_root: PathBuf,
    /// Why approval is required (`NotYetApproved`, `ContentHashChanged`, `ScopeExpanded`).
    pub(crate) reason: ApprovalReason,
    /// Full manifest permission request to persist upon approval.
    pub(crate) request: ManifestPermissionRequest,
    /// Missing or invalidated permissions.
    pub(crate) missing_permissions: Vec<String>,
    /// Missing or invalidated HTTPS domains.
    pub(crate) missing_domains: Vec<String>,
    /// Missing or invalidated local directories.
    pub(crate) missing_dirs: Vec<String>,
    /// Missing or invalidated external commands.
    pub(crate) missing_commands: Vec<String>,
    /// Missing or invalidated secret slots.
    pub(crate) missing_secrets: Vec<String>,
    /// Host-verified current SHA-256 hex digest of the plugin bundle.
    pub(crate) current_content_hash: String,
    /// Previously approved SHA-256 digest when [`Self::reason`] is `ContentHashChanged`.
    pub(crate) approved_content_hash: Option<String>,
    /// Anti-accidental-approval settle guard.
    pub(crate) settle: SettleGuard,
    /// Optional pending command ID to resume once approved.
    pub(crate) pending_command: Option<String>,
}

impl PluginApprovalModalState {
    /// Constructs a modal state from a [`TrustDecision::NeedsApproval`] result.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub(crate) fn from_trust_decision(
        plugin_id: String,
        plugin_name: String,
        plugin_description: String,
        plugin_root: PathBuf,
        request: ManifestPermissionRequest,
        decision: TrustDecision,
        now_clock: Option<f64>,
        pending_command: Option<String>,
    ) -> Option<Self> {
        let TrustDecision::NeedsApproval {
            reason,
            missing_permissions,
            missing_domains,
            missing_dirs,
            missing_commands,
            missing_secrets,
            current_content_hash,
            approved_content_hash,
        } = decision
        else {
            return None;
        };
        Some(Self {
            plugin_id,
            plugin_name,
            plugin_description,
            plugin_root,
            reason,
            request,
            missing_permissions,
            missing_domains,
            missing_dirs,
            missing_commands,
            missing_secrets,
            current_content_hash,
            approved_content_hash,
            settle: SettleGuard::new(now_clock),
            pending_command,
        })
    }

    /// Advances the [`SettleGuard`] clock during `poll()` and schedules a
    /// non-blocking wake until settled (never calling a Rune `Waker` synchronously).
    pub(crate) fn poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        let changed = self.settle.tick_clock(now);
        let rem = self.settle.remaining_ms();
        if rem > 0 {
            tx.wake_after(Duration::from_millis(rem.min(50)));
        }
        changed
    }

    /// Evaluates a keyboard press while this modal is open.
    #[must_use]
    pub(crate) fn handle_key_preview(&self, event: &KeyEvent) -> ApprovalKeyAction {
        if event.mods.cmd || event.mods.ctrl || event.mods.alt || event.mods.logo {
            return ApprovalKeyAction::Ignored;
        }
        match event.key {
            Key::Escape => ApprovalKeyAction::Deny,
            Key::Enter => {
                if self.settle.is_settled() {
                    ApprovalKeyAction::Approve
                } else {
                    ApprovalKeyAction::BlockedBySettleGuard
                }
            }
            _ => ApprovalKeyAction::Ignored,
        }
    }

    /// Attempts to persist approval into `store`.
    ///
    /// Returns `Ok(false)` without mutating `store` if [`SettleGuard`] is still
    /// active, guaranteeing premature clicks or `Enter` keys can never grant
    /// high-risk permissions.
    ///
    /// # Errors
    ///
    /// Returns [`PluginSecurityError`] if validation or atomic persistence fails.
    pub(crate) fn try_approve(
        &self,
        store: &mut PluginApprovalStore,
    ) -> Result<bool, PluginSecurityError> {
        if !self.settle.is_settled() {
            return Ok(false);
        }
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let record = PluginApprovalRecord::from_request(
            &self.plugin_id,
            &self.current_content_hash,
            &self.request,
            now_secs,
        );
        store.record_approval(record)?;
        store.save()?;
        Ok(true)
    }
}

/// Renders the `DecisionCard` permission approval modal using opaque `ui_kit`
/// surfaces (strictly zero `.backdrop_blur(...)`).
pub(crate) fn decision_card_modal<S: 'static>(
    modal: &PluginApprovalModalState,
    theme: WorkbenchTheme,
    on_approve: impl Fn(&mut S, &mut Tx) + Clone + 'static,
    on_deny: impl Fn(&mut S, &mut Tx) + Clone + 'static,
) -> El {
    let remaining_ms = modal.settle.remaining_ms();
    let settled = remaining_ms == 0;
    let hash_changed = modal.reason == ApprovalReason::ContentHashChanged;

    let mut verified_box = col()
        .key(APPROVAL_VERIFIED_KEY)
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .fill(theme.paper)
        .border_sides(
            [0.0, 0.0, 0.0, 2.0],
            if hash_changed {
                theme.error.alpha(0.75)
            } else {
                theme.accent.alpha(0.65)
            },
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .child(
                    text(tr("plugins_runtime.verified_facts_heading"))
                        .font(theme.label_sm)
                        .color(theme.ink)
                        .truncate()
                        .shrink(),
                )
                .child(spacer())
                .child(status_badge(
                    tr("plugins_runtime.verified_badge"),
                    if hash_changed {
                        Tone::Danger
                    } else {
                        Tone::Accent
                    },
                    theme,
                )),
        )
        .child(fact_item(
            tr("plugins_runtime.plugin_id_label"),
            modal.plugin_id.clone(),
            true,
            theme,
        ))
        .child(fact_item(
            tr("plugins_runtime.plugin_root_label"),
            modal.plugin_root.display().to_string(),
            true,
            theme,
        ))
        .child(fact_item(
            tr("plugins_runtime.content_hash_label"),
            modal.current_content_hash.clone(),
            true,
            theme,
        ));

    if let Some(prev) = &modal.approved_content_hash
        && hash_changed
    {
        verified_box = verified_box.child(fact_item(
            tr("plugins_runtime.previous_hash_label"),
            prev.clone(),
            true,
            theme,
        ));
    }

    if !modal.missing_permissions.is_empty() {
        verified_box = verified_box.child(fact_item(
            tr("plugins_runtime.requested_permissions_label"),
            modal.missing_permissions.join(", "),
            true,
            theme,
        ));
    }
    if !modal.missing_domains.is_empty() {
        verified_box = verified_box.child(fact_item(
            tr("plugins_runtime.requested_domains_label"),
            modal.missing_domains.join(", "),
            true,
            theme,
        ));
    }
    if !modal.missing_dirs.is_empty() {
        verified_box = verified_box.child(fact_item(
            tr("plugins_runtime.requested_dirs_label"),
            modal.missing_dirs.join(", "),
            true,
            theme,
        ));
    }
    if !modal.missing_commands.is_empty() {
        verified_box = verified_box.child(fact_item(
            tr("plugins_runtime.requested_commands_label"),
            modal.missing_commands.join(", "),
            true,
            theme,
        ));
    }
    if !modal.missing_secrets.is_empty() {
        verified_box = verified_box.child(fact_item(
            tr("plugins_runtime.requested_secrets_label"),
            modal.missing_secrets.join(", "),
            true,
            theme,
        ));
    }

    let self_desc_text = if modal.plugin_description.trim().is_empty() {
        tr("plugins_runtime.self_desc_empty")
    } else {
        modal.plugin_description.clone()
    };
    let self_desc_box = sunken_card(theme)
        .key(APPROVAL_SELF_DESC_KEY)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .child(
                    text(tr("plugins_runtime.self_desc_heading"))
                        .font(theme.label_sm)
                        .color(theme.muted)
                        .truncate()
                        .shrink(),
                )
                .child(spacer())
                .child(status_badge(
                    tr("plugins_runtime.untrusted_badge"),
                    Tone::Warning,
                    theme,
                )),
        )
        .child(
            text(modal.plugin_name.clone())
                .font(theme.caption_strong)
                .color(theme.ink)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        )
        .child(
            text(self_desc_text)
                .font(theme.detail)
                .color(theme.muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );

    let mut body = col()
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .shrink()
        .gap(10.0)
        .scroll(rune::ScrollSpec::default());
    if hash_changed {
        body = body.child(notice_banner(
            APPROVAL_HASH_BANNER_KEY,
            tr("plugins_runtime.approval_hash_changed"),
            Tone::Danger,
            theme,
        ));
    }
    body = body.child(verified_box).child(self_desc_box);

    let approve_label = if settled {
        tr("plugins_runtime.approve_btn")
    } else {
        tr_fmt!(
            "plugins_runtime.approve_settling",
            ms => remaining_ms;
            "Approve"
        )
    };
    let approve_cb = on_approve.clone();
    let deny_cb = on_deny.clone();
    let footer = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(spacer())
        .child(action_chip_tx(
            APPROVAL_DENY_BTN_KEY,
            tr("plugins_runtime.deny_btn"),
            Tone::Neutral,
            false,
            false,
            theme,
            move |s, tx| deny_cb(s, tx),
        ))
        .child(action_chip_tx(
            APPROVAL_APPROVE_BTN_KEY,
            approve_label,
            if hash_changed {
                Tone::Danger
            } else {
                Tone::Primary
            },
            settled,
            !settled,
            theme,
            move |s, tx| approve_cb(s, tx),
        ));

    let header = col()
        .w_full()
        .min_w(0.0)
        .gap(3.0)
        .child(
            text(tr("plugins_runtime.approval_title"))
                .font(theme.heading_sm)
                .color(theme.ink)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        )
        .child(
            text(tr("plugins_runtime.approval_subtitle"))
                .font(theme.detail)
                .color(theme.muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );

    let scroll_body = rune_kit::scroll_bar(
        &theme.kit(),
        "plugin-approval-scroll",
        "plugin-approval-scrollbar",
        body,
    )
    .w_full()
    .min_w(0.0)
    .max_h(440.0);

    let dialog_card = col()
        .key(APPROVAL_CARD_KEY)
        .role("dialog")
        .label(tr("plugins_runtime.approval_title"))
        .w_full()
        .max_w(540.0)
        .min_w(0.0)
        .px(18.0)
        .py(16.0)
        .gap(12.0)
        .radius(10.0)
        .fill(theme.raised)
        .border(1.0, theme.rule)
        .on_press(|_s: &mut S, tx: &mut Tx| tx.live_only())
        .child(header)
        .child(el().w_full().h(1.0).fill(theme.rule.alpha(0.65)))
        .child(scroll_body)
        .child(el().w_full().h(1.0).fill(theme.rule.alpha(0.65)))
        .child(footer);

    let dismiss_cb = on_deny;
    row()
        .key(APPROVAL_OVERLAY_KEY)
        .role("dialog")
        .label(tr("plugins_runtime.approval_title"))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .px(20.0)
        .py(20.0)
        .fill(theme.kit().c.scrim)
        .center()
        .modal(true, |_: &mut S| {})
        .on_press(move |s: &mut S, tx: &mut Tx| dismiss_cb(s, tx))
        .child(dialog_card)
}

fn fact_item(label: String, value: String, mono: bool, theme: WorkbenchTheme) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(label)
                .font(theme.micro)
                .color(theme.muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        )
        .child(
            text(value)
                .font(if mono { theme.mono_xs } else { theme.detail })
                .color(theme.ink)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        )
}
