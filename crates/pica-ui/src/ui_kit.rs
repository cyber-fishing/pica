//! Shared Rune UI primitives, overlay shells, and cross-panel utilities for `pica-ui`.
//!
//! Static containers (`card`, `sunken_card`, `status_badge`, `action_chip`) stay
//! strictly opaque/tonal with zero persistent `.backdrop_blur(...)` (honoring `#500`),
//! while floating overlays (`modal_shell`, `spotlight_modal`) route through
//! [`crate::theme::frosted_surface`] (`SystemMaterial::Popover`). Every interactive
//! control preserves accessible roles, labels, keyboard focus rings, and stable keys.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use pica_export::{SiteIssue, SiteIssueKind};
use rune::{
    Color, Cursor, El, InputMode, KeyEvent, Phase, Spring, SpringPair, TextEdit, Transition, Tx,
    col, el, row, spacer, text, text_input,
};
use rune_kit::{Button, ButtonVariant, Dialog, Kit};

use crate::i18n;
use crate::status_chrome::ToastSeverity;
use crate::theme::{WorkbenchTheme, focus_color, frosted_surface};

/// Semantic tonal family shared across badges, chips, banners, and status indicators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tone {
    Neutral,
    Subtle,
    Accent,
    Primary,
    Success,
    Warning,
    Danger,
}

/// Shared terminal toast specification (used by Document Export and Static Site Export).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RevealToast {
    /// Toast severity.
    pub kind: ToastSeverity,
    /// Localized toast body text.
    pub message: String,
    /// Optional path to reveal in the OS file manager on action click.
    pub reveal_path: Option<PathBuf>,
    /// Localized label for the reveal action button, when present.
    pub reveal_label: Option<String>,
}

/// Shared transient panel notice routed to workbench toasts (GitHub, Publish, etc.).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PanelNotice<A = ()> {
    /// Notice severity.
    pub kind: ToastSeverity,
    /// Localized user-facing message.
    pub message: String,
    /// Optional follow-up action attached to the toast.
    pub action: Option<A>,
}

fn tone_colors(tone: Tone, active: bool, theme: WorkbenchTheme) -> (Color, Color, Color) {
    let soft = if theme.dark { 0.16 } else { 0.10 };
    let soft_hover = if theme.dark { 0.24 } else { 0.16 };
    match tone {
        Tone::Neutral => {
            let fill = if active {
                theme.raised
            } else {
                Color::TRANSPARENT
            };
            let hover = if active { theme.raised } else { theme.hover };
            let ink = if active { theme.ink } else { theme.muted };
            (fill, hover, ink)
        }
        Tone::Subtle => (
            theme.sunken,
            theme.hover,
            if active { theme.ink } else { theme.muted },
        ),
        Tone::Accent => (
            theme.accent.alpha(soft),
            theme.accent.alpha(soft_hover),
            theme.accent,
        ),
        Tone::Primary => (
            theme.accent,
            theme.accent.alpha(0.88),
            theme.kit().c.text_contrast,
        ),
        Tone::Success => (
            theme.saved.alpha(soft),
            theme.saved.alpha(soft_hover),
            theme.saved,
        ),
        Tone::Warning => (
            theme.warning.alpha(soft),
            theme.warning.alpha(soft_hover),
            theme.warning,
        ),
        Tone::Danger => (
            theme.error.alpha(soft),
            theme.error.alpha(soft_hover),
            theme.error,
        ),
    }
}

/// Elevated paper card container (opaque tonal surface, zero `backdrop_blur`).
#[must_use]
pub(crate) fn card(theme: WorkbenchTheme) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .radius(8.0)
        .fill(theme.paper)
        .border(1.0, theme.rule)
}

/// Recessed sunken card container (opaque tonal surface, zero `backdrop_blur`).
#[must_use]
pub(crate) fn sunken_card(theme: WorkbenchTheme) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(10.0)
        .gap(6.0)
        .radius(7.0)
        .fill(theme.sunken)
        .border(1.0, theme.rule.alpha(0.6))
}

/// Accessible clickable row with standard button role, cursor, hover wash, and focus ring.
#[must_use]
pub(crate) fn button_base(
    key: impl Into<String>,
    label: impl Into<String>,
    theme: WorkbenchTheme,
) -> El {
    row()
        .key(key.into())
        .role("button")
        .label(label.into())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .hover(theme.hover)
        .focus_ring(1.5, 1.0, focus_color(theme))
}

/// Compact pill-style interactive button without `&mut Tx`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn action_chip<S: 'static>(
    key: impl Into<String>,
    label: impl Into<String>,
    tone: Tone,
    active: bool,
    disabled: bool,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    action_chip_tx(key, label, tone, active, disabled, theme, move |s, _tx| {
        on_press(s);
    })
}

