//! Files at the branch root next to the site folders: the docs overview page
//! and its assets. Pica owns a root file only when the root manifest
//! `.pica-root` lists it (or when it did not exist yet), so a `README` or an
//! `index.html` the user wrote is never overwritten or deleted.

use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::Path;

use super::{
    CancelToken, GitError, Kind, PublishPlan, Publisher, message_for, parse_changes, tree,
};

/// The root manifest's name.
pub(super) const MANIFEST: &str = ".pica-root";
/// The first line of the root manifest.
const HEADER: &str = "pica-root 1";
/// The summary file that makes a top-level folder a Pica site.
const SITE_FILE: &str = "site.json";
/// The largest summary file that is read.
const SITE_FILE_MAX: u64 = 64 * 1024;

/// A Pica site found on the planned branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedSite {
    /// The top-level folder holding the site.
    pub folder: String,
    /// The text of its `site.json`.
    pub summary: String,
}

fn unsafe_path(path: &str) -> GitError {
    GitError::UnsafePublishPath(path.to_owned())
}

/// Whether `path` is a file the overview page can consist of: `index.html`,
/// `.nojekyll`, or a `assets/pica-*` stylesheet or script. Only these are ever
/// written or deleted at the root, whatever a manifest on the branch says.
fn is_root_file(path: &str) -> bool {
    if !tree::is_plain(path) {
        return false;
    }
    match path.split_once('/') {
        None => path == "index.html" || path == ".nojekyll",
        Some(("assets", name)) => {
            name.starts_with("pica-") && name.len() > "pica-".len() && !name.contains('/')
        }
        Some(_) => false,
    }
}

/// The root files a previous run recorded; lines that are not plain, or not
/// overview-page files, are dropped, so a hostile branch cannot aim a delete at
/// `CNAME`, a README or another site.
fn read_manifest(clone: &Path) -> Result<BTreeSet<String>, GitError> {
    let path = tree::contained(clone, MANIFEST)?;
    let Ok(text) = fs::read_to_string(path) else {
        return Ok(BTreeSet::new());
    };
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return Ok(BTreeSet::new());
    }
    Ok(lines
        .filter(|line| tree::is_plain(line) && is_root_file(line))
        .map(str::to_owned)
        .collect())
}

