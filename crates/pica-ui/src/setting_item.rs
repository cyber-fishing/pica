//! Unified Setting Item control protocol shared across Settings, Backup & Sync,
//! and Style/Syntax Studios.
//!
//! Every standard setting uses [`SettingItemMeta`] to enforce uniform alignment,
//! typography, hit targets, narrow-width wrapping, disabled reasoning, inline
//! validation errors, and separated trailing auxiliary actions (Browse, Reset).
//! Controls match value types:
//!
//! - **Boolean**: [`boolean_item`] reuses [`crate::theme::pica_switch`].
//! - **Discrete Enum (2–4 states)**: [`segmented_item`] reuses [`rune_kit::SegmentedControl`].
//! - **Large Discrete Enum (5+ / described options)**: [`radio_list_item`] builds an
//!   accessible `radiogroup` list (never an unnamed cycling button).
//! - **Integer / Decimal**: [`number_item`] reuses [`rune_kit::NumberField`] with
//!   explicit [`NumericSpec`] bounds, step, precision, unit, and live invalid-draft feedback.
//! - **Text / Path / Secret**: [`text_item`] reuses [`rune_kit::TextInput`] with an
//!   optional trailing auxiliary action slot.
//! - **Domain-specific editors**: [`custom_item`] wraps specialized controls in the
//!   identical outer shell.

use rune::{Color, El, InputMode, TextEdit, Tx, col, row, text};
use rune_kit::{
    NumberField as KitNumberField, NumberFieldState, RadioGroup, RadioItem, RadioSurface,
    SegmentedControl, State, TextInput,
};

use crate::i18n::tr_fmt;
use crate::theme::{WorkbenchTheme, pica_switch};

/// Arrangement of a Setting Item's header relative to its primary control.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SettingItemLayout {
    /// Horizontal row that wraps cleanly onto two lines in narrow containers.
    #[default]
    Inline,
    /// Stacked column (header on top, full-width control + trailing action below).
    Stacked,
}

/// Uniform external specification shared by every standard Setting Item.
pub(crate) struct SettingItemMeta {
    /// Stable unique key: primary control uses `key`, outer shell `{key}-item`,
    /// inline error `{key}-error`, disabled explanation `{key}-disabled-reason`.
    pub key: String,
    /// Localized title (also serves as the primary control's accessible name).
    pub title: String,
    /// Optional localized explanatory copy below the title.
    pub description: Option<String>,
    /// Optional compact current-value, unit, or range hint badge beside the title.
    pub hint: Option<String>,
    /// Explicit disabled state.
    pub disabled: bool,
    /// Explicit localized explanation rendered when `disabled` is `true`.
    pub disabled_reason: Option<String>,
    /// Inline validation error rendered in the uniform `role="alert"` slot.
    pub error: Option<String>,
    /// Inline (wrapping row) or stacked arrangement.
    pub layout: SettingItemLayout,
    /// Optional auxiliary trailing action (Browse, Reset, Probe) separated from the primary control.
    pub trailing_action: Option<El>,
}

