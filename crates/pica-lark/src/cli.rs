//! Fixed official `lark-cli` commands and strict versioned JSON envelopes.

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use pica_buffer::Rope;
use serde::Deserialize;
#[cfg(test)]
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::env::LarkEnv;
use crate::error::LarkError;
use crate::process::{self, CancelToken, Feed, Job, STDERR_LIMIT};
use crate::remote::{CreateReceipt, FetchPayload, VersionEntry, VersionHistoryPage, WriteReceipt};
use crate::types::{AccountId, FileToken, MAX_CONTENT_BYTES, RemoteVersion};

/// Investigation baseline for the pinned JSON contract.
pub const MINIMUM_CLI_VERSION: &str = "1.0.100";
pub(crate) const STDOUT_LIMIT: usize = 64 * 1024 * 1024;
const HISTORY_STDOUT_LIMIT: usize = 4 * 1024 * 1024;
const AUTH_STDOUT_LIMIT: usize = 256 * 1024;

/// Per-operation process deadlines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CliTimeouts {
    /// Local version probe.
    pub version: Duration,
    /// Remote fetch/history reads.
    pub read: Duration,
    /// Remote create/overwrite writes.
    pub write: Duration,
}

impl Default for CliTimeouts {
    fn default() -> Self {
        Self {
            version: Duration::from_secs(10),
            read: Duration::from_secs(45),
            write: Duration::from_secs(90),
        }
    }
}

/// Official CLI adapter. It contains no sync decision or Base state.
#[derive(Clone, Debug)]
pub struct FeishuMarkdownCli {
    program: PathBuf,
    env: LarkEnv,
    timeouts: CliTimeouts,
    checked: bool,
}

impl FeishuMarkdownCli {
    /// Uses `lark-cli` from the filtered `PATH`.
    #[must_use]
    pub fn system() -> Self {
        Self::new("lark-cli", LarkEnv::from_process())
    }

    /// Uses a specific executable and exact filtered environment (useful for a
    /// deterministic fake CLI). No shell is involved.
    #[must_use]
    pub fn new(program: impl Into<PathBuf>, env: LarkEnv) -> Self {
        Self {
            program: program.into(),
            env,
            timeouts: CliTimeouts::default(),
            checked: false,
        }
    }

    /// Replaces operation deadlines.
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: CliTimeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Checks and remembers the minimum supported CLI version.
    pub fn check_version(&mut self, cancel: &CancelToken) -> Result<String, LarkError> {
        let args = [OsString::from("--version")];
        let captured = process::run(&Job {
            program: &self.program,
            args: &args,
            env: &self.env,
            stdin: None,
            timeout: self.timeouts.version,
            stdout_limit: 64 * 1024,
            cancel,
        })?;
        ensure_not_truncated(&captured, 64 * 1024)?;
        if !captured.status.success() {
            return Err(LarkError::InvalidCliVersion);
        }
        let text = std::str::from_utf8(&captured.stdout).map_err(|_| LarkError::InvalidUtf8)?;
        let found = parse_version_output(text)?;
        if compare_versions(&found, MINIMUM_CLI_VERSION) == std::cmp::Ordering::Less {
            return Err(LarkError::CliTooOld {
                found,
                minimum: MINIMUM_CLI_VERSION.to_owned(),
            });
        }
        self.checked = true;
        Ok(found)
    }

    pub(crate) fn ensure_checked(&mut self, cancel: &CancelToken) -> Result<(), LarkError> {
        if self.checked {
            Ok(())
        } else {
            self.check_version(cancel).map(|_| ())
        }
    }

    pub(crate) fn run<T: DeserializeOwned>(
        &self,
        args: Vec<OsString>,
        stdin: Option<Arc<Feed>>,
        timeout: Duration,
        stdout_limit: usize,
        cancel: &CancelToken,
    ) -> Result<T, LarkError> {
        let directory = process::private_dir()?;
        self.run_in(directory.path(), args, stdin, timeout, stdout_limit, cancel)
    }

