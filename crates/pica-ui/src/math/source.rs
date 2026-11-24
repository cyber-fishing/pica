//! Finding formulas in a leaf's runs. The runs come from the one Markdown
//! parser, so nothing here looks at `$` characters: a formula is whatever the
//! syntax tree says is math.

use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource};
use pica_editor::{Run, RunStyle};

/// An inline formula inside a paragraph-like leaf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineMath {
    /// The delimiters and the body.
    pub range: Range<BufferOffset>,
    /// The LaTeX between the delimiters.
    pub body: Range<BufferOffset>,
    /// Indices of the runs the formula covers.
    pub runs: Range<usize>,
    /// Whether the delimiters are `$$`, which asks for display style.
    pub display: bool,
}

fn is_math(run: &Run) -> bool {
    run.style.contains(RunStyle::MATH)
}

fn is_delimiter(run: &Run) -> bool {
    run.style.contains(RunStyle::SYNTAX)
}

/// The buffer range of the formula of a math block leaf: the runs that are
/// math but not syntax, which leaves out the fences; `None` when there is
/// none. The body of an empty block is its blank line, so callers trim.
#[must_use]
pub fn block_body(runs: &[Run]) -> Option<Range<BufferOffset>> {
    let mut body: Option<Range<BufferOffset>> = None;
    for run in runs.iter().filter(|run| is_math(run) && !is_delimiter(run)) {
        body = Some(match body {
            Some(seen) => seen.start.min(run.range.start)..seen.end.max(run.range.end),
            None => run.range.clone(),
        });
    }
    body
}

/// The inline formulas among `runs` that sit on one line: an opening
/// delimiter, a body and a closing delimiter, nothing else.
#[must_use]
pub fn inline_formulas(text: &(impl TextSource + ?Sized), runs: &[Run]) -> Vec<InlineMath> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(open) = runs
        .get(at..)
        .and_then(|rest| rest.iter().position(|r| is_math(r) && is_delimiter(r)))
        .map(|offset| at + offset)
    {
        at = open + 1;
        let mut body: Option<Range<BufferOffset>> = None;
        let mut close = None;
        for (index, run) in runs.iter().enumerate().skip(open + 1) {
            if !is_math(run) {
                break;
            }
            if is_delimiter(run) {
                close = Some(index);
                break;
            }
            if text.slice(run.range.clone()).contains('\n') {
                break;
            }
            body = Some(match body {
                Some(seen) => seen.start..run.range.end,
                None => run.range.clone(),
            });
        }
        let (Some(body), Some(close), Some(first), Some(last)) =
            (body, close, runs.get(open), runs.get(close.unwrap_or(open)))
        else {
            continue;
        };
        found.push(InlineMath {
            range: first.range.start..last.range.end,
            body,
            runs: open..close + 1,
            display: BufferOffset::range_len(&first.range) >= 2,
        });
        at = close + 1;
    }
    found
}

/// Whether any of `reveal` (selections) intersects or touches `range`; both
/// ends are inclusive, the rule the display map uses for folds.
#[must_use]
pub fn touched(reveal: &[Range<BufferOffset>], range: &Range<BufferOffset>) -> bool {
    reveal.iter().any(|selection| {
        let (low, high) = (
            selection.start.min(selection.end),
            selection.start.max(selection.end),
        );
        low <= range.end && high >= range.start
    })
}

#[cfg(test)]
mod tests {
    use pica_buffer::Rope;
    use pica_editor::{DisplayMap, LeafKind, ProjectionPolicy, present_block};
    use pica_markdown::{DialectFlags, SyntaxTree};

    use super::*;

    fn leaf_runs(text: &str, kind_is_math: bool) -> (Rope, Vec<Run>) {
        let rope = Rope::from(text);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let map = DisplayMap::build(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
        let block = present_block(&rope, &tree, &map, 0).expect("block");
        let leaf = block
            .leaves
            .into_iter()
            .find(|leaf| matches!(leaf.kind, LeafKind::MathBlock) == kind_is_math)
            .expect("leaf");
        (rope, leaf.runs)
    }

    fn text_of(rope: &Rope, range: &Range<BufferOffset>) -> String {
        rope.slice(range.clone()).into_owned()
    }

    #[test]
    fn a_math_block_body_excludes_the_fences() {
        let (rope, runs) = leaf_runs("$$\nx^2 + y^2\n$$\n", true);
        let body = block_body(&runs).expect("body");
        assert_eq!(text_of(&rope, &body).trim(), "x^2 + y^2");
    }

    #[test]
    fn an_empty_math_block_has_a_blank_body() {
        let (rope, runs) = leaf_runs("$$\n$$\n", true);
        let body = block_body(&runs).expect("the line break");
        assert!(text_of(&rope, &body).trim().is_empty());
    }

    #[test]
    fn inline_formulas_are_found_with_their_delimiters() {
        let source = "pi is $\\pi$ and 中文 $$a+b$$ ok\n";
        let (rope, runs) = leaf_runs(source, false);
        let found = inline_formulas(&rope, &runs);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(text_of(&rope, &found[0].range), "$\\pi$");
        assert_eq!(text_of(&rope, &found[0].body), "\\pi");
        assert!(!found[0].display);
        assert_eq!(text_of(&rope, &found[1].range), "$$a+b$$");
        assert!(found[1].display);
    }

    #[test]
    fn dollar_signs_that_are_not_math_are_ignored() {
        let (rope, runs) = leaf_runs("a lone $ sign and plain text\n", false);
        assert!(inline_formulas(&rope, &runs).is_empty());
        let (rope, runs) = leaf_runs("plain text\n", false);
        assert!(inline_formulas(&rope, &runs).is_empty());
    }

    #[test]
    fn a_formula_spread_over_two_lines_stays_source() {
        let (rope, runs) = leaf_runs("a $x +\ny$ b\n", false);
        assert!(inline_formulas(&rope, &runs).is_empty());
    }

    #[test]
    fn touching_is_inclusive() {
        let range = BufferOffset::new(10)..BufferOffset::new(20);
        let caret = |at: usize| vec![BufferOffset::new(at)..BufferOffset::new(at)];
        assert!(touched(&caret(10), &range));
        assert!(touched(&caret(20), &range));
        assert!(touched(&caret(15), &range));
        assert!(!touched(&caret(9), &range));
        assert!(!touched(&caret(21), &range));
        assert!(touched(
            &[BufferOffset::new(25)..BufferOffset::new(5)],
            &range
        ));
    }
}
