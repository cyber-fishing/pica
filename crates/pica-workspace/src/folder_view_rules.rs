//! Git-style visibility for the folder browser. Its scope is a view.

use std::collections::HashSet;
use std::fs::File;
use std::io::{ErrorKind, Read as _};
use std::path::Path;

use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::{WorkspaceError, WorkspacePath, sandbox};

const RULE_FILE: &str = ".picaignore";
const GIT_RULE_FILE: &str = ".gitignore";
const MAX_RULE_BYTES: u64 = 64 * 1024;
const DEFAULT_RULES: [&str; 6] = [
    GIT_RULE_FILE,
    RULE_FILE,
    crate::WORKSPACE_CACHE_DIR,
    crate::MANAGED_MEDIA_DIR,
    crate::SIDECAR_META_DIR,
    crate::SIDECAR_COMMENTS_DIR,
];

/// A compiled snapshot shared by directory rows and their previews.
pub struct FolderViewRules {
    matcher: Gitignore,
    pub(crate) imported_gitignore: bool,
    pub(crate) show_gitignored: bool,
    warning: Option<String>,
}

impl FolderViewRules {
    pub(crate) fn read(root: &Path, show_gitignored: bool) -> Self {
        let (text, mut warning) = match read_patterns(root, RULE_FILE) {
            Ok(text) => (text.unwrap_or_default(), None),
            Err(error) => (String::new(), Some(format!("{RULE_FILE}: {error}"))),
        };
        let local: Vec<_> = rule_lines(&text).map(RuleLine::parse).collect();
        let imported = local
            .iter()
            .position(|rule| matches!(rule, RuleLine::Include(GIT_RULE_FILE)))
            .and_then(|index| match read_patterns(root, GIT_RULE_FILE) {
                Ok(Some(text)) => Some(text),
                result => {
                    let error = result.err().unwrap_or_else(|| "file not found".into());
                    warning = Some(format!(
                        "{RULE_FILE}:{}: {GIT_RULE_FILE}: {error}",
                        index + 1
                    ));
                    None
                }
            });
        let imported_patterns: HashSet<_> = rule_lines(imported.as_deref().unwrap_or_default())
            .map(pattern_text)
            .filter(|pattern| !pattern.is_empty() && !pattern.starts_with('#'))
            .collect();
        let disabled: HashSet<_> = local
            .iter()
            .filter_map(|rule| match rule {
                RuleLine::Disable(pattern) => Some(*pattern),
                _ => None,
            })
            .collect();

        let mut builder = GitignoreBuilder::new(root);
        if imported.is_none() {
            add_defaults(&mut builder);
        }
        let mut included = false;
        for (index, rule) in local.into_iter().enumerate() {
            let error = match rule {
                RuleLine::Include(GIT_RULE_FILE) if !included => {
                    included = true;
                    if let Some(text) = &imported
                        && !show_gitignored
                    {
                        for (index, pattern) in rule_lines(text).enumerate() {
                            if !disabled.contains(pattern_text(pattern))
                                && let Err(error) =
                                    builder.add_line(Some(GIT_RULE_FILE.into()), pattern)
                            {
                                warning.get_or_insert_with(|| {
                                    format!("{GIT_RULE_FILE}:{}: {error}", index + 1)
                                });
                            }
                        }
                    }
                    None
                }
                RuleLine::Include(GIT_RULE_FILE) => Some("duplicate @include .gitignore".into()),
                RuleLine::Include(_) => Some("expected @include .gitignore".into()),
                RuleLine::Disable(pattern) if imported_patterns.contains(pattern) => None,
                RuleLine::Disable(pattern) => {
                    Some(format!("@disable matches no imported rule: {pattern}"))
                }
                RuleLine::Pattern(pattern) => builder
                    .add_line(Some(RULE_FILE.into()), pattern)
                    .err()
                    .map(|error| error.to_string()),
            };
            if let Some(error) = error {
                warning.get_or_insert_with(|| format!("{RULE_FILE}:{}: {error}", index + 1));
            }
        }
        if imported.is_some() {
            add_defaults(&mut builder);
        }

        match builder.build() {
            Ok(matcher) => Self {
                matcher,
                imported_gitignore: imported.is_some(),
                show_gitignored,
                warning,
            },
            Err(error) => {
                let mut builder = GitignoreBuilder::new(root);
                add_defaults(&mut builder);
                Self {
                    matcher: builder.build().unwrap_or_else(|_| Gitignore::empty()),
                    imported_gitignore: false,
                    show_gitignored,
                    warning: warning.or_else(|| Some(error.to_string())),
                }
            }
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

enum RuleLine<'a> {
    Include(&'a str),
    Disable(&'a str),
    Pattern(&'a str),
}

impl<'a> RuleLine<'a> {
    fn parse(line: &'a str) -> Self {
        let trimmed = line.trim_start();
        let (name, arg) = trimmed.split_once([' ', '\t']).unwrap_or((trimmed, ""));
        match name {
            "@include" => Self::Include(arg.trim()),
            "@disable" => Self::Disable(pattern_text(arg)),
            _ => Self::Pattern(line),
        }
    }
}

fn rule_lines(text: &str) -> std::str::Lines<'_> {
    text.strip_prefix('\u{feff}').unwrap_or(text).lines()
}

fn pattern_text(line: &str) -> &str {
    // Match GitignoreBuilder's treatment of whitespace in a pattern.
    if line.ends_with("\\ ") {
        line
    } else {
        line.trim_end()
    }
}

fn add_defaults(builder: &mut GitignoreBuilder) {
    for pattern in DEFAULT_RULES {
        let _ = builder.add_line(None, pattern);
    }
}

fn read_patterns(root: &Path, filename: &str) -> Result<Option<String>, String> {
    let path = WorkspacePath::from_normalized(filename.to_owned());
    let real = match sandbox::check_real(root, &path, Path::new(filename)) {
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
        let rules = FolderViewRules::read(&temp.path().canonicalize().unwrap(), false);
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
        let rules = FolderViewRules::read(&temp.path().canonicalize().unwrap(), false);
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
        let rules = FolderViewRules::read(&temp.path().canonicalize().unwrap(), false);
        assert!(rules.warning().is_some());
        assert!(!rules.admits(&path(".gitignore"), false));
        assert!(rules.admits(&path("笔记.md"), false));
    }

    #[test]
    fn disabling_exact_imported_patterns_preserves_rule_order_and_local_patterns() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join(GIT_RULE_FILE),
            "\u{feff}*.pdf\r\n*.pdf  \r\n*.tmp\r\n!保留.tmp\r\n!.gitignore\r\n含空格\\ \r\n",
        )
        .unwrap();
        std::fs::write(
            temp.path().join(RULE_FILE),
            "!先写.tmp\r\n@disable *.pdf\r\n@include .gitignore\r\n@disable !保留.tmp\r\n\
             @disable 含空格\\ \r\n!后写.tmp\r\n/私有/*.pdf\r\n",
        )
        .unwrap();
        let rules = FolderViewRules::read(&temp.path().canonicalize().unwrap(), false);
        assert_eq!(rules.warning(), None);
        assert!(rules.imported_gitignore);
        assert!(rules.admits(&path("报告.pdf"), false));
        assert!(rules.admits(&path("含空格 "), false));
        assert!(!rules.admits(&path("私有/报告.pdf"), false));
        assert!(!rules.admits(&path("先写.tmp"), false));
        assert!(!rules.admits(&path("保留.tmp"), false));
        assert!(rules.admits(&path("后写.tmp"), false));
        assert!(!rules.admits(&path(".gitignore"), false));
    }

    #[test]
    fn missing_import_preserves_the_implicit_git_filter_and_local_rules() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(
            temp.path().join(RULE_FILE),
            "# display rules\n@include .gitignore\n*.tmp\n",
        )
        .unwrap();
        let rules = FolderViewRules::read(&temp.path().canonicalize().unwrap(), false);
        assert_eq!(
            rules.warning(),
            Some(".picaignore:2: .gitignore: file not found")
        );
        assert!(!rules.imported_gitignore);
        assert!(!rules.admits(&path("副本.tmp"), false));
    }

    #[test]
    fn unknown_disable_warns_without_disabling_a_similar_pattern() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join(GIT_RULE_FILE), "*.pdf\n").unwrap();
        std::fs::write(
            temp.path().join(RULE_FILE),
            "@include .gitignore\n@disable report.pdf\n",
        )
        .unwrap();
        let rules = FolderViewRules::read(&temp.path().canonicalize().unwrap(), false);
        assert_eq!(
            rules.warning(),
            Some(".picaignore:2: @disable matches no imported rule: report.pdf")
        );
        assert!(!rules.admits(&path("report.pdf"), false));
    }
}