    /// Like [`Self::run`], but in a caller-owned private directory so staged
    /// inputs and downloaded outputs can be exchanged with the command.
    pub(crate) fn run_in<T: DeserializeOwned>(
        &self,
        directory: &Path,
        args: Vec<OsString>,
        stdin: Option<Arc<Feed>>,
        timeout: Duration,
        stdout_limit: usize,
        cancel: &CancelToken,
    ) -> Result<T, LarkError> {
        let captured = self.capture_in(directory, &args, stdin, timeout, stdout_limit, cancel)?;
        if captured.status.success() {
            decode_success(&captured.stdout)
        } else {
            Err(decode_failure(&captured.stderr))
        }
    }

    fn capture(
        &self,
        args: &[OsString],
        stdin: Option<Arc<Feed>>,
        timeout: Duration,
        stdout_limit: usize,
        cancel: &CancelToken,
    ) -> Result<process::Captured, LarkError> {
        let directory = process::private_dir()?;
        self.capture_in(directory.path(), args, stdin, timeout, stdout_limit, cancel)
    }

    fn capture_in(
        &self,
        directory: &Path,
        args: &[OsString],
        stdin: Option<Arc<Feed>>,
        timeout: Duration,
        stdout_limit: usize,
        cancel: &CancelToken,
    ) -> Result<process::Captured, LarkError> {
        let captured = process::run_in(
            &Job {
                program: &self.program,
                args,
                env: &self.env,
                stdin,
                timeout,
                stdout_limit,
                cancel,
            },
            directory,
        )?;
        ensure_not_truncated(&captured, stdout_limit)?;
        Ok(captured)
    }

    pub(crate) fn timeouts(&self) -> CliTimeouts {
        self.timeouts
    }

    pub(crate) fn feed_rope(content: &Rope) -> Result<Arc<Feed>, LarkError> {
        if content.len() > MAX_CONTENT_BYTES {
            return Err(LarkError::InvalidInput("local body exceeds the size limit"));
        }
        let content = content.clone();
        Ok(Arc::new(move |output: &mut (dyn Write + '_)| {
            for chunk in content.chunks() {
                output.write_all(chunk.as_bytes())?;
            }
            Ok(())
        }))
    }
}

impl crate::remote::LarkTransport for FeishuMarkdownCli {
    fn current_account(&mut self, cancel: &CancelToken) -> Result<AccountId, LarkError> {
        self.ensure_checked(cancel)?;
        let args = ["auth", "status", "--json", "--verify"].map(OsString::from);
        let captured = self.capture(&args, None, self.timeouts.read, AUTH_STDOUT_LIMIT, cancel)?;
        if !captured.status.success() {
            return Err(LarkError::AccountUnavailable);
        }
        verified_account(&captured.stdout)
    }

    fn create(
        &mut self,
        name: &str,
        content: &Rope,
        cancel: &CancelToken,
    ) -> Result<CreateReceipt, LarkError> {
        validate_create_name(name)?;
        self.ensure_checked(cancel)?;
        let args = vec![
            "markdown".into(),
            "+create".into(),
            "--name".into(),
            name.into(),
            "--content".into(),
            "-".into(),
            "--as".into(),
            "user".into(),
        ];
        let feed = Self::feed_rope(content)?;
        let data: CreateData =
            self.run(args, Some(feed), self.timeouts.write, STDOUT_LIMIT, cancel)?;
        data.into_receipt(name, content.len())
    }

    fn fetch(
        &mut self,
        token: &FileToken,
        cancel: &CancelToken,
    ) -> Result<FetchPayload, LarkError> {
        self.ensure_checked(cancel)?;
        let args = vec![
            "markdown".into(),
            "+fetch".into(),
            "--file-token".into(),
            token.as_str().into(),
            "--as".into(),
            "user".into(),
        ];
        let data: FetchData = self.run(args, None, self.timeouts.read, STDOUT_LIMIT, cancel)?;
        data.into_payload(token)
    }

    fn overwrite(
        &mut self,
        token: &FileToken,
        content: &Rope,
        cancel: &CancelToken,
    ) -> Result<WriteReceipt, LarkError> {
        self.ensure_checked(cancel)?;
        let args = vec![
            "markdown".into(),
            "+overwrite".into(),
            "--file-token".into(),
            token.as_str().into(),
            "--content".into(),
            "-".into(),
            "--as".into(),
            "user".into(),
        ];
        let feed = Self::feed_rope(content)?;
        let data: OverwriteData =
            self.run(args, Some(feed), self.timeouts.write, STDOUT_LIMIT, cancel)?;
        data.into_receipt(token, content.len())
    }

