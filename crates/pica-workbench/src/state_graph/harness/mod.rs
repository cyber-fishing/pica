//! Pure Sans-IO cross-graph model-checking & coverage-guided stateful monkey
//! harness for `G1`–`G6` (`#573`).
//!
//! Provides four reusable building blocks shared by `pica-workbench` (L2 pure
//! product model checking) and `pica-ui` (L3/L4 live headless ShadowModel
//! monkey testing):
//! 1. [`DeterministicRng`]: zero-dependency reproducible XorShift64 PRNG.
//! 2. [`shrink_minimal`]: bounded Delta-Debugging (`ddmin`) + 1-minimal shrinker
//!    turning long failing op traces into minimal reproducers.
//! 3. [`CoverageGuidedScheduler`]: inverse-frequency edge/state weighted op
//!    selector that steers random walks into uncovered transitions and deep
//!    compound states instead of spinning in `Idle`.
//! 4. [`ProductState`] / [`step_product`] / [`recover_product_to_safe_base`]:
//!    coupled 6-graph (`G1 × G2 × G3 × G4 × G5 × G6`) Sans-IO oracle.

mod product;
mod product_laws;

pub use product::{
    ProductEvent, ProductState, ProductStepOutcome, recover_product_to_safe_base, step_product,
};

use std::collections::BTreeMap;

/// Deterministic 64-bit XorShift PRNG for seed-reproducible model checks and
/// stateful monkey walks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeterministicRng {
    state: u64,
}

impl DeterministicRng {
    /// Creates a new generator from `seed` (zero seeds are remapped to a
    /// non-zero constant so the sequence never degenerates).
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    /// Advances the generator and returns the next pseudo-random `u64`.
    pub const fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    /// Returns a uniform integer in `0..bound` (or `0` if `bound == 0`).
    pub const fn next_usize(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        (self.next_u64() as usize) % bound
    }

    /// Returns a pseudo-random boolean.
    pub const fn next_bool(&mut self) -> bool {
        (self.next_u64() & 1) == 1
    }

    /// Picks an index from `weights` proportionally to positive weights.
    /// Returns `0` when `weights` is empty or sums to zero.
    pub fn choose_weighted(&mut self, weights: &[u64]) -> usize {
        let total: u64 = weights.iter().copied().fold(0u64, u64::saturating_add);
        if total == 0 {
            return 0;
        }
        let mut pick = self.next_u64() % total;
        for (idx, &w) in weights.iter().enumerate() {
            if pick < w {
                return idx;
            }
            pick -= w;
        }
        weights.len().saturating_sub(1)
    }
}

