//! A file's diff as text.

use std::path::Path;

use crate::cancel::CancelToken;
use crate::error::GitError;
use crate::repo::Repo;
use crate::run::Kind;

/// The most diff text kept; more is cut and flagged.
pub const DIFF_LIMIT: usize = 1024 * 1024;

/// Which comparison to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffSide {
    /// The work tree against the index.
    Unstaged,
    /// The index against HEAD.
    Staged,
}

/// A unified diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffText {
    /// The diff; empty when the file did not change.
    pub text: String,
    /// Whether the diff was cut at [`DIFF_LIMIT`].
    pub truncated: bool,
}

/// How to colour one diff line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffLine {
    /// `diff --git`, `index`, `---`, `+++`, mode lines.
    Header,
    /// `@@ ... @@`.
    Hunk,
    /// A line only the new side has.
    Added,
    /// A line only the old side has.
    Removed,
    /// Unchanged context.
    Context,
}

impl DiffLine {
    /// Classifies one line of unified diff text.
    #[must_use]
    pub fn of(line: &str) -> Self {
        const HEADERS: [&str; 10] = [
            "diff ",
            "index ",
            "--- ",
            "+++ ",
            "new file",
            "deleted file",
            "old mode",
            "new mode",
            "similarity",
            "rename ",
        ];
        if line.starts_with("@@") {
            Self::Hunk
        } else if HEADERS.iter().any(|header| line.starts_with(header)) {
            Self::Header
        } else if line.starts_with('+') {
            Self::Added
        } else if line.starts_with('-') {
            Self::Removed
        } else {
            Self::Context
        }
    }
}

impl Repo {
    /// The diff of `path` (relative to the workspace folder). Untracked files
    /// are shown as entirely added. External diff drivers and text
    /// conversion filters from the repository config are never run.
    ///
    /// # Errors
    ///
    /// [`GitError::PathOutsideWorkspace`] for a path that escapes the folder,
    /// and any [`GitError`] from running git.
    pub fn diff(
        &self,
        path: &Path,
        side: DiffSide,
        untracked: bool,
        cancel: &CancelToken,
    ) -> Result<DiffText, GitError> {
        Self::check_relative(path)?;
        self.ensure_safe_config(cancel)?;
        let mut args = vec!["diff", "--no-color", "--no-ext-diff", "--no-textconv"];
        match (side, untracked) {
            (_, true) => args.extend(["--no-index", "--", "/dev/null"]),
            (DiffSide::Staged, false) => args.extend(["--cached", "--"]),
            (DiffSide::Unstaged, false) => args.push("--"),
        }
        let mut call = self.call(Kind::Read, args).limit(DIFF_LIMIT);
        call.args.push(path.into());
        let output = self.config.run(&call, cancel)?;
        // `--no-index` exits 1 when the files differ.
        let ok = output.success() || (untracked && output.code == Some(1));
        if !ok {
            return Err(GitError::from_failure("diff", output.code, &output.stderr));
        }
        Ok(DiffText {
            text: output.text(),
            truncated: output.truncated,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_classified() {
        assert_eq!(DiffLine::of("diff --git a/x b/x"), DiffLine::Header);
        assert_eq!(DiffLine::of("--- a/x"), DiffLine::Header);
        assert_eq!(DiffLine::of("+++ b/x"), DiffLine::Header);
        assert_eq!(DiffLine::of("@@ -1 +1 @@"), DiffLine::Hunk);
        assert_eq!(DiffLine::of("+新增 🙂"), DiffLine::Added);
        assert_eq!(DiffLine::of("-旧"), DiffLine::Removed);
        assert_eq!(DiffLine::of(" 上下文"), DiffLine::Context);
        assert_eq!(DiffLine::of(""), DiffLine::Context);
    }
}
