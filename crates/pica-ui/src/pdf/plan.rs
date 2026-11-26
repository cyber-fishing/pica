//! Per-frame raster planning against a byte budget (pure, no GPUI).
//!
//! The cache is a bounded LRU; a frame that asks for more bytes than it holds
//! would evict pages it still needs and re-render forever. The plan keeps one
//! frame inside the budget: prefetch pages are dropped first, then the visible
//! pages step down the raster ladder.

use super::zoom::step_down;

/// Rasters below this scale are never planned.
const MIN_RASTER_SCALE: f32 = 0.05;
/// Steps tried before giving up and planning the floor scale.
const MAX_STEPS: usize = 64;

/// A page wanted in the frame at its preferred raster scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PageSpec {
    pub(super) index: usize,
    /// The page size in PDF points.
    pub(super) size: (f32, f32),
    pub(super) scale: f32,
}

/// A page to rasterise, at a scale that fits the plan.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Planned {
    pub(super) index: usize,
    pub(super) scale: f32,
}

/// Bytes of an RGBA raster of `size` points at `scale`.
pub(super) fn raster_bytes(size: (f32, f32), scale: f32) -> usize {
    let side = |points: f32| f64::from((points * scale).ceil().max(1.0));
    (side(size.0) * side(size.1) * 4.0) as usize
}

/// Plans one frame. `required` pages (those on screen) always appear, stepped
/// down together until they fit `budget`; `prefetch` pages (nearest first)
/// are kept only while they still fit, at the same step.
pub(super) fn plan_frame(
    required: &[PageSpec],
    prefetch: &[PageSpec],
    budget: usize,
) -> Vec<Planned> {
    let total = |specs: &[PageSpec], steps: usize| -> usize {
        specs
            .iter()
            .map(|spec| raster_bytes(spec.size, stepped(spec.scale, steps)))
            .sum()
    };
    let mut steps = 0;
    while total(required, steps) > budget && steps < MAX_STEPS {
        steps += 1;
    }
    let mut used = total(required, steps);
    let mut plan: Vec<Planned> = required.iter().map(|spec| planned(*spec, steps)).collect();
    for spec in prefetch {
        let bytes = raster_bytes(spec.size, stepped(spec.scale, steps));
        if used + bytes <= budget {
            used += bytes;
            plan.push(planned(*spec, steps));
        }
    }
    plan
}

fn stepped(scale: f32, steps: usize) -> f32 {
    (0..steps)
        .fold(scale, |scale, _| step_down(scale))
        .max(MIN_RASTER_SCALE.min(scale))
}

fn planned(spec: PageSpec, steps: usize) -> Planned {
    Planned {
        index: spec.index,
        scale: stepped(spec.scale, steps),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: usize = 1024 * 1024;

    fn slide(index: usize, scale: f32) -> PageSpec {
        PageSpec {
            index,
            size: (1280.0, 720.0),
            scale,
        }
    }

    fn bytes(plan: &[Planned]) -> usize {
        plan.iter()
            .map(|page| raster_bytes((1280.0, 720.0), page.scale))
            .sum()
    }

    #[test]
    fn everything_fits_untouched() {
        let required = [slide(0, 2.0), slide(1, 2.0)];
        let prefetch = [slide(2, 2.0)];
        let plan = plan_frame(&required, &prefetch, 500 * MIB);
        assert_eq!(plan.len(), 3);
        assert!(plan.iter().all(|page| page.scale == 2.0));
    }

    #[test]
    fn prefetch_is_dropped_before_visible_pages_lose_sharpness() {
        let required = [slide(0, 2.0), slide(1, 2.0), slide(2, 2.0)];
        let prefetch = [slide(3, 2.0), slide(4, 2.0)];
        let one = raster_bytes((1280.0, 720.0), 2.0);
        let plan = plan_frame(&required, &prefetch, one * 3 + one / 2);
        assert_eq!(
            plan.iter().map(|page| page.index).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        assert!(plan.iter().all(|page| page.scale == 2.0), "still sharp");
    }

    #[test]
    fn nearer_prefetch_wins_when_only_some_fit() {
        let required = [slide(1, 2.0)];
        let prefetch = [slide(2, 2.0), slide(0, 2.0), slide(3, 2.0)];
        let one = raster_bytes((1280.0, 720.0), 2.0);
        let plan = plan_frame(&required, &prefetch, one * 2 + 1);
        assert_eq!(
            plan.iter().map(|page| page.index).collect::<Vec<_>>(),
            [1, 2]
        );
    }

    #[test]
    fn visible_pages_step_down_together_when_they_alone_exceed_the_budget() {
        let required = [slide(0, 4.0), slide(1, 4.0), slide(2, 4.0)];
        let prefetch = [slide(3, 4.0)];
        let budget = 96 * MIB;
        let plan = plan_frame(&required, &prefetch, budget);
        assert!(bytes(&plan) <= budget, "{}", bytes(&plan));
        assert_eq!(plan.len(), 3, "no room left for prefetch");
        assert!(plan.iter().all(|page| page.scale < 4.0));
        let first = plan[0].scale;
        assert!(plan.iter().all(|page| page.scale == first));
        assert!(
            bytes(&plan) > budget / 2,
            "steps are small: not needlessly blurry"
        );
    }

    #[test]
    fn an_impossible_budget_still_plans_every_visible_page() {
        let required = [slide(0, 8.0)];
        let plan = plan_frame(&required, &[], 1);
        assert_eq!(plan.len(), 1);
        assert!(plan[0].scale > 0.0);
    }

    #[test]
    fn an_empty_frame_plans_nothing() {
        assert!(plan_frame(&[], &[], MIB).is_empty());
    }

    #[test]
    fn the_review_scenario_fits_the_cache_budget() {
        // 16:9 slides on a large 2x display: 3 visible + 2 prefetch.
        let big = |index| PageSpec {
            index,
            size: (1920.0, 1080.0),
            scale: 4.0,
        };
        let required = [big(1), big(2), big(3)];
        let prefetch = [big(4), big(0)];
        let budget = 96 * MIB;
        let plan = plan_frame(&required, &prefetch, budget);
        let total: usize = plan
            .iter()
            .map(|page| raster_bytes((1920.0, 1080.0), page.scale))
            .sum();
        assert!(total <= budget);
        assert!(plan.len() >= 3);
    }
}