/// Minimizes a failing operation sequence `ops` via Delta-Debugging (`ddmin`)
/// followed by a 1-minimal single-element removal sweep, capped at `max_probes`
/// evaluations of `fails`.
///
/// The caller's `fails` predicate must return `true` when the candidate
/// sequence reproduces the invariant failure.
pub fn shrink_minimal<Op, F>(ops: &[Op], max_probes: usize, mut fails: F) -> Vec<Op>
where
    Op: Clone,
    F: FnMut(&[Op]) -> bool,
{
    let mut current = ops.to_vec();
    if current.len() <= 1 || max_probes == 0 {
        return current;
    }

    let mut probes = 0usize;
    let mut try_candidate = |cand: &[Op], probes: &mut usize| -> bool {
        if *probes >= max_probes {
            return false;
        }
        *probes += 1;
        fails(cand)
    };

    // Fast prefix bisection first: many stateful failures trigger well before the end.
    let mut lo = 1usize;
    let mut hi = current.len();
    while lo < hi && probes < max_probes {
        let mid = lo + (hi - lo) / 2;
        if try_candidate(&current[..mid], &mut probes) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    current.truncate(hi);

    // Classic ddmin chunk reduction (`n = 2, 4, ..., len`).
    let mut n = 2usize;
    while current.len() >= 2 && probes < max_probes {
        let len = current.len();
        let chunk = len.div_ceil(n);
        let mut reduced = false;

        let chunks = n;
        // 1. Try keeping a single chunk.
        for i in 0..chunks {
            if probes >= max_probes {
                break;
            }
            let start = (i * chunk).min(len);
            let end = ((i + 1) * chunk).min(len);
            if start >= end || (start == 0 && end == len) {
                continue;
            }
            if try_candidate(&current[start..end], &mut probes) {
                current = current[start..end].to_vec();
                n = 2;
                reduced = true;
                break;
            }
        }
        if reduced {
            continue;
        }

        // 2. Try dropping one chunk (complement).
        for i in 0..chunks {
            if probes >= max_probes {
                break;
            }
            let start = (i * chunk).min(len);
            let end = ((i + 1) * chunk).min(len);
            if start >= end {
                continue;
            }
            let mut complement = Vec::with_capacity(len - (end - start));
            complement.extend_from_slice(&current[..start]);
            complement.extend_from_slice(&current[end..]);
            if !complement.is_empty() && try_candidate(&complement, &mut probes) {
                current = complement;
                n = n.saturating_sub(1).max(2);
                reduced = true;
                break;
            }
        }
        if !reduced {
            if n >= current.len() {
                break;
            }
            n = (n * 2).min(current.len());
        }
    }

    // Final 1-minimal pass from right to left.
    let mut changed = true;
    while changed && current.len() > 1 && probes < max_probes {
        changed = false;
        let mut idx = current.len();
        while idx > 0 && probes < max_probes {
            idx -= 1;
            let mut cand = Vec::with_capacity(current.len() - 1);
            cand.extend_from_slice(&current[..idx]);
            cand.extend_from_slice(&current[idx + 1..]);
            if try_candidate(&cand, &mut probes) {
                current = cand;
                changed = true;
                break;
            }
        }
    }

    current
}

/// Summary telemetry reported by [`CoverageGuidedScheduler`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CoverageReport {
    /// Total executed steps.
    pub total_steps: usize,
    /// Distinct compound state fingerprints visited.
    pub unique_states: usize,
    /// Distinct `(state_fingerprint, op_bucket)` edges exercised.
    pub unique_edges: usize,
    /// Maximum simultaneous non-idle subgraph depth reached.
    pub max_compound_depth: u8,
}

/// Coverage-guided weighted scheduler that prioritizes rarely visited
/// `(state_fingerprint, op_bucket)` pairs so walks probe deep compound states
/// instead of spinning in `Idle`.
#[derive(Clone, Debug, Default)]
pub struct CoverageGuidedScheduler {
    state_visits: BTreeMap<String, u32>,
    edge_visits: BTreeMap<(String, usize), u32>,
    total_steps: usize,
    max_compound_depth: u8,
}

impl CoverageGuidedScheduler {
    /// Records arrival at `state_fp` with active compound depth `compound_depth`.
    pub fn observe_state(&mut self, state_fp: &str, compound_depth: u8) {
        *self.state_visits.entry(state_fp.to_owned()).or_insert(0) += 1;
        if compound_depth > self.max_compound_depth {
            self.max_compound_depth = compound_depth;
        }
    }

    /// Chooses an operation index in `0..base_weights.len()` using novelty
    /// weighting multiplied by `base_weights`, records the chosen edge, and
    /// returns the selected index.
    pub fn pick_op(
        &mut self,
        state_fp: &str,
        base_weights: &[u64],
        rng: &mut DeterministicRng,
    ) -> usize {
        let mut weights = Vec::with_capacity(base_weights.len());
        for (op_idx, &base) in base_weights.iter().enumerate() {
            if base == 0 {
                weights.push(0);
                continue;
            }
            let visits = self
                .edge_visits
                .get(&(state_fp.to_owned(), op_idx))
                .copied()
                .unwrap_or(0);
            let novelty = match visits {
                0 => 64u64,
                1 => 24,
                2 => 10,
                3..=5 => 4,
                _ => 1,
            };
            weights.push(base.saturating_mul(novelty));
        }
        let chosen = rng.choose_weighted(&weights);
        *self
            .edge_visits
            .entry((state_fp.to_owned(), chosen))
            .or_insert(0) += 1;
        self.total_steps += 1;
        chosen
    }

    /// Returns a snapshot of accumulated coverage metrics.
    #[must_use]
    pub fn report(&self) -> CoverageReport {
        CoverageReport {
            total_steps: self.total_steps,
            unique_states: self.state_visits.len(),
            unique_edges: self.edge_visits.len(),
            max_compound_depth: self.max_compound_depth,
        }
    }
}
