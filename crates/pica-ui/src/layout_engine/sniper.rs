//! Pure Sans-IO Adversarial Layout Margin Sniper (#594 Phase 2).
//!
//! Models every layout invariant as a continuous Safety Margin and uses
//! deterministic Beam Search / hill-climbing across extreme typography,
//! viewport, custom-syntax, and margin-rail parameter combinations to actively
//! push the tightest safety margins toward `0` (or negative, catching any
//! constraint violation), returning the Top-N tightest configs for end-to-end
//! verification inside headless `TestRuntime + layout_audit`.

#![cfg(test)]

use pica_editor::ProjectionPolicy;
use pica_markdown::{CustomBlockRule, CustomInlineRule, CustomSyntaxRuleSet};
use pica_settings::{
    BlockStyleOverride, HeadingBadgeMode, LiveLineNumbersMode, SyntaxStylesSettings,
    TypographySettings,
};

use crate::theme::WorkbenchTheme;

use super::DocumentStyleSheet;
use super::custom::ResolvedCustomBlockBox;
use super::page_rail::{PAGE_RAIL_MIN_CONTENT_WIDTH, PAGE_RAIL_MIN_OUTER_PAD, ResolvedPageRail};

/// One candidate parameter point explored by the Layout Margin Sniper.
#[derive(Clone, Debug)]
pub(crate) struct LayoutSniperCandidate {
    /// Body font size (`10.0..=32.0`).
    pub font_size: f32,
    /// Line height ratio (`1.2..=2.2`).
    pub line_height: f32,
    /// Desired side page margin (`12.0..=180.0`).
    pub page_margin: f32,
    /// Max reading column width (`480.0..=2400.0`).
    pub max_line_width: f32,
    /// Heading H1 font scale override (`0.75..=2.50`).
    pub h1_scale: f32,
    /// Hostile custom inline font scale (`0.75..=1.35`).
    pub custom_inline_scale: f32,
    /// Blockquote left border width (`0.0..=6.0`).
    pub border_left: f32,
    /// Hostile requested horizontal padding (`0.0..=36.0`).
    pub padding_x: f32,
    /// Viewport / editor pane width (`360.0..=2200.0`).
    pub viewport_w: f32,
    /// Left-margin source line numbers policy.
    pub live_line_numbers: LiveLineNumbersMode,
    /// Heading badge placement policy.
    pub heading_badge: HeadingBadgeMode,
    /// Dark vs light theme flag.
    pub dark: bool,
}

impl LayoutSniperCandidate {
    /// Converts this candidate into [`TypographySettings`], [`SyntaxStylesSettings`],
    /// and [`CustomSyntaxRuleSet`] for stylesheet & headless runtime verification.
    #[must_use]
    pub(crate) fn to_settings(
        &self,
    ) -> (
        TypographySettings,
        SyntaxStylesSettings,
        CustomSyntaxRuleSet,
    ) {
        let typography = TypographySettings {
            font_size: self.font_size,
            line_height: self.line_height,
            page_margin: self.page_margin,
            max_line_width: self.max_line_width,
            live_line_numbers: self.live_line_numbers,
            heading_badge: self.heading_badge,
            ..TypographySettings::default()
        };
        let styles = SyntaxStylesSettings {
            h1: BlockStyleOverride {
                font_scale: Some(self.h1_scale),
                border_left: Some(self.border_left),
                padding_x: Some(self.padding_x),
                ..BlockStyleOverride::default()
            },
            quote: BlockStyleOverride {
                border_left: Some(self.border_left),
                padding_x: Some(self.padding_x),
                background: Some("indigo".to_owned()),
                ..BlockStyleOverride::default()
            },
            ..SyntaxStylesSettings::default()
        };
        let mut custom = CustomSyntaxRuleSet::default();
        custom.inline.push(CustomInlineRule {
            id: "sniper-pill".to_owned(),
            name: "Sniper Pill".to_owned(),
            start: Some("{{".to_owned()),
            end: Some("}}".to_owned()),
            background: Some("amber".to_owned()),
            font_scale: Some(self.custom_inline_scale),
            ..CustomInlineRule::default()
        });
        custom.block.push(CustomBlockRule {
            id: "sniper-box".to_owned(),
            name: "Sniper Box".to_owned(),
            fence_type: "sniper".to_owned(),
            top_bar: Some(true),
            accent_bar_color: Some("accent".to_owned()),
            border_sides: Some([self.border_left, 1.0, 1.0, self.border_left]),
            padding_x: Some(self.padding_x),
            padding_y: Some(0.0),
            ..CustomBlockRule::preset_card()
        });
        (typography, styles, custom)
    }
}

