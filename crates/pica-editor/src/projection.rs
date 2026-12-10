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
    /// Locked read-only reading view: renders full formatted output, never
    /// reveals raw Markdown delimiters around the caret, and blocks mutations.
    Reading,
}

impl ProjectionPolicy {
    /// Whether this projection renders formatted Markdown (`LiveWysiwyg` or `Reading`).
    #[must_use]
    pub const fn is_rendered(self) -> bool {
        matches!(self, Self::LiveWysiwyg | Self::Reading)
    }

    /// Whether this projection locks the document against interactive edits.
    #[must_use]
    pub const fn is_read_only(self) -> bool {
        matches!(self, Self::Reading)
    }
}
