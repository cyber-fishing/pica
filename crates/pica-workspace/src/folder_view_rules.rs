//! Git-style visibility for the folder browser. Its scope is a view.

use std::fs::File;
use std::io::{ErrorKind, Read as _};
use std::path::Path;

use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::{WorkspaceError, WorkspacePath, sandbox};

const RULE_FILE: &str = ".picaignore";
const MAX_RULE_BYTES: u64 = 64 * 1024;
const DEFAULT_RULES: [&str; 2] = [".gitignore", RULE_FILE];

/// A compiled snapshot shared by directory rows and their previews.
pub struct FolderViewRules {
    matcher: Gitignore,
    warning: Option<String>,
}

impl FolderViewRules {
    pub(crate) fn read(root: &Path) -> Self {
        let mut builder = defaults(root);
        let warning = match read_patterns(root) {
            Ok(Some(text)) => {
                let mut warning = None;
                let patterns = text.strip_prefix('\u{feff}').unwrap_or(&text);
                for (index, pattern) in patterns.lines().enumerate() {
                    if let Err(error) = builder.add_line(Some(RULE_FILE.into()), pattern)
                        && warning.is_none()
                    {
                        warning = Some(format!("{}: {error}", index + 1));
                    }
                }
                warning
            }
            Ok(None) => None,
            Err(error) => Some(error),
        };
        match builder.build() {
            Ok(matcher) => Self { matcher, warning },
            Err(error) => Self {
                matcher: defaults(root)
                    .build()
                    .unwrap_or_else(|_| Gitignore::empty()),
                warning: warning.or_else(|| Some(error.to_string())),
            },
        }
    }

    /// Whether a workspace-relative entry is visible in the folder browser.
    #[must_use]
    pub fn admits(&self, path: &WorkspacePath, directory: bool) -> bool {
        !self
            .matcher
            .matched_path_or_any_parents(Path::new(path.as_str()), directory)
            .is_ignore()
    }

    /// The first malformed rule or read error, if any. Other valid rules
    /// can still be applied.
    #[must_use]
    pub fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }
}

fn defaults(root: &Path) -> GitignoreBuilder {
    let mut builder = GitignoreBuilder::new(root);
    for pattern in DEFAULT_RULES {
        let _ = builder.add_line(None, pattern);
    }
    builder
}

fn read_patterns(root: &Path) -> Result<Option<String>, String> {
    let path = WorkspacePath::from_normalized(RULE_FILE.to_owned());
    let real = match sandbox::check_real(root, &path, Path::new(RULE_FILE)) {
        Ok(real) => real,
        Err(WorkspaceError::NotFound { .. }) => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    match std::fs::metadata(&real) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Err(std::io::Error::from(ErrorKind::InvalidInput).to_string()),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    }
    let file = match File::open(&real) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let mut text = String::new();
    file.take(MAX_RULE_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|error| error.to_string())?;
    if text.len() as u64 > MAX_RULE_BYTES {
        return Err(std::io::Error::from(ErrorKind::FileTooLarge).to_string());
    }
    Ok(Some(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(name: &str) -> WorkspacePath {
        WorkspacePath::from_normalized(name.to_owned())
    }

    #[test]
    fn default_rules_globs_directory_roots_and_exceptions_share_one_matcher() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join(RULE_FILE),
            "# display rules\n/font-cache/\n*.tmp\n!保留.tmp\n/公开/*.pdf\n!/公开/索引.pdf\n",
        )
        .unwrap();
        let rules = FolderViewRules::read(&temp.path().canonicalize().unwrap());
        assert_eq!(rules.warning(), None);
        assert!(!rules.admits(&path(".gitignore"), false));
        assert!(!rules.admits(&path("笔记/.gitignore"), false));
        assert!(!rules.admits(&path(".picaignore"), false));
        assert!(!rules.admits(&path("font-cache"), true));
        assert!(!rules.admits(&path("font-cache/字形.bin"), false));
        assert!(rules.admits(&path("笔记/font-cache/字形.bin"), false));
        assert!(!rules.admits(&path("笔记/生成.tmp"), false));
        assert!(rules.admits(&path("笔记/保留.tmp"), false));
        assert!(!rules.admits(&path("公开/草稿.pdf"), false));
        assert!(rules.admits(&path("公开/索引.pdf"), false));
    }

    #[test]
    fn an_absent_rule_file_applies_the_defaults_without_a_warning() {
        let temp = tempfile::tempdir().unwrap();
        let rules = FolderViewRules::read(&temp.path().canonicalize().unwrap());
        assert_eq!(rules.warning(), None);
        assert!(!rules.admits(&path(".gitignore"), false));
        assert!(rules.admits(&path("笔记.md"), false));
    }

    #[test]
    fn oversized_rules_report_the_problem_and_keep_builtin_rules() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join(RULE_FILE),
            "#".repeat(usize::try_from(MAX_RULE_BYTES).unwrap() + 1),
        )
        .unwrap();
        let rules = FolderViewRules::read(&temp.path().canonicalize().unwrap());
        assert!(rules.warning().is_some());
        assert!(!rules.admits(&path(".gitignore"), false));
        assert!(rules.admits(&path("笔记.md"), false));
    }
}
