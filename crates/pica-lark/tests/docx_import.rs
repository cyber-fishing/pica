//! Importing an online document through a fake CLI: text, media and limits.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use std::fs;

use common::{DirSink, NOTE_DIR, fake_with_document, import};
use pica_lark::CancelToken;
use pica_lark::docx::{DocSource, ImportRequest, MediaLimits, SkipReason, import_document};

#[test]
fn import_writes_normalized_text_front_matter_and_relative_media() {
    let fake = fake_with_document();
    let root = tempfile::tempdir().expect("root");
    let imported = import(&fake, root.path());
    assert_eq!(imported.title.as_deref(), Some("项目 进度 🙂"));
    assert_eq!(imported.document_id.as_str(), "doc1");
    assert_eq!(imported.revision.as_str(), "1");
    assert_eq!(imported.report.downloaded, 2);

    let text = &imported.text;
    assert!(
        text.starts_with(
            "---\ntitle: 项目 进度 🙂\n---\n\n**阶段目标**\n\n\\- 完成导入\n\\- 完成推送\n\n"
        ),
        "the title is front matter and exported escapes stay literal: {text}"
    );
    assert!(
        text.contains("…](../assets/feishu/doc1/img_tok1.png) <!-- feishu-alt: 这是一段"),
        "{text}"
    );
    assert!(
        text.contains(
            "<td><a href=\"../assets/feishu/doc1/演示 录屏 🙂.vid_tok1.mp4\">演示 录屏 🙂.mp4</a></td>"
        ),
        "media inside an HTML table stays HTML: {text}"
    );
    assert!(!text.contains("feishu.cn/file"), "{text}");

    let assets = root.path().join("assets/feishu/doc1");
    assert_eq!(fs::read(assets.join("img_tok1.png")).unwrap(), b"PNG..");
    assert_eq!(
        fs::read(assets.join("演示 录屏 🙂.vid_tok1.mp4")).unwrap(),
        b"VIDEO"
    );
    let log = fake.log();
    assert!(
        log.contains(
            "docs +fetch --doc https://tenant.feishu.cn/wiki/doc1 --doc-format markdown --as user"
        ),
        "{log}"
    );
    assert!(
        log.contains("docs +media-download --token=img_tok1 --output ./download --as user"),
        "{log}"
    );
}

#[test]
fn importing_again_reuses_stored_media() {
    let fake = fake_with_document();
    let root = tempfile::tempdir().expect("root");
    import(&fake, root.path());
    let again = import(&fake, root.path());
    assert_eq!((again.report.downloaded, again.report.reused), (0, 2));
    assert_eq!(
        fake.log().matches("+media-download").count(),
        2,
        "no second download"
    );
}

#[test]
fn unavailable_and_oversized_media_stay_remote_and_are_reported() {
    let fake = fake_with_document();
    fake.deny_media("img_tok1").expect("deny");
    let root = tempfile::tempdir().expect("root");
    let source = DocSource::parse("doc1").expect("source");
    let request = ImportRequest {
        source: &source,
        note_dir: NOTE_DIR,
        limits: MediaLimits {
            per_file: 4,
            total: 1024,
            files: 10,
        },
    };
    let imported = import_document(
        &mut fake.cli(),
        &mut DirSink(root.path().to_path_buf()),
        &request,
        &mut |_| {},
        &CancelToken::new(),
    )
    .expect("import");
    let reasons: Vec<_> = imported
        .report
        .skipped
        .iter()
        .map(|s| (s.token.as_str().to_owned(), s.reason))
        .collect();
    assert_eq!(
        reasons,
        [
            ("img_tok1".to_owned(), SkipReason::Unavailable),
            ("vid_tok1".to_owned(), SkipReason::TooLarge)
        ]
    );
    assert!(imported.text.contains("https://feishu.cn/file/img_tok1"));
    assert!(imported.text.contains("<figure view-type=\"Preview\">"));
    assert!(!root.path().join("assets").exists());
}

#[test]
fn cancelling_mid_import_stops_further_downloads() {
    let fake = fake_with_document();
    let root = tempfile::tempdir().expect("root");
    let cancel = CancelToken::new();
    let source = DocSource::parse("doc1").expect("source");
    let request = ImportRequest {
        source: &source,
        note_dir: "",
        limits: MediaLimits::default(),
    };
    let mut seen = 0;
    let result = import_document(
        &mut fake.cli(),
        &mut DirSink(root.path().to_path_buf()),
        &request,
        &mut |_| {
            seen += 1;
            cancel.cancel();
        },
        &cancel,
    );
    assert!(
        matches!(result, Err(pica_lark::LarkError::Cancelled)),
        "{result:?}"
    );
    assert_eq!(
        seen, 1,
        "progress is reported once, then the cancel is honoured"
    );
    assert_eq!(fake.log().matches("+media-download").count(), 1);
}

#[test]
fn a_missing_document_is_a_classified_error() {
    let fake = fake_with_document();
    let root = tempfile::tempdir().expect("root");
    let source = DocSource::parse("nosuchdoc").expect("source");
    let request = ImportRequest {
        source: &source,
        note_dir: "",
        limits: MediaLimits::default(),
    };
    let result = import_document(
        &mut fake.cli(),
        &mut DirSink(root.path().to_path_buf()),
        &request,
        &mut |_| {},
        &CancelToken::new(),
    );
    assert!(
        matches!(result, Err(pica_lark::LarkError::RemoteNotFound)),
        "{result:?}"
    );
}

#[test]
fn download_and_file_budgets_leave_the_rest_remote() {
    let fake = fake_with_document();
    let root = tempfile::tempdir().expect("root");
    let source = DocSource::parse("doc1").expect("source");
    let run = |limits| {
        let request = ImportRequest {
            source: &source,
            note_dir: "",
            limits,
        };
        import_document(
            &mut fake.cli(),
            &mut DirSink(root.path().join(format!("w{}", limits.files))),
            &request,
            &mut |_| {},
            &CancelToken::new(),
        )
        .expect("import")
    };
    let one_file = run(MediaLimits {
        per_file: 100,
        total: 100,
        files: 1,
    });
    assert_eq!(one_file.report.downloaded, 1);
    assert_eq!(one_file.report.skipped[0].reason, SkipReason::OverBudget);
    let small_total = run(MediaLimits {
        per_file: 100,
        total: 6,
        files: 2,
    });
    assert_eq!(
        small_total.report.skipped[0].reason,
        SkipReason::OverBudget,
        "5 + 5 bytes exceed 6"
    );
    let image_too_big = run(MediaLimits {
        per_file: 3,
        total: 100,
        files: 3,
    });
    assert_eq!(image_too_big.report.skipped[0].reason, SkipReason::TooLarge);
}

#[test]
fn a_failing_media_store_aborts_the_import() {
    struct Broken;
    impl pica_lark::docx::MediaSink for Broken {
        fn list(&self, _: &str) -> Result<Vec<String>, pica_lark::docx::SinkError> {
            Ok(Vec::new())
        }
        fn store(&mut self, _: &str, _: &str, _: &[u8]) -> Result<(), pica_lark::docx::SinkError> {
            Err("disk full".into())
        }
    }
    let fake = fake_with_document();
    let source = DocSource::parse("doc1").expect("source");
    let request = ImportRequest {
        source: &source,
        note_dir: "",
        limits: MediaLimits::default(),
    };
    let result = import_document(
        &mut fake.cli(),
        &mut Broken,
        &request,
        &mut |_| {},
        &CancelToken::new(),
    );
    assert!(
        matches!(result, Err(pica_lark::LarkError::MediaStore(_))),
        "{result:?}"
    );
}
