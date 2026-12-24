//! Pure Sans-IO Adversarial Syntax & Input Weakness Sniper (#594 Phase 2).
//!
//! Uses a 100% deterministic PRNG + Beam Search over a structure-aware token
//! arsenal auto-extracted from [`COVERED_GRAMMAR_MANIFEST`] and the active
//! [`CustomSyntaxRuleSet`] to stress-test cross-syntax nesting, incremental
//! reparse amplification, IME/Backspace boundaries, and Undo restoration,
//! paired with automatic Delta-Shrinking to minimal 2–3 step reproducers.

use pica_buffer::{BufferOffset, Rope, TextSource as _};

use crate::custom_syntax::{CompiledSyntaxRules, CustomSyntaxRuleSet, extract_manifest_delimiters};
use crate::{DialectFlags, InputEdit, SyntaxTree, debug_tree};

/// Configuration for one deterministic Syntax Sniper campaign.
#[derive(Clone, Debug)]
pub struct SniperConfig {
    /// Deterministic PRNG seed (`cargo test` uses fixed seeds; nightly sweeps seeds).
    pub seed: u64,
    /// Beam width kept across mutation generations.
    pub beam_width: usize,
    /// Number of beam expansion rounds.
    pub rounds: usize,
    /// Candidate mutations explored per beam member per round.
    pub branching: usize,
    /// Optional hard edit count limit inside each candidate sequence.
    pub max_steps: usize,
}

impl Default for SniperConfig {
    fn default() -> Self {
        Self {
            seed: 0x5940_2026_u64,
            beam_width: 4,
            rounds: 6,
            branching: 4,
            max_steps: 12,
        }
    }
}

/// One atomic editor operation inside a sniper reproducer sequence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SniperEditStep {
    /// Insert UTF-8 `text` at character boundary `at`.
    Insert {
        /// Byte offset inside the current document (clamped to char boundary).
        at: usize,
        /// Inserted UTF-8 payload (delimiter, CJK, ZWJ emoji, newline, or custom rule).
        text: String,
    },
    /// Delete `len` bytes starting at `at` (simulating Backspace/Delete across delimiters).
    Delete {
        /// Starting byte offset.
        at: usize,
        /// Byte count to remove (clamped to char boundary).
        len: usize,
    },
    /// Simulated IME composition preedit insert followed immediately by commit replacement.
    ImeReplace {
        /// Starting byte offset.
        at: usize,
        /// Temporary preedit string.
        preedit: String,
        /// Final committed CJK/ASCII string.
        committed: String,
    },
}

/// Concrete invariant failure discovered by the Syntax Sniper (automatically Delta-Shrunk).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SniperFailure {
    /// Human-readable assertion failure message.
    pub reason: String,
    /// Starting document before the edit sequence.
    pub initial_doc: String,
    /// Minimized (Delta-Shrunk) edit sequence reproducing the failure.
    pub minimal_steps: Vec<SniperEditStep>,
    /// Original unshrunk step count prior to Delta-Shrinking.
    pub original_step_count: usize,
}

/// Summary report returned by [`run_syntax_sniper`].
#[derive(Clone, Debug, PartialEq)]
pub struct SniperReport {
    /// Total edit sequences evaluated.
    pub sequences_evaluated: usize,
    /// Total individual incremental reparses executed.
    pub reparses_executed: usize,
    /// Highest cross-syntax stress score observed in the beam.
    pub peak_energy: f64,
    /// Maximum incremental reparse amplification ratio observed (`reparsed / max(1, total)`).
    pub peak_reparse_ratio: f64,
    /// First discovered & Delta-Shrunk failure, if any.
    pub failure: Option<SniperFailure>,
}

