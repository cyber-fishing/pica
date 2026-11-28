//! `present_block_selected` styles only the leaves it is asked for and leaves
//! everything else of the presentation exactly as `present_block` has it.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod presentation_common;

use pica_editor::{present_block, present_block_selected};
use presentation_common::{Mode, build_map, parse};

/// A list mixing CJK, emoji, CRLF, a nested item, a task and a fenced block.
fn corpus(crlf: bool) -> String {
    let eol = if crlf { "\r\n" } else { "\n" };
    let mut text = String::new();
    for index in 0..40 {
        text.push_str(&format!("- 项目 {index} 🙂 **粗体** [链接](a b.md){eol}"));
        if index % 7 == 0 {
            text.push_str(&format!("  - nested e\u{301} 👩🏽\u{200d}💻{eol}"));
        }
        if index % 11 == 0 {
            text.push_str(&format!("- [x] task{eol}"));
        }
    }
    text.push_str(&format!("{eol}> after{eol}"));
    text
}

#[test]
fn selected_leaves_equal_the_eager_ones_and_the_rest_have_no_runs() {
    for crlf in [false, true] {
        let (rope, tree) = parse(&corpus(crlf));
        for mode in [Mode::Live, Mode::Raw] {
            let map = build_map(&rope, &tree, mode);
            for block in 0..tree.top_level_count() {
                let eager = present_block(&rope, &tree, &map, block).unwrap();
                let count = eager.leaves.len();
                let windows = [
                    0..0,
                    0..1,
                    count / 2..count / 2 + 3,
                    count.saturating_sub(2)..count,
                ];
                for window in windows {
                    let picked = window.clone();
                    let lazy = present_block_selected(&rope, &tree, &map, block, &mut |leaves| {
                        assert_eq!(leaves.len(), count, "the skeleton has every leaf");
                        assert!(leaves.iter().all(|leaf| leaf.runs.is_empty()));
                        vec![picked.clone()]
                    })
                    .unwrap();
                    assert_eq!(lazy.range, eager.range);
                    assert_eq!(lazy.leaves.len(), count);
                    for (index, (lazy, eager)) in lazy.leaves.iter().zip(&eager.leaves).enumerate()
                    {
                        assert_eq!(lazy.range, eager.range, "leaf {index}");
                        assert_eq!(lazy.content_range, eager.content_range);
                        assert_eq!(lazy.kind, eager.kind);
                        assert_eq!(lazy.containers, eager.containers);
                        if window.contains(&index) {
                            assert_eq!(lazy.runs, eager.runs, "leaf {index} crlf={crlf}");
                        } else {
                            assert!(lazy.runs.is_empty(), "leaf {index} stays unstyled");
                        }
                    }
                }
            }
        }
    }
}
