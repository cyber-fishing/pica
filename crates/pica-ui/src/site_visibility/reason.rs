//! Why a Files row is kept off the website, and the words that say so.

use gpui::SharedString;
use pica_workspace::{HiddenBy, SiteVisibility};

use crate::i18n;
use crate::shell::site_export::args;

/// How a document or folder comes to be hidden. Listed from the reason the
/// list cannot fix to the one it can.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    /// The document's front matter says `publish: false` or `draft: true`.
    FrontMatter,
    /// A folder above it is listed in `.pica-site.toml`; the folder path.
    Folder(String),
    /// It is listed in `.pica-site.toml` itself.
    Listed,
}

impl Reason {
    /// The reason `path` is hidden, given the list and whether its front
    /// matter hides it; `None` when the website shows it.
    pub(crate) fn of(list: &SiteVisibility, path: &str, front_matter: bool) -> Option<Self> {
        if front_matter {
            return Some(Self::FrontMatter);
        }
        match list.hidden_by(path)? {
            HiddenBy::Folder(folder) => Some(Self::Folder(folder)),
            HiddenBy::Listed => Some(Self::Listed),
        }
    }

    /// The row tooltip's second line: what keeps it off the website.
    pub(crate) fn tooltip(&self) -> SharedString {
        match self {
            Self::FrontMatter => i18n::tr("site_visibility.hidden_front_matter"),
            Self::Folder(folder) => i18n::text(
                "site_visibility.hidden_folder",
                &args(&[("folder", folder.clone())]),
                "Not published: a folder above it is hidden.",
            ),
            Self::Listed => i18n::tr("site_visibility.hidden_listed"),
        }
    }

    /// What the toast says when "Show on website" cannot be done by editing
    /// `.pica-site.toml`; `None` when it can.
    pub(crate) fn blocker(&self) -> Option<SharedString> {
        match self {
            Self::FrontMatter => Some(i18n::tr("site_visibility.blocked_front_matter")),
            Self::Folder(folder) => Some(i18n::text(
                "site_visibility.blocked_folder",
                &args(&[("folder", folder.clone())]),
                "A folder above it is hidden.",
            )),
            Self::Listed => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reason_the_list_cannot_fix_wins() {
        let list = SiteVisibility::parse("hidden = [\"笔记/\", \"笔记/a 🙂.md\"]").expect("list");
        assert_eq!(
            Reason::of(&list, "笔记/a 🙂.md", true),
            Some(Reason::FrontMatter)
        );
        assert_eq!(
            Reason::of(&list, "笔记/a 🙂.md", false),
            Some(Reason::Folder("笔记".to_owned()))
        );
        assert_eq!(Reason::of(&list, "笔记", false), Some(Reason::Listed));
        assert_eq!(Reason::of(&list, "b.md", false), None);
    }

    #[test]
    fn only_a_listed_entry_can_be_shown_from_the_list() {
        assert!(Reason::Listed.blocker().is_none());
        assert!(Reason::FrontMatter.blocker().is_some());
        let text = Reason::Folder("私人 文件夹".to_owned())
            .blocker()
            .expect("blocked");
        assert!(
            text.contains("私人 文件夹") || text.contains("folder"),
            "{text}"
        );
        for reason in [Reason::Listed, Reason::FrontMatter] {
            assert!(!reason.tooltip().is_empty());
        }
    }
}
