//! The public address GitHub Pages gives a repository.

/// The address of the Pages site of a GitHub repository, derived from its
/// remote URL (`git@github.com:owner/repo.git`, `https://github.com/owner/repo`
/// or `ssh://git@github.com/owner/repo`): `https://owner.github.io/repo/`, or
/// `https://owner.github.io/` for the user site `owner.github.io`. `None` for
/// any other host or shape. A custom domain is the user's to enter.
#[must_use]
pub fn github_pages_url(remote: &str) -> Option<String> {
    let path = [
        "git@github.com:",
        "https://github.com/",
        "ssh://git@github.com/",
    ]
    .iter()
    .find_map(|prefix| remote.strip_prefix(prefix))?;
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, repo) = path.split_once('/')?;
    let valid_owner = !owner.is_empty()
        && owner.len() <= 39
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let valid_repo = !repo.is_empty()
        && repo != "."
        && repo != ".."
        && repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !valid_owner || !valid_repo {
        return None;
    }
    let host = format!("{}.github.io", owner.to_ascii_lowercase());
    if repo.eq_ignore_ascii_case(&host) {
        Some(format!("https://{host}/"))
    } else {
        Some(format!("https://{host}/{repo}/"))
    }
}

#[cfg(test)]
mod tests {
    use super::github_pages_url;

    #[test]
    fn project_and_user_sites_get_their_pages_address() {
        for (remote, expected) in [
            (
                "git@github.com:Owner/notes.git",
                "https://owner.github.io/notes/",
            ),
            (
                "https://github.com/owner/notes",
                "https://owner.github.io/notes/",
            ),
            (
                "ssh://git@github.com/owner/owner.github.io.git",
                "https://owner.github.io/",
            ),
        ] {
            assert_eq!(
                github_pages_url(remote).as_deref(),
                Some(expected),
                "{remote}"
            );
        }
    }

    #[test]
    fn other_hosts_and_odd_shapes_have_none() {
        for remote in [
            "git@gitlab.com:o/r.git",
            "https://github.com/onlyowner",
            "https://github.com/o/r/extra",
            "/tmp/repo.git",
            "git@github.com:o/r?x.git",
        ] {
            assert_eq!(github_pages_url(remote), None, "{remote}");
        }
    }
}