impl SettingItemMeta {
    /// Creates a new Setting Item specification with stable `key` and localized `title`.
    #[must_use]
    pub(crate) fn new(key: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            title: title.into(),
            description: None,
            hint: None,
            disabled: false,
            disabled_reason: None,
            error: None,
            layout: SettingItemLayout::Inline,
            trailing_action: None,
        }
    }

    /// Attaches explanatory copy beneath the title.
    #[must_use]
    pub(crate) fn description(mut self, description: impl Into<String>) -> Self {
        let d = description.into();
        self.description = (!d.is_empty()).then_some(d);
        self
    }

    /// Marks the item disabled (`true`) or interactive (`false`).
    #[must_use]
    pub(crate) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Provides an explicit localized reason shown when [`Self::disabled`] is `true`.
    #[must_use]
    pub(crate) fn disabled_reason(mut self, reason: impl Into<String>) -> Self {
        let r = reason.into();
        self.disabled_reason = (!r.is_empty()).then_some(r);
        self
    }

    /// Attaches an inline validation error message (`role="alert"`).
    #[cfg_attr(not(test), allow(dead_code))]
    #[must_use]
    pub(crate) fn error(mut self, error: Option<String>) -> Self {
        self.error = error.filter(|e| !e.is_empty());
        self
    }

    /// Switches this item to [`SettingItemLayout::Stacked`].
    #[must_use]
    pub(crate) fn stacked(mut self) -> Self {
        self.layout = SettingItemLayout::Stacked;
        self
    }

    /// Places an auxiliary action control in the trailing slot separated from the primary control.
    #[must_use]
    pub(crate) fn trailing_action(mut self, action: El) -> Self {
        self.trailing_action = Some(action);
        self
    }

    fn effective_a11y_description(&self) -> Option<&str> {
        self.disabled
            .then_some(self.disabled_reason.as_deref())
            .flatten()
            .or(self.description.as_deref())
    }
}

/// Declarative numeric constraints for [`number_item`], derived directly from
/// canonical `pica-settings` bounds so no view invents ad-hoc ranges or steps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct NumericSpec {
    /// Inclusive lower bound.
    pub min: f64,
    /// Inclusive upper bound.
    pub max: f64,
    /// Single-step increment for stepper buttons and `Up`/`Down` keys.
    pub step: f64,
    /// Optional larger increment for `PageUp`/`PageDown`.
    pub page_step: Option<f64>,
    /// Maximum fractional decimal places (`0` enforces whole integers).
    pub decimals: u8,
    /// Pads trailing zeros to `decimals` when `true`.
    pub fixed_decimals: bool,
    /// Optional short unit suffix rendered inside the spinbutton (`"px"`, `"ms"`, `"×"`).
    pub unit: Option<&'static str>,
    /// Whether an empty field is permitted (`false` restores last valid value on commit).
    pub allow_empty: bool,
    /// Preferred spinbutton width in logical points (default `144.0`).
    pub width: f32,
}

impl NumericSpec {
    /// Creates an integer numeric constraint (`decimals = 0`, `allow_empty = false`).
    #[must_use]
    pub(crate) const fn integer(min: f64, max: f64, step: f64) -> Self {
        Self::decimal(min, max, step, 0)
    }

    /// Creates a decimal numeric constraint (`allow_empty = false`).
    #[must_use]
    pub(crate) const fn decimal(min: f64, max: f64, step: f64, decimals: u8) -> Self {
        Self {
            min,
            max,
            step,
            page_step: None,
            decimals,
            fixed_decimals: false,
            unit: None,
            allow_empty: false,
            width: 144.0,
        }
    }

    /// Sets the `PageUp`/`PageDown` step increment.
    #[must_use]
    pub(crate) const fn page_step(mut self, step: f64) -> Self {
        self.page_step = Some(step);
        self
    }

    /// Sets the displayed unit suffix (for example `"px"`, `"ms"`, or `"×"`).
    #[must_use]
    pub(crate) const fn unit(mut self, unit: &'static str) -> Self {
        self.unit = Some(unit);
        self
    }

    /// Overrides the preferred spinbutton width in logical points.
    #[must_use]
    pub(crate) const fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    /// Configures whether an empty input clears an optional numeric value.
    #[must_use]
    pub(crate) const fn allow_empty(mut self, allow: bool) -> Self {
        self.allow_empty = allow;
        self
    }

    /// Returns `true` when this field strictly accepts whole numbers only.
    #[must_use]
    pub(crate) const fn is_integer(self) -> bool {
        self.decimals == 0
    }

    /// Formats a bound cleanly without noisy `.0` suffixes.
    #[must_use]
    pub(crate) fn format_bound(self, value: f64) -> String {
        if self.is_integer() || (value.fract().abs() < 1e-9) {
            format!("{value:.0}")
        } else {
            let s = format!("{value:.prec$}", prec = usize::from(self.decimals));
            s.trim_end_matches('0').trim_end_matches('.').to_owned()
        }
    }

