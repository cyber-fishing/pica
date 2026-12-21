use super::*;

#[test]
fn diff_output_is_split_by_status_and_the_manifest_is_not_counted() {
    let raw =
        b"A\0docs/a.html\0M\0docs/b c.html\0D\0docs/old.html\0M\0docs/.pica-published\0T\0docs/t\0";
    let changes = parse_changes(raw, Some("docs")).expect("parse");
    assert_eq!(changes.added, ["a.html"]);
    assert_eq!(changes.modified, ["b c.html", "t"]);
    assert_eq!(changes.removed, ["old.html"]);
    assert!(parse_changes(b"A\0", None).is_err());
}

#[test]
fn the_message_depends_only_on_the_tree_and_the_counts() {
    let changes = Changes {
        added: vec!["a".into(); 2],
        ..Changes::default()
    };
    assert_eq!(
        message_for("0123456789abcdef", &changes),
        "Publish site 0123456789ab (+2 ~0 -0)"
    );
}

#[test]
fn the_clone_folder_is_stable_per_remote_and_branch() {
    let a = clone_name("/r.git", "gh-pages");
    assert_eq!(a, clone_name("/r.git", "gh-pages"));
    assert_ne!(a, clone_name("/r.git", "main"));
    assert_ne!(a, clone_name("/s.git", "gh-pages"));
    assert!(!a.contains('/'));
}
