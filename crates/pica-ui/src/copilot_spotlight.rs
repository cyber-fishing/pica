//! Agent Visual Co-Pilot spotlight overlay state & pure panel view (#598 M3).
//!
//! Renders an opaque tonal spotlight callout bubble identifying the target UI
//! control (`action_id` + localized label), explanation message, and relay mode
//! (`guide` / `step` / `confirm`), always dismissible via `Esc` or the Dismiss button.

use rune::{El, Tx, col, row, spacer, text};

use crate::i18n::tr;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{Tone, action_chip, action_chip_tx, status_badge};

/// Root element key for the Co-Pilot spotlight overlay (registered in `CANONICAL_UI_MIRROR`).
pub(crate) const COPILOT_SPOTLIGHT_KEY: &str = "copilot-spotlight-overlay";

/// Human-Agent handoff mode for visual guidance & execution (#598 M3.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CoPilotMode {
    /// Highlight the control and wait for the human user to click it.
    #[default]
    Guide,
    /// Highlight the control and execute the action smoothly (Esc interrupts).
    Step,
    /// Highlight a higher-impact action and wait for explicit human confirmation.
    Confirm,
}

impl CoPilotMode {
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Guide => "guide",
            Self::Step => "step",
            Self::Confirm => "confirm",
        }
    }

    #[must_use]
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "guide" => Some(Self::Guide),
            "step" => Some(Self::Step),
            "confirm" => Some(Self::Confirm),
            _ => None,
        }
    }
}

/// Active Co-Pilot spotlight callout stored per window.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CoPilotSpotlightState {
    pub(crate) target_key: String,
    pub(crate) action_id: String,
    pub(crate) label: String,
    pub(crate) message: String,
    pub(crate) mode: CoPilotMode,
    /// Pending `action_id` awaiting user approval when `mode == CoPilotMode::Confirm`.
    pub(crate) pending_action: Option<String>,
    pub(crate) started_at: f64,
    pub(crate) expires_at: Option<f64>,
}

/// Builds the opaque tonal Co-Pilot spotlight callout card for `spot`.
pub(crate) fn spotlight_overlay_view<S: 'static>(
    spot: &CoPilotSpotlightState,
    theme: WorkbenchTheme,
    on_confirm: impl Fn(&mut S, String, &mut Tx) + 'static,
    on_dismiss: impl Fn(&mut S) + 'static,
) -> El {
    let (badge_label, badge_tone) = match spot.mode {
        CoPilotMode::Guide => (tr("copilot.guide_mode"), Tone::Accent),
        CoPilotMode::Step => (tr("copilot.step_mode"), Tone::Success),
        CoPilotMode::Confirm => (tr("copilot.confirm_mode"), Tone::Warning),
    };

    let mut actions = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(
            text(tr("copilot.esc_hint"))
                .font(theme.micro)
                .color(theme.muted)
                .truncate()
                .shrink(),
        )
        .child(spacer());

    if spot.mode == CoPilotMode::Confirm
        && let Some(action_id) = spot.pending_action.clone()
    {
        actions = actions.child(action_chip_tx::<S>(
            "copilot-spotlight-confirm",
            tr("copilot.confirm_btn"),
            Tone::Primary,
            true,
            false,
            theme,
            move |s, tx| on_confirm(s, action_id.clone(), tx),
        ));
    }

    actions = actions.child(action_chip::<S>(
        "copilot-spotlight-dismiss",
        tr("copilot.dismiss_btn"),
        Tone::Subtle,
        false,
        false,
        theme,
        on_dismiss,
    ));

    let body = if spot.message.trim().is_empty() {
        format!("{} ({})", spot.label, spot.action_id)
    } else {
        spot.message.clone()
    };

    col()
        .key(COPILOT_SPOTLIGHT_KEY)
        .role("status")
        .label(format!("{}: {}", spot.label, body))
        .w(340.0)
        .max_w(380.0)
        .px(14.0)
        .py(12.0)
        .gap(8.0)
        .radius(10.0)
        .fill(theme.paper)
        .outline(1.5, 0.0, theme.accent)
        .pin(None, Some(48.0), Some(18.0), None)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .child(status_badge(badge_label, badge_tone, theme))
                .child(
                    text(spot.label.clone())
                        .font(theme.label_sm)
                        .color(theme.ink)
                        .truncate()
                        .shrink(),
                ),
        )
        .child(
            text(body)
                .font(theme.detail)
                .color(theme.muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        )
        .child(
            text(format!("{} · #{}", spot.action_id, spot.target_key))
                .font(theme.mono_xs)
                .color(theme.accent)
                .truncate(),
        )
        .child(actions)
}
