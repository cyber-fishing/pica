//! Character classes of the CJK-friendly CommonMark amendments
//! (<https://github.com/tats-u/markdown-cjk-friendly>, CommonMark issue #650).
//!
//! The amendments loosen the flanking rules of CommonMark §6.2 for delimiter
//! runs next to CJK text. They define a few classes on top of the Unicode
//! properties CommonMark already uses; this module provides exactly those
//! classes. Everything here is pure character classification: no parsing, no
//! I/O, and no dependency beyond the Unicode tables of `unicode-properties`
//! and the generated [`CJK_RANGES`].
//!
//! The amendments leave a few cases unspecified (see the note after the
//! right-flanking definition in `specification.md`): a delimiter run next to
//! an ill-formed code unit, and a variation selector preceded by whitespace or
//! by an ideographic variation selector. The reference implementations pick
//! the same answers, and so does this module: the character two positions
//! back is ignored when it is whitespace or an ideographic variation
//! selector, and a run of several variation selectors is classified by the
//! last one alone.

use super::chars::{is_unicode_punctuation, is_unicode_whitespace};
use super::cjk_table::CJK_RANGES;

/// The first ideographic variation selector, U+E0100.
const IVS_FIRST: char = '\u{e0100}';
/// The last ideographic variation selector, U+E01EF.
const IVS_LAST: char = '\u{e01ef}';
/// The first general-use variation selector, U+FE00.
const SVS_FIRST: char = '\u{fe00}';
/// The last non-emoji general-use variation selector, U+FE0E. U+FE0F is the
/// emoji presentation selector and is deliberately excluded.
const SVS_LAST: char = '\u{fe0e}';
/// The variation selector that turns an ambiguous-width quotation mark into
/// its fullwidth form.
const FULLWIDTH_FORM_VS: char = '\u{fe01}';

