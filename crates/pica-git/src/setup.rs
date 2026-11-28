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
        if std::fs::symlink_metadata(path.join(".git")).is_ok() {
            return Err(GitError::AlreadyRepository(path.to_path_buf()));
        }
        let config = GitConfig::system();
        let call = Call::new(path, Kind::Write, ["init", "--quiet", "-b", INITIAL_BRANCH]);
        config.run_ok("init", &call, cancel)?;
        Self::discover(&config, path, cancel)?.ok_or_else(|| {
            GitError::UnexpectedOutput("git init did not leave a repository".to_owned())
        })
    }

    /// Points `origin` at `url`: adds the remote when there is none, and
    /// replaces its address otherwise. The address is checked first, so a URL
    /// with a password, an `ext::` transport or an option-like value is refused
    /// and the repository is left as it was.
    ///
    /// # Errors
    ///
    /// [`GitError::CredentialsInUrl`] and [`GitError::InvalidPublishTarget`]
    /// for an address that cannot be used, [`GitError::Busy`],
    /// [`GitError::UnsafeRepoConfig`], and the usual run errors.
    pub fn set_origin(&self, url: &str, cancel: &CancelToken) -> Result<(), GitError> {
        remote_url(url)?;
        self.ensure_safe_config(cancel)?;
        let _writer = self.begin_write()?;
        let listed = self
            .config
            .run_ok("remote", &self.call(Kind::Read, ["remote"]), cancel)?;
        let verb = if listed.text().lines().any(|name| name == ORIGIN) {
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
    fn set_origin_adds_the_remote_then_replaces_its_address() {
        let parent = tempfile::tempdir().expect("temp dir");
        let dir = folder(parent.path(), "远端 笔记 🙂");
        let cancel = CancelToken::new();
        let repo = Repo::init(&dir, &cancel).expect("init");
        assert_eq!(origin_url(&repo, &cancel), None);
        repo.set_origin("https://github.com/octo/笔记.git", &cancel)
            .expect("add origin");
        assert_eq!(
            origin_url(&repo, &cancel).as_deref(),
            Some("https://github.com/octo/笔记.git")
        );
        repo.set_origin("https://github.com/octo/notes.git", &cancel)
            .expect("replace origin");
        assert_eq!(
            origin_url(&repo, &cancel).as_deref(),
            Some("https://github.com/octo/notes.git")
        );
        assert_eq!(repo.status(&cancel).expect("status").remotes.len(), 1);
    }

    #[test]
    fn set_origin_refuses_secrets_transports_and_option_shapes_without_changing_anything() {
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
            let error = repo.set_origin(url, &cancel).expect_err(url);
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
    fn set_origin_accepts_a_local_path_with_spaces_and_cjk() {
        let parent = tempfile::tempdir().expect("temp dir");
        let dir = folder(parent.path(), "本地 仓库");
        let cancel = CancelToken::new();
        let repo = Repo::init(&dir, &cancel).expect("init");
        let remote = parent.path().join("远端 bare 🙂.git");
        let text = remote.to_str().expect("UTF-8 path");
        repo.set_origin(text, &cancel).expect("local path");
        assert_eq!(origin_url(&repo, &cancel).as_deref(), Some(text));
    }
}
