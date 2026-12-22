use std::time::SystemTime;

use secrecy::SecretString;

use super::*;
use crate::session::TokenSet;
use crate::testing::{ACCESS, Canned, REFRESH, Server};
use crate::user::User;

fn session() -> Session {
    Session::new(
        User {
            id: 42,
            login: "octo-cat".to_owned(),
            name: None,
        },
        TokenSet {
            access: SecretString::from(ACCESS.to_owned()),
            refresh: Some(SecretString::from(REFRESH.to_owned())),
            expires_in: None,
            refresh_expires_in: None,
        },
        SystemTime::now(),
    )
}

#[test]
fn base64_round_trips_rfc4648_vectors_and_handles_newlines() {
    let vectors: &[(&[u8], &str)] = &[
        (b"", ""),
        (b"f", "Zg=="),
        (b"fo", "Zm8="),
        (b"foo", "Zm9v"),
        (b"foob", "Zm9vYg=="),
        (b"fooba", "Zm9vYmE="),
        (b"foobar", "Zm9vYmFy"),
        ("你好 Pica 🙂".as_bytes(), "5L2g5aW9IFBpY2Eg8J+Zgg=="),
    ];
    for (raw, encoded) in vectors {
        assert_eq!(base64_encode(raw), *encoded);
        assert_eq!(base64_decode(encoded, 1024).unwrap(), *raw);
    }

    // Embedded `\n` and `\r\n` line wraps are ignored.
    let wrapped = "5L2g\n5aW9\r\nIFBp\nY2Eg8J+Zgg==\n";
    assert_eq!(
        base64_decode(wrapped, 1024).unwrap(),
        "你好 Pica 🙂".as_bytes()
    );

    // Invalid payloads are rejected.
    for bad in [
        "Zg=",      // truncated
        "Zg==Zg==", // trailing data after padding
        "Z=AA",     // misplaced padding
        "Zh==",     // non-zero unused bits
        "Zm9=",     // non-zero unused bits
        "Zm9!",     // invalid character
        "Zm 9v",    // space is not accepted
    ] {
        assert!(base64_decode(bad, 1024).is_err(), "{bad:?}");
    }

    // Size cap is enforced.
    assert!(base64_decode("Zm9vYmFy", 5).is_err());
    assert_eq!(base64_decode("Zm9vYmFy", 6).unwrap(), b"foobar");
}

#[test]
fn percent_encoding_handles_reserved_spaces_and_cjk() {
    assert_eq!(percent_encode_component("abc-123._~"), "abc-123._~");
    assert_eq!(
        percent_encode_component("feature/站点 #1?a=b"),
        "feature%2F%E7%AB%99%E7%82%B9%20%231%3Fa%3Db"
    );
    assert_eq!(
        percent_encode_path("docs/我的 笔记.md"),
        "docs/%E6%88%91%E7%9A%84%20%E7%AC%94%E8%AE%B0.md"
    );
}

#[test]
fn validation_rejects_traversal_and_control_characters() {
    for good in [
        "README.md",
        "docs/guide.md",
        ".github/workflows/ci.yml",
        "笔记/2026 周报.md",
        "a/b..c/d.txt",
    ] {
        assert!(valid_path(good), "{good:?}");
    }
    for bad in [
        "",
        "/",
        "/README.md",
        "docs/",
        "docs//a.md",
        ".",
        "..",
        "a/./b.md",
        "a/../b.md",
        r"a\b.md",
        "a\nb.md",
        "a\0b.md",
    ] {
        assert!(!valid_path(bad), "{bad:?}");
    }

    for good_ref in ["main", "feature/docs", "v1.0.0", "站点/页面"] {
        assert!(valid_ref(good_ref), "{good_ref:?}");
    }
    let too_long = "a".repeat(256);
    for bad_ref in ["", "-main", "a..b", "main\n", "main\0", too_long.as_str()] {
        assert!(!valid_ref(bad_ref), "{bad_ref:?}");
    }
}

#[test]
fn list_branches_reads_branch_summaries() {
    let server = Server::start(vec![Canned::json(
        200,
        r#"[
            {"name":"main","commit":{"sha":"aaa111"},"protected":true},
            {"name":"gh-pages","commit":{"sha":"bbb222"},"protected":false}
        ]"#,
    )])
    .expect("a loopback server");
    let branches = Client::new(server.endpoints())
        .list_branches(&mut session(), "octo-cat", "notes")
        .unwrap();
    assert_eq!(
        branches,
        vec![
            BranchSummary {
                name: "main".to_owned(),
                commit_sha: "aaa111".to_owned(),
                protected: true,
            },
            BranchSummary {
                name: "gh-pages".to_owned(),
                commit_sha: "bbb222".to_owned(),
                protected: false,
            },
        ]
    );
    let seen = server.seen();
    assert_eq!(seen[0].method, "GET");
    assert_eq!(seen[0].path, "/repos/octo-cat/notes/branches?per_page=100");
}