/// Compact pill-style interactive button receiving `(&mut S, &mut Tx)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn action_chip_tx<S: 'static>(
    key: impl Into<String>,
    label: impl Into<String>,
    tone: Tone,
    active: bool,
    disabled: bool,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let label_str = label.into();
    let (fill, hover, ink) = tone_colors(tone, active, theme);
    let height = if tone == Tone::Primary { 28.0 } else { 24.0 };
    let px = if tone == Tone::Primary { 12.0 } else { 9.0 };
    let radius = if tone == Tone::Primary { 6.0 } else { 5.0 };
    let font = if tone == Tone::Primary {
        theme.label_sm
    } else if active || matches!(tone, Tone::Accent | Tone::Danger | Tone::Success) {
        theme.caption_strong
    } else {
        theme.caption
    };

    let mut btn = row()
        .key(key.into())
        .shrink_by(0.0)
        .role("button")
        .label(label_str.clone())
        .checked(active)
        .disabled(disabled)
        .h(height)
        .px(px)
        .center()
        .radius(radius)
        .fill(if disabled { fill.alpha(0.45) } else { fill })
        .focus_ring(1.5, 1.0, focus_color(theme));
    if !disabled {
        btn = btn
            .focusable(true)
            .cursor(Cursor::Pointer)
            .hover(hover)
            .on_press_tx(on_press);
    }
    btn.child(
        text(label_str)
            .font(font)
            .color(if disabled { ink.alpha(0.55) } else { ink })
            .a11y_hidden(),
    )
}

/// Compact square icon / glyph button without `&mut Tx`.
pub(crate) fn icon_button<S: 'static>(
    key: impl Into<String>,
    glyph: impl Into<String>,
    a11y_label: impl Into<String>,
    size: f32,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    icon_button_tx(key, glyph, a11y_label, size, theme, move |s, _tx| {
        on_press(s);
    })
}

/// Compact square icon / glyph button receiving `(&mut S, &mut Tx)`.
pub(crate) fn icon_button_tx<S: 'static>(
    key: impl Into<String>,
    glyph: impl Into<String>,
    a11y_label: impl Into<String>,
    size: f32,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let glyph_str = glyph.into();
    let label_str = a11y_label.into();
    row()
        .key(key.into())
        .shrink_by(0.0)
        .role("button")
        .label(label_str)
        .focusable(true)
        .size(size, size)
        .center()
        .radius(5.0)
        .cursor(Cursor::Pointer)
        .hover(theme.hover)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press_tx(on_press)
        .child(
            text(glyph_str)
                .font(theme.ui)
                .color(theme.muted)
                .a11y_hidden(),
        )
}

/// Compact non-interactive tonal status pill.
#[must_use]
pub(crate) fn status_badge(label: impl Into<String>, tone: Tone, theme: WorkbenchTheme) -> El {
    let (fill, _hover, ink) = tone_colors(tone, true, theme);
    row()
        .shrink_by(0.0)
        .px(7.0)
        .py(2.0)
        .radius(999.0)
        .center()
        .fill(fill)
        .child(text(label.into()).font(theme.micro).color(ink))
}

/// Compact `label + value` pill for stats and metadata summaries.
#[must_use]
pub(crate) fn stat_pill(label: String, value: String, theme: WorkbenchTheme) -> El {
    row()
        .shrink_by(0.0)
        .px(8.0)
        .py(4.0)
        .gap(5.0)
        .items_center()
        .radius(6.0)
        .fill(theme.sunken)
        .border(1.0, theme.rule.alpha(0.7))
        .child(text(label).font(theme.micro).color(theme.muted))
        .child(text(value).font(theme.mono_xs).color(theme.ink))
}

/// Full-width opaque tonal alert/notice banner (zero `backdrop_blur`).
#[must_use]
pub(crate) fn notice_banner(
    key: &'static str,
    message: impl Into<String>,
    tone: Tone,
    theme: WorkbenchTheme,
) -> El {
    let (fill, _hover, ink) = tone_colors(tone, true, theme);
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(7.0)
        .radius(6.0)
        .fill(fill)
        .border(1.0, ink.alpha(0.35))
        .child(
            text(message.into())
                .font(theme.detail)
                .color(ink)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        )
}

/// Section header row with a compact label and optional right-aligned trailing element.
#[must_use]
pub(crate) fn section_header(
    title: impl Into<String>,
    trailing: Option<El>,
    theme: WorkbenchTheme,
) -> El {
    let mut header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(
            text(title.into())
                .font(theme.label_sm)
                .color(theme.ink)
                .truncate()
                .shrink(),
        )
        .child(spacer());
    if let Some(end) = trailing {
        header = header.child(end);
    }
    header
}

