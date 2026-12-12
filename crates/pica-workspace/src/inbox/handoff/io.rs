use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use tempfile::Builder;

use super::super::DEFAULT_MAX_NAME_ATTEMPTS;
#[cfg(unix)]
use super::NEW_FILE_MODE;
use super::cleanup::unchanged_path;
use super::commit::CommitRollback;
use super::paths::compose_target_rel;
use super::{NoteHandoffPlan, PlannedHandoffResource, RewriteTarget, TargetCollisionPolicy};
use crate::error::WorkspaceError;
use crate::link_scan::apply_span_replacements;
use crate::path::WorkspacePath;
use crate::uri::encode_markdown_path;
use crate::{atomic, sandbox};

pub(super) fn materialize_asset_noclobber(
    canonical_target_root: &Path,
    dest_wp: &WorkspacePath,
    res: &PlannedHandoffResource,
    rollback: &mut CommitRollback,
) -> Result<bool, WorkspaceError> {
    let initial_dest = unchanged_path(canonical_target_root, dest_wp.as_str())?;
    if let Some(parent) = initial_dest.parent()
        && !parent.exists()
    {
        create_dir_all_tracked(parent, &mut rollback.created_dirs)?;
    }
    let dest_abs = unchanged_path(canonical_target_root, dest_wp.as_str())?;
    let parent = dest_abs
        .parent()
        .ok_or_else(|| WorkspaceError::InvalidPath {
            path: dest_abs.clone(),
            reason: "target asset path has no parent directory",
        })?;

    let mut builder = Builder::new();
    builder.prefix(".pica-handoff-asset-").suffix(".tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(NEW_FILE_MODE));
    }
    let mut staging = builder
        .tempfile_in(parent)
        .map_err(|source| WorkspaceError::from_io(&dest_abs, source))?;

    let mut input = File::open(&res.source_abs)
        .map_err(|source| WorkspaceError::from_io(&res.source_abs, source))?;
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 32 * 1024];
    let mut total = 0_u64;
    loop {
        let n = input
            .read(&mut buf)
            .map_err(|source| WorkspaceError::from_io(&res.source_abs, source))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > res.bytes {
            return Err(WorkspaceError::Io {
                path: res.source_abs.clone(),
                source: std::io::Error::other("source asset changed during handoff copy"),
            });
        }
        hasher.update(&buf[..n]);
        staging
            .as_file_mut()
            .write_all(&buf[..n])
            .map_err(|source| WorkspaceError::from_io(&dest_abs, source))?;
    }
    let digest = format_sha256_hex(hasher.finalize());
    if total != res.bytes || digest != res.sha256 {
        return Err(WorkspaceError::Io {
            path: res.source_abs.clone(),
            source: std::io::Error::other("source asset changed during handoff copy"),
        });
    }
    staging
        .as_file()
        .sync_all()
        .map_err(|source| WorkspaceError::from_io(&dest_abs, source))?;

    match staging.persist_noclobber(&dest_abs) {
        Ok(_) => {
            atomic::sync_directory(parent);
            rollback
                .created_asset_files
                .push((dest_abs, res.bytes, res.sha256.clone()));
            Ok(false)
        }
        Err(err) if err.error.kind() == std::io::ErrorKind::AlreadyExists => {
            verify_existing_asset(&dest_abs, res.bytes, &res.sha256)?;
            Ok(true)
        }
        Err(err) if is_hardlink_unsupported(&err.error) => {
            // Fallback for filesystems without hardlink support: copy with `create_new(true)`.
            drop(err.file);
            match write_file_create_new_from_source(
                &res.source_abs,
                &dest_abs,
                res.bytes,
                &res.sha256,
            ) {
                Ok(()) => {
                    atomic::sync_directory(parent);
                    rollback
                        .created_asset_files
                        .push((dest_abs, res.bytes, res.sha256.clone()));
                    Ok(false)
                }
                Err(WorkspaceError::AlreadyExists { .. }) => {
                    verify_existing_asset(&dest_abs, res.bytes, &res.sha256)?;
                    Ok(true)
                }
                Err(other) => Err(other),
            }
        }
        Err(err) => Err(WorkspaceError::from_io(&dest_abs, err.error)),
    }
}

