//! The askpass mode of the `pica` binary, run the way git runs it: the prompt
//! is the only argument, the credential comes from the environment, and the
//! answer is the only thing on standard output.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

use std::process::{Command, Output};

use pica_git::{ASKPASS_MODE_ENV, ASKPASS_PASSWORD_ENV, ASKPASS_USERNAME_ENV};

/// Runs the binary as git's askpass program, with only `vars` in the environment.
fn askpass(prompt: &str, vars: &[(&str, &str)]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pica"))
        .env_clear()
        .env(ASKPASS_MODE_ENV, "1")
        .envs(vars.iter().copied())
        .arg(prompt)
        .output()
        .expect("run pica")
}

#[test]
fn a_username_prompt_gets_the_username_and_a_newline() {
    let out = askpass(
        "Username for 'https://github.com': ",
        &[(ASKPASS_USERNAME_ENV, "x-access-token")],
    );
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(out.stdout, b"x-access-token\n");
    assert!(out.stderr.is_empty());
}

#[test]
fn a_cjk_username_is_printed_unchanged() {
    let name = "用户 笔记🙂";
    let out = askpass(
        "Username for 'https://github.com': ",
        &[(ASKPASS_USERNAME_ENV, name)],
    );
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(out.stdout, format!("{name}\n").into_bytes());
    assert!(out.stderr.is_empty());
}

#[test]
fn a_password_prompt_gets_the_password_and_a_newline() {
    let out = askpass(
        "Password for 'https://x-access-token@github.com': ",
        &[(ASKPASS_PASSWORD_ENV, "ghp_CANARY_0123")],
    );
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(out.stdout, b"ghp_CANARY_0123\n");
    assert!(out.stderr.is_empty());
}

#[test]
fn an_unknown_prompt_exits_1_and_prints_nothing() {
    let out = askpass(
        "Enter passphrase for key '/k': ",
        &[
            (ASKPASS_USERNAME_ENV, "x-access-token"),
            (ASKPASS_PASSWORD_ENV, "ghp_CANARY_0123"),
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(out.stderr.is_empty());
}

#[test]
fn a_password_prompt_for_another_host_exits_1_and_prints_nothing() {
    for prompt in [
        "Password for 'https://evil.example': ",
        "Password for 'https://github.com.evil.example': ",
        "Password for 'HTTPS://github.com:8443': ",
    ] {
        let out = askpass(
            prompt,
            &[
                (ASKPASS_USERNAME_ENV, "x-access-token"),
                (ASKPASS_PASSWORD_ENV, "ghp_CANARY_0123"),
            ],
        );
        assert_eq!(out.status.code(), Some(1), "{prompt}");
        assert!(out.stdout.is_empty(), "{prompt}");
        assert!(out.stderr.is_empty(), "{prompt}");
    }
}

#[test]
fn a_prompt_that_names_no_url_exits_1_and_prints_nothing() {
    let out = askpass("Password: ", &[(ASKPASS_PASSWORD_ENV, "ghp_CANARY_0123")]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(out.stderr.is_empty());
}

#[test]
fn a_missing_variable_exits_1_and_prints_nothing() {
    let out = askpass(
        "Password for 'https://github.com': ",
        &[(ASKPASS_USERNAME_ENV, "x-access-token")],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(out.stderr.is_empty());
}

#[test]
fn without_the_mode_variable_the_same_argument_is_an_ordinary_command() {
    let out = Command::new(env!("CARGO_BIN_EXE_pica"))
        .env_clear()
        .arg("Username for 'https://github.com': ")
        .output()
        .expect("run pica");
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
}
