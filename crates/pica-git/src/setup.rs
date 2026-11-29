//! Setting up a repository for a workspace folder that has none: `git init` on
//! `main`, and the `origin` remote that a later push goes to. Both run the
//! system git with the same safety rules as every other call, and a remote
//! address passes the publish target checks before git is asked to use it.

use std::path::Path;

use crate::cancel::CancelToken;
use crate::error::GitError;
use crate::publish::remote_url;
use crate::repo::Repo;
use crate::run::{Call, GitConfig, Kind};

/// The branch a new repository starts on.
const INITIAL_BRANCH: &str = "main";
/// The remote a new repository pushes to.
const ORIGIN: &str = "origin";

impl Repo {
    /// Whether the folder this handle works for is the repository's top-level
    /// folder, rather than one inside it.
    #[must_use]
    pub fn is_top_level(&self) -> bool {
        self.prefix.is_empty()
    }

    /// The address of `origin` with any secret hidden, or `None` when there is
    /// no `origin`.
    ///
    /// # Errors
    ///
    /// Any [`GitError`] from running git.
    pub fn origin_url(&self, cancel: &CancelToken) -> Result<Option<String>, GitError> {
        Ok(self
            .remotes(cancel)?
            .into_iter()
            .find(|remote| remote.name == ORIGIN)
            .map(|remote| remote.url))
    }

    /// Creates a repository in `path`, on the `main` branch, and returns a
    /// handle to it. The folder must exist. A folder that already has a `.git`
    /// entry is refused and left as it is.
    ///
    /// # Errors
    ///
    /// [`GitError::AlreadyRepository`] when `path/.git` exists,
    /// [`GitError::GitNotFound`] without a `git` executable, and the usual
    /// timeout, cancellation and failure errors.
    pub fn init(path: &Path, cancel: &CancelToken) -> Result<Self, GitError> {
        Self::init_with(&GitConfig::system(), path, cancel)
    }

    /// Creates a repository in `path` on `main` using `config`.
    ///
    /// # Errors
    ///
    /// Same as [`Repo::init`].
    pub fn init_with(
        config: &GitConfig,
        path: &Path,
        cancel: &CancelToken,
    ) -> Result<Self, GitError> {
        if std::fs::symlink_metadata(path.join(".git")).is_ok() {
            return Err(GitError::AlreadyRepository(path.to_path_buf()));
        }
        let call = Call::new(path, Kind::Write, ["init", "--quiet", "-b", INITIAL_BRANCH]);
        config.run_ok("init", &call, cancel)?;
        Self::discover(config, path, cancel)?.ok_or_else(|| {
            GitError::UnexpectedOutput("git init did not leave a repository".to_owned())
        })
    }

    /// Adds `origin` pointing at `url`. An existing `origin` is never replaced
    /// here; see [`Repo::replace_origin`]. The address is checked first, so a
    /// URL with a password, an `ext::` transport or an option-like value is
    /// refused and the repository is left as it was.
    ///
    /// # Errors
    ///
    /// [`GitError::OriginExists`] when `origin` is already set, the address
    /// errors ([`GitError::CredentialsInUrl`], [`GitError::InvalidPublishTarget`]),
    /// [`GitError::Busy`], [`GitError::UnsafeRepoConfig`], and the usual run errors.
    pub fn add_origin(&self, url: &str, cancel: &CancelToken) -> Result<(), GitError> {
        remote_url(url)?;
        self.ensure_safe_config(cancel)?;
        let _writer = self.begin_write()?;
        if let Some(existing) = self.origin_url(cancel)? {
            return Err(GitError::OriginExists(existing));
        }
        let call = self.call(Kind::Write, ["remote", "add", ORIGIN, "--", url]);
        self.config.run_ok("remote", &call, cancel)?;
        Ok(())
    }

