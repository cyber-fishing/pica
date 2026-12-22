use super::parse::{parse_merge_tree_conflicts, parse_porcelain_v2};
use super::*;

#[test]
fn validators_reject_unsafe_inputs() {
    for bad_remote in ["", "-o", "origin/sub", "a..b", "a b", "r\nx"] {
        assert!(validate_remote_name(bad_remote).is_err(), "{bad_remote:?}");
    }
    assert!(validate_remote_name("origin").is_ok());

    for bad_path in ["", "-f", "../escape", "a/../b", "/abs", "a\\b", "a\0b"] {
        assert!(validate_repo_path(bad_path).is_err(), "{bad_path:?}");
    }
    assert!(validate_repo_path("notes/中文 笔记.md").is_ok());

    for bad_sha in ["", "abc", "-1234", "zzzz", "deadbeef..1234"] {
        assert!(validate_commit_sha(bad_sha).is_err(), "{bad_sha:?}");
    }
    assert!(validate_commit_sha("0123456789abcdef").is_ok());
}

#[test]
fn porcelain_v2_parses_branch_headers_renames_untracked_and_conflicts() {
    let mut raw = Vec::new();
    for entry in [
        "# branch.oid 0123456789abcdef",
        "# branch.head main",
        "# branch.upstream origin/main",
        "# branch.ab +2 -1",
        "1 M. N... 100644 100644 100644 aaa bbb staged.md",
        "1 .M N... 100644 100644 100644 aaa bbb dir/my note.md",
        "2 R. N... 100644 100644 100644 aaa bbb R100 new.md",
        "old.md",
        "u UU N... 100644 100644 100644 100644 a b c conflict.md",
        "? untracked.md",
    ] {
        raw.extend_from_slice(entry.as_bytes());
        raw.push(0);
    }
    let status = parse_porcelain_v2(&raw).expect("parse");
    assert_eq!(status.branch.as_deref(), Some("main"));
    assert!(!status.detached_head);
    assert_eq!(status.upstream.as_deref(), Some("origin/main"));
    assert_eq!(status.ahead, 2);
    assert_eq!(status.behind, 1);
    assert!(status.has_conflicts);
    assert_eq!(status.files.len(), 5);
    assert_eq!(
        status.files[0],
        FileChange {
            path: "conflict.md".to_owned(),
            orig_path: None,
            staged: Some(FileChangeKind::Conflicted),
            unstaged: Some(FileChangeKind::Conflicted),
            conflicted: true,
        }
    );
    assert_eq!(status.files[1].path, "dir/my note.md");
    assert_eq!(status.files[1].unstaged, Some(FileChangeKind::Modified));
    assert_eq!(status.files[2].path, "new.md");
    assert_eq!(status.files[2].staged, Some(FileChangeKind::Renamed));
    assert_eq!(status.files[2].orig_path.as_deref(), Some("old.md"));
    assert_eq!(status.files[3].path, "staged.md");
    assert_eq!(status.files[3].staged, Some(FileChangeKind::Modified));
    assert_eq!(status.files[4].path, "untracked.md");
    assert_eq!(status.files[4].unstaged, Some(FileChangeKind::Untracked));
}

#[test]
fn merge_tree_parser_skips_tree_oid_and_deduplicates_paths() {
    let raw = b"0123456789abcdef0123456789abcdef01234567\0b.md\0a.md\0b.md\0\0";
    assert_eq!(parse_merge_tree_conflicts(raw), vec!["a.md", "b.md"]);
}