    /// Concise range & unit hint displayed beside the setting title (e.g. `"10–32 px"`).
    #[must_use]
    pub(crate) fn range_hint(self) -> String {
        let (min_s, max_s) = (self.format_bound(self.min), self.format_bound(self.max));
        match self.unit {
            Some(u) if !u.is_empty() => format!("{min_s}–{max_s} {u}"),
            _ => format!("{min_s}–{max_s}"),
        }
    }

    /// Produces a localized live validation message whenever `state` holds an
    /// invalid or out-of-range uncommitted draft.
    #[must_use]
    pub(crate) fn live_error(self, state: &NumberFieldState) -> Option<String> {
        let trimmed = state.text().trim();
        let (min_s, max_s) = (self.format_bound(self.min), self.format_bound(self.max));
        let invalid_msg = || {
            if self.is_integer() {
                tr_fmt!("settings.number_invalid_integer", min => min_s, max => max_s;
                    "Enter a whole number within the valid range.")
            } else {
                tr_fmt!("settings.number_invalid_decimal", min => min_s, max => max_s;
                    "Enter a valid number within the valid range.")
            }
        };
        if trimmed.is_empty() {
            return (state.is_invalid() && !self.allow_empty).then(invalid_msg);
        }
        if !state.is_invalid() && matches!(trimmed, "-" | "+" | "." | "-." | "+.") {
            return None;
        }
        if self.is_integer() && (trimmed.contains('.') || trimmed.contains(',')) {
            return Some(invalid_msg());
        }
        match trimmed.parse::<f64>() {
            Ok(v) if v.is_finite() => {
                if v < self.min || v > self.max {
                    Some(tr_fmt!(
                        "settings.number_out_of_range", min => min_s, max => max_s;
                        "Value is out of range."
                    ))
                } else {
                    state.is_invalid().then(invalid_msg)
                }
            }
            _ => Some(invalid_msg()),
        }
    }
}

/// Option descriptor for [`radio_list_item`] when a discrete setting has many
/// choices or verbose per-option descriptions.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RadioOption {
    /// Localized display label.
    pub label: String,
    /// Optional secondary description beneath the option label.
    pub description: Option<String>,
    /// Whether this individual option is disabled.
    pub disabled: bool,
}

/// Configuration for [`text_item`].
#[derive(Clone, Debug)]
pub(crate) struct TextItemOptions {
    /// Placeholder text rendered when the field is empty.
    pub placeholder: String,
    /// Input mode hint (`Text`, `Url`, etc.).
    pub mode: InputMode,
    /// Masks input glyphs for credentials and secrets when `true`.
    pub secret: bool,
    /// Optional fixed width in logical points (`None` fills the control slot).
    pub width: Option<f32>,
}

impl Default for TextItemOptions {
    fn default() -> Self {
        Self {
            placeholder: String::new(),
            mode: InputMode::Text,
            secret: false,
            width: None,
        }
    }
}

/// Builds a uniform **Boolean** Setting Item backed by [`pica_switch`].
pub(crate) fn boolean_item<S: 'static>(
    meta: SettingItemMeta,
    checked: bool,
    theme: WorkbenchTheme,
    on_toggle: impl Fn(&mut S) + 'static,
) -> El {
    let mut sw = pica_switch(
        checked,
        meta.title.clone(),
        false,
        meta.disabled,
        theme,
        on_toggle,
    )
    .key(meta.key.clone());
    if let Some(desc) = meta.effective_a11y_description() {
        sw = sw.description(desc.to_owned());
    }
    render_shell(meta, sw, theme)
}