/// Runs the deterministic Beam-Search Adversarial Syntax & Input Sniper against
/// `initial_doc` and `rules`.
#[must_use]
pub fn run_syntax_sniper(
    initial_doc: &str,
    rules: &CustomSyntaxRuleSet,
    config: &SniperConfig,
) -> SniperReport {
    let arsenal = build_token_arsenal(rules);
    let compiled = CompiledSyntaxRules::compile(rules);
    let mut rng = XorShift64(config.seed.max(1));

    let mut sequences_evaluated = 0usize;
    let mut reparses_executed = 0usize;
    let mut peak_energy = 0.0_f64;
    let mut peak_reparse_ratio = 0.0_f64;

    let mut beam: Vec<(f64, Vec<SniperEditStep>)> = vec![(0.0, Vec::new())];

    for _round in 0..config.rounds {
        let mut next_candidates: Vec<(f64, Vec<SniperEditStep>)> = Vec::new();
        for (_, base_steps) in &beam {
            if base_steps.len() >= config.max_steps {
                continue;
            }
            for _branch in 0..config.branching {
                let mut steps = base_steps.clone();
                let step =
                    synth_mutation_step(&mut rng, &arsenal, initial_doc.len() + steps.len() * 16);
                steps.push(step);
                sequences_evaluated += 1;
                match evaluate_sequence(initial_doc, &steps, &compiled) {
                    Ok(metrics) => {
                        reparses_executed += metrics.reparses;
                        if metrics.energy > peak_energy {
                            peak_energy = metrics.energy;
                        }
                        if metrics.peak_reparse_ratio > peak_reparse_ratio {
                            peak_reparse_ratio = metrics.peak_reparse_ratio;
                        }
                        next_candidates.push((metrics.energy, steps));
                    }
                    Err(reason) => {
                        let original_len = steps.len();
                        let minimal = delta_shrink_sequence(initial_doc, &steps, &compiled);
                        return SniperReport {
                            sequences_evaluated,
                            reparses_executed,
                            peak_energy,
                            peak_reparse_ratio,
                            failure: Some(SniperFailure {
                                reason,
                                initial_doc: initial_doc.to_owned(),
                                minimal_steps: minimal,
                                original_step_count: original_len,
                            }),
                        };
                    }
                }
            }
        }
        if next_candidates.is_empty() {
            break;
        }
        // Keep top-K high-energy candidates + 1 random explorer to jump syntax cliffs.
        next_candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
        let keep_greedy = config.beam_width.saturating_sub(1).max(1);
        let mut next_beam: Vec<(f64, Vec<SniperEditStep>)> =
            next_candidates.iter().take(keep_greedy).cloned().collect();
        if next_candidates.len() > keep_greedy && config.beam_width > 1 {
            let rand_idx = keep_greedy + (rng.next_usize(next_candidates.len() - keep_greedy));
            next_beam.push(next_candidates[rand_idx].clone());
        }
        beam = next_beam;
    }

    SniperReport {
        sequences_evaluated,
        reparses_executed,
        peak_energy,
        peak_reparse_ratio,
        failure: None,
    }
}

/// Automatically minimizes a failing [`SniperEditStep`] sequence using deterministic
/// ddmin / single-step deletion down to the smallest subset that still triggers a failure.
#[must_use]
pub fn delta_shrink_sequence(
    initial_doc: &str,
    failing_steps: &[SniperEditStep],
    compiled: &CompiledSyntaxRules,
) -> Vec<SniperEditStep> {
    let mut current = failing_steps.to_vec();
    let mut granularity = 2usize;
    while current.len() > 1 {
        let mut shrunk = false;
        let chunk_size = current.len().div_ceil(granularity).max(1);
        let mut idx = 0usize;
        while idx < current.len() {
            let end = (idx + chunk_size).min(current.len());
            let mut candidate = Vec::with_capacity(current.len() - (end - idx));
            candidate.extend_from_slice(&current[..idx]);
            candidate.extend_from_slice(&current[end..]);
            if !candidate.is_empty()
                && evaluate_sequence(initial_doc, &candidate, compiled).is_err()
            {
                current = candidate;
                granularity = 2;
                shrunk = true;
                break;
            }
            idx = end;
        }
        if !shrunk {
            if granularity >= current.len() {
                break;
            }
            granularity = (granularity * 2).min(current.len());
        }
    }
    current
}

struct EvalMetrics {
    reparses: usize,
    energy: f64,
    peak_reparse_ratio: f64,
}

