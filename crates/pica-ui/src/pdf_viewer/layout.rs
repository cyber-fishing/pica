use pica_pdf::{ContinuousLayout, PageInfo};

use crate::i18n::tr_fmt;

use super::{
    LADDER_STEPS_PER_DOUBLING, MAX_LADDER_STEPS, MAX_RASTER_DIMENSION, MAX_RASTER_PIXELS, MAX_ZOOM,
    MIN_RASTER_SCALE, MIN_ZOOM, OVERSCAN_MAX_SCALE, OVERSCAN_PAGES, WHEEL_ZOOM_PER_PIXEL,
    ZOOM_STEP,
};

/// How PDF pages size relative to the viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum PdfZoomMode {
    /// Fit each page's width to the viewport (default).
    #[default]
    FitWidth,
    /// Fit an entire page inside the viewport's width and height.
    FitPage,
    /// Explicit zoom scale clamped to [`MIN_ZOOM`]..=[`MAX_ZOOM`].
    Custom(f32),
}

impl PdfZoomMode {
    /// Constructs a clamped custom zoom mode.
    #[must_use]
    pub(crate) fn custom(scale: f32) -> Self {
        Self::Custom(Self::clamp_scale(scale))
    }

    /// Clamps `scale` into [`MIN_ZOOM`]..=[`MAX_ZOOM`]; non-finite values fall back to `1.0`.
    #[must_use]
    pub(crate) fn clamp_scale(scale: f32) -> f32 {
        if scale.is_finite() {
            scale.clamp(MIN_ZOOM, MAX_ZOOM)
        } else {
            1.0
        }
    }

    /// Resolves the logical pixels-per-point scale for a reference `page` inside `viewport`.
    #[must_use]
    pub(crate) fn scale(self, viewport: (f32, f32), margin: f32, page: (f32, f32)) -> f32 {
        match self {
            Self::FitWidth => fit_width_scale(viewport.0, margin, page.0),
            Self::FitPage => fit_page_scale(viewport, margin, page),
            Self::Custom(scale) => Self::clamp_scale(scale),
        }
    }

    /// Steps zoom in by one factor (`× 1.25`) from `current_scale`.
    #[must_use]
    pub(crate) fn zoom_in(current_scale: f32) -> Self {
        Self::stepped(current_scale, 1)
    }

    /// Steps zoom out by one factor (`÷ 1.25`) from `current_scale`.
    #[must_use]
    pub(crate) fn zoom_out(current_scale: f32) -> Self {
        Self::stepped(current_scale, -1)
    }

    /// Applies `steps` zoom increments (negative zooms out) from `current_scale`.
    #[must_use]
    pub(crate) fn stepped(current_scale: f32, steps: i32) -> Self {
        let base = if current_scale.is_finite() && current_scale > 0.0 {
            current_scale
        } else {
            1.0
        };
        Self::custom(base * ZOOM_STEP.powi(steps))
    }

    /// Resets zoom to [`Self::FitWidth`].
    #[must_use]
    pub(crate) const fn reset() -> Self {
        Self::FitWidth
    }

    /// Switches zoom to [`Self::FitPage`].
    #[must_use]
    pub(crate) const fn fit_page() -> Self {
        Self::FitPage
    }

    /// Toggles between [`Self::FitWidth`] and [`Self::FitPage`]; any custom scale returns to `FitWidth`.
    #[must_use]
    pub(crate) const fn toggle_fit(self) -> Self {
        match self {
            Self::FitWidth => Self::FitPage,
            Self::FitPage | Self::Custom(_) => Self::FitWidth,
        }
    }

    /// Scales by a trackpad pinch delta (`delta` of `0.1` means +10%).
    #[must_use]
    pub(crate) fn pinch_scale(current_scale: f32, delta: f32) -> Self {
        let base = if current_scale.is_finite() && current_scale > 0.0 {
            current_scale
        } else {
            1.0
        };
        let factor = if delta.is_finite() {
            (1.0 + delta).max(0.01)
        } else {
            1.0
        };
        Self::custom(base * factor)
    }

    /// Scales by a primary-modifier wheel delta (positive zooms in).
    #[must_use]
    pub(crate) fn wheel_zoom(current_scale: f32, delta_y: f32) -> Self {
        Self::pinch_scale(current_scale, delta_y * WHEEL_ZOOM_PER_PIXEL)
    }

    /// Rounded zoom percentage for the current mode and resolved scale.
    #[must_use]
    pub(crate) fn percent(self, resolved_scale: f32) -> u32 {
        let effective = match self {
            Self::Custom(s) => Self::clamp_scale(s),
            Self::FitWidth | Self::FitPage => Self::clamp_scale(resolved_scale),
        };
        (effective * 100.0).round() as u32
    }