    fn version_history_page(
        &mut self,
        token: &FileToken,
        cursor: Option<&str>,
        cancel: &CancelToken,
    ) -> Result<VersionHistoryPage, LarkError> {
        self.ensure_checked(cancel)?;
        if cursor.is_some_and(|cursor| cursor.is_empty() || cursor.len() > 4096) {
            return Err(LarkError::InvalidInput("invalid history cursor"));
        }
        let mut args = vec![
            "drive".into(),
            "+version-history".into(),
            "--file-token".into(),
            token.as_str().into(),
        ];
        if let Some(cursor) = cursor {
            args.push("--cursor".into());
            args.push(cursor.into());
        }
        args.push("--as".into());
        args.push("user".into());
        let data: HistoryData =
            self.run(args, None, self.timeouts.read, HISTORY_STDOUT_LIMIT, cancel)?;
        data.into_page()
    }
}

/// The official auth status command uses its own JSON object. Deserialize the
/// decision fields only so optional diagnostics and scopes are never retained.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthStatus {
    brand: String,
    app_id: String,
    identity: String,
    verified: Option<bool>,
    identities: AuthIdentities,
}

#[derive(Deserialize)]
struct AuthIdentities {
    user: AuthUser,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthUser {
    available: bool,
    verified: Option<bool>,
    open_id: Option<String>,
}

fn verified_account(bytes: &[u8]) -> Result<AccountId, LarkError> {
    let status: AuthStatus = serde_json::from_slice(bytes)
        .map_err(|_| LarkError::InvalidOutput("invalid auth status"))?;
    let user = status.identities.user;
    let Some(open_id) = user.open_id else {
        return Err(LarkError::AccountUnavailable);
    };
    if status.identity != "user"
        || status.verified != Some(true)
        || !user.available
        || user.verified != Some(true)
        || !matches!(status.brand.as_str(), "feishu" | "lark")
        || !valid_id_part(&status.app_id, "cli_")
        || !valid_id_part(&open_id, "ou_")
    {
        return Err(LarkError::AccountUnavailable);
    }
    AccountId::parse(format!("{}:{}:{open_id}", status.brand, status.app_id))
        .map_err(|_| LarkError::AccountUnavailable)
}

fn valid_id_part(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    })
}

fn validate_create_name(name: &str) -> Result<(), LarkError> {
    if name.is_empty()
        || name.len() > 1024
        || !name.ends_with(".md")
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        Err(LarkError::InvalidInput(
            "remote name must be one native .md filename",
        ))
    } else {
        Ok(())
    }
}

