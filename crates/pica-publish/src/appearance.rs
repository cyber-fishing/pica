//! Applying the names and themes chosen for a branch to the pages on it.
//!
//! A site is always exported with its default look; the looks stored on the
//! branch are applied to the staged pages afterwards. Publishing a site again
//! therefore keeps what the user chose, and changing a look needs no notes.

use std::collections::BTreeSet;
use std::path::Path;

use pica_export::{AppearanceError, DocsAppearance, SITE_STYLE_PATH, dress_file, link_style};
use pica_git::{CancelToken, GitError, PublishPlan, Publisher};

/// The looks stored on the planned branch; the default ones when none are.
///
/// # Errors
///
/// The inner error is an appearance file this version must not replace.
pub fn branch_appearance(
    publisher: &Publisher,
    plan: &PublishPlan,
) -> Result<Result<DocsAppearance, AppearanceError>, GitError> {
    Ok(publisher.appearance(plan)?.map_or_else(
        || Ok(DocsAppearance::default()),
        |text| DocsAppearance::parse(&text),
    ))
}

/// Applies the looks stored on the branch to the site just staged in `plan`.
/// `rename` also applies the stored name. An unusable file changes nothing.
///
/// # Errors
///
/// Any [`GitError`] from rewriting the staged pages.
pub fn dress_published_site(
    publisher: &Publisher,
    plan: &mut PublishPlan,
    rename: bool,
    cancel: &CancelToken,
) -> Result<DocsAppearance, GitError> {
    let looks = branch_appearance(publisher, plan)?.unwrap_or_default();
    if looks == DocsAppearance::default() {
        return Ok(looks);
    }
    let only = plan.subdir.clone();
    publisher.edit_published(
        plan,
        None,
        &mut |folder, path, text| {
            if folder != only.as_deref() {
                return None;
            }
            let title = looks.title_of(folder).filter(|_| rename);
            dress_file(path, text, title, &looks.stylesheet(folder))
        },
        cancel,
    )?;
    Ok(looks)
}

/// Changes every site on the planned branch from the looks `before` to
/// `after` and stores `after`. Returns the sites (by folder, empty for one at
/// the root) that an older Pica published: their pages do not load a theme
/// until they are published again.
///
/// # Errors
///
/// Any [`GitError`] from rewriting the staged pages.
pub fn change_appearance(
    publisher: &Publisher,
    plan: &mut PublishPlan,
    before: &DocsAppearance,
    after: &DocsAppearance,
    cancel: &CancelToken,
) -> Result<Vec<String>, GitError> {
    let mut seen = BTreeSet::new();
    let mut themed = BTreeSet::new();
    publisher.edit_published(
        plan,
        Some(&after.to_json()),
        &mut |folder, path, text| {
            let key = folder.unwrap_or_default().to_owned();
            if path == SITE_STYLE_PATH {
                themed.insert(key.clone());
            }
            seen.insert(key);
            // Clearing a name goes back to the folder's.
            let title = after
                .title_of(folder)
                .or_else(|| before.title_of(folder).and(folder));
            dress_file(path, text, title, &after.stylesheet(folder))
        },
        cancel,
    )?;
    Ok(seen.difference(&themed).cloned().collect())
}

/// Puts the docs home's theme into the overview page rendered into `dir`.
///
/// # Errors
///
/// Writing the stylesheet.
pub fn dress_page(dir: &Path, css: &str) -> std::io::Result<()> {
    let style = dir.join(SITE_STYLE_PATH);
    if style.is_file() {
        std::fs::write(style, css)?;
        let home = dir.join("index.html");
        if let Some(page) = link_style(&std::fs::read_to_string(&home)?, css) {
            std::fs::write(home, page)?;
        }
    }
    Ok(())
}