    /// Localized percentage label (e.g. `"125%"`).
    #[must_use]
    pub(crate) fn percent_label(self, resolved_scale: f32) -> String {
        let pct = self.percent(resolved_scale);
        tr_fmt!("pdf.zoom_percent", percent => pct)
    }
}

/// Computes the scale that fits `page_width` inside `viewport_width` minus margins.
#[must_use]
pub(crate) fn fit_width_scale(viewport_width: f32, margin: f32, page_width: f32) -> f32 {
    let available = (viewport_width - 2.0 * margin).max(1.0);
    PdfZoomMode::clamp_scale(available / page_width.max(0.0001))
}

/// Computes the largest scale that fits a whole `page` inside `viewport` minus margins.
#[must_use]
pub(crate) fn fit_page_scale(viewport: (f32, f32), margin: f32, page: (f32, f32)) -> f32 {
    let by_width = fit_width_scale(viewport.0, margin, page.0);
    let by_height = (viewport.1 - 2.0 * margin).max(1.0) / page.1.max(0.0001);
    PdfZoomMode::clamp_scale(by_width.min(by_height))
}

/// Laddered raster scale bounded by pixel count and Rune's 8192 px texture side cap.
#[must_use]
pub(crate) fn raster_scale(logical: f32, device: f32, page: (f32, f32)) -> f32 {
    let wanted = (logical * device).max(0.01);
    let ladder = (wanted.log2() * LADDER_STEPS_PER_DOUBLING).ceil() / LADDER_STEPS_PER_DOUBLING;
    let area = (page.0 * page.1).max(1.0);
    let longest = page.0.max(page.1).max(1.0);
    let budget = (MAX_RASTER_PIXELS / area)
        .sqrt()
        .min(MAX_RASTER_DIMENSION / longest);
    ladder.exp2().min(budget).max(MIN_RASTER_SCALE)
}

pub(super) fn step_down_ladder(scale: f32) -> f32 {
    scale / (1.0 / LADDER_STEPS_PER_DOUBLING).exp2()
}

pub(super) fn overscan_for_scale(scale: f32) -> usize {
    if scale > OVERSCAN_MAX_SCALE {
        0
    } else {
        OVERSCAN_PAGES
    }
}

pub(super) fn raster_bytes(size: (f32, f32), scale: f32) -> usize {
    let side = |pts: f32| f64::from((pts * scale).ceil().max(1.0));
    (side(size.0) * side(size.1) * 4.0) as usize
}

pub(super) fn content_width(layout: &ContinuousLayout, margin: f32) -> f32 {
    layout.pages.iter().map(|p| p.width).fold(0.0_f32, f32::max) + 2.0 * margin
}

pub(super) fn page_scale(
    layout: &ContinuousLayout,
    pages: &[PageInfo],
    index: usize,
) -> Option<f32> {
    let info = pages.get(index)?;
    let slot = layout.pages.get(index)?;
    Some(slot.width / info.width.max(0.0001))
}

#[derive(Clone, Copy)]
pub(super) struct PageSpec {
    pub(super) index: usize,
    pub(super) size: (f32, f32),
    pub(super) scale: f32,
}

#[derive(Clone, Copy)]
pub(super) struct PlannedPage {
    pub(super) index: usize,
    pub(super) scale: f32,
}

pub(super) fn plan_frame(
    required: &[PageSpec],
    prefetch: &[PageSpec],
    budget: usize,
) -> Vec<PlannedPage> {
    let stepped = |scale: f32, steps: usize| -> f32 {
        (0..steps)
            .fold(scale, |s, _| step_down_ladder(s))
            .max(MIN_RASTER_SCALE.min(scale))
    };
    let total = |specs: &[PageSpec], steps: usize| -> usize {
        specs
            .iter()
            .map(|spec| raster_bytes(spec.size, stepped(spec.scale, steps)))
            .sum()
    };
    let mut steps = 0;
    while total(required, steps) > budget && steps < MAX_LADDER_STEPS {
        steps += 1;
    }
    let mut used = total(required, steps);
    let mut plan: Vec<PlannedPage> = required
        .iter()
        .map(|spec| PlannedPage {
            index: spec.index,
            scale: stepped(spec.scale, steps),
        })
        .collect();
    for spec in prefetch {
        let scale = stepped(spec.scale, steps);
        let bytes = raster_bytes(spec.size, scale);
        if used.saturating_add(bytes) <= budget {
            used = used.saturating_add(bytes);
            plan.push(PlannedPage {
                index: spec.index,
                scale,
            });
        }
    }
    plan
}
