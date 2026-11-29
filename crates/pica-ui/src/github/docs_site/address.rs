//! Where a published site lives: the Pages root of the docs repository, with the
//! workspace's folder under it.

use pica_git::github_pages_url;

use super::DocsError;
use crate::shell::links::percent_encode_path;

/// The address of `folder` under a Pages root, with the folder percent-encoded:
/// `https://octo.github.io/docs` and `笔记` give
/// `https://octo.github.io/docs/%E7%AC%94%E8%AE%B0/`.
#[must_use]
pub fn site_address(pages_root: &str, folder: &str) -> String {
    format!(
        "{}/{}/",
        pages_root.trim_end_matches('/'),
        percent_encode_path(folder)
    )
}

/// The Pages root that the repository at `clone_url` is served from, such as
/// `https://octo.github.io/docs/`.
pub(super) fn pages_root(clone_url: &str) -> Result<String, DocsError> {
    github_pages_url(clone_url).ok_or(DocsError::NoPagesAddress)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_site_address_encodes_the_folder_and_ends_with_one_slash() {
        assert_eq!(
            site_address("https://octo.github.io/docs/", "笔记"),
            "https://octo.github.io/docs/%E7%AC%94%E8%AE%B0/"
        );
        assert_eq!(
            site_address("https://octo.github.io/docs", "my notes"),
            "https://octo.github.io/docs/my%20notes/"
        );
    }

    #[test]
    fn the_pages_root_follows_the_repository_address() {
        assert_eq!(
            pages_root("https://github.com/Octo-Cat/docs.git").expect("a root"),
            "https://octo-cat.github.io/docs/"
        );
        assert!(matches!(
            pages_root("https://example.invalid/o/docs.git"),
            Err(DocsError::NoPagesAddress)
        ));
    }
}
