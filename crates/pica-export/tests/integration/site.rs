//! The static site export, driven by a fake environment that writes the AST
//! JSON where Pandoc would write the HTML: no test here needs a real Pandoc.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use crate::site_support::{Fake, article_urls, find_div, job, run, runtime, urls, workspace};
use pica_export::{
    AstOptions, CancelToken, ExportError, SiteBuildProgress, SiteIssueKind, SiteProgress,
    collect_pages, to_pandoc,
};
use pica_markdown::DialectFlags;
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use serde_json::Value;

fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, Vec<u8>)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            if entry.file_type().unwrap().is_dir() {
                walk(&entry.path(), &format!("{name}/"), out);
            } else {
                out.push((name, std::fs::read(entry.path()).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, "", &mut out);
    out.sort();
    out
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot really";

#[test]
fn site_page_collection_uses_the_workspace_dialect() {
    let notes = workspace(&[("cjk.md", "这是**内容（括号）**后面\n".as_bytes())]);
    let session = WorkspaceSession::open(notes.path(), WorkspaceConfig::default()).unwrap();
    let pages = collect_pages(&session).unwrap();
    assert_eq!(pages.len(), 1);
    assert!(pages[0].tree.dialect().cjk_friendly_emphasis);
    let json = to_pandoc(&pages[0].tree, &pages[0].source, &AstOptions::default()).to_json();
    assert!(json.contains("\"Strong\""), "{json}");

    let mut dialect = DialectFlags::pica();
    dialect.cjk_friendly_emphasis = false;
    let session = WorkspaceSession::open(
        notes.path(),
        WorkspaceConfig {
            dialect,
            ..WorkspaceConfig::default()
        },
    )
    .unwrap();
    let pages = collect_pages(&session).unwrap();
    assert_eq!(pages.len(), 1);
    assert!(!pages[0].tree.dialect().cjk_friendly_emphasis);
    let json = to_pandoc(&pages[0].tree, &pages[0].source, &AstOptions::default()).to_json();
    assert!(!json.contains("\"Strong\""), "{json}");
}

#[test]
fn a_multi_folder_workspace_becomes_a_linked_site() {
    let notes = workspace(&[
        (
            "首页.md",
            "# 首页\r\n\r\n[周报](笔记/周报%20🙂.md#第二节) 和 [回来](笔记/周报%20🙂.md)\r\n"
                .as_bytes(),
        ),
        (
            "笔记/周报 🙂.md",
            "# 周报\n\n## 第二节\n\n[上级](../首页.md) [同级](<x y.md>) ![图](../图片/a.png)\n"
                .as_bytes(),
        ),
        ("笔记/x y.md", b"---\ntitle: Titled\n---\n\nbody\n"),
        ("图片/a.png", PNG),
    ]);
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    let report = run(&job(notes.path(), &site)).unwrap();

    assert!(report.issues.is_empty(), "{:?}", report.issues);
    let paths: Vec<&str> = report.files.iter().map(|f| f.path.as_str()).collect();
    for expected in [
        ".nojekyll",
        ".pica-site",
        "404.html",
        "index.html",
        "site.json",
        "笔记/index.html",
        "首页.html",
        "笔记/x y.html",
        "笔记/周报 🙂.html",
    ] {
        assert!(paths.contains(&expected), "{expected} in {paths:?}");
    }
    assert!(!paths.contains(&"sitemap.xml"), "no base URL, no sitemap");
    assert!(
        !paths.contains(&"图片/index.html"),
        "a folder without pages has no page"
    );
    assert_eq!(report.pages, 3);
    assert_eq!(
        report.assets, 4,
        "the picture and the base, site and theme stylesheets"
    );

    let home = article_urls(&site, "首页.html");
    assert_eq!(
        home,
        [
            "%E7%AC%94%E8%AE%B0/%E5%91%A8%E6%8A%A5%20%F0%9F%99%82.html#第二节",
            "%E7%AC%94%E8%AE%B0/%E5%91%A8%E6%8A%A5%20%F0%9F%99%82.html"
        ]
    );
    let weekly = article_urls(&site, "笔记/周报 🙂.html");
    assert_eq!(weekly[0], "../%E9%A6%96%E9%A1%B5.html");
    assert_eq!(weekly[1], "x%20y.html");
    assert!(
        weekly[2].starts_with("../assets/pica-") && weekly[2].ends_with(".png"),
        "{weekly:?}"
    );
    let frame = urls(&site, "笔记/周报 🙂.html");
    assert!(
        frame.contains(&"../index.html".to_owned()),
        "the sidebar links home: {frame:?}"
    );
    assert!(
        frame.contains(&"index.html".to_owned()),
        "the crumbs link the folder: {frame:?}"
    );

    let index = urls(&site, "index.html");
    assert!(
        index.contains(&"%E7%AC%94%E8%AE%B0/index.html".to_owned()),
        "{index:?}"
    );
    assert!(
        index.contains(&"%E7%AC%94%E8%AE%B0/x%20y.html".to_owned()),
        "{index:?}"
    );
    let root = std::fs::read_to_string(site.join("index.html")).unwrap();
    assert!(root.contains("pica-card-folder") && root.contains("pica-card-note"));

    let folder = urls(&site, "笔记/index.html");
    assert!(folder.contains(&"x%20y.html".to_owned()), "{folder:?}");
    assert!(
        folder
            .iter()
            .any(|url| url.starts_with("../assets/pica-") && url.ends_with(".png")),
        "the weekly note's picture is its card's image: {folder:?}"
    );

    let titled: Value =
        serde_json::from_str(&std::fs::read_to_string(site.join("笔记/x y.html")).unwrap())
            .unwrap();
    let article = find_div(&titled, "pica-article").expect("an article");
    let heading = article.pointer("/c/1/0").expect("a first block");
    assert_eq!(
        heading["t"], "Header",
        "the front-matter title heads the article: {heading}"
    );
    assert_eq!(
        heading.pointer("/c/1/1/0"),
        Some(&Value::from("title")),
        "{heading}"
    );
    assert_eq!(
        heading.pointer("/c/2/0/c"),
        Some(&Value::from("Titled")),
        "{heading}"
    );
    assert!(
        titled["meta"].get("title").is_none(),
        "no Pandoc title block outside the frame"
    );

    let summary: Value =
        serde_json::from_str(&std::fs::read_to_string(site.join("site.json")).unwrap()).unwrap();
    assert_eq!(summary["generator"], "Pica");
    assert_eq!(summary["title"], "我的笔记");
    assert_eq!(summary["pages"], 3);
    assert_eq!(summary["folders"], 1);
    assert_eq!(summary["papers"][0]["title"], "首页");
}

#[test]
fn the_sub_path_base_url_gives_a_sitemap_and_a_rooted_404() {
    let notes = workspace(&[("a.md", b"# A\n"), ("b/c d.md", b"# C\n")]);
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    let mut job = job(notes.path(), &site);
    job.base_url = Some("https://user.github.io/repository".to_owned());
    run(&job).unwrap();

    let sitemap = std::fs::read_to_string(site.join("sitemap.xml")).unwrap();
    assert!(sitemap.contains("<loc>https://user.github.io/repository/b/c%20d.html</loc>"));
    let missing = urls(&site, "404.html");
    assert_eq!(missing, ["/repository/index.html"]);
    let nested = std::fs::read_to_string(site.join("b/c d.html")).unwrap();
    assert!(!nested.contains("/repository"), "pages stay relative");
}

#[test]
fn broken_links_and_anchors_are_reported_not_fatal() {
    let notes = workspace(&[
        (
            "a.md",
            b"[x](missing.md) [y](b.md#nope) [z](#absent) [w](b.md#real) [v](../../etc/passwd) \
              [u](https://example.org/x) [t](docs/readme.txt)\n\n# Top\n",
        ),
        ("b.md", b"# Real\n"),
        ("docs/readme.txt", b"hello"),
    ]);
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    let report = run(&job(notes.path(), &site)).unwrap();

    let found: Vec<(SiteIssueKind, &str)> = report
        .issues
        .iter()
        .map(|issue| (issue.kind, issue.target.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            (SiteIssueKind::BrokenLink, "missing.md"),
            (SiteIssueKind::MissingAnchor, "b.md#nope"),
            (SiteIssueKind::MissingAnchor, "#absent"),
            (SiteIssueKind::BrokenLink, "../../etc/passwd"),
        ]
    );
    let page = urls(&site, "a.html");
    assert!(page.contains(&"missing.md".to_owned()), "kept as written");
    assert!(page.contains(&"https://example.org/x".to_owned()));
    assert!(
        page.iter()
            .any(|url| url.starts_with("assets/pica-") && url.ends_with(".txt")),
        "a linked file is copied: {page:?}"
    );
}

#[test]
fn strict_mode_refuses_a_broken_site_and_leaves_nothing() {
    let notes = workspace(&[("a.md", b"[x](missing.md)\n")]);
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    let mut job = job(notes.path(), &site);
    job.strict = true;
    let error = run(&job).unwrap_err();
    assert!(
        matches!(error, ExportError::SiteBroken { count: 1, .. }),
        "{error}"
    );
    assert!(!site.exists());
    assert_eq!(snapshot(out.path()), [], "no staging folder is left behind");
}

#[test]
fn assets_outside_the_workspace_or_hidden_are_never_copied() {
    let outer = tempfile::tempdir().unwrap();
    std::fs::write(outer.path().join("secret.png"), PNG).unwrap();
    std::fs::write(outer.path().join("secret.txt"), b"secret").unwrap();
    let root = outer.path().join("notes");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(
        root.join("a.md"),
        "![x](../secret.png) ![y](.pica-cache/h.png) [z](../secret.txt) [h](.pica-cache/h.png) \
         ![ok](ok.png)\n",
    )
    .unwrap();
    std::fs::create_dir(root.join(".pica-cache")).unwrap();
    std::fs::write(root.join(".pica-cache/h.png"), PNG).unwrap();
    std::fs::write(root.join("ok.png"), PNG).unwrap();
    let site = outer.path().join("site");
    let report = run(&job(&root, &site)).unwrap();

    let targets: Vec<&str> = report.issues.iter().map(|i| i.target.as_str()).collect();
    assert!(targets.contains(&"../secret.png"), "{targets:?}");
    assert!(targets.contains(&"../secret.txt"), "{targets:?}");
    assert!(targets.contains(&".pica-cache/h.png"), "{targets:?}");
    for file in snapshot(&site) {
        assert_ne!(file.1, b"secret", "{} leaked", file.0);
    }
    let copied = report
        .files
        .iter()
        .filter(|file| file.path.starts_with("assets/") && file.path.ends_with(".png"))
        .count();
    assert_eq!(copied, 1, "only ok.png: {:?}", report.files);
}

#[test]
fn hidden_ignored_and_pica_files_are_not_pages() {
    let notes = workspace(&[
        ("keep.md", b"# Keep\n"),
        (".hidden.md", b"# Hidden\n"),
        (".pica-notes/x.md", b"# Pica\n"),
        ("drafts/d.md", b"# Draft\n"),
        (".gitignore", b"drafts/\n"),
    ]);
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    let report = run(&job(notes.path(), &site)).unwrap();
    let pages: Vec<&str> = report
        .files
        .iter()
        .map(|f| f.path.as_str())
        .filter(|p| p.ends_with(".html") && !matches!(*p, "index.html" | "404.html"))
        .collect();
    assert_eq!(pages, ["keep.html"]);
}

#[test]
fn two_runs_write_byte_identical_sites() {
    let notes = workspace(&[
        ("a.md", b"# A\n\n![i](i.png) [b](b/c.md)\n"),
        ("b/c.md", b"# C\n\n![i](../i.png)\n"),
        ("i.png", PNG),
    ]);
    let out = tempfile::tempdir().unwrap();
    let mut first = job(notes.path(), &out.path().join("one"));
    first.base_url = Some("https://example.org/".to_owned());
    let mut second = first.clone();
    second.output = out.path().join("two");
    run(&first).unwrap();
    run(&second).unwrap();
    assert_eq!(
        snapshot(&out.path().join("one")),
        snapshot(&out.path().join("two"))
    );
}

#[test]
fn plan_lists_what_run_writes() {
    let notes = workspace(&[
        ("a.md", b"# A\n"),
        ("a.markdown", b"# A2\n"),
        ("index.md", "# 首页🙂\r\n".as_bytes()),
        ("笔记/正文.md", "[首页](../index.md)".as_bytes()),
    ]);
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    let mut job = job(notes.path(), &site);
    job.base_url = Some("https://example.org/docs/".to_owned());
    let plan = job.plan().unwrap();
    let report = run(&job).unwrap();
    let planned: Vec<&str> = plan
        .pages
        .iter()
        .map(|page| page.output.as_str())
        .chain(plan.generated.iter().map(String::as_str))
        .collect();
    for path in planned {
        assert!(
            report.files.iter().any(|file| file.path == path),
            "{path} planned but not written"
        );
    }
    assert_eq!(plan.pages.len(), 4);
    let home = plan
        .pages
        .iter()
        .find(|page| page.source == "index.md")
        .unwrap();
    assert_eq!(home.output, "index.html");
    assert!(!plan.generated.iter().any(|path| path == "index.html"));
    assert!(!site.join("index-2.html").exists());
    let page = std::fs::read_to_string(site.join("index.html")).unwrap();
    assert!(page.contains("pica-article") && page.contains("首页🙂"));
    assert_eq!(article_urls(&site, "笔记/正文.html"), ["../index.html"]);
    let sitemap = std::fs::read_to_string(site.join("sitemap.xml")).unwrap();
    assert_eq!(
        sitemap
            .matches("<loc>https://example.org/docs/index.html</loc>")
            .count(),
        1
    );
}

#[test]
fn existing_notes_are_never_overwritten() {
    let notes = workspace(&[("a.md", b"# A\n")]);
    let foreign = workspace(&[("precious.txt", b"mine")]);
    let error = run(&job(notes.path(), foreign.path())).unwrap_err();
    assert!(matches!(error, ExportError::OutputExists { .. }), "{error}");
    assert_eq!(
        std::fs::read(foreign.path().join("precious.txt")).unwrap(),
        b"mine"
    );
    for target in [notes.path().to_path_buf(), notes.path().join("..")] {
        let error = run(&job(notes.path(), &target)).unwrap_err();
        assert!(matches!(error, ExportError::SiteOutput { .. }), "{error}");
    }
    assert_eq!(std::fs::read(notes.path().join("a.md")).unwrap(), b"# A\n");
}

#[test]
fn a_dedicated_folder_outside_the_workspace_is_replaced_on_re_export() {
    let notes = workspace(&[("a.md", b"# A\n"), ("b.md", b"# B\n")]);
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("_site");
    run(&job(notes.path(), &site)).unwrap();
    assert!(site.join("b.html").exists());
    std::fs::remove_file(notes.path().join("b.md")).unwrap();
    let report = run(&job(notes.path(), &site)).unwrap();
    assert!(!site.join("b.html").exists(), "stale pages are removed");
    assert!(report.files.iter().any(|f| f.path == "a.html"));
    assert_eq!(
        snapshot(out.path())
            .iter()
            .filter(|f| f.0.contains(".pica-export"))
            .count(),
        0
    );
}

#[test]
fn a_folder_inside_the_workspace_is_never_a_target() {
    let notes = workspace(&[("a.md", b"# A\n")]);
    let error = run(&job(notes.path(), &notes.path().join("_site"))).unwrap_err();
    assert!(matches!(error, ExportError::SiteOutput { .. }), "{error}");
    assert!(!notes.path().join("_site").exists());
}

#[test]
fn files_added_to_a_site_folder_are_refused_and_nothing_is_deleted() {
    let notes = workspace(&[("a.md", b"# A\n")]);
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("站点 🌐");
    run(&job(notes.path(), &site)).unwrap();
    std::fs::write(site.join("CNAME"), "example.org").unwrap();
    std::fs::create_dir(site.join("extra")).unwrap();
    std::fs::write(site.join("extra/netlify 配置.toml"), "x").unwrap();
    let before = snapshot(&site);
    let error = run(&job(notes.path(), &site)).unwrap_err();
    assert!(
        matches!(error, ExportError::SiteOutputModified { .. }),
        "{error}"
    );
    assert!(error.to_string().contains("CNAME"), "{error}");
    assert_eq!(snapshot(&site), before, "nothing was touched");
    assert_eq!(
        snapshot(out.path()).len(),
        before.len(),
        "no staging is left"
    );
}

#[test]
fn a_git_checkout_in_the_site_folder_is_refused() {
    let notes = workspace(&[("a.md", b"# A\n")]);
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    run(&job(notes.path(), &site)).unwrap();
    std::fs::create_dir(site.join(".git")).unwrap();
    std::fs::write(site.join(".git/HEAD"), "ref: refs/heads/main").unwrap();
    let error = run(&job(notes.path(), &site)).unwrap_err();
    assert!(
        matches!(error, ExportError::SiteOutputModified { .. }),
        "{error}"
    );
    assert!(site.join(".git/HEAD").exists());
}

#[test]
fn links_to_ignored_or_hidden_files_are_reported_not_copied() {
    let notes = workspace(&[
        (
            "a.md",
            "[s](<private/薪资 表.xlsx>) [d](drafts/日记.md) [ok](pub/ok.txt) [m](nowhere.pdf)\n"
                .as_bytes(),
        ),
        (".gitignore", b"private/\ndrafts/\n"),
        ("private/薪资 表.xlsx", b"salary"),
        ("drafts/日记.md", b"# diary\n"),
        ("pub/ok.txt", b"fine"),
    ]);
    std::fs::create_dir(notes.path().join(".git")).unwrap();
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    let report = run(&job(notes.path(), &site)).unwrap();
    let found: Vec<(SiteIssueKind, &str)> = report
        .issues
        .iter()
        .map(|issue| (issue.kind, issue.target.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            (SiteIssueKind::SkippedResource, "private/薪资 表.xlsx"),
            (SiteIssueKind::SkippedResource, "drafts/日记.md"),
            (SiteIssueKind::BrokenLink, "nowhere.pdf"),
        ]
    );
    for file in snapshot(&site) {
        assert_ne!(file.1, b"salary", "{} leaked", file.0);
    }
    assert!(!site.join("drafts").exists());
    assert_eq!(
        report
            .files
            .iter()
            .filter(|f| f.path.ends_with(".txt"))
            .count(),
        1
    );
}

#[test]
fn a_title_that_looks_like_yaml_stays_a_string() {
    let notes = workspace(&[
        ("a.md", b"# true\n"),
        ("b.md", "---\ntitle: \"1.0\"\n---\n\nbody\n".as_bytes()),
        ("c.md", "# \u{65e5}\u{8a18} null\n".as_bytes()),
        ("null.md", b"text\n"),
    ]);
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    run(&job(notes.path(), &site)).unwrap();
    let pagetitle = |page: &str| -> Value {
        let json: Value =
            serde_json::from_str(&std::fs::read_to_string(site.join(page)).unwrap()).unwrap();
        json["meta"]["pagetitle"].clone()
    };
    let string = |text: &str| serde_json::json!({"t": "MetaString", "c": text});
    assert_eq!(pagetitle("a.html"), string("true"));
    assert_eq!(pagetitle("b.html"), string("1.0"));
    assert_eq!(pagetitle("c.html"), string("日記 null"));
    assert_eq!(pagetitle("null.html"), string("null"));
}

#[test]
fn a_preview_reports_counts_and_problems_without_writing_or_running_pandoc() {
    let notes = workspace(&[
        ("a.md", "[x](missing.md) ![i](图 片.png)\n".as_bytes()),
        (
            "子/b.md",
            "![i](../图 片.png)\n\n```mermaid\nflowchart TD\n A --> B\n```\n".as_bytes(),
        ),
        ("图 片.png", PNG),
    ]);
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    let job = job(notes.path(), &site);
    let preview = job.preview(&CancelToken::new()).unwrap();
    assert_eq!(preview.pages, 2, "{preview:?}");
    assert_eq!(preview.issues.len(), 1);
    assert_eq!(preview.issues[0].kind, SiteIssueKind::BrokenLink);
    assert!(!preview.replaces_previous);
    assert!(!site.exists());
    assert_eq!(snapshot(out.path()), [], "no staging is left behind");

    let report = run(&job).unwrap();
    assert_eq!(
        (report.pages, report.assets),
        (preview.pages, preview.assets)
    );
    assert_eq!(report.issues, preview.issues);
    let paths: Vec<_> = report
        .files
        .iter()
        .filter(|file| file.path.starts_with("assets/"))
        .map(|file| file.path.clone())
        .collect();
    assert_eq!(preview.asset_paths, paths);
    let again = job.preview(&CancelToken::new()).unwrap();
    assert!(again.replaces_previous);
}

#[test]
fn a_preview_refuses_what_a_run_would_refuse_and_can_be_cancelled() {
    let notes = workspace(&[("a.md", b"# A\n")]);
    let foreign = workspace(&[("precious.txt", b"mine")]);
    let error = job(notes.path(), foreign.path())
        .preview(&CancelToken::new())
        .unwrap_err();
    assert!(matches!(error, ExportError::OutputExists { .. }), "{error}");
    let out = tempfile::tempdir().unwrap();
    let cancel = CancelToken::new();
    cancel.cancel();
    let error = job(notes.path(), &out.path().join("site"))
        .preview(&cancel)
        .unwrap_err();
    assert!(matches!(error, ExportError::Cancelled), "{error}");
}

#[test]
fn cancelling_midway_leaves_no_output_or_staging() {
    let notes = workspace(&[("a.md", b"# A\n"), ("b.md", b"# B\n"), ("c.md", b"# C\n")]);
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    let cancel = CancelToken::new();
    let environment = Fake::default();
    *environment.cancel_after.lock().unwrap() = Some((1, cancel.clone()));
    let error = job(notes.path(), &site)
        .run(&environment, &runtime(), &cancel, &mut |_| {})
        .unwrap_err();
    assert!(matches!(error, ExportError::Cancelled), "{error}");
    assert_eq!(snapshot(out.path()), []);
}

#[test]
fn a_bad_base_url_is_refused_before_anything_is_written() {
    let notes = workspace(&[("a.md", b"# A\n")]);
    let out = tempfile::tempdir().unwrap();
    let mut job = job(notes.path(), &out.path().join("site"));
    job.base_url = Some("not a url".to_owned());
    assert!(run(&job).is_err());
    assert_eq!(snapshot(out.path()), []);
}

#[test]
fn build_reports_actual_page_counts_before_finalizing() {
    use SiteBuildProgress::{Finishing, Preparing, Writing};

    let notes = workspace(&[("one.md", b"# One"), ("two.md", b"# Two")]);
    let output = tempfile::tempdir().unwrap();
    let site = job(notes.path(), &output.path().join("site"));
    let mut events = Vec::new();
    let report = site
        .run_with_progress(
            &Fake::default(),
            &runtime(),
            &CancelToken::new(),
            &mut |event| events.push(event),
        )
        .unwrap();
    assert_eq!(report.pages, 2);
    let pages = |done| SiteProgress { done, total: 2 };
    assert_eq!(
        events,
        [
            Preparing(pages(0)),
            Preparing(pages(1)),
            Preparing(pages(2)),
            Writing(pages(0)),
            Writing(pages(1)),
            Writing(pages(2)),
            Finishing,
        ]
    );
}

#[test]
fn warm_site_builds_convert_only_pages_with_new_html_inputs() {
    let notes = workspace(&[
        ("stable.md", b"# Stable\n\nThis page stays the same."),
        ("changed.md", b"# Changing\n\nSame excerpt.\n\nOld details."),
    ]);
    let output = tempfile::tempdir().unwrap();
    let cache = output.path().join("cache");
    let environment = Fake::default();
    let build = |name: &str| {
        let destination = output.path().join(name);
        job(notes.path(), &destination)
            .run_with_workspace_cache(
                &environment,
                &runtime(),
                &CancelToken::new(),
                &cache,
                &mut |_| {},
            )
            .unwrap();
        destination
    };
    let calls = || std::mem::take(&mut *environment.calls.lock().unwrap());
    let first = build("first");
    assert_eq!(calls().len(), 4, "two notes, a folder page and 404");
    let original = snapshot(&first);
    let workspace_cache = notes.path().join(".pica-cache/site-html");
    assert!(workspace_cache.join(".gitignore").is_file());
    assert_eq!(std::fs::read_dir(&workspace_cache).unwrap().count(), 5);
    assert!(!first.join(".pica-cache").exists());
    let stable = std::fs::read(first.join("stable.html")).unwrap();

    // The browser's private build owns its files independently of the cache.
    std::fs::write(first.join("stable.html"), b"edited local snapshot").unwrap();
    assert_eq!(snapshot(&build("unchanged")), original);
    assert!(calls().is_empty());

    std::fs::write(
        notes.path().join("changed.md"),
        "# Changing\n\nSame excerpt.\n\nNew details.",
    )
    .unwrap();
    let edited = build("edited");
    let converted = calls();
    assert_eq!(converted.len(), 1);
    assert!(converted[0].ends_with("changed.html"));
    assert_eq!(std::fs::read(edited.join("stable.html")).unwrap(), stable);
    assert_ne!(
        std::fs::read(edited.join("changed.html")).unwrap(),
        std::fs::read(first.join("changed.html")).unwrap()
    );

    std::fs::write(
        notes.path().join("changed.md"),
        "# Renamed\n\nSame excerpt.\n\nNew details.",
    )
    .unwrap();
    let renamed = build("renamed");
    assert!(
        calls().iter().any(|path| path.ends_with("stable.html")),
        "a changed title invalidates the other page's navigation"
    );
    let clean = output.path().join("uncached");
    run(&job(notes.path(), &clean)).unwrap();
    assert_eq!(snapshot(&renamed), snapshot(&clean));

    std::fs::write(
        notes.path().join(pica_workspace::SITE_CONFIG_FILE),
        "hidden = [\"changed.md\"]",
    )
    .unwrap();
    let hidden = build("hidden");
    assert!(!hidden.join("changed.html").exists());
    assert!(calls().iter().any(|path| path.ends_with("stable.html")));
    let clean_hidden = output.path().join("uncached-hidden");
    run(&job(notes.path(), &clean_hidden)).unwrap();
    assert_eq!(snapshot(&hidden), snapshot(&clean_hidden));
}

#[test]
fn workspace_cache_bytes_require_a_matching_local_receipt() {
    let notes = workspace(&[("a.md", b"# A")]);
    let output = tempfile::tempdir().unwrap();
    let first_home = output.path().join("first-cache");
    let new_home = output.path().join("new-cache");
    let cache = notes.path().join(".pica-cache/site-html");

    let fake = Fake::default();
    let build = |name: &str, home: &Path| {
        let path = output.path().join(name);
        job(notes.path(), &path)
            .run_with_workspace_cache(&fake, &runtime(), &CancelToken::new(), home, &mut |_| {})
            .unwrap();
        snapshot(&path)
    };
    let original = build("original", &first_home);
    let runs = || std::mem::take(&mut *fake.calls.lock().unwrap()).len();
    let total = runs();
    assert!(total > 0);
    assert_eq!(build("copied", &new_home), original);
    assert_eq!(
        runs(),
        total,
        "a fresh installation has no receipts for these files"
    );

    let artifact = std::fs::read_dir(&cache)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.extension()
                .is_some_and(|extension| extension == "html")
        })
        .unwrap();
    std::fs::write(&artifact, b"unverified HTML").unwrap();
    assert_eq!(build("recovered", &first_home), original);
    assert_eq!(runs(), 1, "only the damaged artifact is converted again");
    assert_eq!(build("warm", &first_home), original);
    assert_eq!(runs(), 0);
}

