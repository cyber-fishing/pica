//! Layered dialect configuration.
//!
//! CommonMark 0.31.2 is the strict baseline. GFM and Pica extensions are
//! explicit, orthogonal switches; turning them all off must not change the
//! meaning of any official CommonMark example.
//! See `docs/markdown-frontend.zh-CN.md` §3.

/// Which GFM and Pica extensions the parser recognises.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DialectFlags {
    /// GFM pipe tables.
    pub tables: bool,
    /// GFM strikethrough (`~x~`, `~~x~~`).
    pub strikethrough: bool,
    /// GFM task list items (`- [ ]`, `- [x]`).
    pub task_lists: bool,
    /// GFM extended autolinks.
    pub gfm_autolinks: bool,
    /// A leading YAML (`---`) or TOML (`+++`) metadata block.
    pub frontmatter: bool,
    /// Math: `$...$`, `$$...$$`, `\(...\)`, `\[...\]`.
    pub math: bool,
    /// Semantic recognition of `mermaid` fenced code blocks.
    pub mermaid: bool,
    /// Footnote references and definitions.
    pub footnotes: bool,
    /// Callouts (`> [!NOTE]`).
    pub callouts: bool,
    /// Superscript (`^x^`) and subscript (`~x~`).
    pub superscript_subscript: bool,
    /// Highlight (`==x==`).
    pub highlight: bool,
    /// PHP Markdown Extra / MkDocs term glossary definitions (`*[Term]: Definition`).
    pub glossary: bool,
    /// Recognition of the semantic inline HTML allowlist.
    pub safe_inline_html: bool,
    /// CJK-friendly emphasis flanking (the amendments of
    /// <https://github.com/tats-u/markdown-cjk-friendly>, CommonMark issue
    /// #650). CommonMark and GFM keep strict flanking; Pica enables the
    /// amendments by default, and a workspace can override the flag.
    pub cjk_friendly_emphasis: bool,
    /// Allow an indented empty list marker with trailing space (`  - `,
    /// `   1. `) inside an open list item to interrupt the item's paragraph
    /// and open a nested list item while typing (e.g. `Enter` then `Tab`).
    /// Strict CommonMark and GFM keep this disabled (`652/652` untouched).
    pub empty_nested_list_items: bool,
}

impl DialectFlags {
    /// Strict CommonMark 0.31.2 with every extension disabled.
    #[must_use]
    pub const fn commonmark() -> Self {
        Self {
            tables: false,
            strikethrough: false,
            task_lists: false,
            gfm_autolinks: false,
            frontmatter: false,
            math: false,
            mermaid: false,
            footnotes: false,
            callouts: false,
            superscript_subscript: false,
            highlight: false,
            glossary: false,
            safe_inline_html: false,
            cjk_friendly_emphasis: false,
            empty_nested_list_items: false,
        }
    }

    /// CommonMark plus the GFM layer.
    #[must_use]
    pub const fn gfm() -> Self {
        Self {
            tables: true,
            strikethrough: true,
            task_lists: true,
            gfm_autolinks: true,
            ..Self::commonmark()
        }
    }

    /// CommonMark plus the GFM and Pica layers: the editor default.
    #[must_use]
    pub const fn pica() -> Self {
        Self {
            frontmatter: true,
            math: true,
            mermaid: true,
            footnotes: true,
            callouts: true,
            superscript_subscript: true,
            highlight: true,
            glossary: true,
            safe_inline_html: true,
            cjk_friendly_emphasis: true,
            empty_nested_list_items: true,
            ..Self::gfm()
        }
    }
}

impl Default for DialectFlags {
    fn default() -> Self {
        Self::pica()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers_are_strict_supersets() {
        let commonmark = DialectFlags::commonmark();
        let gfm = DialectFlags::gfm();
        let pica = DialectFlags::pica();

        assert!(!commonmark.tables && !commonmark.math);
        assert!(gfm.tables && gfm.task_lists && !gfm.math && !gfm.frontmatter);
        assert!(pica.tables && pica.math && pica.frontmatter && pica.callouts);
        assert_eq!(DialectFlags::default(), pica);
        // The independent CJK-friendly switch is strict in CommonMark and GFM,
        // but part of the editor-oriented Pica default.
        assert!(!commonmark.cjk_friendly_emphasis);
        assert!(!gfm.cjk_friendly_emphasis);
        assert!(pica.cjk_friendly_emphasis);
    }
}
