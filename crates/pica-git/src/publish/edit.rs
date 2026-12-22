//! Changing files Pica already published, without the site they came from:
//! names and themes. Only files a Pica manifest lists are ever rewritten.

use std::fs;
use std::io::Read as _;
use std::path::Path;

use crate::auth::HttpsAuth;
use crate::cancel::CancelToken;
use crate::error::GitError;

use super::{PublishPlan, Publisher, clone_name, tree};

/// The file at the branch root holding the names and themes of its sites.
const APPEARANCE_FILE: &str = ".pica-look.json";
const APPEARANCE_MAX: u64 = 1024 * 1024;
/// Published files larger than this are never rewritten.
const EDIT_MAX: u64 = 16 * 1024 * 1024;

/// Rewrites one published file: called with the site's folder (`None` for a
/// site at the branch root), the site-relative path and the text; returns the
/// new text, or `None` to leave the file alone.
type EditPublished<'a> = dyn FnMut(Option<&str>, &str, &str) -> Option<String> + 'a;

impl PublishPlan {
    /// The private folder holding the branch as it would look once pushed.
    /// Valid until the next operation on the same branch.
    #[must_use]
    pub fn staged_dir(&self) -> &Path {
        &self.clone
    }
}

impl Publisher {
    /// Fetches `branch` and stages it unchanged, for [`Self::edit_published`]
    /// and [`Self::refresh_overview`].
    ///
    /// # Errors
    ///
    /// The errors of [`Self::plan_delete_published`].
    pub fn plan_edit(
        &self,
        cache: &Path,
        url: &str,
        branch: &str,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<PublishPlan, GitError> {
        self.plan_delete_published(cache, url, branch, None, Some(&[]), auth, cancel)
    }

    /// The appearance file on the planned branch.
    ///
    /// # Errors
    ///
    /// [`GitError::UnsafePublishPath`] for a link in its place.
    pub fn appearance(&self, plan: &PublishPlan) -> Result<Option<String>, GitError> {
        read_appearance(&plan.clone)
    }

    /// The appearance file on the branch as [`Self::list_published_sites`]
    /// last fetched it. Does not use the network.
    ///
    /// # Errors
    ///
    /// [`GitError::UnsafePublishPath`] for a link in its place.
    pub fn listed_appearance(
        &self,
        cache: &Path,
        url: &str,
        branch: &str,
    ) -> Result<Option<String>, GitError> {
        read_appearance(&cache.join(clone_name(url, branch)))
    }

    /// Lets `edit` rewrite the text files of every site on the planned branch
    /// and stores `appearance` (when given) at its root, then refreshes the
    /// plan. Files that are not UTF-8 text are skipped.
    ///
    /// # Errors
    ///
    /// [`GitError::UnsafePublishPath`] for a manifest naming a link,
    /// [`GitError::Busy`], and any other [`GitError`] from running git.
    pub fn edit_published(
        &self,
        plan: &mut PublishPlan,
        appearance: Option<&str>,
        edit: &mut EditPublished<'_>,
        cancel: &CancelToken,
    ) -> Result<(), GitError> {
        let mut folders = vec![None];
        folders.extend(
            self.sites_in_plan(plan)?
                .into_iter()
                .map(|s| Some(s.folder)),
        );
        let repo = self.open_clone(&plan.clone, &super::ceiling_of_clone(&plan.clone), cancel)?;
        let writer = repo.begin_write()?;
        for folder in &folders {
            let root = match folder {
                Some(folder) => tree::contained(&repo.root, folder)?,
                None => repo.root.clone(),
            };
            for path in tree::read_manifest(&root)? {
                tree::check_cancelled(cancel)?;
                let target = tree::contained(&root, &path)?;
                if !fs::symlink_metadata(&target).is_ok_and(|m| m.is_file() && m.len() <= EDIT_MAX)
                {
                    continue;
                }
                let Ok(text) = String::from_utf8(fs::read(&target)?) else {
                    continue;
                };
                if let Some(next) = edit(folder.as_deref(), &path, &text) {
                    tree::write_if_changed(&target, next.as_bytes(), cancel)?;
                }
            }
        }
        if let Some(text) = appearance {
            let target = tree::contained(&repo.root, APPEARANCE_FILE)?;
            tree::write_if_changed(&target, text.as_bytes(), cancel)?;
        }
        self.restage(&repo, plan, cancel)?;
        drop(writer);
        Ok(())
    }
}

fn read_appearance(root: &Path) -> Result<Option<String>, GitError> {
    let path = tree::contained(root, APPEARANCE_FILE)?;
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => {
            let mut text = String::new();
            fs::File::open(&path)?
                .take(APPEARANCE_MAX)
                .read_to_string(&mut text)?;
            Ok(Some(text))
        }
        _ => Ok(None),
    }
}
