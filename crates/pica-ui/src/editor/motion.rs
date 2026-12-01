//! Caret motion: the pure horizontal rules and the layout-driven vertical
//! step with its remembered goal column.

use gpui::{Context, Window};
use pica_buffer::{BufferOffset, Rope, Selection, SelectionSet, TextSource};
use pica_editor::{Direction, FoldSource, caret_step};

use super::EditorView;
use crate::canvas::{Focus, caret_rect, line_of_caret, offset_on_line, visual_lines};

/// Where a motion key moves the caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    /// One grapheme left.
    Left,
    /// One grapheme right.
    Right,
    /// To the previous word start.
    WordLeft,
    /// To the next word end.
    WordRight,
    /// To the start of the line.
    LineStart,
    /// To the end of the line.
    LineEnd,
    /// To the start of the document.
    DocStart,
    /// To the end of the document.
    DocEnd,
    /// One visual line up.
    Up,
    /// One visual line down.
    Down,
    /// One page up.
    PageUp,
    /// One page down.
    PageDown,
}

/// Moves a position out of a fold it sits strictly inside, to the fold's far
/// edge in the direction of travel.
fn out_of_fold(map: &impl FoldSource, offset: BufferOffset, direction: Direction) -> BufferOffset {
    match map.fold_at(offset) {
        Some(fold) if fold.range.start < offset => match direction {
            Direction::Right => fold.range.end,
            Direction::Left => fold.range.start,
        },
        _ => offset,
    }
}

fn has_word_chars(text: &Rope, from: BufferOffset, to: BufferOffset) -> bool {
    text.slice(from.min(to)..from.max(to))
        .chars()
        .any(char::is_alphanumeric)
}

/// The position a horizontal motion leads to from `head`; `None` for the
/// vertical motions, which need the layout.
#[must_use]
pub fn horizontal_target(
    text: &Rope,
    map: &impl FoldSource,
    head: BufferOffset,
    motion: Motion,
) -> Option<BufferOffset> {
    Some(match motion {
        Motion::Left => caret_step(text, map, head, Direction::Left),
        Motion::Right => caret_step(text, map, head, Direction::Right),
        Motion::WordRight => {
            let mut at = head;
            loop {
                let next = text.next_word_boundary(at);
                if next == at || has_word_chars(text, at, next) {
                    break out_of_fold(map, next, Direction::Right);
                }
                at = next;
            }
        }
        Motion::WordLeft => {
            let mut at = head;
            loop {
                let previous = text.prev_word_boundary(at);
                if previous == at || has_word_chars(text, previous, at) {
                    break out_of_fold(map, previous, Direction::Left);
                }
                at = previous;
            }
        }
        Motion::LineStart | Motion::LineEnd => {
            let row = text.offset_to_point(head).row;
            let line = text.line_range(row)?;
            if motion == Motion::LineStart {
                out_of_fold(map, line.start, Direction::Right)
            } else {
                out_of_fold(map, line.end, Direction::Left)
            }
        }
        Motion::DocStart => BufferOffset::ZERO,
        Motion::DocEnd => text.end(),
        Motion::Up | Motion::Down | Motion::PageUp | Motion::PageDown => return None,
    })
}

impl EditorView {
    /// Moves every selection by `motion`; with `extend` the anchors stay.
    pub(crate) fn apply_motion(
        &mut self,
        motion: Motion,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.marked_range(cx).is_some() {
            return;
        }
        let player_key = match motion {
            Motion::Left => Some("left"),
            Motion::Right => Some("right"),
            Motion::Up => Some("up"),
            Motion::Down => Some("down"),
            _ => None,
        };
        // A focused player takes the arrows (seek, volume) from the caret.
        if let Some(key) = player_key
            && self.player_motion(key, extend, cx)
        {
            return;
        }
        self.sync_map(cx);
        let selections = self.selections(cx);
        if !extend
            && selections.selections().len() == 1
            && selections.primary().is_empty()
            && matches!(motion, Motion::Up | Motion::Down)
        {
            let navigation = if motion == Motion::Up {
                pica_editor::TableNavigation::Above
            } else {
                pica_editor::TableNavigation::Below
            };
            if self.navigate_table(navigation, cx) {
                return;
            }
        }
        let vertical = matches!(
            motion,
            Motion::Up | Motion::Down | Motion::PageUp | Motion::PageDown
        );
        let mut goal = self.goal_x;
        let mut moved = Vec::new();
        for selection in selections.iter() {
            let collapses =
                !extend && !selection.is_empty() && matches!(motion, Motion::Left | Motion::Right);
            let head = if collapses {
                match motion {
                    Motion::Left => selection.start(),
                    _ => selection.end(),
                }
            } else if vertical {
                let (head, x) = self.vertical_target(selection.head, motion, goal, window, cx);
                goal = Some(x);
                head
            } else {
                self.horizontal(selection.head, motion, cx)
            };
            moved.push(if extend {
                Selection::new(selection.anchor, head)
            } else {
                Selection::caret(head)
            });
        }
        let primary = moved.get(selections.primary_index()).copied();
        let Some(primary) = primary else {
            return;
        };
        let others = moved
            .into_iter()
            .enumerate()
            .filter_map(|(index, selection)| {
                (index != selections.primary_index()).then_some(selection)
            });
        let set = SelectionSet::new(primary, others);
        self.set_selections(set, cx);
        self.goal_x = if vertical { goal } else { None };
        self.reveal(primary.head, cx);
    }

    fn horizontal(&self, head: BufferOffset, motion: Motion, cx: &Context<Self>) -> BufferOffset {
        let document = self.model.read(cx).document(self.doc);
        let (Some(document), Some(map)) = (document, self.map.as_ref()) else {
            return head;
        };
        horizontal_target(document.text(), map, head, motion).unwrap_or(head)
    }

