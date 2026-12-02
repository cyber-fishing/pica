//! Verifying an installed runtime: manifest, file types, digests, versions.
//!
//! Everything fails closed. Missing files are [`RuntimeStatus::Missing`]; a
//! wrong file type, a digest mismatch, an unlisted file or an unreadable
//! manifest is [`RuntimeStatus::Corrupt`]; a version, schema or platform that
//! is not the one this Pica build pins is [`RuntimeStatus::Incompatible`].
//! The digests detect damage and drift. They are not a defence against someone
//! who can replace both a binary and the manifest.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::manifest::{
    FONTS_DIR, LICENSES_DIR, MANIFEST_FILE, Manifest, PANDOC_VERSION, SCHEMA, TYPST_PARTIAL,
    TYPST_VERSION, executable_path, is_contained, target_matches,
};
use super::sandbox::PrivateWorld;
use super::{ReadyRuntime, ReadyRuntimeData, RuntimeStatus, ToolInfo};
use crate::process::{Job, run};

/// The most bytes of `runtime.toml` that are read.
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
/// How long `--version` may take.
const VERSION_TIMEOUT: Duration = Duration::from_secs(30);

fn missing(what: impl Into<String>) -> RuntimeStatus {
    RuntimeStatus::Missing { what: what.into() }
}

fn corrupt(what: impl Into<String>) -> RuntimeStatus {
    RuntimeStatus::Corrupt { what: what.into() }
}

fn incompatible(what: impl Into<String>) -> RuntimeStatus {
    RuntimeStatus::Incompatible { what: what.into() }
}

/// Checks the runtime under `root`.
pub(crate) fn verify(root: &Path) -> RuntimeStatus {
    match verify_inner(root) {
        Ok(ready) => RuntimeStatus::Ready(ready),
        Err(status) => status,
    }
}

fn verify_inner(root: &Path) -> Result<ReadyRuntime, RuntimeStatus> {
    let (manifest, fingerprint) = read_manifest(root)?;
    check_pins(&manifest)?;
    check_layout(&manifest)?;
    let listed: BTreeSet<&str> = manifest.entries().map(|(path, _)| path).collect();
    check_unlisted_files(root, &listed)?;
    for (path, sha256) in manifest.entries() {
        check_file(root, path, sha256)?;
    }
    let pandoc = root.join(&manifest.pandoc.path);
    let typst = root.join(&manifest.typst.path);
    check_version(&pandoc, "pandoc", PANDOC_VERSION)?;
    check_version(&typst, "typst", TYPST_VERSION)?;
    Ok(ReadyRuntime(Arc::new(ReadyRuntimeData {
        root: root.to_path_buf(),
        fingerprint,
        pandoc: ToolInfo {
            path: pandoc,
            version: manifest.pandoc.version,
        },
        typst: ToolInfo {
            path: typst,
            version: manifest.typst.version,
        },
    })))
}

fn read_manifest(root: &Path) -> Result<(Manifest, [u8; 32]), RuntimeStatus> {
    let path = root.join(MANIFEST_FILE);
    match std::fs::symlink_metadata(root) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(corrupt("the export runtime is not a directory")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(missing(root.display().to_string()));
        }
        Err(error) => return Err(corrupt(format!("{}: {error}", root.display()))),
    }
    let metadata = std::fs::symlink_metadata(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            missing(MANIFEST_FILE)
        } else {
            corrupt(format!("{MANIFEST_FILE}: {error}"))
        }
    })?;
    if !metadata.is_file() || metadata.len() > MAX_MANIFEST_BYTES {
        return Err(corrupt(format!("{MANIFEST_FILE} is not a regular file")));
    }
    let mut text = String::new();
    File::open(&path)
        .and_then(|file| file.take(MAX_MANIFEST_BYTES).read_to_string(&mut text))
        .map_err(|error| corrupt(format!("{MANIFEST_FILE}: {error}")))?;
    let manifest: Manifest = toml::from_str(&text)
        .map_err(|error| corrupt(format!("{MANIFEST_FILE} cannot be read: {error}")))?;
    if manifest.schema != SCHEMA {
        return Err(incompatible(format!(
            "manifest schema {} (expected {SCHEMA})",
            manifest.schema
        )));
    }
    if !target_matches(&manifest.target) {
        return Err(incompatible(format!(
            "runtime built for {}",
            manifest.target
        )));
    }
    Ok((manifest, Sha256::digest(text.as_bytes()).into()))
}

fn check_pins(manifest: &Manifest) -> Result<(), RuntimeStatus> {
    for (name, found, pinned) in [
        ("pandoc", &manifest.pandoc.version, PANDOC_VERSION),
        ("typst", &manifest.typst.version, TYPST_VERSION),
    ] {
        if found != pinned {
            return Err(incompatible(format!(
                "{name} {found} (this Pica needs {pinned})"
            )));
        }
    }
    Ok(())
}

