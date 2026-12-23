//! Semantic inline atom projection & Myers diff for rendered visual diff review.
//!
//! Replaces inline `$...$` LaTeX formulas with single atomic `U+FFFC`
//! placeholders so word-level diffs highlight exact prose edits and changed
//! formulas without ever splitting a LaTeX expression mid-token.

use std::collections::HashSet;
use std::ops::Range;

use pica_buffer::{Rope, TextSource as _};
use pica_editor::{Leaf, RunStyle};

use super::block_diff::tokenize_editorial;

/// One semantic inline atom inside a projected prose leaf (either a word/CJK
/// token or an entire inline `$...$` LaTeX formula treated atomically).
#[derive(Clone, Debug)]
pub(crate) struct ProjectedInlineAtom {
    /// Comparison key (`"T:<token>"` for text or `"M:<trimmed_latex>"` for math).
    pub key: String,
    /// Byte range inside the projected visible leaf text (`\u{FFFC}` byte range for math).
    pub rendered_range: Range<usize>,
    /// `Some(math_span_idx)` when this atom represents an inline math span.
    pub math_index: Option<usize>,
}

/// Projected visible string, styled spans, inline-math anchors, and diffable atoms for one leaf.
pub(crate) type ProjectedLeafAtoms = (
    String,
    Vec<(Range<usize>, RunStyle, Option<pica_editor::TokenClass>)>,
    Vec<(usize, crate::rich_islands::math::InlineMathSpan)>,
    Vec<ProjectedInlineAtom>,
);

/// Builds semantic inline atoms for a projected `Leaf` alongside its visible
/// string (replacing each inline `$...$` formula with a single `U+FFFC`
/// placeholder so Rune `inline()` / `inline_image()` can mount RaTeX widgets).
pub(crate) fn project_leaf_atoms(rope: &Rope, leaf: &Leaf) -> ProjectedLeafAtoms {
    let math_spans = crate::rich_islands::math::inline_math_spans(rope, &leaf.runs);
    let mut visible = String::new();
    let mut styled_runs = Vec::new();
    let mut math_mounts = Vec::new();
    let mut atoms = Vec::new();

    let mut run_idx = 0usize;
    let mut math_idx = 0usize;
    while run_idx < leaf.runs.len() {
        let run = &leaf.runs[run_idx];
        if let Some(m) = math_spans.get(math_idx)
            && run.range.start >= m.range.start
            && run.range.end <= m.range.end
        {
            let pos = visible.len();
            visible.push('\u{FFFC}');
            let rendered_range = pos..visible.len();
            let mount_idx = math_mounts.len();
            let latex_text = rope.slice(m.body.clone());
            math_mounts.push((pos, m.clone()));
            atoms.push(ProjectedInlineAtom {
                key: format!("M:{}", latex_text.trim()),
                rendered_range,
                math_index: Some(mount_idx),
            });
            while run_idx < leaf.runs.len() && leaf.runs[run_idx].range.end <= m.range.end {
                run_idx += 1;
            }
            math_idx += 1;
            continue;
        }
        if run.style.contains(RunStyle::SYNTAX) {
            run_idx += 1;
            continue;
        }
        let slice = rope.slice(run.range.clone());
        if !slice.is_empty() {
            let start = visible.len();
            visible.push_str(&slice);
            let end = visible.len();
            if !run.style.is_empty() {
                styled_runs.push((start..end, run.style, Some(run.class)));
            }
            let mut cursor = start;
            for tok in tokenize_editorial(&slice) {
                let next = cursor + tok.len();
                atoms.push(ProjectedInlineAtom {
                    key: format!("T:{tok}"),
                    rendered_range: cursor..next,
                    math_index: None,
                });
                cursor = next;
            }
        }
        run_idx += 1;
    }

    (visible, styled_runs, math_mounts, atoms)
}

/// Diffs two atom sequences via Myers and returns `(deleted_atom_indices_in_before, inserted_atom_indices_in_after)`.
#[must_use]
pub(crate) fn diff_inline_atoms(
    before: &[ProjectedInlineAtom],
    after: &[ProjectedInlineAtom],
) -> (HashSet<usize>, HashSet<usize>) {
    let a: Vec<&str> = before.iter().map(|x| x.key.as_str()).collect();
    let b: Vec<&str> = after.iter().map(|x| x.key.as_str()).collect();
    let mut del = HashSet::new();
    let mut ins = HashSet::new();
    for op in similar::capture_diff_slices(similar::Algorithm::Myers, &a, &b) {
        match op {
            similar::DiffOp::Equal { .. } => {}
            similar::DiffOp::Delete {
                old_index, old_len, ..
            } => {
                for i in old_index..old_index + old_len {
                    del.insert(i);
                }
            }
            similar::DiffOp::Insert {
                new_index, new_len, ..
            } => {
                for j in new_index..new_index + new_len {
                    ins.insert(j);
                }
            }
            similar::DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                for i in old_index..old_index + old_len {
                    del.insert(i);
                }
                for j in new_index..new_index + new_len {
                    ins.insert(j);
                }
            }
        }
    }
    (del, ins)
}
