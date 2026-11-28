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

/// The variable whose value answers `prompt`: a `Username` prompt takes the
/// username, a `Password` prompt the password, and any other prompt nothing.
fn variable_for(prompt: &OsStr) -> Option<&'static str> {
    let prompt = prompt.to_str()?;
    if prompt.starts_with("Username") {
        Some(ASKPASS_USERNAME_ENV)
    } else if prompt.starts_with("Password") {
        Some(ASKPASS_PASSWORD_ENV)
    } else {
        None
    }
}

/// Writes the answer to `prompt` to `out`, as one line, with the values that
/// `lookup` reads. Returns `false`, and may have written nothing, when there
/// is no answer to give.
fn answer(
    prompt: &OsStr,
    lookup: impl Fn(&str) -> Option<SecretString>,
    out: &mut dyn Write,
) -> bool {
    let Some(secret) = variable_for(prompt).and_then(lookup) else {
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
        let (ok, out) = answered("Username: ", vec![(ASKPASS_USERNAME_ENV, "用户 笔记🙂")]);
        assert!(ok);
        assert_eq!(out, "用户 笔记🙂\n");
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
            OsStr::new("Username: "),
            lookup(vec![(ASKPASS_USERNAME_ENV, "u")]),
            &mut Closed,
        );
        assert!(!ok);
    }

    #[cfg(unix)]
    #[test]
    fn a_prompt_that_is_not_text_is_not_answered() {
        use std::os::unix::ffi::OsStrExt;
        let prompt = OsStr::from_bytes(b"Username\xff");
        assert_eq!(variable_for(prompt), None);
    }
}
