//! A scripted stand-in for `lark-cli` (Unix shell) that serves Docx fixtures
//! from a private directory. Tests never reach a real Feishu service.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use serde_json::json;
use tempfile::TempDir;

use crate::{FeishuMarkdownCli, LarkEnv};

const SCRIPT: &str = r#"#!/bin/sh
S="__STATE__"
if [ "$1" = "--version" ]; then printf 'lark-cli v1.0.100'; exit 0; fi
printf '%s\n' "$*" >> "$S/log"
if [ "$1" = "auth" ]; then /bin/cat "$S/auth.json"; exit 0; fi
fail() { printf '{"ok":false,"identity":"user","error":{"type":"api","subtype":"%s"}}' "$1" >&2; exit 1; }
arg() { n="$1"; shift; while [ $# -gt 0 ]; do if [ "$1" = "$n" ]; then printf '%s' "$2"; return; fi; shift; done; }
case "$2" in
+fetch)
  id=$(arg --doc "$@"); id="${id##*/}"
  [ -f "$S/doc/$id.json" ] || fail not_found
  /bin/cat "$S/doc/$id.json" ;;
+media-download)
  t=$(arg --token "$@")
  [ -f "$S/media/$t.denied" ] && fail permission_denied
  f=$(/bin/ls "$S/media" | /usr/bin/grep "^$t\." | /usr/bin/head -n 1)
  [ -n "$f" ] || fail not_found
  /bin/cp "$S/media/$f" "./download.${f#*.}"
  printf '{"ok":true,"identity":"user","data":{"saved_path":"./download.%s"}}' "${f#*.}" ;;
+create)
  printf '%s\n' "$*" > "$S/create.args"
  /bin/cat > "$S/create.stdin"
  /usr/bin/find . -type f | /usr/bin/sort > "$S/create.files"
  /bin/cat "$S/create.json" ;;
+update)
  printf '%s\n' "$*" > "$S/update.args"
  /bin/cat > "$S/update.stdin"
  /usr/bin/find . -type f | /usr/bin/sort > "$S/update.files"
  id=$(arg --doc "$@")
  [ -f "$S/doc/$id.after" ] && /bin/mv "$S/doc/$id.after" "$S/doc/$id.json"
  /bin/cat "$S/update.json" ;;
*) fail unknown_command ;;
esac
"#;

const ACCOUNT: &str = r#"{"identity":"user","verified":true,"brand":"feishu","appId":"cli_fake","identities":{"user":{"available":true,"verified":true,"openId":"ou_fake"}}}"#;

/// A fake CLI plus the state it serves.
pub struct FakeLark {
    dir: TempDir,
}

impl FakeLark {
    /// Creates the script and an empty state.
    pub fn new() -> io::Result<Self> {
        let dir = tempfile::tempdir()?;
        let state = dir.path().join("state");
        for sub in ["doc", "media"] {
            fs::create_dir_all(state.join(sub))?;
        }
        fs::write(state.join("auth.json"), ACCOUNT)?;
        let program = dir.path().join("lark-cli");
        let script = SCRIPT.replace("__STATE__", &state.display().to_string());
        fs::write(&program, script)?;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755))?;
        Ok(Self { dir })
    }

    fn state(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    /// A CLI adapter bound to the script with a minimal environment.
    #[must_use]
    pub fn cli(&self) -> FeishuMarkdownCli {
        let env = LarkEnv::from_vars([("PATH".into(), "/usr/bin:/bin".into())]);
        FeishuMarkdownCli::new(self.dir.path().join("lark-cli"), env)
    }

    /// Absolute path of the script, for the settings `cli_path`.
    #[must_use]
    pub fn program(&self) -> PathBuf {
        self.dir.path().join("lark-cli")
    }

    /// Serves `content` as `id` at `revision`.
    pub fn set_doc(
        &self,
        id: &str,
        revision: u64,
        content: &str,
        comments: usize,
    ) -> io::Result<()> {
        let json = fetch_json(id, revision, content, comments);
        fs::write(self.state().join(format!("doc/{id}.json")), json)
    }

    /// The state `id` takes after the next `+update`.
    pub fn set_doc_after_update(&self, id: &str, revision: u64, content: &str) -> io::Result<()> {
        let json = fetch_json(id, revision, content, 0);
        fs::write(self.state().join(format!("doc/{id}.after")), json)
    }

    /// Serves a media file `<token>.<extension>`.
    pub fn set_media(&self, token: &str, extension: &str, bytes: &[u8]) -> io::Result<()> {
        fs::write(
            self.state().join(format!("media/{token}.{extension}")),
            bytes,
        )
    }

    /// Makes downloading `token` fail with a permission error.
    pub fn deny_media(&self, token: &str) -> io::Result<()> {
        fs::write(self.state().join(format!("media/{token}.denied")), b"")
    }

    /// The reply of the next `+create`.
    pub fn set_create_reply(&self, id: &str, revision: u64) -> io::Result<()> {
        let url = format!("https://fake.feishu.cn/docx/{id}");
        let reply = json!({"ok": true, "identity": "user", "data": {"document":
            {"document_id": id, "revision_id": revision, "url": url}}});
        fs::write(self.state().join("create.json"), reply.to_string())
    }

    /// The reply of the next `+update`.
    pub fn set_update_reply(&self, revision: u64) -> io::Result<()> {
        let reply = json!({"ok": true, "identity": "user", "data": {"document":
            {"revision_id": revision}, "result": "success"}});
        fs::write(self.state().join("update.json"), reply.to_string())
    }

    /// Every command line the script received, one per line.
    #[must_use]
    pub fn log(&self) -> String {
        fs::read_to_string(self.state().join("log")).unwrap_or_default()
    }

    /// A recorded file of the last create/update: `create.args`,
    /// `update.stdin`, `update.files`, ...
    #[must_use]
    pub fn recorded(&self, name: &str) -> String {
        fs::read_to_string(self.state().join(name)).unwrap_or_default()
    }
}

fn fetch_json(id: &str, revision: u64, content: &str, comment_groups: usize) -> String {
    let comments: serde_json::Map<String, serde_json::Value> = (0..comment_groups)
        .map(|index| (format!("c{index}"), json!({"data": "<comment/>"})))
        .collect();
    json!({"ok": true, "identity": "user", "data": {"document": {
        "document_id": id, "revision_id": revision, "content": content,
        "reference_map": {"comments": comments}}}})
    .to_string()
}
