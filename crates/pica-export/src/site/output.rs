//! Where a site may be written, and how it gets there.
//!
//! The site is built in a staging directory next to the output and renamed
//! into place, so a failure or a cancellation leaves nothing behind. The
//! output must be outside the workspace and absent, empty, or a folder a
//! previous site export marked. The marker lists every file Pica wrote, so a
//! folder that gained anything else (a `CNAME`, a `netlify.toml`, a `.git`) is
//! refused instead of being replaced: only Pica's own output is ever removed.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::SiteFile;
use crate::error::ExportError;
use crate::portable::publish;

/// The file that marks a directory as the output of a Pica site export.
pub(super) const MARKER: &str = ".pica-site";
const MARKER_FORMAT: u32 = 2;

/// What is at the chosen output now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Existing {
    /// Nothing, or an empty directory.
    Free,
    /// A directory a previous export marked and nothing was added to; it is
    /// replaced as a whole.
    Marked,
}

/// The content of the marker: what Pica generated.
#[derive(Serialize, Deserialize)]
struct Marker {
    format: u32,
    /// The site-relative, `/`-separated paths of every generated file except
    /// the marker itself.
    files: Vec<String>,
}

/// Writes the marker into the finished `stage`, listing `files`.
///
/// # Errors
///
/// The I/O error of writing.
pub(super) fn write_marker(stage: &Path, files: &[SiteFile]) -> Result<(), ExportError> {
    let marker = Marker {
        format: MARKER_FORMAT,
        files: files
            .iter()
            .map(|file| file.path.clone())
            .filter(|path| path != MARKER)
            .collect(),
    };
    let text = serde_json::to_string_pretty(&marker).map_err(|error| {
        ExportError::io("encoding the site marker", std::io::Error::other(error))
    })?;
    std::fs::write(stage.join(MARKER), text + "\n")
        .map_err(|error| ExportError::io("writing the site marker", error))
}

/// Judges the output directory.
///
/// # Errors
///
/// [`ExportError::OutputExists`] for a file or an unmarked non-empty
/// directory, [`ExportError::SiteOutputModified`] for a marked one that holds
/// files Pica did not write, [`ExportError::SiteOutput`] when the output is
/// the workspace, contains it or lies inside it, and the I/O error of
/// inspecting the path.
pub(super) fn check(root: &Path, output: &Path) -> Result<Existing, ExportError> {
    let root = root
        .canonicalize()
        .map_err(|error| ExportError::io("resolving the workspace root", error))?;
    let target = resolve_target(output)?;
    if target.starts_with(&root) || root.starts_with(&target) {
        return Err(ExportError::SiteOutput {
            path: output.to_path_buf(),
            reason: "the output folder must be outside the workspace",
        });
    }
    match std::fs::symlink_metadata(&target) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Existing::Free),
        Err(error) => Err(ExportError::io("inspecting the output directory", error)),
        Ok(metadata) if metadata.is_dir() => {
            let empty = std::fs::read_dir(&target)
                .map_err(|error| ExportError::io("inspecting the output directory", error))?
                .next()
                .is_none();
            if empty {
                return Ok(Existing::Free);
            }
            if !is_marked(&target) {
                return Err(ExportError::OutputExists {
                    path: output.to_path_buf(),
                });
            }
            verify_owned(&target, output)?;
            Ok(Existing::Marked)
        }
        Ok(_) => Err(ExportError::OutputExists {
            path: output.to_path_buf(),
        }),
    }
}

fn is_marked(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir.join(MARKER)).is_ok_and(|marker| marker.is_file())
}

