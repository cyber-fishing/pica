//! Character classification shared by the inline parser and the renderers.

use unicode_properties::{GeneralCategory, GeneralCategoryGroup, UnicodeGeneralCategory};

/// Returns `true` for an ASCII punctuation character, the set a backslash
/// can escape (CommonMark §2.4).
pub(crate) fn is_ascii_punctuation(byte: u8) -> bool {
    byte.is_ascii_punctuation()
}

/// Returns `true` for Unicode whitespace as defined for flanking runs: a tab,
/// line feed, form feed, carriage return, or any `Zs` character.
pub(crate) fn is_unicode_whitespace(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\u{c}' | '\r')
        || c.general_category() == GeneralCategory::SpaceSeparator
}

/// Returns `true` for Unicode punctuation as defined for flanking runs: an
/// ASCII punctuation character or any character of general category `P*` or
/// `S*`.
pub(crate) fn is_unicode_punctuation(c: char) -> bool {
    c.is_ascii_punctuation()
        || matches!(
            c.general_category_group(),
            GeneralCategoryGroup::Punctuation | GeneralCategoryGroup::Symbol
        )
}

/// Returns the character ending right before byte `at` of `text`.
pub(crate) fn char_before(text: &str, at: usize) -> Option<char> {
    text.get(..at)?.chars().next_back()
}

/// Returns the character starting at byte `at` of `text`.
pub(crate) fn char_at(text: &str, at: usize) -> Option<char> {
    text.get(at..)?.chars().next()
}

/// Returns the byte index after the character starting at `at`.
pub(crate) fn next_boundary(text: &str, at: usize) -> usize {
    at + char_at(text, at).map_or(1, char::len_utf8)
}

/// Returns `true` for the whitespace that separates tokens inside raw HTML
/// and link syntax: space, tab, line feed, line tabulation, form feed and
/// carriage return.
pub(crate) fn is_markup_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}