    /// One vertical motion from `from`: the new position and the goal column
    /// that was used (kept across consecutive vertical moves).
    fn vertical_target(
        &mut self,
        from: BufferOffset,
        motion: Motion,
        goal: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (BufferOffset, f32) {
        let steps = match motion {
            Motion::PageUp | Motion::PageDown => self.page_lines(cx),
            _ => 1,
        };
        let up = matches!(motion, Motion::Up | Motion::PageUp);
        let (mut at, mut x) = (from, goal);
        for _ in 0..steps {
            let Some((next, used)) = self.vertical_step(at, up, x, window, cx) else {
                break;
            };
            x = Some(used);
            if next == at {
                break;
            }
            at = next;
        }
        (at, x.unwrap_or(0.0))
    }

    fn page_lines(&self, cx: &Context<Self>) -> usize {
        let theme = crate::theme::Theme::current(cx);
        let height = self
            .prepared
            .as_ref()
            .map_or(0.0, |frame| f32::from(frame.bounds.size.height));
        let line = (theme.base_font_size * theme.line_height_ratio).max(1.0);
        ((height / line) as usize).saturating_sub(1).max(1)
    }

    /// One visual line up or down, across wrapped lines and blocks. At the
    /// first line it goes to the document start, at the last to its end.
    fn vertical_step(
        &mut self,
        from: BufferOffset,
        up: bool,
        goal: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(BufferOffset, f32)> {
        let (block, count, end) = {
            let document = self.model.read(cx).document(self.doc)?;
            let pane = document.pane(self.pane)?;
            let block = pane.heights().block_at_offset(from)?;
            (block, pane.heights().block_count(), document.text().end())
        };
        let (origin, layout) = self.block_layout((block, Focus::At(from)), window, cx)?;
        let lines = visual_lines(&layout);
        let caret = caret_rect(&layout, origin, from, 1.0)?;
        let x = goal.unwrap_or(caret.x);
        let current = line_of_caret(&lines, caret)?;
        let target = if up {
            current.checked_sub(1)
        } else {
            (current + 1 < lines.len()).then_some(current + 1)
        };
        if let Some(line) = target.and_then(|index| lines.get(index)) {
            let document = self.model.read(cx).document(self.doc)?;
            let offset = offset_on_line(&layout, origin, document.text(), line, x)?;
            return Some((offset, x));
        }
        // Past the block: the nearest block that has a line, or the document end.
        let mut next = block;
        loop {
            next = if up {
                match next.checked_sub(1) {
                    Some(previous) => previous,
                    None => return Some((BufferOffset::ZERO, x)),
                }
            } else if next + 1 < count {
                next + 1
            } else {
                return Some((end, x));
            };
            let focus = if up { Focus::End } else { Focus::Start };
            let (next_origin, next_layout) = self.block_layout((next, focus), window, cx)?;
            let next_lines = visual_lines(&next_layout);
            let line = if up {
                next_lines.last()
            } else {
                next_lines.first()
            };
            if let Some(line) = line {
                let document = self.model.read(cx).document(self.doc)?;
                let offset = offset_on_line(&next_layout, next_origin, document.text(), line, x)?;
                return Some((offset, x));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_editor::ProjectionPolicy;
    use pica_markdown::{DialectFlags, SyntaxTree};

    fn target(source: &str, head: usize, motion: Motion) -> usize {
        let text = Rope::from(source);
        let syntax = SyntaxTree::parse(&text, DialectFlags::pica());
        let map = pica_editor::DisplayMap::build(
            &text,
            &syntax,
            ProjectionPolicy::LiveWysiwyg,
            &[],
            None,
        );
        horizontal_target(&text, &map, BufferOffset::new(head), motion)
            .map_or(usize::MAX, BufferOffset::get)
    }

    #[test]
    fn grapheme_steps_do_not_split_clusters() {
        let source = "a👨\u{200d}👩\u{200d}👧e\u{301}z";
        let family = 1 + "👨\u{200d}👩\u{200d}👧".len();
        assert_eq!(target(source, 1, Motion::Right), family);
        assert_eq!(target(source, family, Motion::Left), 1);
        assert_eq!(target(source, family, Motion::Right), family + 3);
        assert_eq!(target(source, 0, Motion::Left), 0);
    }

    #[test]
    fn steps_skip_folded_delimiters() {
        // `**b**` folded: stepping right from before `b`'s `**` hops them.
        let source = "x **bold** y";
        assert_eq!(target(source, 2, Motion::Right), 4);
        assert_eq!(target(source, 8, Motion::Right), 10);
    }

    #[test]
    fn word_motion_skips_gaps_and_stops_at_word_edges() {
        let source = "hello  big world";
        assert_eq!(target(source, 0, Motion::WordRight), 5);
        assert_eq!(target(source, 5, Motion::WordRight), 10);
        assert_eq!(target(source, 16, Motion::WordLeft), 11);
        assert_eq!(target(source, 11, Motion::WordLeft), 7);
        assert_eq!(target(source, 16, Motion::WordRight), 16);
    }

    #[test]
    fn line_and_document_ends() {
        let source = "one\r\ntwo three\nfour";
        assert_eq!(target(source, 7, Motion::LineStart), 5);
        assert_eq!(target(source, 7, Motion::LineEnd), 14);
        assert_eq!(target(source, 7, Motion::DocStart), 0);
        assert_eq!(target(source, 7, Motion::DocEnd), source.len());
        assert_eq!(target(source, 1, Motion::Up), usize::MAX);
    }
}