fn evaluate_sequence(
    initial_doc: &str,
    steps: &[SniperEditStep],
    compiled: &CompiledSyntaxRules,
) -> Result<EvalMetrics, String> {
    let dialect = DialectFlags::pica();
    let mut rope = Rope::from(initial_doc);
    let mut tree = SyntaxTree::parse(&rope, dialect);
    let mut undo_stack: Vec<(usize, usize, String)> = Vec::new();
    let mut reparses = 0usize;
    let mut peak_ratio = 0.0_f64;

    for (step_idx, step) in steps.iter().enumerate() {
        match step {
            SniperEditStep::Insert { at, text } => {
                let pos = clamp_char_boundary(&rope, *at);
                apply_and_verify(
                    &mut rope,
                    &mut tree,
                    pos,
                    pos,
                    text,
                    dialect,
                    &mut undo_stack,
                    &mut reparses,
                    &mut peak_ratio,
                    step_idx,
                )?;
            }
            SniperEditStep::Delete { at, len } => {
                let start = clamp_char_boundary(&rope, *at);
                let end = clamp_char_boundary(&rope, start.saturating_add(*len));
                if start < end {
                    apply_and_verify(
                        &mut rope,
                        &mut tree,
                        start,
                        end,
                        "",
                        dialect,
                        &mut undo_stack,
                        &mut reparses,
                        &mut peak_ratio,
                        step_idx,
                    )?;
                }
            }
            SniperEditStep::ImeReplace {
                at,
                preedit,
                committed,
            } => {
                let start = clamp_char_boundary(&rope, *at);
                apply_and_verify(
                    &mut rope,
                    &mut tree,
                    start,
                    start,
                    preedit,
                    dialect,
                    &mut undo_stack,
                    &mut reparses,
                    &mut peak_ratio,
                    step_idx,
                )?;
                let preedit_end = clamp_char_boundary(&rope, start + preedit.len());
                apply_and_verify(
                    &mut rope,
                    &mut tree,
                    start,
                    preedit_end,
                    committed,
                    dialect,
                    &mut undo_stack,
                    &mut reparses,
                    &mut peak_ratio,
                    step_idx,
                )?;
            }
        }
    }

    // Assertion 3: source line numbers match `byte_to_line` for every top-level block.
    let full_str = rope.to_string();
    for blk_idx in 0..tree.top_level_count() {
        if let Some(r) = tree.top_level_range(blk_idx) {
            if !full_str.is_char_boundary(r.start.get()) || !full_str.is_char_boundary(r.end.get())
            {
                return Err(format!(
                    "block #{blk_idx} range {:?} breaks UTF-8 boundary",
                    r
                ));
            }
            let expected_line = full_str.as_bytes()[..r.start.get()]
                .iter()
                .filter(|&&b| b == b'\n')
                .count();
            let rope_line = rope.offset_to_point(r.start).row as usize;
            if expected_line != rope_line {
                return Err(format!(
                    "block #{blk_idx} line mismatch: expected {expected_line}, got {rope_line}"
                ));
            }
        }
    }

    // Run Layer 2 custom rules to assert linear-time panic-free execution & nesting density.
    let protected = crate::collect_protected_ranges(&tree, &rope);
    let custom_blocks = compiled.scan_blocks(&tree, &rope);
    let inline_matches = compiled.scan_inline(&full_str, 0, &protected);

    // Assertion 5: Undo replays back to exact initial bytes & full CST match.
    while let Some((start, new_end, old_text)) = undo_stack.pop() {
        let _ = rope.replace(
            BufferOffset::new(start)..BufferOffset::new(new_end),
            &old_text,
        );
        tree = tree.reparse(
            &rope,
            InputEdit {
                start: BufferOffset::new(start),
                old_end: BufferOffset::new(new_end),
                new_end: BufferOffset::new(start + old_text.len()),
            },
        );
    }
    if rope != initial_doc {
        return Err("undo stack did not restore exact initial bytes".to_owned());
    }
    let full_initial = SyntaxTree::parse(&rope, dialect);
    if debug_tree(&tree.root(), &rope) != debug_tree(&full_initial.root(), &rope) {
        return Err("incremental CST after full undo diverged from fresh parse".to_owned());
    }

    let nesting_energy = (protected.len() as f64) * 1.5
        + (custom_blocks.len() as f64) * 3.0
        + (inline_matches.len() as f64) * 2.0
        + peak_ratio * 10.0;
    Ok(EvalMetrics {
        reparses,
        energy: nesting_energy,
        peak_reparse_ratio: peak_ratio,
    })
}

