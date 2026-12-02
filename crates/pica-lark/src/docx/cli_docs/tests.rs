use super::*;

#[test]
fn staged_paths_must_stay_inside_the_private_directory() {
    let directory = tempfile::tempdir().expect("dir");
    let source = directory.path().join("src.png");
    fs::write(&source, b"png").expect("source");
    for bad in ["../x.png", "/abs.png", "a/../../x.png"] {
        let media = StagedMedia {
            stage_path: bad.to_owned(),
            name: "src.png".to_owned(),
            source: source.clone(),
        };
        assert!(
            matches!(
                stage(directory.path(), &media),
                Err(LarkError::InvalidInput(_))
            ),
            "{bad}"
        );
    }
    let media = StagedMedia {
        stage_path: "media/0.png".to_owned(),
        name: "src.png".to_owned(),
        source: directory.path().to_path_buf(),
    };
    assert!(
        stage(directory.path(), &media).is_err(),
        "a directory is not uploadable"
    );
    let media = StagedMedia {
        stage_path: "media/0.png".to_owned(),
        name: "src.png".to_owned(),
        source,
    };
    stage(directory.path(), &media).expect("stage");
    assert_eq!(
        fs::read(directory.path().join("media/0.png")).expect("copy"),
        b"png"
    );
}

#[test]
fn sidecar_counts_skip_comment_tips_and_count_other_groups() {
    let map = serde_json::json!({
        "comments": {"c1": {"data": "<comment/>"}, "c2": {}, "tips": {"data": "truncated"}},
        "html5-block": {"html5_1": {"data": "<html/>"}},
        "sheet": {"s1": {}, "s2": {}},
        "tips": "top-level guidance"
    });
    assert_eq!(sidecar_counts(&map), (2, 3));
    assert_eq!(sidecar_counts(&serde_json::Value::Null), (0, 0));
}

#[test]
fn revisions_parse_numbers_and_strings_and_reject_junk() {
    assert_eq!(Revision::Number(12).parse().expect("n").as_str(), "12");
    assert_eq!(
        Revision::Text("7".to_owned()).parse().expect("s").as_str(),
        "7"
    );
    assert!(Revision::Text("x".to_owned()).parse().is_err());
}

#[test]
fn partial_or_foreign_writes_are_not_receipts() {
    let data = |result: Option<&str>, id: Option<&str>| WriteData {
        document: WriteBody {
            document_id: id.map(str::to_owned),
            revision_id: Revision::Number(3),
            url: None,
        },
        result: result.map(str::to_owned),
    };
    assert_eq!(
        receipt(data(Some("success"), Some("d1")), "d1")
            .expect("ok")
            .revision
            .as_str(),
        "3"
    );
    assert!(receipt(data(Some("partial_success"), None), "d1").is_err());
    assert!(receipt(data(None, Some("other")), "d1").is_err());
}