/// Builds a uniform **Discrete Enum (2–4 states)** Setting Item backed by
/// [`rune_kit::SegmentedControl`].
pub(crate) fn segmented_item<S: 'static>(
    meta: SettingItemMeta,
    labels: &[String],
    selected: Option<usize>,
    max_width: Option<f32>,
    theme: WorkbenchTheme,
    on_pick: impl Fn(&mut S, usize, &mut Tx) + Clone + 'static,
) -> El {
    let kit = theme.kit();
    let mut seg = SegmentedControl::new(labels, selected)
        .label(meta.title.clone())
        .width(None);
    if meta.disabled {
        for idx in 0..labels.len() {
            seg = seg.segment_state(idx, State::Disabled);
        }
    } else {
        seg = seg.on_pick(on_pick);
    }
    let built = seg.build(&kit).key(meta.key.clone()).min_w(0.0);
    let mut wrapper = col().w_full().min_w(0.0).child(built);
    if let Some(mw) = max_width {
        wrapper = wrapper.max_w(mw);
    }
    render_shell(meta, wrapper, theme)
}

/// Builds a uniform **Radio List** Setting Item backed by [`rune_kit::RadioGroup`]
/// for large discrete option sets (5+ states or options with descriptions).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn radio_list_item<S: 'static>(
    meta: SettingItemMeta,
    options: &[RadioOption],
    selected: Option<usize>,
    theme: WorkbenchTheme,
    on_pick: impl Fn(&mut S, usize) + Clone + 'static,
) -> El {
    let kit = theme.kit();
    let mut group = RadioGroup::new()
        .disabled(meta.disabled)
        .invalid(meta.error.is_some())
        .surface(RadioSurface::Layer1);
    for (idx, opt) in options.iter().enumerate() {
        let on = selected == Some(idx);
        let mut item = RadioItem::new(opt.label.clone(), on).disabled(opt.disabled);
        if let Some(desc) = opt.description.as_deref().filter(|d| !d.is_empty()) {
            item = item.description(desc);
        }
        if !meta.disabled && !opt.disabled {
            let pick = on_pick.clone();
            item = item.on_select(move |host: &mut S| pick(host, idx));
        }
        group = group.item(item);
    }
    let built = group
        .build(&kit)
        .key(meta.key.clone())
        .label(meta.title.clone())
        .w_full()
        .min_w(0.0);
    render_shell(meta, built, theme)
}

/// Builds a uniform **Integer / Decimal** Setting Item backed by [`rune_kit::NumberField`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn number_item<S: 'static>(
    mut meta: SettingItemMeta,
    state: &NumberFieldState,
    controlled_value: Option<f64>,
    spec: NumericSpec,
    theme: WorkbenchTheme,
    on_edit: impl for<'a> Fn(&'a mut S) -> &'a mut NumberFieldState + 'static,
    on_change: impl Fn(&mut S, Option<f64>, &mut Tx) + 'static,
    on_commit: impl Fn(&mut S, Option<f64>, &mut Tx) + 'static,
) -> El {
    let kit = theme.kit();
    if meta.hint.is_none() {
        meta.hint = Some(spec.range_hint());
    }
    if meta.error.is_none() && !meta.disabled {
        meta.error = spec.live_error(state);
    }
    let mut field = KitNumberField::new(state)
        .label(meta.title.clone())
        .range(spec.min..=spec.max)
        .step(spec.step)
        .decimals(spec.decimals)
        .fixed_decimals(spec.fixed_decimals)
        .allow_empty(spec.allow_empty)
        .stepper(true)
        .width(None)
        .disabled(meta.disabled)
        .invalid(meta.error.is_some())
        .on_edit(on_edit)
        .on_change_tx(on_change)
        .on_commit_tx(on_commit);
    if let Some(ps) = spec.page_step {
        field = field.page_step(ps);
    }
    if let Some(unit) = spec.unit {
        field = field.suffix(unit);
    }
    if let Some(v) = controlled_value {
        field = field.controlled_value(Some(v));
    }
    if let Some(desc) = meta.effective_a11y_description() {
        field = field.description(desc.to_owned());
    }
    let built = field
        .build(&kit)
        .key(meta.key.clone())
        .w(spec.width)
        .max_w(spec.width)
        .min_w(0.0)
        .shrink_by(1.0);
    render_shell(meta, built, theme)
}