#[cfg(unix)]
#[test]
fn an_existing_workspace_cache_link_is_never_followed() {
    use std::os::unix::fs::symlink;

    let notes = workspace(&[("a.md", b"# A")]);
    let temp = tempfile::tempdir().unwrap();
    let external = temp.path().join("unrelated");
    std::fs::create_dir(&external).unwrap();
    std::fs::write(external.join("keep.txt"), b"kept").unwrap();
    let cache = notes.path().join(".pica-cache");
    symlink(&external, &cache).unwrap();
    let output = temp.path().join("site");
    let application = temp.path().join("application");
    job(notes.path(), &output)
        .run_with_workspace_cache(
            &Fake::default(),
            &runtime(),
            &CancelToken::new(),
            &application,
            &mut |_| {},
        )
        .unwrap();
    assert!(output.join("a.html").is_file());
    assert_eq!(std::fs::read_dir(&external).unwrap().count(), 1);
    assert_eq!(std::fs::read(external.join("keep.txt")).unwrap(), b"kept");
    assert!(cache.symlink_metadata().unwrap().is_symlink());
}

#[test]
fn a_trusted_cache_from_the_previous_version_can_seed_the_workspace_cache() {
    let notes = workspace(&[("a.md", b"# A")]);
    let output = tempfile::tempdir().unwrap();
    let application = output.path().join("application");
    let fake = Fake::default();
    let runtime = runtime();
    let cancel = CancelToken::new();
    let old_site = output.path().join("old");
    let new_site = output.path().join("new");
    job(notes.path(), &old_site)
        .run_cached(&fake, &runtime, &cancel, &application, &mut |_| {})
        .unwrap();
    fake.calls.lock().unwrap().clear();
    job(notes.path(), &new_site)
        .run_with_workspace_cache(&fake, &runtime, &cancel, &application, &mut |_| {})
        .unwrap();
    assert!(!application.join("new").exists());
    assert_eq!(snapshot(&new_site), snapshot(&old_site));
    assert!(fake.calls.lock().unwrap().is_empty());
    assert!(
        notes
            .path()
            .join(".pica-cache/site-html/.gitignore")
            .is_file()
    );
}

