//! Documents kept off the site: `.pica-site.toml`, `publish: false` and
//! `draft: true`. Driven by the same fake environment as the other site tests.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod site_support;

use pica_export::{
    CancelToken, ExportError, SiteIssue, SiteIssueKind, SiteJob, SiteReport, collect_visibility,
    visibility_digest,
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
fn a_hidden_root_index_falls_back_to_the_generated_home() {
    let notes = workspace(&[
        ("index.md", b"---\npublish: false\n---\n\n# Private home\n"),
        ("public.md", b"# Public note\n"),
    ]);
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    let job = hidden_job(&notes, &site);
    let plan = job.plan().unwrap();
    assert_eq!(plan.hidden, ["index.md"]);
    assert!(plan.generated.iter().any(|path| path == "index.html"));
    run(&job).unwrap();
    let home = std::fs::read_to_string(site.join("index.html")).unwrap();
    assert!(home.contains("Public note"));
    assert!(!home.contains("Private home"));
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

fn resource_notes(config: &str) -> tempfile::TempDir {
    workspace(&[
        (
            "入口.md",
            concat!(
                "# 入口\n\n[文件](<私人 文件夹/表 🙂.pdf>) ![图](<私人 文件夹/图.png>) ",
                "[根文件](a.pdf) <img src=\"私人 文件夹/图.png\">\n"
            )
            .as_bytes(),
        ),
        ("私人 文件夹/表 🙂.pdf", b"%PDF-1.4 secret"),
        ("私人 文件夹/图.png", PNG),
        ("a.pdf", b"%PDF-1.4 ROOTSECRET"),
        (".pica-site.toml", config.as_bytes()),
    ])
}

fn assets_of(notes: &tempfile::TempDir) -> (SiteReport, Vec<String>) {
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    let report = run(&hidden_job(notes, &site)).unwrap();
    let assets = report
        .files
        .iter()
        .filter(|file| file.path.starts_with("assets/"))
        .map(|file| file.path.clone())
        .collect();
    (report, assets)
}

#[test]
fn files_and_images_under_a_hidden_folder_are_never_copied() {
    for config in [
        "hidden = [\"私人 文件夹/\"]\n",
        "hidden = [\"私人 文件夹\"]\n",
    ] {
        let notes = resource_notes(config);
        let (report, assets) = assets_of(&notes);
        assert_eq!(
            assets.len(),
            3,
            "{config}: theme, site css and a.pdf only: {assets:?}"
        );
        let hidden_targets: Vec<&str> = report
            .issues
            .iter()
            .filter(|issue| issue.kind == SiteIssueKind::HiddenTarget)
            .map(|issue| issue.target.as_str())
            .collect();
        assert_eq!(
            hidden_targets,
            [
                "私人 文件夹/表 🙂.pdf",
                "私人 文件夹/图.png",
                "私人 文件夹/图.png"
            ],
            "{config}: {:?}",
            report.issues
        );
        assert!(
            report
                .issues
                .iter()
                .all(|issue| issue.kind != SiteIssueKind::BrokenLink),
            "{:?}",
            report.issues
        );
    }
}

#[test]
fn a_hidden_file_is_not_copied_even_though_the_tree_lists_it() {
    let notes = resource_notes("hidden = [\"a.pdf\"]\n");
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    let report = run(&hidden_job(&notes, &site)).unwrap();
    for file in report
        .files
        .iter()
        .filter(|f| f.path.starts_with("assets/"))
    {
        let bytes = std::fs::read(site.join(&file.path)).unwrap();
        assert!(
            !bytes.windows(4).any(|w| w == b"ROOT"),
            "a.pdf was copied as {}",
            file.path
        );
    }
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.kind == SiteIssueKind::HiddenTarget && issue.target == "a.pdf")
    );
}