/// Fails unless everything in the marked `dir` was written by Pica: every
/// file is listed in the marker, and there is no `.git`. `shown` names the
/// folder in the error.
fn verify_owned(dir: &Path, shown: &Path) -> Result<(), ExportError> {
    let text = std::fs::read_to_string(dir.join(MARKER))
        .map_err(|error| ExportError::io("reading the site marker", error))?;
    let Ok(marker) = serde_json::from_str::<Marker>(&text) else {
        return Err(ExportError::OutputExists {
            path: shown.to_path_buf(),
        });
    };
    if marker.format != MARKER_FORMAT {
        return Err(ExportError::OutputExists {
            path: shown.to_path_buf(),
        });
    }
    let known: HashSet<&str> = marker.files.iter().map(String::as_str).collect();
    let mut unknown = Vec::new();
    collect_unknown(dir, "", &known, &mut unknown)?;
    if unknown.is_empty() {
        Ok(())
    } else {
        unknown.sort();
        Err(ExportError::site_output_modified(shown, &unknown))
    }
}

fn collect_unknown(
    dir: &Path,
    prefix: &str,
    known: &HashSet<&str>,
    unknown: &mut Vec<String>,
) -> Result<(), ExportError> {
    let io = |error| ExportError::io("inspecting the output directory", error);
    for entry in std::fs::read_dir(dir).map_err(io)? {
        let entry = entry.map_err(io)?;
        let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
        let is_dir = entry.file_type().map_err(io)?.is_dir();
        if entry.file_name() == ".git" {
            unknown.push(name);
        } else if is_dir {
            collect_unknown(&entry.path(), &format!("{name}/"), known, unknown)?;
        } else if name != MARKER && !known.contains(name.as_str()) {
            unknown.push(name);
        }
    }
    Ok(())
}

/// The absolute path of `output` with symbolic links resolved as far as it
/// exists, so the comparison with the workspace root cannot be dodged.
pub(super) fn resolve_target(output: &Path) -> Result<PathBuf, ExportError> {
    let absolute = std::path::absolute(output)
        .map_err(|error| ExportError::io("resolving the output directory", error))?;
    let mut missing = Vec::new();
    let mut existing = absolute.as_path();
    loop {
        match existing.canonicalize() {
            Ok(real) => {
                let mut resolved = real;
                resolved.extend(missing.iter().rev());
                return Ok(resolved);
            }
            Err(_) => {
                let Some(name) = existing.file_name() else {
                    return Ok(absolute);
                };
                if matches!(
                    Path::new(name).components().next(),
                    Some(Component::ParentDir)
                ) {
                    return Ok(absolute);
                }
                missing.push(name.to_owned());
                let Some(parent) = existing.parent() else {
                    return Ok(absolute);
                };
                existing = parent;
            }
        }
    }
}