pub(super) fn commit_target_note_noclobber(
    plan: &NoteHandoffPlan,
    canonical_target_root: &Path,
    initial_target_wp: &WorkspacePath,
) -> Result<(WorkspacePath, PathBuf, crate::RecoveryBase, usize), WorkspaceError> {
    let has_self_rewrite = plan
        .span_rewrites
        .iter()
        .any(|item| matches!(item.target, RewriteTarget::SelfNote));

    match plan.collision_policy {
        TargetCollisionPolicy::FailIfExists => {
            let target_abs = unchanged_path(canonical_target_root, initial_target_wp.as_str())?;
            let (bytes, rewritten_links) = build_rewritten_bytes(plan, initial_target_wp);
            write_new_atomic_noclobber(&target_abs, &bytes)?;
            Ok((
                initial_target_wp.clone(),
                target_abs,
                crate::RecoveryBase::of(&bytes, None),
                rewritten_links,
            ))
        }
        TargetCollisionPolicy::AutoSuffix => {
            let mut cached = build_rewritten_bytes(plan, initial_target_wp);
            let mut last_candidate_abs = canonical_target_root.join(initial_target_wp.as_str());
            for attempt in plan.initial_attempt..=DEFAULT_MAX_NAME_ATTEMPTS {
                let candidate_rel = compose_target_rel(
                    &plan.target_dir,
                    &plan.desired_stem,
                    &plan.desired_extension,
                    attempt,
                );
                let candidate_wp = sandbox::resolve(canonical_target_root, &candidate_rel)?;
                let candidate_abs = unchanged_path(canonical_target_root, candidate_wp.as_str())?;
                last_candidate_abs = candidate_abs.clone();

                if has_self_rewrite && &candidate_wp != initial_target_wp {
                    cached = build_rewritten_bytes(plan, &candidate_wp);
                }

                match write_new_atomic_noclobber(&candidate_abs, &cached.0) {
                    Ok(()) => {
                        return Ok((
                            candidate_wp,
                            candidate_abs,
                            crate::RecoveryBase::of(&cached.0, None),
                            cached.1,
                        ));
                    }
                    Err(WorkspaceError::AlreadyExists { .. }) => continue,
                    Err(err) => return Err(err),
                }
            }
            Err(WorkspaceError::AlreadyExists {
                path: last_candidate_abs,
            })
        }
    }
}

fn build_rewritten_bytes(plan: &NoteHandoffPlan, target_wp: &WorkspacePath) -> (Vec<u8>, usize) {
    let mut edits: Vec<(std::ops::Range<usize>, String)> =
        Vec::with_capacity(plan.span_rewrites.len());
    for item in &plan.span_rewrites {
        let encoded_path = match &item.target {
            RewriteTarget::VaultAsset(asset_wp) | RewriteTarget::SameWorkspacePath(asset_wp) => {
                encode_markdown_path(&target_wp.relative_path_to(Some(asset_wp)))
            }
            RewriteTarget::SelfNote => encode_markdown_path(target_wp.file_name()),
        };
        edits.push((
            item.byte_range.clone(),
            format!("{encoded_path}{}", item.suffix),
        ));
    }
    let (rewritten, rewritten_links) = apply_span_replacements(&plan.source_text, &mut edits);
    let mut bytes = rewritten.into_bytes();
    if plan.has_bom {
        bytes.splice(..0, [0xef, 0xbb, 0xbf]);
    }
    (bytes, rewritten_links)
}

fn write_new_atomic_noclobber(target_abs: &Path, bytes: &[u8]) -> Result<(), WorkspaceError> {
    let parent = target_abs
        .parent()
        .ok_or_else(|| WorkspaceError::InvalidPath {
            path: target_abs.to_path_buf(),
            reason: "target path has no parent directory",
        })?;
    let mut builder = Builder::new();
    builder.prefix(".pica-handoff-note-").suffix(".tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(NEW_FILE_MODE));
    }
    let mut temp = builder
        .tempfile_in(parent)
        .map_err(|source| WorkspaceError::from_io(target_abs, source))?;
    temp.write_all(bytes)
        .map_err(|source| WorkspaceError::from_io(target_abs, source))?;
    temp.as_file()
        .sync_all()
        .map_err(|source| WorkspaceError::from_io(target_abs, source))?;

    match temp.persist_noclobber(target_abs) {
        Ok(_) => {
            atomic::sync_directory(parent);
            Ok(())
        }
        Err(err) if err.error.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(WorkspaceError::AlreadyExists {
                path: target_abs.to_path_buf(),
            })
        }
        Err(err) if is_hardlink_unsupported(&err.error) => {
            drop(err.file);
            write_bytes_create_new(target_abs, bytes)?;
            atomic::sync_directory(parent);
            Ok(())
        }
        Err(err) => Err(WorkspaceError::from_io(target_abs, err.error)),
    }
}

fn write_bytes_create_new(target_abs: &Path, bytes: &[u8]) -> Result<(), WorkspaceError> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(NEW_FILE_MODE);
    }
    let mut file = opts
        .open(target_abs)
        .map_err(|source| WorkspaceError::from_io(target_abs, source))?;
    if let Err(source) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(target_abs);
        return Err(WorkspaceError::from_io(target_abs, source));
    }
    Ok(())
}