#[test]
fn a_disabled_or_unwritable_cache_still_produces_the_complete_site() {
    let notes = workspace(&[("index.md", b"# Home")]);
    let output = tempfile::tempdir().unwrap();
    let cache = output.path().join("cache");
    std::fs::write(&cache, b"a file occupies the cache directory").unwrap();
    let first = output.path().join("cached");
    let second = output.path().join("ordinary");
    job(notes.path(), &first)
        .run_cached(
            &Fake::default(),
            &runtime(),
            &CancelToken::new(),
            &cache,
            &mut |_| {},
        )
        .unwrap();
    run(&job(notes.path(), &second)).unwrap();
    assert_eq!(snapshot(&first), snapshot(&second));
}

#[test]
fn cached_article_tracks_changed_asset_bytes_without_a_markdown_edit() {
    let notes = workspace(&[
        ("index.md", b"# Home\n\n[Attachment](attachment.pdf)"),
        (
            "nested/note.md",
            b"# Note\n\n[Same attachment](../attachment.pdf)",
        ),
        ("attachment.pdf", b"%PDF-before"),
    ]);
    let output = tempfile::tempdir().unwrap();
    let cache = output.path().join("cache");
    let environment = Fake::default();
    let build = |name: &str| {
        let destination = output.path().join(name);
        job(notes.path(), &destination)
            .run_cached(
                &environment,
                &runtime(),
                &CancelToken::new(),
                &cache,
                &mut |_| {},
            )
            .unwrap();
        destination
    };

    let first = build("first");
    environment.calls.lock().unwrap().clear();
    std::fs::write(notes.path().join("attachment.pdf"), b"%PDF-edited").unwrap();
    let changed = build("changed");
    let calls = environment.calls.lock().unwrap();
    assert!(calls.iter().any(|path| path.ends_with("index.html")));
    assert!(calls.iter().any(|path| path.ends_with("nested/note.html")));
    assert_ne!(snapshot(&first), snapshot(&changed));
    let clean = output.path().join("clean");
    run(&job(notes.path(), &clean)).unwrap();
    assert_eq!(snapshot(&changed), snapshot(&clean));
}