#[test]
fn entries_that_match_nothing_are_listed_in_the_plan_preview_and_report() {
    let notes = workspace(&[
        ("a.md", b"# A\n"),
        ("私人/b.md", b"# B\n"),
        (
            ".pica-site.toml",
            "hidden = [\"a.md\", \"typo 🙂.md\", \"私人/\", \"私人/gone.md\"]\n".as_bytes(),
        ),
    ]);
    let out = tempfile::tempdir().unwrap();
    let job = hidden_job(&notes, &out.path().join("site"));
    let expected = ["typo 🙂.md", "私人/gone.md"].map(str::to_owned).to_vec();
    assert_eq!(job.plan().unwrap().unmatched, expected);
    let preview = job
        .preview(&Fake::default(), &runtime(), &CancelToken::new())
        .unwrap();
    assert_eq!(preview.unmatched, expected);
    assert_eq!(run(&job).unwrap().unmatched, expected);
}

#[test]
fn an_nfc_entry_hides_a_page_whose_file_name_is_nfd() {
    let nfd = "e\u{301}cole 🙂.md";
    let nfc = "\u{e9}cole 🙂.md";
    let notes = workspace(&[
        (nfd, b"# secret\n"),
        ("b.md", b"# B\n"),
        (
            ".pica-site.toml",
            format!("hidden = [{nfc:?}]\n").as_bytes(),
        ),
    ]);
    let out = tempfile::tempdir().unwrap();
    let job = hidden_job(&notes, &out.path().join("site"));
    let plan = job.plan().unwrap();
    assert_eq!(plan.pages.len(), 1);
    assert_eq!(plan.hidden.len(), 1);
    assert!(plan.unmatched.is_empty(), "{:?}", plan.unmatched);
}

#[test]
fn unclear_front_matter_hides_the_page_and_is_reported() {
    let notes = workspace(&[
        ("好.md", b"# ok\n"),
        ("不清.md", b"---\npublish: maybe\n---\n# x\n"),
        ("坏.md", b"---\ndraft: [\n---\n# y\n"),
        ("大写.md", b"---\nPublish: No\n---\n# z\n"),
    ]);
    let out = tempfile::tempdir().unwrap();
    let mut job = hidden_job(&notes, &out.path().join("site"));
    job.strict = true;
    let plan = job.plan().unwrap();
    assert_eq!(plan.pages.len(), 1);
    assert_eq!(plan.hidden.len(), 3);
    assert_eq!(
        plan.unclear,
        ["不清.md", "坏.md"].map(str::to_owned).to_vec()
    );
    let report = run(&job).unwrap();
    let unclear: Vec<&str> = report
        .issues
        .iter()
        .filter(|issue| issue.kind == SiteIssueKind::UnclearVisibility)
        .map(|issue| issue.page.as_str())
        .collect();
    assert_eq!(unclear, ["不清.md", "坏.md"]);
    assert_eq!(report.hidden, 3);
    let preview = job
        .preview(&Fake::default(), &runtime(), &CancelToken::new())
        .unwrap();
    assert_eq!(
        preview
            .issues
            .iter()
            .filter(|issue| issue.kind == SiteIssueKind::UnclearVisibility)
            .count(),
        2
    );
}

#[test]
fn the_digest_changes_when_the_list_or_a_front_matter_flag_changes() {
    let notes = workspace(&[("a.md", b"# A\n"), ("b.md", b"# B\n")]);
    let session = WorkspaceSession::open(notes.path(), WorkspaceConfig::default()).unwrap();
    let first = visibility_digest(&session).unwrap();
    assert_eq!(first, visibility_digest(&session).unwrap());
    std::fs::write(
        notes.path().join(".pica-site.toml"),
        "hidden = [\"a.md\"]\n",
    )
    .unwrap();
    let listed = visibility_digest(&session).unwrap();
    assert_ne!(first, listed);
    std::fs::write(notes.path().join("b.md"), "---\ndraft: true\n---\n# B\n").unwrap();
    assert_ne!(listed, visibility_digest(&session).unwrap());
    std::fs::write(notes.path().join(".pica-site.toml"), "hidden = [").unwrap();
    assert!(visibility_digest(&session).is_err());
}