fn ensure_not_truncated(
    captured: &process::Captured,
    stdout_limit: usize,
) -> Result<(), LarkError> {
    if captured.stdout_truncated {
        Err(LarkError::OutputTooLarge {
            stream: "stdout",
            limit: stdout_limit,
        })
    } else if captured.stderr_truncated {
        Err(LarkError::OutputTooLarge {
            stream: "stderr",
            limit: STDERR_LIMIT,
        })
    } else {
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    ok: bool,
    identity: String,
    #[serde(default)]
    data: Option<serde_json::Value>,
    #[serde(default)]
    error: Option<ErrorData>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ErrorData {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    subtype: Option<String>,
    #[serde(default)]
    code: Option<i64>,
    #[serde(default)]
    #[allow(dead_code)]
    message: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    hint: Option<String>,
}

fn decode_envelope(bytes: &[u8]) -> Result<Envelope, LarkError> {
    if bytes.len() > STDOUT_LIMIT {
        return Err(LarkError::OutputTooLarge {
            stream: "stdout",
            limit: STDOUT_LIMIT,
        });
    }
    serde_json::from_slice(bytes).map_err(|_| LarkError::InvalidOutput("invalid JSON envelope"))
}

pub(crate) fn decode_success<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, LarkError> {
    let envelope = decode_envelope(bytes)?;
    if envelope.identity != "user" {
        return Err(LarkError::IdentityMismatch);
    }
    if !envelope.ok || envelope.error.is_some() {
        return Err(LarkError::InvalidOutput("invalid success envelope"));
    }
    let data = envelope
        .data
        .ok_or(LarkError::InvalidOutput("success envelope has no data"))?;
    serde_json::from_value(data).map_err(|_| LarkError::InvalidOutput("unexpected data payload"))
}

pub(crate) fn decode_failure(bytes: &[u8]) -> LarkError {
    let envelope = match decode_envelope(bytes) {
        Ok(envelope) => envelope,
        Err(error) => return error,
    };
    if envelope.identity != "user" {
        return LarkError::IdentityMismatch;
    }
    if envelope.ok || envelope.data.is_some() {
        return LarkError::InvalidOutput("invalid failure envelope");
    }
    let Some(error) = envelope.error else {
        return LarkError::InvalidOutput("failure envelope has no error");
    };
    if !valid_classification(&error.kind)
        || error
            .subtype
            .as_deref()
            .is_some_and(|value| !valid_classification(value))
    {
        return LarkError::InvalidOutput("invalid error classification");
    }
    let classification = error.subtype.as_deref().unwrap_or(&error.kind);
    match classification {
        "unauthenticated"
        | "unauthorized"
        | "authentication_required"
        | "token_expired"
        | "invalid_token"
        | "login_required" => return LarkError::AuthenticationRequired,
        "permission_denied" | "forbidden" | "scope_insufficient" | "insufficient_scope" => {
            return LarkError::PermissionDenied;
        }
        "not_found" | "file_not_found" | "deleted" => return LarkError::RemoteNotFound,
        "rate_limited" | "too_many_requests" | "throttled" => return LarkError::RateLimited,
        _ => {}
    }
    LarkError::Remote {
        kind: error.kind,
        subtype: error.subtype,
        code: error.code,
    }
}

fn valid_classification(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateData {
    file_token: String,
    file_name: String,
    size_bytes: u64,
}

impl CreateData {
    fn into_receipt(
        self,
        requested_name: &str,
        actual_size: usize,
    ) -> Result<CreateReceipt, LarkError> {
        if self.file_name != requested_name || self.size_bytes != actual_size as u64 {
            return Err(LarkError::InvalidOutput(
                "create receipt does not match the request",
            ));
        }
        Ok(CreateReceipt {
            file_token: FileToken::parse(&self.file_token).map_err(LarkError::InvalidInput)?,
            file_name: self.file_name,
            size_bytes: self.size_bytes,
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FetchData {
    file_token: String,
    file_name: String,
    content: String,
    size_bytes: u64,
}

impl FetchData {
    fn into_payload(self, requested: &FileToken) -> Result<FetchPayload, LarkError> {
        let token = FileToken::parse(&self.file_token).map_err(LarkError::InvalidInput)?;
        if token != *requested || self.content.len() > MAX_CONTENT_BYTES {
            return Err(LarkError::InvalidOutput(
                "fetch identity or size is invalid",
            ));
        }
        if self.size_bytes != self.content.len() as u64 {
            return Err(LarkError::InvalidOutput(
                "fetch size does not match content",
            ));
        }
        Ok(FetchPayload {
            file_token: token,
            file_name: self.file_name,
            content: self.content,
            size_bytes: self.size_bytes,
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OverwriteData {
    file_token: String,
    file_name: String,
    version: String,
    size_bytes: u64,
}

impl OverwriteData {
    fn into_receipt(
        self,
        requested: &FileToken,
        actual_size: usize,
    ) -> Result<WriteReceipt, LarkError> {
        let token = FileToken::parse(&self.file_token).map_err(LarkError::InvalidInput)?;
        if token != *requested || self.size_bytes != actual_size as u64 {
            return Err(LarkError::InvalidOutput(
                "overwrite receipt does not match the request",
            ));
        }
        Ok(WriteReceipt {
            file_token: token,
            file_name: self.file_name,
            version: RemoteVersion::parse(self.version).map_err(LarkError::InvalidInput)?,
            size_bytes: self.size_bytes,
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryData {
    versions: Vec<HistoryVersion>,
    has_more: bool,
    #[serde(default)]
    next_cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryVersion {
    version: String,
    name: String,
    edited_at: String,
    edited_by: String,
    size_bytes: String,
    action_type: String,
    is_deleted: bool,
    tag: u64,
}

impl HistoryData {
    fn into_page(self) -> Result<VersionHistoryPage, LarkError> {
        if self.versions.len() > 4096 {
            return Err(LarkError::PaginationLimit);
        }
        let versions = self
            .versions
            .into_iter()
            .map(|entry| {
                Ok(VersionEntry {
                    version: RemoteVersion::parse(entry.version)
                        .map_err(LarkError::InvalidInput)?,
                    name: entry.name,
                    edited_at: entry.edited_at,
                    edited_by: entry.edited_by,
                    size_bytes: entry
                        .size_bytes
                        .parse()
                        .map_err(|_| LarkError::InvalidOutput("invalid history size"))?,
                    action_type: entry.action_type,
                    is_deleted: entry.is_deleted,
                    tag: entry.tag,
                })
            })
            .collect::<Result<Vec<_>, LarkError>>()?;
        Ok(VersionHistoryPage {
            versions,
            has_more: self.has_more,
            next_cursor: self.next_cursor,
        })
    }
}

fn parse_version_output(output: &str) -> Result<String, LarkError> {
    let trimmed = output.trim();
    if trimmed.starts_with('{') {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct VersionEnvelope {
            ok: bool,
            data: VersionData,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct VersionData {
            version: String,
        }
        let envelope: VersionEnvelope =
            serde_json::from_str(trimmed).map_err(|_| LarkError::InvalidCliVersion)?;
        if !envelope.ok {
            return Err(LarkError::InvalidCliVersion);
        }
        return validate_version(&envelope.data.version);
    }
    let candidate = trimmed
        .split_whitespace()
        .last()
        .ok_or(LarkError::InvalidCliVersion)?
        .strip_prefix('v')
        .unwrap_or_else(|| trimmed.split_whitespace().last().unwrap_or_default());
    validate_version(candidate)
}

fn validate_version(value: &str) -> Result<String, LarkError> {
    let mut parts = value.split('.');
    let valid = parts
        .next()
        .zip(parts.next())
        .zip(parts.next())
        .is_some_and(|((major, minor), patch)| {
            parts.next().is_none()
                && [major, minor, patch].into_iter().all(|part| {
                    !part.is_empty()
                        && part.len() <= 10
                        && part.bytes().all(|byte| byte.is_ascii_digit())
                })
        });
    if valid {
        Ok(value.to_owned())
    } else {
        Err(LarkError::InvalidCliVersion)
    }
}

fn compare_versions(left: &str, right: &str) -> std::cmp::Ordering {
    let parse = |value: &str| {
        value
            .split('.')
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect::<Vec<_>>()
    };
    parse(left).cmp(&parse(right))
}

/// Serializes a fake success envelope in tests without including real data.
#[cfg(test)]
fn success(data: impl Serialize) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "ok": true,
        "identity": "user",
        "data": data,
    }))
    .expect("fixture")
}

#[cfg(test)]
mod tests {
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    #[cfg(unix)]
    use std::path::Path;

    use super::*;
    use crate::remote::LarkTransport;

    #[test]
    fn typed_fixtures_cover_all_implemented_commands() {
        let create: CreateData = decode_success(&success(serde_json::json!({
            "file_token": "boxcnexample", "file_name": "笔记.md", "size_bytes": 13
        })))
        .expect("create");
        assert_eq!(create.file_name, "笔记.md");
        let fetch: FetchData = decode_success(&success(serde_json::json!({
            "file_token": "boxcnexample", "file_name": "笔记.md",
            "content": "中文 🙂\r\n", "size_bytes": 13
        })))
        .expect("fetch");
        assert_eq!(fetch.content, "中文 🙂\r\n");
        let overwrite: OverwriteData = decode_success(&success(serde_json::json!({
            "file_token": "boxcnexample", "file_name": "笔记.md",
            "version": "7633658129540910621", "size_bytes": 13
        })))
        .expect("overwrite");
        assert_eq!(overwrite.version, "7633658129540910621");
        let history: HistoryData = decode_success(&success(serde_json::json!({
            "versions": [{
                "version": "7633658129540910621", "name": "笔记.md",
                "edited_at": "1777013761763", "edited_by": "ou_example",
                "size_bytes": "13", "action_type": "upload", "is_deleted": false, "tag": 7
            }],
            "has_more": true, "next_cursor": "next"
        })))
        .expect("history");
        let page = history.into_page().expect("history page");
        assert_eq!(page.versions[0].version.as_str(), "7633658129540910621");
        assert_eq!(page.versions[0].tag, 7);
    }

    #[test]
    fn structured_errors_are_classified_without_retaining_messages() {
        for (subtype, expected) in [
            ("login_required", "AuthenticationRequired"),
            ("permission_denied", "PermissionDenied"),
            ("file_not_found", "RemoteNotFound"),
            ("rate_limited", "RateLimited"),
        ] {
            let bytes = serde_json::to_vec(&serde_json::json!({
                "ok": false, "identity": "user", "error": {
                    "type": "api", "subtype": subtype, "code": 99991679,
                    "message": "private body and canary-token", "hint": "secret hint"
                }
            }))
            .expect("fixture");
            let error = decode_failure(&bytes);
            assert!(format!("{error:?}").contains(expected), "{error:?}");
            assert!(!format!("{error:?}").contains("canary"));
            assert!(!format!("{error:?}").contains("secret hint"));
        }
    }

    #[test]
    fn damaged_and_non_user_envelopes_fail_closed() {
        assert!(matches!(
            decode_success::<CreateData>(b"{not json"),
            Err(LarkError::InvalidOutput(_))
        ));
        let wrong = serde_json::to_vec(&serde_json::json!({
            "ok": true, "identity": "bot", "data": {
                "file_token": "boxcnexample", "file_name": "笔记.md", "size_bytes": 0
            }
        }))
        .expect("fixture");
        assert!(matches!(
            decode_success::<CreateData>(&wrong),
            Err(LarkError::IdentityMismatch)
        ));
    }

    #[test]
    fn versions_are_strict_and_minimum_checked() {
        assert_eq!(
            parse_version_output("lark-cli v1.0.100\n").expect("version"),
            "1.0.100"
        );
        assert_eq!(
            parse_version_output("{\"ok\":true,\"data\":{\"version\":\"1.0.101\"}}")
                .expect("JSON version"),
            "1.0.101"
        );
        assert!(parse_version_output("1.0.99-beta").is_err());
        assert_eq!(
            compare_versions("1.0.99", MINIMUM_CLI_VERSION),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            compare_versions("1.0.100", MINIMUM_CLI_VERSION),
            std::cmp::Ordering::Equal
        );
    }

    #[cfg(unix)]
    fn fake_cli(directory: &Path, response: &str) -> (PathBuf, PathBuf) {
        let program = directory.join("fake-lark");
        let record = directory.join("record");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then printf 'lark-cli v1.0.100'; exit 0; fi\nprintf '%s\\n' \"$@\" > '{record}.args'\n/usr/bin/env > '{record}.env'\nprintf '%s' \"$PWD\" > '{record}.cwd'\n/usr/bin/find . -mindepth 1 -maxdepth 1 >> '{record}.cwd'\n/bin/cat > '{record}.stdin'\nprintf '%s' '{response}' | /usr/bin/tee '{record}.actual'\n",
            record = record.display(),
            response = response,
        );
        fs::write(&program, script).expect("script");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("mode");
        (program, record)
    }

    const VERIFIED_USER: &str = r#"{
        "identity": "user", "verified": true, "brand": "feishu", "appId": "cli_example",
        "identities": { "user": { "available": true, "verified": true, "openId": "ou_example",
                                "userName": "同名用户🙂" }, "bot": { "available": true } }
    }"#;

    #[test]
    fn only_an_available_verified_user_with_a_stable_id_can_sync() {
        let account = verified_account(VERIFIED_USER.as_bytes()).expect("verified user");
        assert_eq!(account.as_str(), "feishu:cli_example:ou_example");
        for (original, replacement) in [
            (r#""identity": "user""#, r#""identity": "bot""#),
            (r#""verified": true"#, r#""verified": false"#),
            (r#""available": true"#, r#""available": false"#),
            (r#""openId": "ou_example""#, r#""openId": null"#),
            ("ou_example", "canary:credential"),
            ("cli_example", "cli_"),
        ] {
            let status = VERIFIED_USER.replacen(original, replacement, 1);
            let error = verified_account(status.as_bytes()).expect_err("unverified account");
            assert!(matches!(error, LarkError::AccountUnavailable));
            assert!(!error.to_string().contains("canary"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn account_probe_uses_official_status_flags_and_no_stdin() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (program, record) = fake_cli(dir.path(), VERIFIED_USER);
        let mut cli = FeishuMarkdownCli::new(program, LarkEnv::from_vars([]));
        let account = cli.current_account(&CancelToken::new()).expect("account");
        assert_eq!(account.as_str(), "feishu:cli_example:ou_example");
        let args = fs::read_to_string(format!("{}.args", record.display())).expect("args");
        assert_eq!(args, "auth\nstatus\n--json\n--verify\n");
        let stdin = fs::read(format!("{}.stdin", record.display())).expect("stdin");
        assert!(stdin.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn create_uses_exact_argv_stdin_environment_and_private_cwd() {
        let directory = tempfile::tempdir().expect("dir");
        let name = "笔记 ; $(touch SHOULD_NOT_EXIST) 🙂.md";
        let response = format!(
            "{{\"ok\":true,\"identity\":\"user\",\"data\":{{\"file_token\":\"boxcnexample\",\"file_name\":\"{name}\",\"size_bytes\":13}}}}"
        );
        let (program, record) = fake_cli(directory.path(), &response);
        let env = LarkEnv::from_vars(
            [
                ("PATH", "/usr/bin:/bin"),
                ("HOME", "/home/example"),
                ("LARK_ACCESS_TOKEN", "canary-token"),
                ("NODE_OPTIONS", "canary-loader"),
            ]
            .into_iter()
            .map(|(name, value)| (name.into(), value.into())),
        );
        let mut cli = FeishuMarkdownCli::new(&program, env);
        let rope = Rope::from("中文 🙂\r\n");
        let direct: CreateData = decode_success(response.as_bytes()).expect("valid fixture");
        assert_eq!(direct.file_name, name);
        let created = cli.create(name, &rope, &CancelToken::new());
        if let Err(error) = created {
            let actual =
                fs::read_to_string(format!("{}.actual", record.display())).expect("actual output");
            panic!("create: {error:?}; fake stdout: {actual}");
        }
        let args = fs::read_to_string(format!("{}.args", record.display())).expect("args");
        assert_eq!(
            args,
            format!("markdown\n+create\n--name\n{name}\n--content\n-\n--as\nuser\n")
        );
        assert_eq!(
            fs::read(format!("{}.stdin", record.display())).expect("stdin"),
            rope.to_string().as_bytes()
        );
        let cwd = fs::read_to_string(format!("{}.cwd", record.display())).expect("cwd");
        assert!(!cwd.contains(directory.path().to_str().unwrap_or_default()));
        assert!(!Path::new(&cwd).exists(), "private cwd was not cleaned");
        assert!(!directory.path().join("SHOULD_NOT_EXIST").exists());
        let child_env = fs::read_to_string(format!("{}.env", record.display())).expect("env");
        assert!(!child_env.contains("canary"));
        assert!(child_env.contains("HOME=/home/example"));
    }

    #[cfg(unix)]
    #[test]
    fn an_old_cli_is_rejected_before_a_write() {
        let directory = tempfile::tempdir().expect("dir");
        let program = directory.path().join("old-lark");
        fs::write(&program, "#!/bin/sh\nprintf 'lark-cli v1.0.99'\n").expect("script");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("mode");
        let mut cli = FeishuMarkdownCli::new(&program, LarkEnv::from_vars([]));
        let error = cli.overwrite(
            &FileToken::parse("boxcnexample").expect("token"),
            &Rope::from("body"),
            &CancelToken::new(),
        );
        assert!(
            matches!(error, Err(LarkError::CliTooOld { .. })),
            "{error:?}"
        );
    }
}
