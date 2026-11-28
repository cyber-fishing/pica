//! Shortens text from GitHub before it is kept in an error.

/// The most characters kept from any text GitHub sent.
pub(crate) const MAX_CHARS: usize = 200;

/// `text` without control characters, cut to [`MAX_CHARS`] characters.
pub(crate) fn short(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_CHARS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_text_is_cut_on_a_character_boundary() {
        let text = "笔🙂".repeat(300);
        let shortened = short(&text);
        assert_eq!(shortened.chars().count(), MAX_CHARS);
        assert!(text.starts_with(&shortened));
    }

    #[test]
    fn control_characters_are_dropped_so_messages_stay_on_one_line() {
        assert_eq!(short("first\nsecond\tthird\u{7}"), "firstsecondthird");
        assert_eq!(short("名称 已被占用"), "名称 已被占用");
    }
}
