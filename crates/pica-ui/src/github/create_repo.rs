//! Creating a repository on GitHub for a workspace folder and linking the
//! workspace to it: the steps behind "Create repository on GitHub…".
//!
//! Nothing is committed or pushed here. The Git panel does that with its own
//! confirmation, once the repository exists and `origin` points at it. Every
//! local check runs before GitHub is asked, and an existing `origin` is replaced
//! only when the user has agreed to it.

mod dialog;
mod messages;
mod steps;

use std::path::Path;

use pica_git::{CancelToken, GitConfig, GitError, Repo};

use super::service::{AccountError, CreatedRepository, NewRepository, RepositoryService};

pub(crate) use dialog::open;

/// A repository GitHub created, and why this folder could not be linked to it.
#[derive(Debug)]
pub struct LinkFailure {
    /// The repository GitHub created.
    pub created: CreatedRepository,
    /// Why the link failed.
    pub error: GitError,
}

/// Why creating the repository failed.
#[derive(Debug, thiserror::Error)]
pub enum CreateError {
    /// GitHub refused the request or could not be reached.
    #[error(transparent)]
    Account(#[from] AccountError),
    /// Git could not prepare the workspace.
    #[error(transparent)]
    Git(#[from] GitError),
    /// The folder is inside another Git repository, which Pica never changes.
    #[error("this folder is inside another Git repository")]
    InsideRepository,
    /// The folder already has an `origin`, and the user has not agreed to replace
    /// it. Nothing was created.
    #[error("this folder already has an origin: {url}")]
    OriginExists {
        /// The address of the existing `origin`, with any secret hidden.
        url: String,
    },
    /// The repository was created on GitHub, but this folder could not be linked
    /// to it. Linking again does not create another repository.
    #[error("the repository was created, but this folder could not be linked to it")]
    Linking(Box<LinkFailure>),
}

/// Creates the repository on GitHub, makes `root` a Git repository first when
/// it is not one, and points `origin` at the new repository. `replace_origin`
/// says the user agreed to replace an existing `origin`. A refusal from a local
/// check leaves nothing behind on GitHub.
///
/// # Errors
///
/// [`CreateError::InsideRepository`] and [`CreateError::OriginExists`] before
/// anything is created, [`CreateError::Git`] when the workspace cannot be
/// prepared, [`CreateError::Account`] when GitHub refuses the repository, and
/// [`CreateError::Linking`] when the repository exists but `origin` could not
/// be set.
pub fn create_and_link(
    repositories: &dyn RepositoryService,
    root: &Path,
    repository: &NewRepository,
    replace_origin: bool,
    cancel: &CancelToken,
) -> Result<CreatedRepository, CreateError> {
    let repo = workspace_repository(root, cancel)?;
    refuse_existing_origin(&repo, replace_origin, cancel)?;
    if cancel.is_cancelled() {
        return Err(GitError::Cancelled.into());
    }
    let created = repositories.create_repository(repository)?;
    link(&repo, &created.clone_url, replace_origin, cancel).map_err(|error| {
        CreateError::Linking(Box::new(LinkFailure {
            created: created.clone(),
            error,
        }))
    })?;
    Ok(created)
}

/// Points `origin` at the repository at `url`. This is the retry for a folder
/// whose link failed after its repository was created, and it never creates a
/// repository.
///
/// # Errors
///
/// [`CreateError::InsideRepository`] and [`CreateError::OriginExists`] as in
/// [`create_and_link`], and [`CreateError::Git`] when the link fails.
pub fn link_folder(
    root: &Path,
    url: &str,
    replace_origin: bool,
    cancel: &CancelToken,
) -> Result<(), CreateError> {
    let repo = workspace_repository(root, cancel)?;
    refuse_existing_origin(&repo, replace_origin, cancel)?;
    link(&repo, url, replace_origin, cancel)?;
    Ok(())
}

/// The repository of the workspace folder. A folder inside another repository
/// is refused, never used and never changed; a folder with none gets a new one.
fn workspace_repository(root: &Path, cancel: &CancelToken) -> Result<Repo, CreateError> {
    match Repo::discover(&GitConfig::system(), root, cancel)? {
        Some(repo) if repo.is_top_level() => Ok(repo),
        Some(_) => Err(CreateError::InsideRepository),
        None => Ok(Repo::init(root, cancel)?),
    }
}

/// Refuses an `origin` the user has not agreed to replace.
fn refuse_existing_origin(
    repo: &Repo,
    replace_origin: bool,
    cancel: &CancelToken,
) -> Result<(), CreateError> {
    match repo.origin_url(cancel)? {
        Some(url) if !replace_origin => Err(CreateError::OriginExists { url }),
        _ => Ok(()),
    }
}

/// Sets `origin` to `url`, replacing an existing one only when agreed.
fn link(
    repo: &Repo,
    url: &str,
    replace_origin: bool,
    cancel: &CancelToken,
) -> Result<(), GitError> {
    if replace_origin {
        repo.replace_origin(url, cancel)
    } else {
        repo.add_origin(url, cancel)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn folder(parent: &Path, name: &str) -> std::path::PathBuf {
        let dir = parent.join(name);
        fs::create_dir(&dir).expect("a folder");
        dir
    }

    fn account() -> super::super::FakeAccountService {
        super::super::FakeAccountService::new().signed_in_as(super::super::AccountInfo {
            login: "octo-cat".to_owned(),
            name: None,
        })
    }

    fn created_notes() -> CreatedRepository {
        CreatedRepository {
            owner: "octo-cat".to_owned(),
            name: "notes".to_owned(),
            clone_url: "https://github.com/octo-cat/notes.git".to_owned(),
            html_url: "https://github.com/octo-cat/notes".to_owned(),
        }
    }

    fn notes_request() -> NewRepository {
        NewRepository {
            name: "notes".to_owned(),
            description: None,
            private: false,
        }
    }

    /// The address of `origin` in the repository at `root`, if it has one.
    fn origin_of(root: &Path) -> Option<String> {
        let cancel = CancelToken::new();
        let repo = Repo::discover(&GitConfig::system(), root, &cancel)
            .expect("discover")
            .expect("a repository");
        let status = repo.status(&cancel).expect("status");
        status
            .remotes
            .into_iter()
            .find(|remote| remote.name == "origin")
            .map(|remote| remote.url)
    }

    #[test]
    fn creating_links_a_new_repository_and_makes_the_folder_one_first() {
        let parent = tempfile::tempdir().expect("temp dir");
        let dir = folder(parent.path(), "笔记 本 🙂");
        let fake = account();
        fake.queue_create(Ok(created_notes()));
        let created = create_and_link(&fake, &dir, &notes_request(), false, &CancelToken::new())
            .expect("created and linked");
        assert_eq!(created.owner, "octo-cat");
        assert!(dir.join(".git").is_dir(), "the folder is a repository");
        assert_eq!(
            origin_of(&dir).as_deref(),
            Some("https://github.com/octo-cat/notes.git")
        );
    }

    #[test]
    fn a_refusal_from_github_leaves_the_folder_without_an_origin() {
        let parent = tempfile::tempdir().expect("temp dir");
        let dir = folder(parent.path(), "远端 被拒 🙂");
        let fake = account();
        fake.queue_create(Err(AccountError::Other("taken".to_owned())));
        let request = NewRepository {
            private: false,
            ..notes_request()
        };
        let error = create_and_link(&fake, &dir, &request, false, &CancelToken::new())
            .expect_err("refused");
        assert!(matches!(error, CreateError::Account(_)), "{error:?}");
        assert_eq!(origin_of(&dir), None, "no origin was set");
    }

    #[test]
    fn a_folder_inside_another_repository_is_refused_and_that_repository_is_left_alone() {
        let parent = tempfile::tempdir().expect("temp dir");
        let outer = folder(parent.path(), "外层 仓库 🙂");
        Repo::init(&outer, &CancelToken::new()).expect("the outer repository");
        let dir = folder(&outer, "笔记 本");
        let fake = account();
        let error = create_and_link(&fake, &dir, &notes_request(), false, &CancelToken::new())
            .expect_err("inside another repository");
        assert!(matches!(error, CreateError::InsideRepository), "{error:?}");
        assert!(fake.create_requests().is_empty(), "GitHub was not asked");
        assert!(
            !dir.join(".git").exists(),
            "the folder was not made a repository"
        );
        assert_eq!(origin_of(&outer), None, "the outer origin was not touched");
    }

    #[test]
    fn an_existing_origin_is_reported_and_nothing_is_created_until_it_is_replaced() {
        let parent = tempfile::tempdir().expect("temp dir");
        let dir = folder(parent.path(), "已有 origin 🙂");
        let cancel = CancelToken::new();
        let repo = Repo::init(&dir, &cancel).expect("init");
        repo.add_origin("https://github.com/octo-cat/old.git", &cancel)
            .expect("an origin");
        let fake = account();
        fake.queue_create(Ok(created_notes()));
        let error = create_and_link(&fake, &dir, &notes_request(), false, &cancel)
            .expect_err("the origin needs an answer");
        assert!(
            matches!(&error, CreateError::OriginExists { url } if url == "https://github.com/octo-cat/old.git"),
            "{error:?}"
        );
        assert!(
            fake.create_requests().is_empty(),
            "no repository was created"
        );
        assert_eq!(
            origin_of(&dir).as_deref(),
            Some("https://github.com/octo-cat/old.git")
        );
    }

    #[test]
    fn an_origin_is_replaced_only_when_the_user_agreed() {
        let parent = tempfile::tempdir().expect("temp dir");
        let dir = folder(parent.path(), "替换 origin 🙂");
        let cancel = CancelToken::new();
        let repo = Repo::init(&dir, &cancel).expect("init");
        repo.add_origin("https://github.com/octo-cat/old.git", &cancel)
            .expect("an origin");
        let fake = account();
        fake.queue_create(Ok(created_notes()));
        create_and_link(&fake, &dir, &notes_request(), true, &cancel).expect("replaced");
        assert_eq!(
            origin_of(&dir).as_deref(),
            Some("https://github.com/octo-cat/notes.git")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_link_keeps_the_created_repository_and_retries_only_the_link() {
        use std::os::unix::fs::PermissionsExt;

        let parent = tempfile::tempdir().expect("temp dir");
        let dir = folder(parent.path(), "链接 失败 🙂");
        let cancel = CancelToken::new();
        Repo::init(&dir, &cancel).expect("init");
        let git_dir = dir.join(".git");
        // Git cannot write its configuration here, so adding origin fails.
        fs::set_permissions(&git_dir, fs::Permissions::from_mode(0o555)).expect("read-only");
        let fake = account();
        fake.queue_create(Ok(created_notes()));
        let error = create_and_link(&fake, &dir, &notes_request(), false, &cancel)
            .expect_err("the link failed");
        let CreateError::Linking(failure) = error else {
            panic!("a linking failure was expected, not {error:?}");
        };
        let created = failure.created;
        assert_eq!(created, created_notes(), "the created repository is kept");
        fs::set_permissions(&git_dir, fs::Permissions::from_mode(0o755)).expect("writable");

        link_folder(&dir, &created.clone_url, false, &cancel).expect("linked");
        assert_eq!(origin_of(&dir).as_deref(), Some(created.clone_url.as_str()));
        assert_eq!(fake.create_requests().len(), 1, "no second repository");
    }
}