fn write_file_create_new_from_source(
    source_abs: &Path,
    dest_abs: &Path,
    expected_bytes: u64,
    expected_sha256: &str,
) -> Result<(), WorkspaceError> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(NEW_FILE_MODE);
    }
    let mut out = opts
        .open(dest_abs)
        .map_err(|source| WorkspaceError::from_io(dest_abs, source))?;
    let mut input =
        File::open(source_abs).map_err(|source| WorkspaceError::from_io(source_abs, source))?;
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 32 * 1024];
    let mut total = 0_u64;
    let write_res: Result<(), WorkspaceError> = (|| {
        loop {
            let n = input
                .read(&mut buf)
                .map_err(|source| WorkspaceError::from_io(source_abs, source))?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > expected_bytes {
                return Err(WorkspaceError::Io {
                    path: source_abs.to_path_buf(),
                    source: std::io::Error::other("source asset changed during handoff copy"),
                });
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n])
                .map_err(|source| WorkspaceError::from_io(dest_abs, source))?;
        }
        let digest = format_sha256_hex(hasher.finalize());
        if total != expected_bytes || digest != expected_sha256 {
            return Err(WorkspaceError::Io {
                path: source_abs.to_path_buf(),
                source: std::io::Error::other("source asset changed during handoff copy"),
            });
        }
        out.sync_all()
            .map_err(|source| WorkspaceError::from_io(dest_abs, source))
    })();
    if let Err(err) = write_res {
        drop(out);
        let _ = std::fs::remove_file(dest_abs);
        return Err(err);
    }
    Ok(())
}

pub(super) fn verify_existing_asset(
    dest_abs: &Path,
    expected_bytes: u64,
    expected_sha256: &str,
) -> Result<(), WorkspaceError> {
    let meta =
        std::fs::metadata(dest_abs).map_err(|source| WorkspaceError::from_io(dest_abs, source))?;
    if !meta.is_file() {
        return Err(WorkspaceError::NotAFile {
            path: dest_abs.to_path_buf(),
        });
    }
    if meta.len() != expected_bytes {
        return Err(WorkspaceError::Io {
            path: dest_abs.to_path_buf(),
            source: std::io::Error::other("target asset content hash collision (size mismatch)"),
        });
    }
    let mut file =
        File::open(dest_abs).map_err(|source| WorkspaceError::from_io(dest_abs, source))?;
    let (actual_len, actual_sha256) = hash_reader_bounded(&mut file, expected_bytes)
        .map_err(|source| WorkspaceError::from_io(dest_abs, source))?;
    if actual_len == expected_bytes && actual_sha256 == expected_sha256 {
        Ok(())
    } else {
        Err(WorkspaceError::Io {
            path: dest_abs.to_path_buf(),
            source: std::io::Error::other("target asset content hash collision (digest mismatch)"),
        })
    }
}

pub(super) fn hash_reader_bounded(
    reader: &mut impl Read,
    max_bytes: u64,
) -> std::io::Result<(u64, String)> {
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 32 * 1024];
    let mut total = 0_u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes {
            return Err(std::io::Error::other("asset exceeds size limit"));
        }
        hasher.update(&buf[..n]);
    }
    Ok((total, format_sha256_hex(hasher.finalize())))
}

pub(super) fn read_and_hash_bounded(
    reader: &mut impl Read,
    out: &mut Vec<u8>,
    max_bytes: u64,
) -> std::io::Result<(u64, String)> {
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 32 * 1024];
    let mut total = 0_u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes {
            return Err(std::io::Error::other("asset exceeds size limit"));
        }
        hasher.update(&buf[..n]);
        out.extend_from_slice(&buf[..n]);
    }
    Ok((total, format_sha256_hex(hasher.finalize())))
}

fn format_sha256_hex(digest: impl AsRef<[u8]>) -> String {
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(super) fn create_dir_all_tracked(
    dir: &Path,
    created_dirs: &mut Vec<PathBuf>,
) -> Result<(), WorkspaceError> {
    if dir.exists() {
        return Ok(());
    }
    let mut missing = Vec::new();
    let mut current = dir.to_path_buf();
    while !current.exists() {
        missing.push(current.clone());
        if !current.pop() {
            break;
        }
    }
    for next in missing.into_iter().rev() {
        match std::fs::create_dir(&next) {
            Ok(()) => created_dirs.push(next),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(WorkspaceError::from_io(&next, err)),
        }
    }
    Ok(())
}

fn is_hardlink_unsupported(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::Unsupported {
        return true;
    }
    #[cfg(unix)]
    {
        // EOPNOTSUPP (95 on Linux / 45 on macOS), ENOSYS (38 / 78), EXDEV (18).
        matches!(err.raw_os_error(), Some(18 | 38 | 45 | 78 | 95))
    }
    #[cfg(not(unix))]
    {
        false
    }
}