/// Continuous safety margin vector evaluated for one [`LayoutSniperCandidate`].
/// Every component MUST be `>= 0.0`; a negative value signals a broken layout invariant.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LayoutSafetyMargins {
    /// `line_px - (scaled_inline_px + pill_clearance)`.
    pub line_height_headroom: f32,
    /// `0.01 - |content_x(SubtleAlways) - content_x(Off)|`.
    pub rail_zero_jitter_margin: f32,
    /// `left_outer_pad - PAGE_RAIL_MIN_OUTER_PAD` when rail visible (else `left_outer_pad`).
    pub rail_outer_pad_margin: f32,
    /// `content_w - 420.0` whenever `rail_visible` is true (else non-negative floor margin).
    pub reading_column_floor_margin: f32,
    /// Distance proving `anchor_top_offset` sits strictly inside the first line band.
    pub anchor_alignment_margin: f32,
    /// Minimum border/top-bar padding clearance across quote & custom block boxes.
    pub border_clearance_margin: f32,
}

impl LayoutSafetyMargins {
    /// Smallest (most critical) safety margin across all 6 invariants.
    #[must_use]
    pub(crate) fn min_margin(self) -> f32 {
        [
            self.line_height_headroom,
            self.rail_zero_jitter_margin,
            self.rail_outer_pad_margin,
            self.reading_column_floor_margin,
            self.anchor_alignment_margin,
            self.border_clearance_margin,
        ]
        .into_iter()
        .fold(f32::INFINITY, f32::min)
    }
}

/// Evaluates all 6 continuous safety margins for `cand`.
#[must_use]
pub(crate) fn evaluate_layout_margins(cand: &LayoutSniperCandidate) -> LayoutSafetyMargins {
    let (typography, styles, custom) = cand.to_settings();
    let theme = WorkbenchTheme::new(cand.dark);
    let sheet =
        DocumentStyleSheet::resolve_with_custom_syntax(theme, &typography, &styles, &custom);

    // 1. Line-height headroom for prose + custom scaled inline pill.
    let scaled_inline = sheet.paragraph.font.size * cand.custom_inline_scale.clamp(0.75, 1.35);
    let pill_clearance = 2.0_f32;
    let para_headroom = sheet.paragraph.font.line_px() - (scaled_inline + pill_clearance);
    let h1_headroom = sheet.h1.font.line_px() - sheet.h1.font.size;
    let line_height_headroom = para_headroom.min(h1_headroom);

    // 2. Zero horizontal jitter toggling Off <-> SubtleAlways <-> FocusHover.
    let mut typo_off = typography.clone();
    typo_off.live_line_numbers = LiveLineNumbersMode::Off;
    let mut typo_always = typography.clone();
    typo_always.live_line_numbers = LiveLineNumbersMode::SubtleAlways;
    let rail_off =
        ResolvedPageRail::solve(cand.viewport_w, &typo_off, ProjectionPolicy::LiveWysiwyg);
    let rail_always =
        ResolvedPageRail::solve(cand.viewport_w, &typo_always, ProjectionPolicy::LiveWysiwyg);
    let rail_active =
        ResolvedPageRail::solve(cand.viewport_w, &typography, ProjectionPolicy::LiveWysiwyg);
    let jitter = (rail_always.content_x - rail_off.content_x)
        .abs()
        .max((rail_active.content_x - rail_off.content_x).abs())
        .max((rail_always.content_w - rail_off.content_w).abs());
    let rail_zero_jitter_margin = 0.01 - jitter;

    // 3. Left outer padding never underflows edge breathing room.
    let rail_outer_pad_margin = if rail_active.rail_visible {
        rail_active.left_outer_pad - PAGE_RAIL_MIN_OUTER_PAD
    } else {
        rail_active.left_outer_pad
    };

    // 4. Reading column never squeezed below 420pt when rail is mounted.
    let reading_column_floor_margin = if rail_active.rail_visible {
        rail_active.content_w - PAGE_RAIL_MIN_CONTENT_WIDTH
    } else if cand.viewport_w >= 460.0 {
        rail_active.content_w - 420.0_f32.min(cand.viewport_w - 38.0)
    } else {
        rail_active.content_w - 160.0
    };

    // 5. Heading/paragraph anchor midline stays strictly inside `[mt + py, mt + py + line_px]`.
    let anchor_h = 16.0_f32;
    let collapsed_mt = sheet
        .h1
        .collapsed_margin_top(false, sheet.paragraph.margin_bottom);
    let anchor_y = sheet.h1.anchor_top_offset(anchor_h, collapsed_mt);
    let lower_slack = anchor_y - (collapsed_mt + sheet.h1.padding_y);
    let upper_slack =
        (collapsed_mt + sheet.h1.padding_y + sheet.h1.font.line_px()) - (anchor_y + anchor_h);
    let anchor_alignment_margin = lower_slack.min(upper_slack);

    // 6. Border & top-bar clearance on standard and Layer 2 custom blocks.
    let quote_clearance = sheet.quote.padding_x - (sheet.quote.border_left + 8.0);
    let custom_box = ResolvedCustomBlockBox::resolve(&custom.block[0], theme, sheet.paragraph);
    let custom_x_clearance = custom_box.padding_x - (custom_box.border_sides[3] + 8.0);
    let custom_y_clearance = custom_box.padding_y - 10.0;
    let border_clearance_margin = quote_clearance
        .min(custom_x_clearance)
        .min(custom_y_clearance);

    LayoutSafetyMargins {
        line_height_headroom,
        rail_zero_jitter_margin,
        rail_outer_pad_margin,
        reading_column_floor_margin,
        anchor_alignment_margin,
        border_clearance_margin,
    }
}