#[allow(clippy::too_many_arguments)]
fn apply_and_verify(
    rope: &mut Rope,
    tree: &mut SyntaxTree,
    start: usize,
    end: usize,
    replacement: &str,
    dialect: DialectFlags,
    undo_stack: &mut Vec<(usize, usize, String)>,
    reparses: &mut usize,
    peak_ratio: &mut f64,
    step_idx: usize,
) -> Result<(), String> {
    let old_text = rope
        .slice(BufferOffset::new(start)..BufferOffset::new(end))
        .into_owned();
    let new_len = replacement.len();
    let _ = rope.replace(
        BufferOffset::new(start)..BufferOffset::new(end),
        replacement,
    );
    undo_stack.push((start, start + new_len, old_text));

    let prev_id = tree.id();
    let next_tree = tree.reparse(
        rope,
        InputEdit {
            start: BufferOffset::new(start),
            old_end: BufferOffset::new(end),
            new_end: BufferOffset::new(start + new_len),
        },
    );
    *reparses += 1;

    // Assertion 1: incremental CST must be 100% isomorphic to a fresh full parse.
    let fresh = SyntaxTree::parse(rope, dialect);
    if debug_tree(&next_tree.root(), rope) != debug_tree(&fresh.root(), rope) {
        return Err(format!(
            "incremental reparse diverged from full parse at step #{step_idx}"
        ));
    }

    // Track reparse amplification ratio for the adversarial energy function.
    if let Some(change) = next_tree.changed_blocks_since(prev_id) {
        let total = next_tree.top_level_count().max(1);
        let ratio = (change.new.len() as f64) / (total as f64);
        if ratio > *peak_ratio {
            *peak_ratio = ratio;
        }
    }
    *tree = next_tree;
    Ok(())
}

fn clamp_char_boundary(rope: &Rope, raw: usize) -> usize {
    let s = rope.to_string();
    let mut pos = raw.min(s.len());
    while pos > 0 && !s.is_char_boundary(pos) {
        pos -= 1;
    }
    pos
}

fn build_token_arsenal(rules: &CustomSyntaxRuleSet) -> Vec<String> {
    let mut out: Vec<String> = extract_manifest_delimiters()
        .into_iter()
        .map(str::to_owned)
        .collect();
    for extra in [
        "\\",
        "\n",
        "\r\n",
        "\n\n",
        "中文排版",
        "👨‍👩‍👧",
        "$a|b$",
        "`x`",
        "<!-- fold -->",
        ":::thm Title\nBody\n:::\n",
    ] {
        out.push(extra.to_owned());
    }
    for r in &rules.inline {
        if let Some(s) = r.start.as_deref().filter(|s| !s.is_empty()) {
            out.push(s.to_owned());
        }
        if let Some(e) = r.end.as_deref().filter(|s| !s.is_empty()) {
            out.push(e.to_owned());
        }
    }
    for b in &rules.block {
        if !b.fence_type.trim().is_empty() {
            out.push(format!(":::{} Title\n", b.fence_type.trim()));
        }
    }
    out
}

fn synth_mutation_step(
    rng: &mut XorShift64,
    arsenal: &[String],
    approx_len: usize,
) -> SniperEditStep {
    let at = rng.next_usize(approx_len.max(1) + 1);
    match rng.next_usize(5) {
        0..=2 => {
            let tok = arsenal[rng.next_usize(arsenal.len())].clone();
            SniperEditStep::Insert { at, text: tok }
        }
        3 => {
            let len = 1 + rng.next_usize(8);
            SniperEditStep::Delete { at, len }
        }
        _ => {
            let tok = arsenal[rng.next_usize(arsenal.len())].clone();
            SniperEditStep::ImeReplace {
                at,
                preedit: "zhongwen".to_owned(),
                committed: format!("中文{tok}"),
            }
        }
    }
}

struct XorShift64(u64);

impl XorShift64 {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            0
        } else {
            (self.next_u64() as usize) % bound
        }
    }
}