#[test]
fn note_styles_end_the_linked_stylesheet_and_rename_it() {
    let base = include_str!("../../src/site/site.css");
    let notes = workspace(&[("子/笔记 🌱.md", "# 标题\r\n".as_bytes())]);
    let out = tempfile::tempdir().unwrap();
    let build = |name: &str, css: &str| {
        let mut job = job(notes.path(), &out.path().join(name));
        job.note_css = css.to_owned();
        let preview = job.preview(&CancelToken::new()).unwrap();
        let report = run(&job).unwrap();
        let written: Vec<_> = report
            .files
            .iter()
            .filter(|file| file.path.starts_with("assets/"))
            .map(|file| file.path.clone())
            .collect();
        assert_eq!(preview.asset_paths, written);
        let sheets: Vec<_> = written
            .iter()
            .filter_map(|path| {
                let text = std::fs::read_to_string(job.output.join(path)).unwrap();
                text.starts_with(base).then(|| (path.clone(), text))
            })
            .collect();
        assert_eq!(sheets.len(), 1, "one site stylesheet: {written:?}");
        (sheets[0].clone(), report.assets)
    };
    let ((plain_name, plain), plain_assets) = build("plain", "");
    let ((red_name, red), red_assets) = build("red", "h1 { color: #c00; }");
    let ((blue_name, _), _) = build("blue", "h1 { color: #00c; }");
    assert_eq!(plain, base);
    assert_eq!(red, format!("{base}\nh1 {{ color: #c00; }}"));
    assert_ne!(plain_name, red_name);
    assert_ne!(red_name, blue_name);
    assert_eq!(plain_assets, red_assets);
}
