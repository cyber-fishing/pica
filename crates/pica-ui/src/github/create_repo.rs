//! Creating a repository on GitHub for a workspace folder and linking the
//! workspace to it: the steps behind "Create repository on GitHub…".
//!
//! Nothing is committed or pushed here. The Git panel does that with its own
//! confirmation, once the repository exists and `origin` points at it.

mod dialog;

use std::path::Path;

use pica_git::{CancelToken, GitConfig, GitError, Repo};

use super::service::{AccountError, CreatedRepository, NewRepository, RepositoryService};

pub(crate) use dialog::open;

/// The longest repository name GitHub accepts.
const NAME_MAX: usize = 100;
/// The name for a folder whose name has no character GitHub accepts.
const FALLBACK_NAME: &str = "pica-notes";

/// Why creating the repository failed.
#[derive(Debug, thiserror::Error)]
pub enum CreateError {
    /// GitHub refused the request or could not be reached.
    #[error(transparent)]
    Account(#[from] AccountError),
    /// Git could not prepare the workspace.
    #[error(transparent)]
    Git(#[from] GitError),
}

/// Creates the repository on GitHub, makes `root` a Git repository first when
/// it is not one, and points `origin` at the new repository. The repository is
/// created only after the local set-up succeeded, so a local failure leaves
/// nothing behind on GitHub.
///
/// # Errors
///
/// [`CreateError::Git`] when the workspace cannot be prepared,
/// [`CreateError::Account`] when GitHub refuses the repository, and
/// [`CreateError::Git`] again when `origin` cannot be set.
pub fn create_and_link(
    repositories: &dyn RepositoryService,
    root: &Path,
    repository: &NewRepository,
    cancel: &CancelToken,
) -> Result<CreatedRepository, CreateError> {
    let repo = match Repo::discover(&GitConfig::system(), root, cancel)? {
        Some(repo) => repo,
        None => Repo::init(root, cancel)?,
    };
    let created = repositories.create_repository(repository)?;
    repo.set_origin(&created.clone_url, cancel)?;
    Ok(created)
}

/// The name a new repository starts with: the folder's name where each run of
/// characters GitHub does not accept becomes one `-`, and the ends are trimmed.
/// A folder with nothing left is `pica-notes`.
#[must_use]
pub fn default_name(folder: &str) -> String {
    let mut name = String::new();
    for character in folder.chars() {
        if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
            name.push(character);
        } else if !name.ends_with('-') {
            name.push('-');
        }
    }
    let kept: String = name.chars().take(NAME_MAX).collect();
    let trimmed = kept.trim_matches(['-', '.']);
    if trimmed.is_empty() {
        FALLBACK_NAME.to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_plain_folder_name_is_the_repository_name() {
        assert_eq!(default_name("notes"), "notes");
        assert_eq!(default_name("my-notes_2026.v1"), "my-notes_2026.v1");
    }

    #[test]
    fn characters_github_refuses_become_single_dashes() {
        assert_eq!(default_name("My Notes (2026)"), "My-Notes-2026");
        assert_eq!(default_name("我的 notes 🙂"), "notes");
        assert_eq!(default_name("a  --  b"), "a---b", "existing dashes stay");
    }

    #[test]
    fn a_name_with_nothing_left_falls_back_and_dots_are_not_kept_at_the_ends() {
        assert_eq!(default_name("笔记 本 🙂"), "pica-notes");
        assert_eq!(default_name(""), "pica-notes");
        assert_eq!(default_name("...hidden"), "hidden");
        assert_eq!(default_name("..."), "pica-notes");
    }

    #[test]
    fn a_long_name_is_cut_to_githubs_limit() {
        let long = "a".repeat(150);
        assert_eq!(default_name(&long).chars().count(), NAME_MAX);
    }

    fn folder(parent: &Path, name: &str) -> std::path::PathBuf {
        let dir = parent.join(name);
        fs::create_dir(&dir).expect("a folder");
        dir
    }

    #[test]
    fn creating_links_a_new_repository_and_makes_the_folder_one_first() {
        let parent = tempfile::tempdir().expect("temp dir");
        let dir = folder(parent.path(), "笔记 本 🙂");
        let fake =
            super::super::FakeAccountService::new().signed_in_as(super::super::AccountInfo {
                login: "octo-cat".to_owned(),
                name: None,
            });
        fake.queue_create(Ok(CreatedRepository {
            owner: "octo-cat".to_owned(),
            name: "notes".to_owned(),
            clone_url: "https://github.com/octo-cat/notes.git".to_owned(),
            html_url: "https://github.com/octo-cat/notes".to_owned(),
        }));
        let request = NewRepository {
            name: "notes".to_owned(),
            description: None,
            private: false,
        };
        let created = create_and_link(&fake, &dir, &request, &CancelToken::new())
            .expect("created and linked");
        assert_eq!(created.owner, "octo-cat");
        assert!(dir.join(".git").is_dir(), "the folder is a repository");
        let status = Repo::discover(&GitConfig::system(), &dir, &CancelToken::new())
            .expect("discover")
            .expect("a repository")
            .status(&CancelToken::new())
            .expect("status");
        let origin = status.remotes.iter().find(|remote| remote.name == "origin");
        assert_eq!(
            origin.map(|remote| remote.url.as_str()),
            Some("https://github.com/octo-cat/notes.git")
        );
    }

    #[test]
    fn a_refusal_from_github_leaves_the_folder_without_an_origin() {
        let parent = tempfile::tempdir().expect("temp dir");
        let dir = folder(parent.path(), "远端 被拒 🙂");
        let fake = super::super::FakeAccountService::new();
        fake.queue_create(Err(AccountError::Other("taken".to_owned())));
        let request = NewRepository {
            name: "notes".to_owned(),
            description: None,
            private: true,
        };
        let error =
            create_and_link(&fake, &dir, &request, &CancelToken::new()).expect_err("refused");
        assert!(matches!(error, CreateError::Account(_)), "{error:?}");
        let repo = Repo::discover(&GitConfig::system(), &dir, &CancelToken::new())
            .expect("discover")
            .expect("the folder was prepared");
        let status = repo.status(&CancelToken::new()).expect("status");
        assert!(status.remotes.is_empty(), "no origin was set");
    }
}
