//! The words of a publish target, checked before they reach a command line
//! or a path: the remote, the branch and the sub-folder.

use crate::error::GitError;
use crate::redact::redact_credentials;

fn invalid(what: &str, value: &str) -> GitError {
    GitError::InvalidPublishTarget(format!("{what} {value:?}"))
}

/// A remote URL or local path (spaces are fine: arguments never meet a shell).
/// Option look-alikes, `<helper>::` remote helpers (`ext::`, `fd::`, ...),
/// control characters and credentials in the URL are refused: authentication
/// belongs to the user's SSH agent and credential helper, never to Pica.
pub(crate) fn remote_url(url: &str) -> Result<(), GitError> {
    let odd = url.is_empty()
        || url.starts_with('-')
        || has_remote_helper_prefix(url)
        || url.chars().any(char::is_control);
    if odd {
        return Err(invalid("the remote", &redact_credentials(url)));
    }
    if redact_credentials(url) != url || url_has_embedded_credentials(url) {
        return Err(GitError::CredentialsInUrl);
    }
    Ok(())
}

/// Detects Git's dangerous built-in `ext::` (arbitrary shell execution) and
/// `fd::` (raw file descriptor transport) remote-helper prefixes.
/// Unknown `<helper>::` transports are additionally blocked at execution time
/// by `GLOBAL_ARGS` (`protocol.allow=never` with explicit safe allowlist).
fn has_remote_helper_prefix(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("ext::") || lower.starts_with("fd::")
}

/// Returns `true` when `url` contains userinfo credentials in its authority
/// (including literal `***@` that `redact_credentials` would leave unchanged).
fn url_has_embedded_credentials(url: &str) -> bool {
    let Some((scheme, tail)) = url.split_once("://") else {
        return false;
    };
    let authority = tail.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let Some((userinfo, _)) = authority.rsplit_once('@') else {
        return false;
    };
    let http = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
    http || userinfo.contains(':')
}

/// A branch name git accepts as `refs/heads/<name>`, without anything that
/// could be read as an option, a revision range or a refspec.
pub(super) fn branch(name: &str) -> Result<(), GitError> {
    let bad = name.is_empty()
        || name.len() > 200
        || name.starts_with(['-', '/', '.'])
        || name.ends_with(['/', '.'])
        || name.ends_with(".lock")
        || name.contains("..")
        || name.contains("//")
        || name.contains("@{")
        || name == "@"
        || name
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "~^:?*[\\".contains(c))
        || name
            .split('/')
            .any(|part| part.starts_with('.') || part.ends_with(".lock"));
    if bad {
        Err(invalid("the branch", name))
    } else {
        Ok(())
    }
}

/// A folder inside the repository, such as `docs`: relative, no `..`, no
/// hidden or empty component, never inside `.git`.
pub(super) fn subdir(path: &str) -> Result<String, GitError> {
    let trimmed = path.trim_matches('/');
    let bad = trimmed.is_empty()
        || trimmed.contains('\\')
        || trimmed.chars().any(char::is_control)
        || trimmed
            .split('/')
            .any(|part| part.is_empty() || part.starts_with('.'));
    if bad {
        Err(invalid("the folder", path))
    } else {
        Ok(trimmed.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_with_secrets_or_option_shapes_are_refused() {
        for url in [
            "https://user:pw@github.com/o/r.git",
            "https://token@github.com/o/r.git",
        ] {
            assert!(
                matches!(remote_url(url), Err(GitError::CredentialsInUrl)),
                "{url}"
            );
        }
        for url in ["", "-oProxyCommand=x", "ext::sh -c x", "x\ny", "a\tb"] {
            assert!(
                matches!(remote_url(url), Err(GitError::InvalidPublishTarget(_))),
                "{url:?}"
            );
        }
        for url in [
            "git@github.com:o/r.git",
            "ssh://git@host/o/r.git",
            "https://github.com/o/r.git",
            "/tmp/远端 repo.git",
        ] {
            assert!(remote_url(url).is_ok(), "{url}");
        }
    }

    #[test]
    fn branch_names_follow_git_ref_rules() {
        for name in ["gh-pages", "site/笔记", "release-1.0", "docs"] {
            assert!(branch(name).is_ok(), "{name}");
        }
        for name in [
            "", "-x", "a..b", "a b", "a:b", "a^", "x.lock", ".hidden", "a/.b", "a//b", "a/", "@",
            "a@{1}", "a\\b",
        ] {
            assert!(branch(name).is_err(), "{name:?}");
        }
    }

    #[test]
    fn folders_are_plain_relative_paths() {
        assert_eq!(subdir("docs/").unwrap(), "docs");
        assert_eq!(subdir("/site/zh").unwrap(), "site/zh");
        for bad in [
            "",
            "/",
            "../x",
            "a/../b",
            ".git",
            "a//b",
            ".github/p",
            "a\\b",
        ] {
            assert!(subdir(bad).is_err(), "{bad:?}");
        }
    }
}