/// Builds a uniform **Text / Path / Secret** Setting Item backed by [`rune_kit::TextInput`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn text_item<S: 'static>(
    meta: SettingItemMeta,
    value: &TextEdit,
    opts: TextItemOptions,
    theme: WorkbenchTheme,
    on_edit: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + 'static,
    on_change: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let kit = theme.kit();
    let mut input = TextInput::new(value)
        .label(meta.title.clone())
        .placeholder(opts.placeholder)
        .input_mode(opts.mode)
        .width(opts.width)
        .disabled(meta.disabled)
        .invalid(meta.error.is_some())
        .on_edit(on_edit)
        .on_change(on_change);
    if opts.secret {
        input = input.secure();
    }
    if let Some(desc) = meta.effective_a11y_description() {
        input = input.description(desc.to_owned());
    }
    let mut built = input.build(&kit).key(meta.key.clone()).min_w(0.0);
    if opts.width.is_none() {
        built = built.grow(1.0);
    }
    render_shell(meta, built, theme)
}

/// Wraps any domain-specific control in the identical Setting Item shell.
#[must_use]
pub(crate) fn custom_item(meta: SettingItemMeta, control: El, theme: WorkbenchTheme) -> El {
    render_shell(meta, control, theme)
}

fn wrapped_text(content: String, font: rune::TextStyle, color: Color) -> El {
    text(content)
        .font(font)
        .color(color)
        .w_full()
        .min_w(0.0)
        .wrap_anywhere()
}

fn render_shell(meta: SettingItemMeta, control: El, theme: WorkbenchTheme) -> El {
    let title_color = if meta.disabled {
        theme.muted
    } else {
        theme.ink
    };
    let mut header =
        col()
            .min_w(0.0)
            .gap(2.0)
            .child(wrapped_text(meta.title, theme.label_sm, title_color));
    if let Some(hint) = meta.hint {
        header = header.child(
            row().w_full().min_w(0.0).child(
                row()
                    .shrink_by(1.0)
                    .min_w(0.0)
                    .px(6.0)
                    .py(1.5)
                    .radius(4.0)
                    .fill(theme.sunken)
                    .child(
                        text(hint)
                            .font(theme.mono_xs)
                            .color(theme.muted)
                            .min_w(0.0)
                            .wrap_anywhere(),
                    ),
            ),
        );
    }
    if let Some(desc) = meta.description {
        header = header.child(wrapped_text(desc, theme.detail, theme.muted));
    }

    let mut slot = match meta.layout {
        SettingItemLayout::Inline => row()
            .shrink_by(1.0)
            .min_w(0.0)
            .flex_wrap()
            .items_center()
            .gap(8.0),
        SettingItemLayout::Stacked => row()
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .items_center()
            .gap(8.0),
    }
    .child(control);
    if let Some(trailing) = meta.trailing_action {
        slot = slot.child(trailing);
    }
    let mut root = col()
        .key(format!("{}-item", meta.key))
        .w_full()
        .min_w(0.0)
        .gap(6.0);
    root = match meta.layout {
        SettingItemLayout::Inline => root.child(
            row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(10.0)
                .child(header.grow(1.0).min_w(0.0))
                .child(slot),
        ),
        SettingItemLayout::Stacked => root.child(header.w_full()).child(slot),
    };

    if meta.disabled
        && let Some(reason) = meta.disabled_reason
    {
        root = root.child(
            wrapped_text(reason, theme.caption, theme.muted)
                .key(format!("{}-disabled-reason", meta.key)),
        );
    }
    if let Some(err) = meta.error {
        root = root.child(
            wrapped_text(err, theme.caption, theme.error)
                .key(format!("{}-error", meta.key))
                .role("alert"),
        );
    }
    root
}
