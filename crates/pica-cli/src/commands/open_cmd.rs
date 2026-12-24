//! Non-focus `pica open <PATH>[#<REF>]` launcher and deep-link navigation.
//!
//! Splits optional `#3~k7f2` (`BlockRef`), `#heading-slug`, or `#L42` anchors
//! from local file paths, defaults to opening without stealing terminal focus
//! (`--focus` opts into foreground activation, `--bg` keeps window unraised),
//! and cold-launches `pica-desktop` with `RUNE_OPEN_INACTIVE=1` when offline.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::cli::OpenArgs;
use crate::commands::Outcome;
use crate::commands::control::{LiveDispatchError, resolve_endpoint, send_live_command};
use crate::error::CliError;
use crate::output::write_json_pretty;

/// Splits `"path/to/note.md#3~k7f2"` into `(PathBuf("path/to/note.md"), Some("3~k7f2"))`.
///
/// If the raw path already exists literally on disk (e.g. a filename containing `#`),
/// it is treated as a literal path with no anchor.
#[must_use]
pub fn split_target_anchor(raw: &str) -> (PathBuf, Option<String>) {
    if Path::new(raw).exists() {
        return (PathBuf::from(raw), None);
    }
    if let Some((left, right)) = raw.rsplit_once('#')
        && !left.is_empty()
        && !right.is_empty()
    {
        return (PathBuf::from(left), Some(right.to_owned()));
    }
    (PathBuf::from(raw), None)
}

fn find_desktop_binary() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("PICA_DESKTOP_BIN")
        && !explicit.is_empty()
    {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }
    let exe_name = if cfg!(windows) {
        "pica-desktop.exe"
    } else {
        "pica-desktop"
    };
    if let Ok(cur) = std::env::current_exe() {
        let canonical = fs::canonicalize(&cur).unwrap_or(cur);
        if canonical
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|stem| stem.eq_ignore_ascii_case("pica-desktop"))
        {
            return Some(canonical);
        }
        if let Some(dir) = canonical.parent() {
            let sibling = dir.join(exe_name);
            if sibling.is_file() {
                return Some(sibling);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        for bundle in [
            Path::new("/Applications/Pica.app/Contents/MacOS/pica-desktop"),
            Path::new("/Applications/Pica.app/Contents/MacOS/Pica"),
        ] {
            if bundle.is_file() {
                return Some(bundle.to_path_buf());
            }
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn spawn_desktop_detached(
    desktop_bin: &Path,
    ipc_dir: Option<&Path>,
    focus: bool,
    bg: bool,
) -> Result<(), CliError> {
    let mut cmd = Command::new(desktop_bin);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = ipc_dir {
        cmd.env("PICA_IPC_DIR", dir);
    }
    if !focus || bg {
        cmd.env("RUNE_OPEN_INACTIVE", "1");
    }
    if bg {
        cmd.arg("--background");
    }
    cmd.spawn()
        .map_err(|err| CliError::io(format!("launching {}", desktop_bin.display()), err))?;
    Ok(())
}

/// Runs `pica open <TARGET>` (`<PATH>[#<REF>]`).
pub fn run_open(args: &OpenArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let (raw_path, anchor) = split_target_anchor(&args.target);
    let abs_path = if raw_path.is_absolute() {
        raw_path
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&raw_path))
            .unwrap_or(raw_path)
    };
    let resolved = fs::canonicalize(&abs_path).unwrap_or(abs_path);
    let effective_focus = args.focus && !args.bg;

    let mut payload = json!({
        "path": resolved.display().to_string(),
        "focus": effective_focus,
        "bg": args.bg,
    });
    if let Some(ref anc) = anchor
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert("anchor".to_owned(), json!(anc));
    }

    if args.dry_run {
        let preview = json!({
            "dry_run": true,
            "path": resolved.display().to_string(),
            "anchor": anchor,
            "focus": effective_focus,
            "bg": args.bg,
        });
        if args.ipc.json {
            write_json_pretty(output, &preview)?;
        } else {
            writeln!(
                output,
                "dry-run open {} (focus={}, bg={}, anchor={})",
                resolved.display(),
                effective_focus,
                args.bg,
                anchor.as_deref().unwrap_or("none")
            )
            .map_err(|e| CliError::io("writing output", e))?;
        }
        return Ok(Outcome::Success);
    }

    let dispatch = || {
        send_live_command(
            args.ipc.ipc_dir.as_deref(),
            None,
            "ui_open",
            payload.clone(),
            Some("pica-cli"),
            None,
        )
    };

    let data = match dispatch() {
        Ok(data) => data,
        Err(LiveDispatchError::Remote { code, message, .. }) => {
            return Err(CliError::CommandFailed { code, message });
        }
        Err(LiveDispatchError::Offline(first_err)) => {
            let Some(desktop_bin) = find_desktop_binary() else {
                return Err(CliError::Usage(format!(
                    "Pica desktop is not running ({first_err}); launch Pica desktop first"
                )));
            };
            spawn_desktop_detached(
                &desktop_bin,
                args.ipc.ipc_dir.as_deref(),
                effective_focus,
                args.bg,
            )?;
            let endpoint = resolve_endpoint(args.ipc.ipc_dir.as_deref())?;
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if endpoint.is_primary_running() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(60));
            }
            dispatch().map_err(|err| match err {
                LiveDispatchError::Offline(ipc) => CliError::Usage(format!(
                    "Pica desktop did not become ready within 5s after launch ({ipc})"
                )),
                LiveDispatchError::Remote { code, message, .. } => {
                    CliError::CommandFailed { code, message }
                }
            })?
        }
    };

    if args.ipc.json {
        write_json_pretty(output, &data)?;
    } else if let Some(ref anc) = anchor {
        writeln!(output, "opened {}#{anc}", resolved.display())
            .map_err(|e| CliError::io("writing output", e))?;
    } else {
        writeln!(output, "opened {}", resolved.display())
            .map_err(|e| CliError::io("writing output", e))?;
    }
    Ok(Outcome::Success)
}