#[test]
fn list_branches_rejects_invalid_repo_before_request() {
    let server = Server::start(vec![]).expect("a loopback server");
    let err = Client::new(server.endpoints())
        .list_branches(&mut session(), "../bad", "notes")
        .unwrap_err();
    assert!(matches!(err, GitHubError::Protocol { .. }), "{err:?}");
    assert!(server.seen().is_empty());
}

#[test]
fn list_tree_filters_only_blobs_and_trees_and_encodes_ref() {
    let server = Server::start(vec![Canned::json(
        200,
        r#"{
            "sha": "tree-sha-1",
            "truncated": true,
            "tree": [
                {"path":"README.md","type":"blob","sha":"b1","size":42},
                {"path":"docs","type":"tree","sha":"t1"},
                {"path":"vendor/sub","type":"commit","sha":"c1"},
                {"path":"docs/笔记.md","type":"blob","sha":"b2","size":128}
            ]
        }"#,
    )])
    .expect("a loopback server");
    let tree = Client::new(server.endpoints())
        .list_tree(&mut session(), "octo-cat", "notes", "feature/站点")
        .unwrap();
    assert_eq!(tree.sha, "tree-sha-1");
    assert!(tree.truncated);
    assert_eq!(
        tree.entries,
        vec![
            TreeEntry {
                path: "README.md".to_owned(),
                kind: TreeEntryKind::Blob,
                sha: "b1".to_owned(),
                size: Some(42),
            },
            TreeEntry {
                path: "docs".to_owned(),
                kind: TreeEntryKind::Tree,
                sha: "t1".to_owned(),
                size: None,
            },
            TreeEntry {
                path: "docs/笔记.md".to_owned(),
                kind: TreeEntryKind::Blob,
                sha: "b2".to_owned(),
                size: Some(128),
            },
        ]
    );
    let seen = server.seen();
    assert_eq!(seen[0].method, "GET");
    assert_eq!(
        seen[0].path,
        "/repos/octo-cat/notes/git/trees/feature%2F%E7%AB%99%E7%82%B9?recursive=1"
    );
}

#[test]
fn list_tree_rejects_traversal_path_in_server_response() {
    let server = Server::start(vec![Canned::json(
        200,
        r#"{
            "sha": "tree-sha-1",
            "truncated": false,
            "tree": [
                {"path":"../escape.md","type":"blob","sha":"b1","size":1}
            ]
        }"#,
    )])
    .expect("a loopback server");
    let err = Client::new(server.endpoints())
        .list_tree(&mut session(), "octo-cat", "notes", "main")
        .unwrap_err();
    assert!(matches!(err, GitHubError::Protocol { .. }), "{err:?}");
}

#[test]
fn get_file_content_decodes_base64_with_newlines_and_encodes_cjk_path_and_ref() {
    let payload = "# 周报 🙂\nhello world\n";
    let encoded = base64_encode(payload.as_bytes());
    let wrapped = format!("{}\n{}\r\n", &encoded[..8], &encoded[8..]);
    let response = serde_json::json!({
        "type": "file",
        "encoding": "base64",
        "path": "docs/我的 笔记.md",
        "sha": "blob-sha-9",
        "size": payload.len(),
        "content": wrapped
    })
    .to_string();
    let server = Server::start(vec![Canned::json(200, &response)]).expect("a loopback server");
    let file = Client::new(server.endpoints())
        .get_file_content(
            &mut session(),
            "octo-cat",
            "notes",
            "docs/我的 笔记.md",
            Some("feature/周报"),
        )
        .unwrap();
    assert_eq!(file.path, "docs/我的 笔记.md");
    assert_eq!(file.sha, "blob-sha-9");
    assert_eq!(file.size, payload.len() as u64);
    assert_eq!(file.text(), Some(payload));
    let seen = server.seen();
    assert_eq!(seen[0].method, "GET");
    assert_eq!(
        seen[0].path,
        "/repos/octo-cat/notes/contents/docs/%E6%88%91%E7%9A%84%20%E7%AC%94%E8%AE%B0.md?ref=feature%2F%E5%91%A8%E6%8A%A5"
    );
}