/// Moves the finished `stage` to `output`. A marked directory is moved aside
/// first, checked once more (a file may have appeared since [`check`]), and
/// put back untouched when it holds anything Pica did not write or the move
/// fails.
///
/// # Errors
///
/// [`ExportError::SiteOutputModified`] or the I/O error of moving; the output
/// is as it was before.
pub(super) fn place(stage: &Path, output: &Path, existing: Existing) -> Result<(), ExportError> {
    if existing == Existing::Free {
        return publish(stage, output);
    }
    let parent = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let backup = tempfile::Builder::new()
        .prefix(".pica-export-old-")
        .tempdir_in(parent)
        .map_err(|error| ExportError::io("creating the backup directory", error))?;
    std::fs::rename(output, backup.path())
        .map_err(|error| ExportError::io("moving the previous site aside", error))?;
    // Put the previous site back on any failure; the original error is what
    // matters. The backup guard then finds its path gone and removes nothing.
    if let Err(error) = verify_owned(backup.path(), output) {
        let _ = std::fs::rename(backup.path(), output);
        return Err(error);
    }
    if let Err(error) = publish(stage, output) {
        let _ = std::fs::rename(backup.path(), output);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site_file(path: &str) -> SiteFile {
        SiteFile {
            path: path.to_owned(),
            bytes: 0,
        }
    }

    fn marked(dir: &Path, files: &[&str]) {
        for file in files {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
            std::fs::write(path, "x").expect("file");
        }
        let listed: Vec<SiteFile> = files.iter().map(|file| site_file(file)).collect();
        write_marker(dir, &listed).expect("marker");
    }

    #[test]
    fn free_marked_and_foreign_directories_are_told_apart() {
        let root = tempfile::tempdir().expect("root");
        let out = tempfile::tempdir().expect("out");
        assert_eq!(
            check(root.path(), &out.path().join("new")).expect("absent"),
            Existing::Free
        );
        assert_eq!(
            check(root.path(), out.path()).expect("empty"),
            Existing::Free
        );
        std::fs::write(out.path().join("keep.txt"), "x").expect("file");
        assert!(matches!(
            check(root.path(), out.path()),
            Err(ExportError::OutputExists { .. })
        ));
        std::fs::remove_file(out.path().join("keep.txt")).expect("remove");
        marked(out.path(), &["index.html", "笔记/页 面.html"]);
        assert_eq!(
            check(root.path(), out.path()).expect("marked"),
            Existing::Marked
        );
    }

    #[test]
    fn files_added_to_a_marked_folder_are_refused_and_kept() {
        let root = tempfile::tempdir().expect("root");
        let out = tempfile::tempdir().expect("out");
        marked(out.path(), &["index.html"]);
        std::fs::write(out.path().join("CNAME"), "example.org").expect("cname");
        std::fs::create_dir(out.path().join("子")).expect("dir");
        std::fs::write(out.path().join("子/netlify.toml"), "x").expect("toml");
        let error = check(root.path(), out.path()).expect_err("refused");
        let text = error.to_string();
        assert!(matches!(error, ExportError::SiteOutputModified { .. }));
        assert!(
            text.contains("CNAME") && text.contains("子/netlify.toml"),
            "{text}"
        );
        assert!(out.path().join("CNAME").exists());
        assert!(out.path().join("index.html").exists());
    }

    #[test]
    fn a_git_directory_or_file_is_refused() {
        let root = tempfile::tempdir().expect("root");
        for as_file in [false, true] {
            let out = tempfile::tempdir().expect("out");
            marked(out.path(), &["index.html"]);
            if as_file {
                std::fs::write(out.path().join(".git"), "gitdir: x").expect("file");
            } else {
                std::fs::create_dir(out.path().join(".git")).expect("dir");
            }
            assert!(matches!(
                check(root.path(), out.path()),
                Err(ExportError::SiteOutputModified { .. })
            ));
            assert!(out.path().join(".git").exists());
        }
    }

    #[test]
    fn a_file_appearing_after_the_check_stops_the_replacement() {
        let out = tempfile::tempdir().expect("out");
        let site = out.path().join("site");
        std::fs::create_dir(&site).expect("site");
        marked(&site, &["index.html"]);
        let stage = tempfile::tempdir_in(out.path()).expect("stage");
        std::fs::write(stage.path().join("index.html"), "new").expect("new");
        std::fs::write(site.join("CNAME"), "mine").expect("late file");
        let error = place(stage.path(), &site, Existing::Marked).expect_err("refused");
        assert!(matches!(error, ExportError::SiteOutputModified { .. }));
        assert_eq!(std::fs::read(site.join("CNAME")).expect("kept"), b"mine");
        assert_eq!(std::fs::read(site.join("index.html")).expect("old"), b"x");
    }

    #[test]
    fn the_workspace_its_parents_and_its_folders_are_never_targets() {
        let outer = tempfile::tempdir().expect("outer");
        let root = outer.path().join("notes");
        std::fs::create_dir(&root).expect("root");
        for target in [
            root.clone(),
            outer.path().to_path_buf(),
            root.join(".."),
            root.join("_site"),
            root.join("sub/deeper"),
        ] {
            assert!(
                matches!(check(&root, &target), Err(ExportError::SiteOutput { .. })),
                "{}",
                target.display()
            );
        }
        assert_eq!(
            check(&root, &outer.path().join("_site")).expect("sibling folder"),
            Existing::Free
        );
    }
}