/// Centered empty / zero-match guidance block with accessible status semantics.
#[must_use]
pub(crate) fn empty_state(
    key: impl Into<String>,
    heading: impl Into<String>,
    hint: Option<String>,
    theme: WorkbenchTheme,
) -> El {
    let heading_str = heading.into();
    let label = match &hint {
        Some(h) if !h.is_empty() => format!("{heading_str}. {h}"),
        _ => heading_str.clone(),
    };
    let mut box_el = col()
        .key(key.into())
        .role("status")
        .label(label)
        .w_full()
        .px(16.0)
        .py(24.0)
        .gap(4.0)
        .items_center()
        .child(
            text(heading_str)
                .font(theme.ui)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    if let Some(h) = hint {
        box_el = box_el.child(
            text(h)
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere()
                .a11y_hidden(),
        );
    }
    box_el
}

/// Styled single-line text input with consistent Pica focus ring and surface styling.
#[allow(clippy::too_many_arguments)]
pub(crate) fn single_line_input<S: 'static>(
    key: &'static str,
    value: &TextEdit,
    mode: InputMode,
    placeholder: impl Into<String>,
    autofocus: bool,
    theme: WorkbenchTheme,
    on_edit: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + 'static,
) -> El {
    let mut input = text_input(value, theme.ui)
        .key(key)
        .role("textbox")
        .single_line()
        .input_mode(mode)
        .placeholder(placeholder.into(), theme.muted)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .w_full()
        .px(10.0)
        .py(7.0)
        .radius(6.0)
        .fill(theme.paper)
        .outline(1.0, 0.0, theme.rule)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_edit(on_edit);
    if autofocus {
        input = input.autofocus();
    }
    input
}

/// Labeled single-line text input with consistent Pica focus ring and surface styling.
#[allow(clippy::too_many_arguments)]
pub(crate) fn labeled_input<S: 'static>(
    key: &'static str,
    label: impl Into<String>,
    value: &TextEdit,
    placeholder: impl Into<String>,
    theme: WorkbenchTheme,
    on_edit: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + 'static,
    on_change: impl Fn(&mut S, &mut Tx) + 'static,
    on_submit: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let label_str = label.into();
    col()
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(
            text(label_str.clone())
                .font(theme.caption)
                .color(theme.muted),
        )
        .child(
            single_line_input(
                key,
                value,
                InputMode::Text,
                placeholder,
                false,
                theme,
                on_edit,
            )
            .label(label_str)
            .on_input_change(on_change)
            .on_submit(on_submit),
        )
}

/// Standard `Cancel` + `Confirm` dialog footer row.
#[allow(clippy::too_many_arguments)]
pub(crate) fn dialog_footer<S: 'static>(
    kit: &Kit,
    cancel_label: String,
    on_cancel: impl Fn(&mut S) + 'static,
    confirm_label: String,
    confirm_variant: ButtonVariant,
    confirm_disabled: bool,
    on_confirm: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    row()
        .gap(8.0)
        .child(
            Button::new(cancel_label)
                .variant(ButtonVariant::Neutral)
                .on_press(on_cancel)
                .build(kit),
        )
        .child(
            Button::new(confirm_label)
                .variant(confirm_variant)
                .disabled(confirm_disabled)
                .on_press_tx(on_confirm)
                .build(kit),
        )
}

/// Mounts a standard padded `rune_kit::Dialog` with soft-broken title into `overlays`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn mount_dialog<S: 'static>(
    key: &'static str,
    title: &str,
    description: Option<&str>,
    width: f32,
    height: Option<f32>,
    body: El,
    footer: El,
    on_close: impl Fn(&mut S) + Clone + 'static,
    kit: &Kit,
    overlays: &mut Vec<El>,
) {
    let mut dlg = Dialog::new(key, crate::text_bounds::soft_break_unbreakable(title))
        .open(true)
        .width(width)
        .body_padded(true)
        .child(body)
        .footer(footer)
        .on_close(on_close);
    if let Some(desc) = description {
        dlg = dlg.description(crate::text_bounds::soft_break_unbreakable(desc));
    }
    dlg = match height {
        Some(h) => dlg.height(h),
        None => dlg.fit(),
    };
    dlg.build(kit, overlays);
}