/// Summary report returned by [`run_layout_margin_sniper`].
#[derive(Clone, Debug)]
pub(crate) struct LayoutSniperReport {
    /// Total parameter combinations evaluated.
    pub evaluated: usize,
    /// Minimum safety margin discovered across the entire search.
    pub global_min_margin: f32,
    /// Top-N tightest (most extreme) candidates sorted by ascending `min_margin`.
    pub top_tightest: Vec<(f32, LayoutSniperCandidate)>,
}

/// Runs deterministic Beam Search + hill-climbing to compress layout safety margins
/// as tightly as possible, returning Top-N tightest configurations for headless audit.
#[must_use]
pub(crate) fn run_layout_margin_sniper(
    seed: u64,
    beam_width: usize,
    rounds: usize,
    top_n: usize,
) -> LayoutSniperReport {
    let mut rng = Lcg(seed.max(1));
    let mut evaluated = 0usize;

    let mut beam: Vec<(f32, LayoutSniperCandidate)> = seed_extremes()
        .into_iter()
        .map(|c| {
            evaluated += 1;
            (evaluate_layout_margins(&c).min_margin(), c)
        })
        .collect();
    beam.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut global_best = beam.clone();

    for _ in 0..rounds {
        let mut next = Vec::new();
        for (_, base) in beam.iter().take(beam_width) {
            for _ in 0..6 {
                let cand = mutate_candidate(base, &mut rng);
                evaluated += 1;
                let m = evaluate_layout_margins(&cand).min_margin();
                next.push((m, cand));
            }
        }
        next.sort_by(|a, b| a.0.total_cmp(&b.0));
        global_best.extend(next.iter().take(top_n).cloned());
        beam = next.into_iter().take(beam_width).collect();
    }

    global_best.sort_by(|a, b| a.0.total_cmp(&b.0));
    let global_min_margin = global_best.first().map_or(0.0, |(m, _)| *m);
    global_best.truncate(top_n);
    LayoutSniperReport {
        evaluated,
        global_min_margin,
        top_tightest: global_best,
    }
}