fn in_folder(path: &str, folder: &str) -> bool {
    path == folder
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

impl Publisher {
    /// The Pica sites on the planned branch: every top-level folder of the
    /// plan's clone (after the site was applied) that holds a regular file
    /// `site.json` of at most 64 KiB. Symbolic links, hidden folders and
    /// unreadable files are skipped. Sorted by folder name.
    ///
    /// # Errors
    ///
    /// [`GitError::Busy`] and [`GitError::Io`] for a clone that cannot be read.
    pub fn sites_in_plan(&self, plan: &PublishPlan) -> Result<Vec<PlannedSite>, GitError> {
        let mut sites = Vec::new();
        for entry in fs::read_dir(&plan.clone)? {
            let entry = entry?;
            let Ok(folder) = entry.file_name().into_string() else {
                continue;
            };
            let is_dir = fs::symlink_metadata(entry.path()).is_ok_and(|meta| meta.is_dir());
            if folder.starts_with('.') || !is_dir {
                continue;
            }
            let file = entry.path().join(SITE_FILE);
            let Ok(meta) = fs::symlink_metadata(&file) else {
                continue;
            };
            if !meta.is_file() || meta.len() > SITE_FILE_MAX {
                continue;
            }
            let mut summary = String::new();
            let read = fs::File::open(&file)
                .and_then(|handle| handle.take(SITE_FILE_MAX).read_to_string(&mut summary));
            if read.is_ok() {
                sites.push(PlannedSite { folder, summary });
            }
        }
        sites.sort_by(|a, b| a.folder.cmp(&b.folder));
        Ok(sites)
    }

    /// Whether the planned branch has an overview page written by Pica, which
    /// must be refreshed whenever a site is added or removed.
    ///
    /// # Errors
    ///
    /// [`GitError::UnsafePublishPath`] for a manifest behind a symbolic link.
    pub fn has_overview(&self, plan: &PublishPlan) -> Result<bool, GitError> {
        Ok(read_manifest(&plan.clone)?.contains("index.html"))
    }

    /// Writes the files of `dir` (relative paths, regular files only, no
    /// links) at the branch root of the plan's clone, then refreshes the
    /// plan's change lists, tree and message. Pica owns a root file only if it
    /// is listed in the root manifest `.pica-root` or does not exist yet. If
    /// any target exists and is not owned, nothing is written and
    /// [`GitError::RootFileNotOwned`] is returned. Root files listed in the
    /// old manifest but absent from `dir` are removed, and the manifest is
    /// rewritten. Files inside the plan's folder are never touched.
    ///
    /// # Errors
    ///
    /// [`GitError::RootFileNotOwned`] as above, [`GitError::UnsafePublishPath`]
    /// for a file name that cannot be written safely, [`GitError::Busy`], and
    /// any other [`GitError`] from running git.
    pub fn add_root_files(
        &self,
        plan: &mut PublishPlan,
        dir: &Path,
        cancel: &CancelToken,
    ) -> Result<(), GitError> {
        if plan.subdir.is_none() {
            return Err(GitError::InvalidPublishTarget(
                "root files need a site folder, or they would replace the root site".to_owned(),
            ));
        }
        self.write_root_files(plan, dir, cancel)
    }

    /// Replaces the overview page Pica already keeps on the branch, for a plan
    /// that is not about one site folder.
    ///
    /// # Errors
    ///
    /// [`GitError::RootFileNotOwned`] when the branch has no overview written
    /// by Pica, and the errors of [`Self::add_root_files`].
    pub fn refresh_overview(
        &self,
        plan: &mut PublishPlan,
        dir: &Path,
        cancel: &CancelToken,
    ) -> Result<(), GitError> {
        if !self.has_overview(plan)? {
            return Err(GitError::RootFileNotOwned {
                path: "index.html".to_owned(),
            });
        }
        self.write_root_files(plan, dir, cancel)
    }

    fn write_root_files(
        &self,
        plan: &mut PublishPlan,
        dir: &Path,
        cancel: &CancelToken,
    ) -> Result<(), GitError> {
        let subdir = plan.subdir.clone();
        let files = tree::site_files(dir)?;
        if let Some(file) = files.iter().find(|file| !is_root_file(file)) {
            return Err(unsafe_path(file));
        }
        let site_folders: BTreeSet<String> = self
            .sites_in_plan(plan)?
            .into_iter()
            .map(|site| site.folder)
            .collect();
        let repo = self.open_clone(&plan.clone, &super::ceiling_of_clone(&plan.clone), cancel)?;
        let _writer = repo.begin_write()?;
        let clone = &repo.root;
        let owned = read_manifest(clone)?;
        let protected = |path: &str| {
            path == MANIFEST
                || path == tree::MANIFEST
                || subdir
                    .as_deref()
                    .is_some_and(|folder| in_folder(path, folder))
                || site_folders.iter().any(|folder| in_folder(path, folder))
        };
        // Check everything before the first write.
        let manifest = tree::contained(clone, MANIFEST)?;
        if fs::symlink_metadata(&manifest).is_ok_and(|meta| !meta.is_file()) {
            return Err(unsafe_path(MANIFEST));
        }
        for file in &files {
            if protected(file) {
                return Err(unsafe_path(file));
            }
            let target = tree::contained(clone, file)?;
            for (index, _) in file.match_indices('/') {
                let ancestor = &file[..index];
                let path = tree::contained(clone, ancestor)?;
                if fs::symlink_metadata(&path).is_ok_and(|meta| !meta.is_dir())
                    && !owned.contains(ancestor)
                {
                    return Err(GitError::RootFileNotOwned {
                        path: ancestor.to_owned(),
                    });
                }
            }
            match fs::symlink_metadata(&target) {
                Ok(meta) if meta.is_dir() => return Err(unsafe_path(file)),
                Ok(_) if !owned.contains(file) => {
                    return Err(GitError::RootFileNotOwned { path: file.clone() });
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        let stale: Vec<&String> = owned.difference(&files).filter(|p| !protected(p)).collect();
        for path in &stale {
            let target = tree::contained(clone, path)?;
            if fs::symlink_metadata(&target).is_ok_and(|meta| !meta.is_file()) {
                return Err(unsafe_path(path));
            }
        }
        for path in stale {
            let target = tree::contained(clone, path)?;
            match fs::remove_file(&target) {
                Ok(()) => tree::prune_empty_parents(clone, &target),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        for file in &files {
            let target = tree::contained(clone, file)?;
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            tree::copy_if_changed(&dir.join(file), &target, cancel)?;
        }
        let mut text = format!("{HEADER}\n");
        for file in &files {
            text.push_str(file);
            text.push('\n');
        }
        tree::write_if_changed(&tree::contained(clone, MANIFEST)?, text.as_bytes(), cancel)?;
        self.restage(&repo, plan, cancel)
    }

    /// Stages everything in the plan's clone and refreshes the plan's change
    /// lists, tree and message.
    pub(super) fn restage(
        &self,
        repo: &crate::repo::Repo,
        plan: &mut PublishPlan,
        cancel: &CancelToken,
    ) -> Result<(), GitError> {
        self.git(
            repo,
            Kind::Write,
            "add",
            ["add", "--all", "--force", "--", "."],
            cancel,
        )?;
        let diff = self.git(
            repo,
            Kind::Read,
            "diff",
            [
                "diff",
                "--cached",
                "--name-status",
                "--no-renames",
                "--no-ext-diff",
                "-z",
            ],
            cancel,
        )?;
        let changes = parse_changes(&diff.stdout, plan.subdir.as_deref())?;
        let tree_id = self
            .git(repo, Kind::Read, "write-tree", ["write-tree"], cancel)?
            .text()
            .trim()
            .to_owned();
        plan.message = message_for(&tree_id, &changes);
        plan.added = changes.added;
        plan.modified = changes.modified;
        plan.removed = changes.removed;
        plan.tree = tree_id;
        Ok(())
    }
}