/// Derives a `rune-kit::Kit` whose primary dialog surface uses Pica's calm frosted tint.
#[must_use]
pub(crate) fn frosted_dialog_kit(theme: WorkbenchTheme) -> Kit {
    let mut kit = theme.kit();
    kit.c.layer_01 = theme.raised.alpha(if theme.dark { 0.88 } else { 0.92 });
    kit
}

fn overlay_transition(initial_scale: f32) -> Transition {
    Transition::scale(initial_scale)
        .combined(Transition::opacity())
        .springs(SpringPair::new(Spring::SNAPPY, Spring::SMOOTH))
}

/// Centered frosted modal overlay shell with scrim, focus trap, and spring entrance.
#[allow(clippy::too_many_arguments)]
pub(crate) fn modal_shell<S: 'static>(
    overlay_key: &'static str,
    panel_key: &'static str,
    a11y_label: impl Into<String>,
    max_w: f32,
    max_h: f32,
    theme: WorkbenchTheme,
    on_dismiss: impl Fn(&mut S) + 'static,
    panel: El,
) -> El {
    let label = a11y_label.into();
    let card = frosted_surface(
        panel
            .key(panel_key)
            .role("dialog")
            .label(label.clone())
            .w_full()
            .max_w(max_w)
            .h_full()
            .max_h(max_h)
            .clip_rounded(10.0)
            .transition(overlay_transition(0.97)),
        theme,
        10.0,
    );
    row()
        .key(overlay_key)
        .role("dialog")
        .label(label)
        .w_full()
        .h_full()
        .px(20.0)
        .py(20.0)
        .absolute(0.0, 0.0)
        .fill(theme.kit().c.scrim)
        .center()
        .modal(true, on_dismiss)
        .child(card)
}

type ModalDismissFn<S> = Box<dyn Fn(&mut S)>;
type BackdropDismissTxFn<S> = Box<dyn Fn(&mut S, &mut Tx)>;

/// Dismissal strategy for [`spotlight_modal`].
pub(crate) enum SpotlightDismiss<S: 'static> {
    /// Traps focus and dismisses on outside click via Rune's `.modal(true, ...)`.
    Modal(ModalDismissFn<S>),
    /// Dismisses on scrim press with `&mut Tx` (e.g. to restore editor focus).
    BackdropTx(BackdropDismissTxFn<S>),
}

/// Geometry and keying parameters for [`spotlight_modal`].
pub(crate) struct SpotlightConfig {
    pub overlay_key: &'static str,
    pub panel_key: &'static str,
    pub a11y_label: String,
    pub max_w: f32,
    pub max_h: Option<f32>,
    /// `None` centers vertically; `Some(pt)` pins top-aligned with top inset `pt`.
    pub top_inset: Option<f32>,
    pub pad: f32,
    pub gap: f32,
    pub radius: f32,
    pub initial_scale: f32,
}

/// Shared frosted Spotlight overlay shell used by Command Palette (`Mod+Shift+P`)
/// and Quick Open (`Mod+P`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn spotlight_modal<S: 'static>(
    config: SpotlightConfig,
    theme: WorkbenchTheme,
    header: Option<El>,
    search_input: El,
    divider: bool,
    body: El,
    dismiss: SpotlightDismiss<S>,
    on_key_preview: impl Fn(&mut S, &KeyEvent, &mut Tx) -> bool + 'static,
) -> El {
    let mut panel = col()
        .key(config.panel_key)
        .w_full()
        .max_w(config.max_w)
        .px(config.pad)
        .py(config.pad)
        .gap(config.gap);
    if let Some(mh) = config.max_h {
        panel = panel.max_h(mh);
    }
    if let Some(hdr) = header {
        panel = panel.child(hdr);
    }
    panel = panel.child(search_input);
    if divider {
        panel = panel.child(el().w_full().h(1.0).fill(theme.rule));
    }
    panel = panel.child(body);

    let card = frosted_surface(panel, theme, config.radius)
        .transition(overlay_transition(config.initial_scale));

    let mut overlay = col()
        .key(config.overlay_key)
        .role("dialog")
        .label(config.a11y_label)
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .px(16.0)
        .fill(theme.kit().c.scrim);
    overlay = match config.top_inset {
        Some(top) => overlay.items_center().pt(top),
        None => overlay.center(),
    };
    overlay = match dismiss {
        SpotlightDismiss::Modal(cb) => overlay.modal(true, cb),
        SpotlightDismiss::BackdropTx(cb) => overlay.on_press_tx(cb),
    };
    overlay.on_key_preview(on_key_preview).child(card)
}

