//! How a pane projects buffer text onto the screen.

/// Which display projection a pane uses (docs §6.2). Switching it never moves
/// selections or the scroll anchor: both stay addressed by buffer offset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ProjectionPolicy {
    /// Live WYSIWYG: delimiters fold away outside the caret's block.
    #[default]
    LiveWysiwyg,
    /// Raw source: the text is shown exactly as stored.
    RawSource,
}