#[test]
fn get_file_content_handles_empty_file_and_binary_file() {
    let empty_resp =
        r#"{"type":"file","encoding":"base64","path":"empty.md","sha":"e0","size":0,"content":""}"#;
    let binary = [0xff_u8, 0xfe, 0x00, 0x01];
    let binary_resp = serde_json::json!({
        "type": "file",
        "encoding": "base64",
        "path": "img.bin",
        "sha": "b0",
        "size": binary.len(),
        "content": base64_encode(&binary)
    })
    .to_string();
    let server = Server::start(vec![
        Canned::json(200, empty_resp),
        Canned::json(200, &binary_resp),
    ])
    .expect("a loopback server");
    let client = Client::new(server.endpoints());
    let empty = client
        .get_file_content(&mut session(), "octo-cat", "notes", "empty.md", None)
        .unwrap();
    assert!(empty.bytes.is_empty());
    assert_eq!(empty.text(), Some(""));
    assert_eq!(
        server.seen()[0].path,
        "/repos/octo-cat/notes/contents/empty.md"
    );

    let bin = client
        .get_file_content(&mut session(), "octo-cat", "notes", "img.bin", None)
        .unwrap();
    assert_eq!(bin.bytes, binary);
    assert_eq!(bin.text(), None);
}

#[test]
fn get_file_content_rejects_oversized_none_encoding_and_invalid_paths() {
    let server = Server::start(vec![Canned::json(
        200,
        r#"{"type":"file","encoding":"none","path":"big.bin","sha":"s1","size":2000000,"content":""}"#,
    )])
    .expect("a loopback server");
    let client = Client::new(server.endpoints());
    let err = client
        .get_file_content(&mut session(), "octo-cat", "notes", "big.bin", None)
        .unwrap_err();
    assert!(matches!(err, GitHubError::Protocol { .. }), "{err:?}");

    for bad_path in ["../secret", "/abs.md", "dir/", r"a\b.md", ""] {
        let err = client
            .get_file_content(&mut session(), "octo-cat", "notes", bad_path, None)
            .unwrap_err();
        assert!(matches!(err, GitHubError::Protocol { .. }), "{bad_path:?}");
    }
    assert_eq!(server.seen().len(), 1, "invalid paths never send requests");
}

#[test]
fn upsert_file_creates_and_updates_with_sha() {
    let server = Server::start(vec![
        Canned::json(
            201,
            r#"{"content":{"path":"docs/hello 笔记.md","sha":"new-blob-1"},"commit":{"sha":"commit-1"}}"#,
        ),
        Canned::json(
            200,
            r#"{"content":{"path":"docs/hello 笔记.md","sha":"new-blob-2"},"commit":{"sha":"commit-2"}}"#,
        ),
    ])
    .expect("a loopback server");
    let client = Client::new(server.endpoints());

    let created = client
        .upsert_file(
            &mut session(),
            "octo-cat",
            "notes",
            "docs/hello 笔记.md",
            "main",
            "初稿".as_bytes(),
            "Create note",
            None,
        )
        .unwrap();
    assert_eq!(
        created,
        FileCommitResult {
            path: "docs/hello 笔记.md".to_owned(),
            content_sha: Some("new-blob-1".to_owned()),
            commit_sha: "commit-1".to_owned(),
        }
    );

    let updated = client
        .upsert_file(
            &mut session(),
            "octo-cat",
            "notes",
            "docs/hello 笔记.md",
            "main",
            "修订版".as_bytes(),
            "Update note",
            Some("new-blob-1"),
        )
        .unwrap();
    assert_eq!(
        updated,
        FileCommitResult {
            path: "docs/hello 笔记.md".to_owned(),
            content_sha: Some("new-blob-2".to_owned()),
            commit_sha: "commit-2".to_owned(),
        }
    );

    let seen = server.seen();
    assert_eq!(seen[0].method, "PUT");
    assert_eq!(
        seen[0].path,
        "/repos/octo-cat/notes/contents/docs/hello%20%E7%AC%94%E8%AE%B0.md"
    );
    assert_eq!(seen[0].header("content-type"), Some("application/json"));
    let body0: serde_json::Value = serde_json::from_str(&seen[0].body).unwrap();
    assert_eq!(body0["message"], "Create note");
    assert_eq!(body0["branch"], "main");
    assert_eq!(body0["content"], base64_encode("初稿".as_bytes()));
    assert!(body0.get("sha").is_none(), "{body0}");

    assert_eq!(seen[1].method, "PUT");
    let body1: serde_json::Value = serde_json::from_str(&seen[1].body).unwrap();
    assert_eq!(body1["message"], "Update note");
    assert_eq!(body1["branch"], "main");
    assert_eq!(body1["content"], base64_encode("修订版".as_bytes()));
    assert_eq!(body1["sha"], "new-blob-1");
}