/// Zero-rebuild draggable vertical resize separator (left sidebar & right outline).
///
/// Updates Taffy layout live during pointer drag (`tx.live_only()`) with zero
/// `view()` rebuilds, resets to `default_w` on double-click, and commits final
/// width on release (`tx.instant()`). `delta_sign` is `+1.0` when dragging right
/// widens the target (left sidebar) and `-1.0` when dragging left widens it (right panel).
#[allow(clippy::too_many_arguments)]
pub(crate) fn resize_handle<S: 'static>(
    key: &'static str,
    a11y_label: &'static str,
    min_w: f32,
    max_w: f32,
    default_w: f32,
    delta_sign: f32,
    theme: WorkbenchTheme,
    read_width: impl Fn(&S) -> Option<f32> + 'static,
    set_live: impl Fn(&mut S, f32) + 'static,
    commit: impl Fn(&mut S, f32) + 'static,
) -> El {
    row()
        .key(key)
        .role("separator")
        .label(a11y_label)
        .w(6.0)
        .shrink_by(0.0)
        .h_full()
        .justify_center()
        .cursor(Cursor::ResizeEw)
        .hover(theme.accent.alpha(0.32))
        .on_drag(move |state: &mut S, drag, tx| {
            let Some(current) = read_width(state) else {
                return;
            };
            match drag.phase {
                Phase::Down if drag.clicks >= 2 => {
                    commit(state, default_w);
                    tx.instant();
                }
                Phase::Down => {
                    drag.data = current.clamp(min_w, max_w);
                    tx.live_only();
                }
                Phase::Move => {
                    let next = (drag.data + drag.dx * delta_sign)
                        .round()
                        .clamp(min_w, max_w);
                    set_live(state, next);
                    tx.live_only();
                }
                Phase::Up => {
                    let final_w = if drag.cancelled() {
                        drag.data
                    } else {
                        (drag.data + drag.dx * delta_sign)
                            .round()
                            .clamp(min_w, max_w)
                    };
                    commit(state, final_w);
                    tx.instant();
                }
            }
        })
}

// ---------------------------------------------------------------------------
// Cross-panel utilities
// ---------------------------------------------------------------------------

/// Formats a byte count into a compact human-readable label
/// (`0 B`, `842 B`, `14.2 KB`, `42.8 MB`, `1.24 GB`).
#[must_use]
pub(crate) fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MIB {
        format!("{:.1} KB", b / KIB)
    } else if b < GIB {
        format!("{:.1} MB", b / MIB)
    } else {
        format!("{:.2} GB", b / GIB)
    }
}

/// Atomically writes `bytes` to `path` via a unique sibling temp file, `sync_all`,
/// and atomic rename (cleaning up the temp file on failure).
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) {
    static NEXT_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let seq = NEXT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let stem = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("pica.tmp");
    let tmp = path.with_file_name(format!(".{stem}.{pid}.{seq}.tmp"));
    if let Ok(mut file) = std::fs::File::create(&tmp) {
        use std::io::Write as _;
        if file.write_all(bytes).is_ok() {
            let _ = file.sync_all();
            drop(file);
            if std::fs::rename(&tmp, path).is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
        } else {
            drop(file);
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

/// Safe HTTP(S) check for published site addresses before displaying or opening them.
#[must_use]
pub(crate) fn is_site_link(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://"))
        && pica_markdown::is_safe_url(url, false)
}

/// Localized one-line summary for a static-site [`SiteIssue`].
#[must_use]
pub(crate) fn issue_line(issue: &SiteIssue) -> String {
    let key = match issue.kind {
        SiteIssueKind::BrokenLink => "site_export.issue_broken_link",
        SiteIssueKind::MissingAnchor => "site_export.issue_missing_anchor",
        SiteIssueKind::SkippedResource => "site_export.issue_skipped",
        SiteIssueKind::HiddenTarget => "site_export.issue_hidden_target",
        SiteIssueKind::UnclearVisibility => "site_export.issue_unclear_visibility",
    };
    format!("{}: {} {}", issue.page, i18n::tr(key), issue.target)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn format_bytes_scales_cleanly_across_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.00 GB");
    }

    #[test]
    fn write_atomic_persists_without_leaving_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("nested/state.json");
        write_atomic(&target, br#"{"ok":true}"#);
        assert_eq!(std::fs::read(&target).unwrap(), br#"{"ok":true}"#);
        let entries: Vec<_> = std::fs::read_dir(dir.path().join("nested"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["state.json"]);
    }

    #[test]
    fn is_site_link_allows_http_https_and_rejects_unsafe_schemes() {
        assert!(is_site_link("https://example.org/docs/"));
        assert!(is_site_link("http://docs.example.org/"));
        assert!(!is_site_link("javascript:alert(1)"));
        assert!(!is_site_link("file:///etc/passwd"));
    }
}
