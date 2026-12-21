//! Keeps credentials out of anything shown or logged.

/// Characters that end the authority component of a URL inside free text.
/// Deliberately excludes RFC 3986 `sub-delims` (`'`, `)`) so passwords or
/// tokens containing those characters are never left unredacted before `@`.
fn ends_authority(c: char) -> bool {
    c.is_whitespace() || matches!(c, '/' | '?' | '#' | '"' | '>')
}

/// Replaces the user information of every URL in `text` that carries a secret
/// with `***`: any `user:password@` form, and any user in an `http(s)` URL
/// (a bare token is a common credential there). `ssh://git@host` keeps its
/// user because it names an account, not a secret.
#[must_use]
pub fn redact_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find("://") {
        let (head, tail) = rest.split_at(index + 3);
        let scheme: String = head[..index]
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        out.push_str(head);
        let authority_end = tail.find(ends_authority).unwrap_or(tail.len());
        let authority = &tail[..authority_end];
        match authority.rfind('@') {
            Some(at) => {
                let userinfo = &authority[..at];
                let http =
                    scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
                if userinfo.contains(':') || http {
                    out.push_str("***");
                } else {
                    out.push_str(userinfo);
                }
                out.push_str(&authority[at..]);
            }
            None => out.push_str(authority),
        }
        rest = &tail[authority_end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_and_tokens_in_urls_are_hidden() {
        assert_eq!(
            redact_credentials("fatal: unable to access 'https://user:s3cret@example.com/r.git/'"),
            "fatal: unable to access 'https://***@example.com/r.git/'"
        );
        assert_eq!(
            redact_credentials("https://ghp_token@github.com/o/r.git"),
            "https://***@github.com/o/r.git"
        );
        assert_eq!(
            redact_credentials("ssh://me:pw@host/r and https://t@h/x"),
            "ssh://***@host/r and https://***@h/x"
        );
    }

    #[test]
    fn account_names_and_plain_urls_stay() {
        for keep in [
            "ssh://git@github.com/o/r.git",
            "git@github.com:o/r.git",
            "https://github.com/o/r.git",
            "/tmp/本地 仓库/remote.git",
            "no url here",
        ] {
            assert_eq!(redact_credentials(keep), keep);
        }
    }

    #[test]
    fn text_after_the_url_is_preserved() {
        assert_eq!(
            redact_credentials("a https://u:p@h/x b https://u2:p2@h2 c 中文🙂"),
            "a https://***@h/x b https://***@h2 c 中文🙂"
        );
    }
}