/// Returns `true` for a CJK character: East Asian Width `W`, `F` or `H`
/// without default emoji presentation, or Script = Hangul.
pub(crate) fn is_cjk(c: char) -> bool {
    let code = u32::from(c);
    if code < 0x1100 {
        return false;
    }
    CJK_RANGES
        .binary_search_by(|&(first, last)| {
            if code < first {
                std::cmp::Ordering::Greater
            } else if code > last {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// Returns `true` for an ideographic variation selector, U+E0100–U+E01EF.
pub(crate) fn is_ideographic_variation_selector(c: char) -> bool {
    (IVS_FIRST..=IVS_LAST).contains(&c)
}

/// Returns `true` for a non-emoji general-use variation selector,
/// U+FE00–U+FE0E.
pub(crate) fn is_non_emoji_general_use_vs(c: char) -> bool {
    (SVS_FIRST..=SVS_LAST).contains(&c)
}

/// Returns `true` for the first character of a CJK ambiguous punctuation
/// sequence: a quotation mark that a following U+FE01 renders fullwidth.
fn is_ambiguous_quotation_mark(c: char) -> bool {
    matches!(c, '\u{2018}' | '\u{2019}' | '\u{201c}' | '\u{201d}')
}

/// How a character next to a delimiter run is classified by the amendments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    /// Unicode whitespace, or the beginning or end of the line.
    Whitespace,
    /// A CJK punctuation character, or a CJK ambiguous punctuation sequence.
    CjkPunctuation,
    /// A CJK character that is not punctuation, or a CJK sequence (a CJK
    /// character followed by a non-emoji general-use variation selector).
    Cjk,
    /// An ideographic variation selector. The left-flanking rule names this
    /// class separately; the right-flanking rule does not treat one standing
    /// after a run as a CJK character.
    IdeographicVariationSelector,
    /// A non-CJK punctuation character, or a non-CJK punctuation sequence.
    NonCjkPunctuation,
    /// Anything else.
    Other,
}

impl Class {
    /// Returns `true` for Unicode whitespace or an edge of the line.
    pub(crate) const fn is_whitespace(self) -> bool {
        matches!(self, Self::Whitespace)
    }

    /// Returns `true` for a punctuation character or punctuation sequence.
    pub(crate) const fn is_punctuation(self) -> bool {
        matches!(self, Self::CjkPunctuation | Self::NonCjkPunctuation)
    }

    /// Returns `true` for a non-CJK punctuation character or sequence.
    pub(crate) const fn is_non_cjk_punctuation(self) -> bool {
        matches!(self, Self::NonCjkPunctuation)
    }

    /// Returns `true` for a CJK character, a CJK sequence, or CJK punctuation.
    /// An ideographic variation selector is deliberately separate: only the
    /// left-flanking rule names it.
    pub(crate) const fn is_cjk(self) -> bool {
        matches!(self, Self::Cjk | Self::CjkPunctuation)
    }

    /// Returns `true` for an ideographic variation selector.
    pub(crate) const fn is_ideographic_variation_selector(self) -> bool {
        matches!(self, Self::IdeographicVariationSelector)
    }
}

/// Classifies one character on its own.
fn classify(c: char) -> Class {
    if is_unicode_whitespace(c) {
        Class::Whitespace
    } else if is_unicode_punctuation(c) {
        if is_cjk(c) {
            Class::CjkPunctuation
        } else {
            Class::NonCjkPunctuation
        }
    } else if is_cjk(c) {
        Class::Cjk
    } else if is_ideographic_variation_selector(c) {
        Class::IdeographicVariationSelector
    } else {
        Class::Other
    }
}

/// Classifies the character before a delimiter run.
///
/// `before` is the character immediately before the run and `two_before` the
/// one before that. When `before` is a non-emoji general-use variation
/// selector it does not stand on its own: the amendments classify the
/// sequence by the character it follows, and a whitespace or ideographic
/// variation selector there leaves the case unspecified. The reference
/// implementations then keep the selector itself, which is neither
/// punctuation nor CJK.
pub(crate) fn classify_before(before: Option<char>, two_before: Option<char>) -> Class {
    let Some(before) = before else {
        return Class::Whitespace;
    };
    if !is_non_emoji_general_use_vs(before) {
        return classify(before);
    }
    match two_before {
        Some(two_before)
            if !is_unicode_whitespace(two_before)
                && !is_ideographic_variation_selector(two_before) =>
        {
            if before == FULLWIDTH_FORM_VS && is_ambiguous_quotation_mark(two_before) {
                Class::CjkPunctuation
            } else {
                // A CJK sequence and a non-CJK punctuation sequence.
                classify(two_before)
            }
        }
        _ => classify(before),
    }
}

/// Classifies the character after a delimiter run.
pub(crate) fn classify_after(after: Option<char>) -> Class {
    after.map_or(Class::Whitespace, classify)
}

/// Returns `true` when a character has default emoji presentation. The CJK
/// table excludes those already; this is here for the tests that pin the
/// exclusion.
#[cfg(test)]
pub(crate) fn has_default_emoji_presentation(c: char) -> bool {
    use unicode_properties::emoji::{EmojiStatus, UnicodeEmoji};
    matches!(
        c.emoji_status(),
        EmojiStatus::EmojiPresentation
            | EmojiStatus::EmojiPresentationAndModifierBase
            | EmojiStatus::EmojiPresentationAndEmojiComponent
            | EmojiStatus::EmojiPresentationAndModifierAndEmojiComponent
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_sorted_disjoint_and_starts_above_the_fast_path() {
        assert_eq!(CJK_RANGES.first(), Some(&(0x1100, 0x11ff)));
        let mut previous_last = 0_u32;
        for &(first, last) in &CJK_RANGES {
            assert!(first <= last, "{first:#x}..{last:#x}");
            assert!(first > previous_last, "{first:#x} after {previous_last:#x}");
            previous_last = last;
        }
        assert!(previous_last <= 0x10_ffff);
    }

    #[test]
    fn cjk_covers_han_kana_hangul_and_fullwidth_forms() {
        for c in [
            '中', '文', 'あ', 'ア', '한', 'ᄀ', 'ｱ', 'Ａ', '。', '（', '）', '「', '」', '₩', '𩸽',
            '𠮟',
        ] {
            assert!(is_cjk(c), "U+{:04X}", u32::from(c));
        }
        for c in [
            'a',
            '1',
            ' ',
            'x',
            'é',
            '«',
            '”',
            '🙂',
            '\u{fe0f}',
            '\u{fe00}',
            '\u{e0100}',
        ] {
            assert!(!is_cjk(c), "U+{:04X}", u32::from(c));
        }
    }

    #[test]
    fn emoji_presentation_characters_are_not_cjk() {
        // Wide characters that are emoji by default stay outside the table,
        // while CJK symbols that are only emoji-qualified keep their place.
        // U+1F201 🈁 has default emoji presentation; U+1F200 🈀 and U+1F202
        // 🈂 are the same block but only emoji-qualified, so they are CJK.
        for c in ['🙂', '😀', '🈁', '🈚', '🈯'] {
            assert!(has_default_emoji_presentation(c), "U+{:04X}", u32::from(c));
            assert!(!is_cjk(c), "U+{:04X}", u32::from(c));
        }
        for c in ['〰', '〽', '🈀', '🈂', '🈷', '㊗', '㊙'] {
            assert!(!has_default_emoji_presentation(c), "U+{:04X}", u32::from(c));
            assert!(is_cjk(c), "U+{:04X}", u32::from(c));
        }
    }

    #[test]
    fn variation_selectors_are_recognised() {
        assert!(is_ideographic_variation_selector('\u{e0100}'));
        assert!(is_ideographic_variation_selector('\u{e01ef}'));
        assert!(!is_ideographic_variation_selector('\u{e00ff}'));
        assert!(!is_ideographic_variation_selector('\u{e01f0}'));
        assert!(is_non_emoji_general_use_vs('\u{fe00}'));
        assert!(is_non_emoji_general_use_vs('\u{fe0e}'));
        assert!(!is_non_emoji_general_use_vs('\u{fe0f}'));
        assert!(!is_non_emoji_general_use_vs('\u{fe10}'));
    }

    #[test]
    fn single_characters_classify_as_the_amendment_defines() {
        assert_eq!(classify(' '), Class::Whitespace);
        assert_eq!(classify('\u{3000}'), Class::Whitespace);
        assert_eq!(classify('。'), Class::CjkPunctuation);
        assert_eq!(classify('（'), Class::CjkPunctuation);
        assert_eq!(classify('㊙'), Class::CjkPunctuation);
        assert_eq!(classify('中'), Class::Cjk);
        assert_eq!(classify('あ'), Class::Cjk);
        assert_eq!(classify('한'), Class::Cjk);
        assert_eq!(classify(')'), Class::NonCjkPunctuation);
        assert_eq!(classify('"'), Class::NonCjkPunctuation);
        assert_eq!(classify('”'), Class::NonCjkPunctuation);
        assert_eq!(classify('🙂'), Class::NonCjkPunctuation);
        assert_eq!(classify('∇'), Class::NonCjkPunctuation);
        assert_eq!(classify('a'), Class::Other);
        assert_eq!(classify('1'), Class::Other);
    }

    #[test]
    fn a_general_use_variation_selector_stands_for_the_character_before_it() {
        // `大塚︀` is a CJK sequence; `”︁` is a CJK ambiguous punctuation
        // sequence; `。︀` is a CJK punctuation sequence; `a︀` is a non-CJK
        // punctuation sequence.
        assert_eq!(classify_before(Some('\u{fe00}'), Some('塚')), Class::Cjk);
        assert_eq!(
            classify_before(Some('\u{fe01}'), Some('”')),
            Class::CjkPunctuation
        );
        assert_eq!(
            classify_before(Some('\u{fe00}'), Some('。')),
            Class::CjkPunctuation
        );
        assert_eq!(
            classify_before(Some('\u{fe00}'), Some(')')),
            Class::NonCjkPunctuation
        );
        assert_eq!(classify_before(Some('\u{fe00}'), Some('a')), Class::Other);
    }

    #[test]
    fn unspecified_sequences_keep_the_selector_itself() {
        // After whitespace or an ideographic variation selector the
        // amendment leaves the case unspecified; the selector stands alone.
        assert_eq!(classify_before(Some('\u{fe00}'), Some(' ')), Class::Other);
        assert_eq!(
            classify_before(Some('\u{fe00}'), Some('\u{e0100}')),
            Class::Other
        );
        assert_eq!(classify_before(Some('\u{fe00}'), None), Class::Other);
        // A variation selector that is not general-use is classified directly.
        assert_eq!(classify_before(Some('\u{fe0f}'), Some('中')), Class::Other);
        assert_eq!(
            classify_before(Some('\u{e0100}'), Some('中')),
            Class::IdeographicVariationSelector
        );
        assert_eq!(
            classify_after(Some('\u{e0100}')),
            Class::IdeographicVariationSelector
        );
    }

    #[test]
    fn line_edges_count_as_whitespace() {
        assert_eq!(classify_before(None, None), Class::Whitespace);
        assert_eq!(classify_after(None), Class::Whitespace);
    }
}