#[test]
fn delete_file_sends_delete_json_body_and_returns_commit_sha() {
    let server = Server::start(vec![Canned::json(
        200,
        r#"{"content":null,"commit":{"sha":"del-commit-9"}}"#,
    )])
    .expect("a loopback server");
    let deleted = Client::new(server.endpoints())
        .delete_file(
            &mut session(),
            "octo-cat",
            "notes",
            "docs/old note.md",
            "main",
            "Remove old note",
            "old-blob-sha",
        )
        .unwrap();
    assert_eq!(
        deleted,
        FileCommitResult {
            path: "docs/old note.md".to_owned(),
            content_sha: None,
            commit_sha: "del-commit-9".to_owned(),
        }
    );

    let seen = server.seen();
    assert_eq!(seen[0].method, "DELETE");
    assert_eq!(
        seen[0].path,
        "/repos/octo-cat/notes/contents/docs/old%20note.md"
    );
    assert_eq!(seen[0].header("content-type"), Some("application/json"));
    let body: serde_json::Value = serde_json::from_str(&seen[0].body).unwrap();
    assert_eq!(body["message"], "Remove old note");
    assert_eq!(body["branch"], "main");
    assert_eq!(body["sha"], "old-blob-sha");
}

#[test]
fn upsert_and_delete_report_409_conflict_with_github_message() {
    let server = Server::start(vec![
        Canned::json(409, r#"{"message":"docs/a.md does not match stale-sha"}"#),
        Canned::json(409, r#"{"message":"docs/a.md does not match stale-sha"}"#),
    ])
    .expect("a loopback server");
    let client = Client::new(server.endpoints());

    let put_err = client
        .upsert_file(
            &mut session(),
            "octo-cat",
            "notes",
            "docs/a.md",
            "main",
            b"hi",
            "Update",
            Some("stale-sha"),
        )
        .unwrap_err();
    assert!(
        matches!(&put_err, GitHubError::Protocol { detail } if detail.contains("409") && detail.contains("does not match stale-sha")),
        "{put_err:?}"
    );
    assert!(!put_err.to_string().contains(ACCESS));

    let del_err = client
        .delete_file(
            &mut session(),
            "octo-cat",
            "notes",
            "docs/a.md",
            "main",
            "Delete",
            "stale-sha",
        )
        .unwrap_err();
    assert!(
        matches!(&del_err, GitHubError::Protocol { detail } if detail.contains("409") && detail.contains("does not match stale-sha")),
        "{del_err:?}"
    );
    assert!(!del_err.to_string().contains(ACCESS));
}

#[test]
fn upsert_and_delete_reject_invalid_inputs_before_any_request() {
    let server = Server::start(vec![]).expect("a loopback server");
    let client = Client::new(server.endpoints());

    assert!(matches!(
        client.upsert_file(
            &mut session(),
            "octo-cat",
            "notes",
            "../a.md",
            "main",
            b"x",
            "m",
            None
        ),
        Err(GitHubError::Protocol { .. })
    ));
    assert!(matches!(
        client.upsert_file(
            &mut session(),
            "octo-cat",
            "notes",
            "a.md",
            "-main",
            b"x",
            "m",
            None
        ),
        Err(GitHubError::Protocol { .. })
    ));
    assert!(matches!(
        client.upsert_file(
            &mut session(),
            "octo-cat",
            "notes",
            "a.md",
            "main",
            b"x",
            "",
            None
        ),
        Err(GitHubError::Protocol { .. })
    ));
    assert!(matches!(
        client.upsert_file(
            &mut session(),
            "octo-cat",
            "notes",
            "a.md",
            "main",
            b"x",
            "m",
            Some("")
        ),
        Err(GitHubError::Protocol { .. })
    ));
    assert!(matches!(
        client.delete_file(
            &mut session(),
            "octo-cat",
            "notes",
            "a/../b.md",
            "main",
            "m",
            "sha"
        ),
        Err(GitHubError::Protocol { .. })
    ));
    assert!(matches!(
        client.delete_file(&mut session(), "octo-cat", "notes", "a.md", "main", "m", ""),
        Err(GitHubError::Protocol { .. })
    ));
    assert!(server.seen().is_empty());
}
