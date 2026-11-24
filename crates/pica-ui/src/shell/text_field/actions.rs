//! The actions a text field handles.

use gpui::actions;

actions!(
    pica_text_field,
    [
        /// Deletes the selection or the grapheme before the caret.
        Backspace,
        /// Deletes the selection or the grapheme after the caret.
        Delete,
        /// Moves the caret one grapheme left.
        Left,
        /// Moves the caret one grapheme right.
        Right,
        /// Extends the selection one grapheme left.
        SelectLeft,
        /// Extends the selection one grapheme right.
        SelectRight,
        /// Selects the whole text.
        SelectAll,
        /// Moves the caret to the start.
        Home,
        /// Moves the caret to the end.
        End,
        /// Pastes the clipboard text, flattened to one line.
        Paste,
        /// Cuts the selection to the clipboard.
        Cut,
        /// Copies the selection to the clipboard.
        Copy,
        /// Confirms the field (enter).
        Submit,
        /// Confirms the field in the reverse direction (shift-enter).
        SubmitReverse,
        /// Abandons the field (escape).
        Cancel,
    ]
);