fn seed_extremes() -> Vec<LayoutSniperCandidate> {
    vec![
        LayoutSniperCandidate {
            font_size: 10.0,
            line_height: 1.2,
            page_margin: 12.0,
            max_line_width: 480.0,
            h1_scale: 2.5,
            custom_inline_scale: 1.35,
            border_left: 6.0,
            padding_x: 0.0,
            viewport_w: 460.0,
            live_line_numbers: LiveLineNumbersMode::SubtleAlways,
            heading_badge: HeadingBadgeMode::MergedMargin,
            dark: false,
        },
        LayoutSniperCandidate {
            font_size: 32.0,
            line_height: 1.2,
            page_margin: 180.0,
            max_line_width: 2400.0,
            h1_scale: 2.5,
            custom_inline_scale: 1.35,
            border_left: 6.0,
            padding_x: 0.0,
            viewport_w: 960.0,
            live_line_numbers: LiveLineNumbersMode::FocusHover,
            heading_badge: HeadingBadgeMode::Trailing,
            dark: true,
        },
        LayoutSniperCandidate {
            font_size: 16.0,
            line_height: 1.6,
            page_margin: 44.0,
            max_line_width: 720.0,
            h1_scale: 1.8,
            custom_inline_scale: 1.2,
            border_left: 3.0,
            padding_x: 4.0,
            viewport_w: 1280.0,
            live_line_numbers: LiveLineNumbersMode::SubtleAlways,
            heading_badge: HeadingBadgeMode::Trailing,
            dark: false,
        },
        LayoutSniperCandidate {
            font_size: 18.0,
            line_height: 1.25,
            page_margin: 44.0,
            max_line_width: 688.0,
            h1_scale: 1.1,
            custom_inline_scale: 1.35,
            border_left: 5.0,
            padding_x: 2.0,
            viewport_w: 580.0,
            live_line_numbers: LiveLineNumbersMode::SubtleAlways,
            heading_badge: HeadingBadgeMode::Hidden,
            dark: true,
        },
    ]
}

fn mutate_candidate(base: &LayoutSniperCandidate, rng: &mut Lcg) -> LayoutSniperCandidate {
    let mut c = base.clone();
    match rng.next_usize(11) {
        0 => c.font_size = (c.font_size + rng.delta(-6.0, 6.0)).clamp(10.0, 32.0),
        1 => c.line_height = (c.line_height + rng.delta(-0.25, 0.25)).clamp(1.2, 2.2),
        2 => c.page_margin = (c.page_margin + rng.delta(-40.0, 40.0)).clamp(12.0, 180.0),
        3 => c.max_line_width = (c.max_line_width + rng.delta(-240.0, 240.0)).clamp(480.0, 2400.0),
        4 => c.h1_scale = (c.h1_scale + rng.delta(-0.4, 0.4)).clamp(0.75, 2.5),
        5 => {
            c.custom_inline_scale = (c.custom_inline_scale + rng.delta(-0.2, 0.2)).clamp(0.75, 1.35)
        }
        6 => c.border_left = (c.border_left + rng.delta(-2.0, 2.0)).clamp(0.0, 6.0),
        7 => c.padding_x = (c.padding_x + rng.delta(-6.0, 6.0)).clamp(0.0, 36.0),
        8 => c.viewport_w = (c.viewport_w + rng.delta(-220.0, 220.0)).clamp(360.0, 2200.0),
        9 => {
            c.live_line_numbers = match rng.next_usize(3) {
                0 => LiveLineNumbersMode::Off,
                1 => LiveLineNumbersMode::FocusHover,
                _ => LiveLineNumbersMode::SubtleAlways,
            };
        }
        _ => {
            c.heading_badge = match rng.next_usize(3) {
                0 => HeadingBadgeMode::Trailing,
                1 => HeadingBadgeMode::MergedMargin,
                _ => HeadingBadgeMode::Hidden,
            };
            c.dark = rng.next_usize(2) == 1;
        }
    }
    c
}

struct Lcg(u64);

impl Lcg {
    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            0
        } else {
            ((self.next_u64() >> 16) as usize) % bound
        }
    }

    fn delta(&mut self, lo: f32, hi: f32) -> f32 {
        let unit = ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32);
        lo + (hi - lo) * unit
    }
}