    /// Points `origin` at `url`, adding it when there is none. The caller must
    /// have the user's agreement to change an existing `origin`. The address is
    /// checked first, as in [`Repo::add_origin`].
    ///
    /// # Errors
    ///
    /// The same errors as [`Repo::add_origin`], except [`GitError::OriginExists`].
    pub fn replace_origin(&self, url: &str, cancel: &CancelToken) -> Result<(), GitError> {
        remote_url(url)?;
        self.ensure_safe_config(cancel)?;
        let _writer = self.begin_write()?;
        let verb = if self.origin_url(cancel)?.is_some() {
            "set-url"
        } else {
            "add"
        };
        let call = self.call(Kind::Write, ["remote", verb, ORIGIN, "--", url]);
        self.config.run_ok("remote", &call, cancel)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;

    fn folder(parent: &Path, name: &str) -> PathBuf {
        let dir = parent.join(name);
        fs::create_dir(&dir).expect("a folder");
        dir
    }

    fn origin_url(repo: &Repo, cancel: &CancelToken) -> Option<String> {
        let status = repo.status(cancel).expect("status");
        status
            .remotes
            .into_iter()
            .find(|remote| remote.name == ORIGIN)
            .map(|remote| remote.url)
    }

    #[test]
    fn init_starts_main_in_a_folder_with_cjk_emoji_and_spaces() {
        let parent = tempfile::tempdir().expect("temp dir");
        let dir = folder(parent.path(), "笔记 本 🙂");
        let cancel = CancelToken::new();
        let repo = Repo::init(&dir, &cancel).expect("init");
        assert!(dir.join(".git").is_dir());
        assert_eq!(repo.workspace(), dir.as_path());
        let status = repo.status(&cancel).expect("status");
        assert_eq!(status.branch.head.as_deref(), Some("main"));
    }

    #[test]
    fn init_refuses_a_folder_that_already_holds_a_repository() {
        let parent = tempfile::tempdir().expect("temp dir");
        let dir = folder(parent.path(), "既有 repo 🙂");
        fs::create_dir(dir.join(".git")).expect(".git");
        fs::write(dir.join(".git/HEAD"), "ref: refs/heads/keep\n").expect("HEAD");
        let error = Repo::init(&dir, &CancelToken::new()).expect_err("refused");
        assert!(
            matches!(&error, GitError::AlreadyRepository(path) if *path == dir),
            "{error:?}"
        );
        assert_eq!(
            fs::read_to_string(dir.join(".git/HEAD")).expect("HEAD"),
            "ref: refs/heads/keep\n",
            "the existing repository is left alone"
        );
    }

    #[test]
    fn init_also_refuses_a_git_file_such_as_a_worktree_pointer() {
        let parent = tempfile::tempdir().expect("temp dir");
        let dir = folder(parent.path(), "指针 folder");
        fs::write(dir.join(".git"), "gitdir: /elsewhere\n").expect(".git file");
        let error = Repo::init(&dir, &CancelToken::new()).expect_err("refused");
        assert!(matches!(error, GitError::AlreadyRepository(_)), "{error:?}");
    }

    #[test]
    fn add_origin_adds_the_remote_and_never_replaces_an_existing_one() {
        let parent = tempfile::tempdir().expect("temp dir");
        let dir = folder(parent.path(), "远端 笔记 🙂");
        let cancel = CancelToken::new();
        let repo = Repo::init(&dir, &cancel).expect("init");
        assert_eq!(origin_url(&repo, &cancel), None);
        repo.add_origin("https://github.com/octo/笔记.git", &cancel)
            .expect("add origin");
        assert_eq!(
            origin_url(&repo, &cancel).as_deref(),
            Some("https://github.com/octo/笔记.git")
        );
        let refused = repo
            .add_origin("https://github.com/octo/notes.git", &cancel)
            .expect_err("an origin exists");
        assert!(
            matches!(&refused, GitError::OriginExists(url) if url == "https://github.com/octo/笔记.git"),
            "{refused:?}"
        );
        assert_eq!(
            origin_url(&repo, &cancel).as_deref(),
            Some("https://github.com/octo/笔记.git"),
            "the refused add changed nothing"
        );
    }

    #[test]
    fn replace_origin_points_an_existing_origin_elsewhere_and_adds_a_missing_one() {
        let parent = tempfile::tempdir().expect("temp dir");
        let dir = folder(parent.path(), "替换 远端 🙂");
        let cancel = CancelToken::new();
        let repo = Repo::init(&dir, &cancel).expect("init");
        repo.replace_origin("https://github.com/octo/notes.git", &cancel)
            .expect("added");
        repo.replace_origin("https://github.com/octo/new.git", &cancel)
            .expect("replaced");
        assert_eq!(
            origin_url(&repo, &cancel).as_deref(),
            Some("https://github.com/octo/new.git")
        );
        assert_eq!(repo.status(&cancel).expect("status").remotes.len(), 1);
    }

    #[test]
    fn a_folder_inside_a_repository_is_not_its_top_level() {
        let parent = tempfile::tempdir().expect("temp dir");
        let top = folder(parent.path(), "顶层 🙂");
        let cancel = CancelToken::new();
        Repo::init(&top, &cancel).expect("init");
        let inner = folder(&top, "子 文件夹");
        let inside = Repo::discover(&GitConfig::system(), &inner, &cancel)
            .expect("discover")
            .expect("the outer repository");
        assert!(!inside.is_top_level());
        let at_top = Repo::discover(&GitConfig::system(), &top, &cancel)
            .expect("discover")
            .expect("a repository");
        assert!(at_top.is_top_level());
    }

    #[test]
    fn add_origin_refuses_secrets_transports_and_option_shapes_without_changing_anything() {
        let parent = tempfile::tempdir().expect("temp dir");
        let dir = folder(parent.path(), "拒绝 origin");
        let cancel = CancelToken::new();
        let repo = Repo::init(&dir, &cancel).expect("init");
        for url in [
            "https://user:pw@github.com/o/r.git",
            "https://token@github.com/o/r.git",
            "ext::sh -c touch",
            "-oProxyCommand=x",
            "",
        ] {
            let error = repo.add_origin(url, &cancel).expect_err(url);
            assert!(
                matches!(
                    error,
                    GitError::CredentialsInUrl | GitError::InvalidPublishTarget(_)
                ),
                "{url:?}: {error:?}"
            );
        }
        assert_eq!(origin_url(&repo, &cancel), None, "no origin was added");
    }

    #[test]
    fn add_origin_accepts_a_local_path_with_spaces_and_cjk() {
        let parent = tempfile::tempdir().expect("temp dir");
        let dir = folder(parent.path(), "本地 仓库");
        let cancel = CancelToken::new();
        let repo = Repo::init(&dir, &cancel).expect("init");
        let remote = parent.path().join("远端 bare 🙂.git");
        let text = remote.to_str().expect("UTF-8 path");
        repo.add_origin(text, &cancel).expect("local path");
        assert_eq!(origin_url(&repo, &cancel).as_deref(), Some(text));
    }
}
