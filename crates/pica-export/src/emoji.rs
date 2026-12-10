//! Whether a document contains emoji. The bundled fonts have no emoji glyphs
//! and Typst substitutes a blank box without any warning, so the PDF export
//! tells the user beforehand.

/// Whether `text` contains an emoji or pictograph: the Unicode blocks of
/// emoji, pictographs, dingbats and miscellaneous symbols, regional-indicator
/// flags and the emoji variation selector.
#[must_use]
pub fn contains_emoji(text: &str) -> bool {
    text.chars().any(|character| {
        matches!(
            u32::from(character),
            0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0xFE0F | 0x2B50 | 0x2B55 | 0x231A..=0x231B
        )
    })
}

/// Zero-allocation streaming emoji probe over UTF-8 Rope chunks (`Rope::chunks()`).
#[must_use]
pub fn contains_emoji_chunks<'a>(chunks: impl IntoIterator<Item = &'a str>) -> bool {
    chunks.into_iter().any(contains_emoji)
}

#[cfg(test)]
mod tests {
    use super::contains_emoji;

    #[test]
    fn emoji_are_found_in_cjk_and_plain_text() {
        for yes in ["标题 😀", "ok ✅", "flag 🇨🇳", "\u{2764}\u{FE0F}", "⭐"] {
            assert!(contains_emoji(yes), "{yes}");
        }
        for no in ["", "plain", "汉字，标点——“引号”", "© ® ™ → ∑"] {
            assert!(!contains_emoji(no), "{no}");
        }
    }
}
