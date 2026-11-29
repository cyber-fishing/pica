//! Documents kept off the site: `.pica-site.toml`, `publish: false` and
//! `draft: true`. Driven by the same fake environment as the other site tests.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod site_support;

use pica_export::{
    CancelToken, ExportError, SiteIssue, SiteIssueKind, SiteJob, collect_visibility,
};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use site_support::{Fake, article_urls, job, run, runtime, urls, workspace};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot really";

fn notes() -> tempfile::TempDir {
    workspace(&[
        (
            "首页.md",
            "# 首页\n\n[草稿](<草稿 🙂.md#节>) [私人](<私人 文件夹/秘密文.md>) [正常](公开/正文.md)\n"
                .as_bytes(),
        ),
        ("公开/正文.md", "# 正文\n\n![图](../图/公开.png)\n".as_bytes()),
        ("草稿 🙂.md", "# 草稿\n\n## 节\n\n![图](图/私有.png)\n".as_bytes()),
        ("私人 文件夹/秘密文.md", "# 秘密\n".as_bytes()),
        ("私人 文件夹/深/更深.md", "# 更深\n".as_bytes()),
        (
            "笔记/不发布.md",
            "---\npublish: false\n---\n\n# 不发布\n".as_bytes(),
        ),
        (
            "笔记/草稿.md",
            "+++\ndraft = true\n+++\n\n# 草稿二\n".as_bytes(),
        ),
        ("笔记/发布.md", "---\npublish: true\n---\n\n# 发布\n".as_bytes()),
        ("图/公开.png", PNG),
        ("图/私有.png", PNG),
        (
            ".pica-site.toml",
            "hidden = [\"草稿 🙂.md\", \"私人 文件夹/\"]\n".as_bytes(),
        ),
    ])
}

fn hidden_job(notes: &tempfile::TempDir, output: &std::path::Path) -> SiteJob {
    let mut job = job(notes.path(), output);
    job.base_url = Some("https://example.org/repo/".to_owned());
    job
}

fn all_text(site: &std::path::Path) -> String {
    let mut text = String::new();
    for file in ["index.html", "sitemap.xml", "site.json", "公开/正文.html"] {
        text.push_str(&std::fs::read_to_string(site.join(file)).unwrap());
    }
    text
}

#[test]
fn hidden_pages_appear_in_no_output_and_their_resources_stay_behind() {
    let notes = notes();
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    let report = run(&hidden_job(&notes, &site)).unwrap();

    let paths: Vec<&str> = report.files.iter().map(|f| f.path.as_str()).collect();
    for gone in [
        "草稿 🙂.html",
        "私人 文件夹/秘密文.html",
        "私人 文件夹/index.html",
        "私人 文件夹/深/index.html",
        "笔记/不发布.html",
        "笔记/草稿.html",
    ] {
        assert!(!paths.contains(&gone), "{gone} in {paths:?}");
    }
    for kept in [
        "首页.html",
        "公开/正文.html",
        "笔记/发布.html",
        "笔记/index.html",
    ] {
        assert!(paths.contains(&kept), "{kept} in {paths:?}");
    }
    assert_eq!((report.pages, report.hidden), (3, 5));
    assert_eq!(
        report.assets, 3,
        "the public picture, the theme and the site stylesheet; not the draft's picture"
    );
    let text = all_text(&site);
    for secret in ["秘密文", "更深", "不发布", "草稿二", "%E8%8D%89%E7%A8%BF"] {
        assert!(!text.contains(secret), "{secret} leaked into {text}");
    }
    let sitemap = std::fs::read_to_string(site.join("sitemap.xml")).unwrap();
    assert!(
        sitemap.contains("repo/"),
        "visible pages stay in the sitemap"
    );
}

#[test]
fn links_to_hidden_pages_become_text_and_are_reported_not_broken() {
    let notes = notes();
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    let report = run(&hidden_job(&notes, &site)).unwrap();

    assert_eq!(
        article_urls(&site, "首页.html"),
        ["%E5%85%AC%E5%BC%80/%E6%AD%A3%E6%96%87.html"],
        "only the link to the published page is left"
    );
    let every = urls(&site, "首页.html").join(" ");
    assert!(
        !every.contains("%E7%A7%81") && !every.contains("%E8%8D%89"),
        "{every}"
    );
    let page = std::fs::read_to_string(site.join("首页.html")).unwrap();
    for text in ["草稿", "私人", "正常"] {
        assert!(page.contains(text), "the link text {text} stays");
    }
    let issue = |target: &str| SiteIssue {
        page: "首页.md".to_owned(),
        kind: SiteIssueKind::HiddenTarget,
        target: target.to_owned(),
    };
    assert_eq!(
        report.issues,
        [issue("草稿 🙂.md#节"), issue("私人 文件夹/秘密文.md")]
    );
}

#[test]
fn plan_and_preview_name_the_hidden_pages() {
    let notes = notes();
    let out = tempfile::tempdir().unwrap();
    let job = hidden_job(&notes, &out.path().join("site"));
    let expected = [
        "笔记/不发布.md",
        "笔记/草稿.md",
        "私人 文件夹/深/更深.md",
        "私人 文件夹/秘密文.md",
        "草稿 🙂.md",
    ]
    .map(str::to_owned);
    let mut sorted = expected.to_vec();
    sorted.sort();
    assert_eq!(job.plan().unwrap().hidden, sorted);
    assert_eq!(
        job.plan().unwrap().pages.len(),
        3,
        "hidden pages are not planned"
    );
    let preview = job
        .preview(&Fake::default(), &runtime(), &CancelToken::new())
        .unwrap();
    assert_eq!((preview.pages, preview.hidden.len()), (3, 5));
}

#[test]
fn a_corrupt_config_refuses_the_site_instead_of_publishing_everything() {
    let notes = workspace(&[("a.md", b"# A\n"), (".pica-site.toml", b"hidden = [")]);
    let session = WorkspaceSession::open(notes.path(), WorkspaceConfig::default()).unwrap();
    match collect_visibility(&session) {
        Err(ExportError::SiteConfig { path, reason }) => {
            assert_eq!(path.to_str(), Some(".pica-site.toml"));
            assert!(!reason.is_empty());
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_page_hidden_after_a_publish_is_missing_from_the_next_site() {
    let notes = workspace(&[("留.md", b"# Keep\n"), ("去.md", b"# Go\n")]);
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    let first = run(&hidden_job(&notes, &site)).unwrap();
    assert!(first.files.iter().any(|f| f.path == "去.html"));

    std::fs::write(
        notes.path().join(".pica-site.toml"),
        "hidden = [\"去.md\"]\n",
    )
    .unwrap();
    let second = run(&hidden_job(&notes, &site)).unwrap();
    assert!(!second.files.iter().any(|f| f.path == "去.html"));
    assert!(
        !site.join("去.html").exists(),
        "the old page is gone from disk"
    );
}

#[test]
fn strict_mode_does_not_count_a_link_to_an_unpublished_page_as_broken() {
    let notes = workspace(&[
        ("入口.md", "[草稿](<草稿 🙂.md>)\n".as_bytes()),
        ("草稿 🙂.md", b"---\ndraft: true\n---\n# d\n"),
    ]);
    let out = tempfile::tempdir().unwrap();
    let mut strict = hidden_job(&notes, &out.path().join("site"));
    strict.strict = true;
    let report = run(&strict).unwrap();
    assert_eq!(report.issues.len(), 1);
    assert_eq!(report.issues[0].kind, SiteIssueKind::HiddenTarget);
}
