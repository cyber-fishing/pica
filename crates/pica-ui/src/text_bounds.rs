//! Shared text-wrapping and flex-box containment helpers for `pica-ui`.
//!
//! In Rune/Parley + Taffy flexbox:
//! - [`El::wrap`] corresponds to CSS `overflow-wrap: normal`, which never breaks
//!   long unbreakable tokens (file paths, URLs, hashes, long identifiers) and
//!   inflates flex `min-content` width, causing text to bleed outside cards,
//!   toasts, popovers, dialogs, and sidebar rows.
//! - [`El::wrap_anywhere`] corresponds to CSS `overflow-wrap: anywhere`: normal
//!   prose still breaks at word/CJK boundaries, while an unbreakable token breaks
//!   only when it would otherwise overflow its container, keeping `min-content`
//!   width bounded.
//! - Flex items inside horizontal rows (`row()`) also need `.min_w(0.0)` and
//!   `.shrink()` so they can narrow cleanly instead of pushing past card edges.
//! - External `rune_kit` builders (`Dialog::title`, `Dialog::description`,
//!   `Callout::title`, `Callout::description`) internally call `.wrap()` rather
//!   than `.wrap_anywhere()`; [`soft_break_unbreakable`] injects zero-width
//!   break opportunities (`U+200B`) only for strings handed to those external
//!   surfaces.

use rune::El;

/// Extension helpers that keep text and flex containers strictly inside their
/// enclosing UI box.
#[allow(dead_code)]
pub(crate) trait BoundedElExt {
    /// Wraps text within a vertical box (`col()`, card, dialog, popover, banner),
    /// breaking normal words at spaces/CJK and breaking unbreakable tokens (paths,
    /// URLs, hashes) only when they would otherwise overflow the box.
    fn wrap_in_box(self) -> El;

    /// Wraps text inside a horizontal flex row (`row()`) beside icons or actions,
    /// growing into available space and shrinking cleanly without pushing past
    /// the row edge.
    fn wrap_in_row(self) -> El;

    /// Wraps text with `overflow-wrap: anywhere` and flex shrink without forcing
    /// `w_full()` (for compact pills or intrinsically sized centered blocks).
    fn wrap_shrink(self) -> El;

    /// Clamps wrapped text to at most `lines` lines inside a vertical box while
    /// still preventing long unbreakable tokens from overflowing horizontally.
    fn clamp_in_box(self, lines: usize) -> El;

    /// Constrains a flex container (`col()` or `row()`) placed inside a horizontal
    /// row so wrapped or truncated descendants can never push the container past
    /// its parent box.
    fn contain_flex(self) -> El;
}

impl BoundedElExt for El {
    #[inline]
    fn wrap_in_box(self) -> El {
        self.wrap_anywhere().w_full().min_w(0.0)
    }

    #[inline]
    fn wrap_in_row(self) -> El {
        self.wrap_anywhere().grow(1.0).shrink().min_w(0.0)
    }

    #[inline]
    fn wrap_shrink(self) -> El {
        self.wrap_anywhere().shrink().min_w(0.0)
    }

    #[inline]
    fn clamp_in_box(self, lines: usize) -> El {
        self.wrap_anywhere().max_lines(lines).w_full().min_w(0.0)
    }

    #[inline]
    fn contain_flex(self) -> El {
        self.grow(1.0).shrink().min_w(0.0)
    }
}

/// Maximum consecutive non-whitespace characters emitted before inserting a
/// zero-width break opportunity for external `rune_kit` widgets that hardcode
/// `.wrap()` (such as `Dialog` and `Callout` headers/descriptions).
const MAX_UNBROKEN_TOKEN_CHARS: usize = 20;

/// Inserts zero-width break opportunities (`U+200B`) into long unbreakable tokens
/// (file paths, URLs, identifiers, hashes) for external `rune_kit` surfaces that
/// internally use `.wrap()` instead of `.wrap_anywhere()`.
///
/// Prefer [`BoundedElExt::wrap_in_box`] / [`El::wrap_anywhere`] on all `pica-ui`
/// owned elements so clipboard copy and accessibility strings stay byte-for-byte
/// untouched.
#[must_use]
pub(crate) fn soft_break_unbreakable(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + raw.len() / 16);
    let mut chars = raw.chars().peekable();
    let mut run_len = 0usize;

    while let Some(ch) = chars.next() {
        out.push(ch);
        if ch.is_whitespace() || ch == '\u{200B}' {
            run_len = 0;
            continue;
        }
        let next_is_break = chars
            .peek()
            .is_none_or(|n| n.is_whitespace() || *n == '\u{200B}');
        if matches!(ch, '/' | '\\' | '?' | '&' | '=' | '_' | '-' | '.' | ':') {
            if !next_is_break {
                out.push('\u{200B}');
            }
            run_len = 0;
            continue;
        }
        run_len += 1;
        if run_len >= MAX_UNBROKEN_TOKEN_CHARS && !next_is_break {
            out.push('\u{200B}');
            run_len = 0;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::soft_break_unbreakable;

    #[test]
    fn soft_break_inserts_opportunities_in_paths_and_long_tokens() {
        let path = "/Users/hongweiqin/Desktop/cogsci2027/manuscript.html";
        let wrapped = soft_break_unbreakable(path);
        assert!(wrapped.contains("/\u{200B}Users/\u{200B}hongweiqin/\u{200B}Desktop/"));
        assert_eq!(wrapped.replace('\u{200B}', ""), path);

        let hash = "0123456789abcdef0123456789abcdef0123456789abcdef";
        let wrapped_hash = soft_break_unbreakable(hash);
        assert!(wrapped_hash.contains('\u{200B}'));
        assert_eq!(wrapped_hash.replace('\u{200B}', ""), hash);
    }

    #[test]
    fn soft_break_leaves_normal_words_untouched() {
        let prose = "Export complete and ready to view";
        assert_eq!(soft_break_unbreakable(prose), prose);
    }
}