/// The fixed places of the executables, the template and the fonts.
fn check_layout(manifest: &Manifest) -> Result<(), RuntimeStatus> {
    for (name, found) in [
        ("pandoc", &manifest.pandoc.path),
        ("typst", &manifest.typst.path),
    ] {
        if *found != executable_path(name) {
            return Err(corrupt(format!("{name} is listed at {found}")));
        }
    }
    if !manifest
        .file
        .iter()
        .any(|entry| entry.path == TYPST_PARTIAL)
    {
        return Err(missing(format!("{TYPST_PARTIAL} is not in the manifest")));
    }
    let fonts = format!("{FONTS_DIR}/");
    if !manifest
        .file
        .iter()
        .any(|entry| entry.path.starts_with(&fonts))
    {
        return Err(missing("no bundled fonts are listed"));
    }
    for (path, sha256) in manifest.entries() {
        if !is_contained(path) {
            return Err(corrupt(format!("{path} leaves the runtime directory")));
        }
        if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(corrupt(format!("{path} has a malformed digest")));
        }
    }
    Ok(())
}

/// A file that is installed but not in the manifest could change the output
/// (a stray font, template or data file), so it fails the runtime too.
fn check_unlisted_files(root: &Path, listed: &BTreeSet<&str>) -> Result<(), RuntimeStatus> {
    let mut found = Vec::new();
    walk(root, root, &mut found)?;
    for relative in found {
        let allowed = relative == MANIFEST_FILE
            || relative.starts_with(&format!("{LICENSES_DIR}/"))
            || listed.contains(relative.as_str());
        if !allowed {
            return Err(corrupt(format!("{relative} is not part of the manifest")));
        }
    }
    Ok(())
}

/// Collects the `/`-separated relative paths of every file below `dir`;
/// links and special files are corrupt.
fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), RuntimeStatus> {
    let entries =
        std::fs::read_dir(dir).map_err(|error| corrupt(format!("{}: {error}", dir.display())))?;
    for entry in entries {
        let entry = entry.map_err(|error| corrupt(format!("{}: {error}", dir.display())))?;
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|error| corrupt(format!("{}: {error}", path.display())))?;
        let relative = path
            .strip_prefix(root)
            .map(|rest| {
                rest.components()
                    .map(|part| part.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/")
            })
            .unwrap_or_default();
        if kind.is_dir() {
            walk(root, &path, out)?;
        } else if kind.is_file() {
            out.push(relative);
        } else {
            return Err(corrupt(format!("{relative} is a link or special file")));
        }
    }
    Ok(())
}

fn check_file(root: &Path, relative: &str, expected: &str) -> Result<(), RuntimeStatus> {
    let path = root.join(relative);
    let metadata = std::fs::symlink_metadata(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            missing(relative)
        } else {
            corrupt(format!("{relative}: {error}"))
        }
    })?;
    if !metadata.is_file() {
        return Err(corrupt(format!("{relative} is not a regular file")));
    }
    if relative.starts_with("bin/") && !is_executable(&metadata) {
        return Err(corrupt(format!("{relative} is not executable")));
    }
    let digest = sha256_of(&path).map_err(|error| corrupt(format!("{relative}: {error}")))?;
    if !digest.eq_ignore_ascii_case(expected) {
        return Err(corrupt(format!("{relative} does not match its digest")));
    }
    Ok(())
}

#[cfg(unix)]
fn is_executable(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &std::fs::Metadata) -> bool {
    true
}

/// The lower-case hex SHA-256 of a file, read in chunks.
fn sha256_of(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut chunk = vec![0_u8; 64 * 1024];
    loop {
        let count = file.read(&mut chunk)?;
        if count == 0 {
            break;
        }
        hasher.update(chunk.get(..count).unwrap_or_default());
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// Runs `<tool> --version` in a private world and requires the exact pinned
/// version as the second word of the first line.
fn check_version(tool: &Path, name: &str, pinned: &str) -> Result<(), RuntimeStatus> {
    let world =
        PrivateWorld::new().map_err(|error| corrupt(format!("private directory: {error}")))?;
    let tool_dir: PathBuf = tool.parent().map(Path::to_path_buf).unwrap_or_default();
    let args = [OsString::from("--version")];
    let captured = run(&Job {
        program: tool,
        args: &args,
        env: &world.environment(&tool_dir, false),
        current_dir: &world.work_dir(),
        stdin: None,
        timeout: VERSION_TIMEOUT,
        cancel: None,
    })
    .map_err(|error| corrupt(format!("{name} --version failed: {error}")))?;
    let stdout = String::from_utf8_lossy(&captured.stdout);
    let first = stdout.lines().next().unwrap_or_default().trim();
    let mut words = first.split_whitespace();
    let program = words.next().unwrap_or_default();
    let version = words.next().unwrap_or_default();
    if !captured.status.success() || program != name || version != pinned {
        return Err(incompatible(format!(
            "{name} reports {first:?} (this Pica needs {pinned})"
        )));
    }
    Ok(())
}
