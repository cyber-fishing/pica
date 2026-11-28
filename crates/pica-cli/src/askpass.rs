//! The `pica` binary as git's askpass program.
//!
//! `pica-git` runs this binary as `GIT_ASKPASS` for an HTTPS remote, with the
//! askpass mode variable set to `1` and the credential in the environment. Git
//! passes the prompt as the only argument and reads the answer from standard
//! output. Nothing else is printed or logged, so the credential never reaches
//! a terminal or a log.

use std::ffi::OsStr;
use std::io::Write;
use std::process::ExitCode;

use pica_git::{ASKPASS_MODE_ENV, ASKPASS_PASSWORD_ENV, ASKPASS_USERNAME_ENV};
use secrecy::{ExposeSecret, SecretString};

/// Whether git started this process as its askpass program.
pub fn requested() -> bool {
    std::env::var(ASKPASS_MODE_ENV).is_ok_and(|mode| mode == "1")
}

/// Answers git's `prompt` on standard output. The exit code is 0 when the
/// prompt was answered and 1 when nothing was printed.
pub fn run(prompt: &OsStr) -> ExitCode {
    let lookup = |name: &str| secret_from(std::env::var(name).ok());
    if answer(prompt, lookup, &mut std::io::stdout().lock()) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// The secret held in `value`, unless it is missing or empty.
fn secret_from(value: Option<String>) -> Option<SecretString> {
    value
        .filter(|value| !value.is_empty())
        .map(SecretString::from)
}

/// The variable that answers `prompt`, and the URL the prompt names. Git asks
/// `Username for '<url>': ` or `Password for '<url>': `: a `Username` prompt
/// takes the username and a `Password` prompt the password. Any other prompt,
/// or one that names no URL, has no answer.
fn parse_prompt(prompt: &OsStr) -> Option<(&'static str, &str)> {
    let prompt = prompt.to_str()?;
    let (kind, rest) = prompt.split_once(" for '")?;
    let variable = match kind {
        "Username" => ASKPASS_USERNAME_ENV,
        "Password" => ASKPASS_PASSWORD_ENV,
        _ => return None,
    };
    let (url, _) = rest.split_once('\'')?;
    Some((variable, url))
}

/// Writes the answer to `prompt` to `out`, as one line, with the values that
/// `lookup` reads. A prompt is answered only for github.com over HTTPS, the one
/// host the token may reach. Returns `false`, and may have written nothing,
/// when there is no answer to give.
fn answer(
    prompt: &OsStr,
    lookup: impl Fn(&str) -> Option<SecretString>,
    out: &mut dyn Write,
) -> bool {
    let Some((variable, url)) = parse_prompt(prompt) else {
        return false;
    };
    if !pica_git::is_github_prompt_url(url) {
        return false;
    }
    let Some(secret) = lookup(variable) else {
        return false;
    };
    // The one place the credential leaves the process: git reads it from standard output.
    let written = out
        .write_all(secret.expose_secret().as_bytes())
        .and_then(|()| out.write_all(b"\n"))
        .and_then(|()| out.flush());
    written.is_ok()
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;

    /// A lookup that answers from `pairs`, as the environment would.
    fn lookup(pairs: Vec<(&'static str, &'static str)>) -> impl Fn(&str) -> Option<SecretString> {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .and_then(|(_, value)| secret_from(Some((*value).to_owned())))
        }
    }

    /// Whether `prompt` was answered, and what was written for it.
    fn answered(prompt: &str, pairs: Vec<(&'static str, &'static str)>) -> (bool, String) {
        let mut out = Vec::new();
        let ok = answer(OsStr::new(prompt), lookup(pairs), &mut out);
        (ok, String::from_utf8(out).expect("utf-8"))
    }

    /// A writer that always fails, as a closed pipe does.
    struct Closed;

    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("closed"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_username_prompt_is_answered_with_the_username_and_a_newline() {
        let (ok, out) = answered(
            "Username for 'https://github.com': ",
            vec![(ASKPASS_USERNAME_ENV, "x-access-token")],
        );
        assert!(ok);
        assert_eq!(out, "x-access-token\n");
    }

    #[test]
    fn a_password_prompt_is_answered_with_the_password_and_a_newline() {
        let (ok, out) = answered(
            "Password for 'https://x-access-token@github.com': ",
            vec![(ASKPASS_PASSWORD_ENV, "ghp_example")],
        );
        assert!(ok);
        assert_eq!(out, "ghp_example\n");
    }

    #[test]
    fn a_cjk_and_spaced_username_is_written_as_utf8() {
        let (ok, out) = answered(
            "Username for 'https://github.com': ",
            vec![(ASKPASS_USERNAME_ENV, "用户 笔记🙂")],
        );
        assert!(ok);
        assert_eq!(out, "用户 笔记🙂\n");
    }

    #[test]
    fn the_scheme_and_host_of_a_github_prompt_are_matched_in_any_case() {
        let (ok, out) = answered(
            "Username for 'HTTPS://GitHub.com': ",
            vec![(ASKPASS_USERNAME_ENV, "x-access-token")],
        );
        assert!(ok);
        assert_eq!(out, "x-access-token\n");
    }

    #[test]
    fn the_username_git_wrote_into_a_password_prompt_is_not_part_of_the_host() {
        let (ok, out) = answered(
            "Password for 'https://用户 笔记🙂@github.com': ",
            vec![(ASKPASS_PASSWORD_ENV, "ghp_example")],
        );
        assert!(ok);
        assert_eq!(out, "ghp_example\n");
    }

    #[test]
    fn a_password_prompt_for_another_host_gets_nothing() {
        for prompt in [
            "Password for 'https://evil.example': ",
            "Password for 'https://github.com.evil.example': ",
            "Password for 'https://github.com@evil.example': ",
            "Password for 'https://a@github.com@evil.example': ",
            "Password for 'https://github.com:8443': ",
            "Password for 'http://github.com': ",
        ] {
            let (ok, out) = answered(
                prompt,
                vec![
                    (ASKPASS_USERNAME_ENV, "x-access-token"),
                    (ASKPASS_PASSWORD_ENV, "ghp_example"),
                ],
            );
            assert!(!ok, "{prompt}");
            assert!(out.is_empty(), "{prompt}");
        }
    }

    #[test]
    fn a_username_prompt_for_another_host_gets_nothing() {
        let (ok, out) = answered(
            "Username for 'https://evil.example': ",
            vec![(ASKPASS_USERNAME_ENV, "x-access-token")],
        );
        assert!(!ok);
        assert!(out.is_empty());
    }

    #[test]
    fn a_prompt_that_names_no_url_gets_nothing_even_with_the_secret_set() {
        for prompt in ["Password: ", "Username: ", "密码 笔记🙂: "] {
            let (ok, out) = answered(
                prompt,
                vec![
                    (ASKPASS_USERNAME_ENV, "x-access-token"),
                    (ASKPASS_PASSWORD_ENV, "ghp_example"),
                ],
            );
            assert!(!ok, "{prompt}");
            assert!(out.is_empty(), "{prompt}");
        }
    }

    #[test]
    fn a_prompt_about_a_key_that_names_github_gets_nothing() {
        let (ok, out) = answered(
            "Enter passphrase for key 'https://github.com': ",
            vec![(ASKPASS_PASSWORD_ENV, "ghp_example")],
        );
        assert!(!ok);
        assert!(out.is_empty());
    }

    #[test]
    fn other_prompts_are_not_answered_and_print_nothing() {
        let (ok, out) = answered(
            "Enter passphrase for key '/k': ",
            vec![
                (ASKPASS_USERNAME_ENV, "u"),
                (ASKPASS_PASSWORD_ENV, "secret"),
            ],
        );
        assert!(!ok);
        assert!(out.is_empty());
    }

    #[test]
    fn a_missing_variable_is_not_answered_and_prints_nothing() {
        let (ok, out) = answered(
            "Password for 'https://github.com': ",
            vec![(ASKPASS_USERNAME_ENV, "x-access-token")],
        );
        assert!(!ok);
        assert!(out.is_empty());
    }

    #[test]
    fn an_empty_variable_is_no_answer() {
        assert!(secret_from(Some(String::new())).is_none());
        assert!(secret_from(None).is_none());
        assert!(secret_from(Some("token".to_owned())).is_some());
    }

    #[test]
    fn a_failed_write_is_not_reported_as_an_answer() {
        let ok = answer(
            OsStr::new("Username for 'https://github.com': "),
            lookup(vec![(ASKPASS_USERNAME_ENV, "u")]),
            &mut Closed,
        );
        assert!(!ok);
    }

    #[cfg(unix)]
    #[test]
    fn a_prompt_that_is_not_text_is_not_answered() {
        use std::os::unix::ffi::OsStrExt;
        let prompt = OsStr::from_bytes(b"Username for '\xff'");
        assert_eq!(parse_prompt(prompt), None);
        let mut out = Vec::new();
        let ok = answer(prompt, lookup(vec![(ASKPASS_USERNAME_ENV, "u")]), &mut out);
        assert!(!ok);
        assert!(out.is_empty());
    }
}
