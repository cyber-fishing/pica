//! Moving a laid-out leaf vertically.
//!
//! Laying out a group of leaves puts the first at the top of the block. A
//! group laid out on its own is moved to where the rest of the block puts it,
//! so the result is exactly what one pass over the whole block would produce.

use crate::canvas::decor::Decoration;
use crate::canvas::grid::Grid;
use crate::canvas::layout::LeafLayout;

impl Decoration {
    /// Moves the decoration down by `dy`.
    pub fn translate_y(&mut self, dy: f32) {
        match self {
            Self::Fill { rect, .. } | Self::Outline { rect, .. } => rect.y += dy,
            Self::Label { y, .. } => *y += dy,
        }
    }
}

impl Grid {
    /// Moves the grid, its row edges and its cells down by `dy`.
    pub fn translate_y(&mut self, dy: f32) {
        for edge in &mut self.row_edges {
            *edge += dy;
        }
        for cell in &mut self.cells {
            cell.text.translate_y(dy);
        }
    }
}

impl LeafLayout {
    /// Moves everything the leaf paints or hit-tests down by `dy`. Rows are
    /// positioned relative to `text_top` and do not move on their own.
    pub fn translate_y(&mut self, dy: f32) {
        self.top += dy;
        self.text_top += dy;
        for decoration in &mut self.decorations {
            decoration.translate_y(dy);
        }
        for math in &mut self.math {
            math.y += dy;
        }
        for media in &mut self.media {
            media.y += dy;
        }
        for player in &mut self.players {
            player.y += dy;
        }
        for mermaid in &mut self.mermaid {
            mermaid.y += dy;
        }
        if let Some(grid) = &mut self.grid {
            grid.translate_y(dy);
        }
    }
}
