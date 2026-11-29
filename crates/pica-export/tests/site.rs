//! The static site export, driven by a fake environment that writes the AST
//! JSON where Pandoc would write the HTML: no test here needs a real Pandoc.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use pica_export::{
    CancelToken, ExportEnvironment, ExportError, ExportRequest, ExportTheme, ReadyRuntime,
    RuntimeStatus, SiteIssueKind, SiteJob, SiteReport, collect_listed_files, collect_pages,
};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use serde_json::Value;

/// Writes the AST JSON of a page to its output and counts the calls.
#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<PathBuf>>,
    cancel_after: Mutex<Option<(usize, CancelToken)>>,
}

impl ExportEnvironment for Fake {
    fn status(&self) -> RuntimeStatus {
        RuntimeStatus::Ready(runtime())
    }

    fn recheck(&self) -> RuntimeStatus {
        self.status()
    }

    fn run(&self, _: &ReadyRuntime, request: &ExportRequest<'_>) -> Result<(), ExportError> {
        assert!(request.standalone, "site pages are complete documents");
        assert!(!request.embed_resources, "a site links, never embeds");
        let mut calls = self.calls.lock().unwrap();
        calls.push(request.output.to_path_buf());
        if let Some((limit, token)) = self.cancel_after.lock().unwrap().as_ref()
            && calls.len() >= *limit
        {
            token.cancel();
        }
        std::fs::write(request.output, request.document.to_json()).unwrap();
        Ok(())
    }
}

fn runtime() -> ReadyRuntime {
    ReadyRuntime::for_tests("/opt/export-runtime")
}

fn workspace(files: &[(&str, &[u8])]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, content) in files {
        let full = dir.path().join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, content).unwrap();
    }
    dir
}

fn job(root: &Path, output: &Path) -> SiteJob {
    let session = WorkspaceSession::open(root, WorkspaceConfig::default()).unwrap();
    SiteJob {
        root: session.root().to_path_buf(),
        pages: collect_pages(&session).unwrap(),
        listed_files: collect_listed_files(&session).unwrap(),
        output: output.to_path_buf(),
        title: "我的笔记".to_owned(),
        theme: ExportTheme::Light,
        base_url: None,
        nojekyll: true,
        strict: false,
        timeout: Duration::from_secs(60),
    }
}

fn run(job: &SiteJob) -> Result<SiteReport, ExportError> {
    job.run(
        &Fake::default(),
        &runtime(),
        &CancelToken::new(),
        &mut |_| {},
    )
}

/// The `Link` and `Image` URLs inside the article of a written page (the
/// page's own content, without the sidebar, breadcrumbs and pager).
fn article_urls(output: &Path, page: &str) -> Vec<String> {
    let json: Value =
        serde_json::from_str(&std::fs::read_to_string(output.join(page)).unwrap()).unwrap();
    let article = find_div(&json, "pica-article").expect("an article");
    let mut out = Vec::new();
    collect_urls(article, &mut out);
    out
}

fn find_div<'a>(value: &'a Value, class: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => {
            let classes = map
                .get("c")
                .and_then(|c| c.pointer("/0/1"))
                .and_then(Value::as_array);
            if map.get("t").and_then(Value::as_str) == Some("Div")
                && classes.is_some_and(|all| all.iter().any(|c| c.as_str() == Some(class)))
            {
                return Some(value);
            }
            map.values().find_map(|child| find_div(child, class))
        }
        Value::Array(items) => items.iter().find_map(|child| find_div(child, class)),
        _ => None,
    }
}

fn collect_urls(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if matches!(map.get("t").and_then(Value::as_str), Some("Link" | "Image"))
                && let Some(url) = map.get("c").and_then(|c| c.pointer("/2/0"))
            {
                out.extend(url.as_str().map(str::to_owned));
            }
            map.values().for_each(|child| collect_urls(child, out));
        }
        Value::Array(items) => items.iter().for_each(|child| collect_urls(child, out)),
        _ => {}
    }
}

/// Every `Link` and `Image` URL of a written page, in document order.
fn urls(output: &Path, page: &str) -> Vec<String> {
    fn walk(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                if matches!(map.get("t").and_then(Value::as_str), Some("Link" | "Image"))
                    && let Some(url) = map.get("c").and_then(|c| c.pointer("/2/0"))
                {
                    out.extend(url.as_str().map(str::to_owned));
                }
                map.values().for_each(|child| walk(child, out));
            }
            Value::Array(items) => items.iter().for_each(|child| walk(child, out)),
            _ => {}
        }
    }
    let json: Value =
        serde_json::from_str(&std::fs::read_to_string(output.join(page)).unwrap()).unwrap();
    let mut out = Vec::new();
    walk(&json, &mut out);
    out
}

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
        report.assets, 3,
        "the picture, the theme and the site stylesheet"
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
        ("index.md", b"# I\n"),
    ]);
    let out = tempfile::tempdir().unwrap();
    let job = job(notes.path(), &out.path().join("site"));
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
    assert_eq!(
        plan.pages.len(),
        3,
        "extension and reserved collisions are renamed"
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
        ("子/b.md", b"# B\n"),
        ("图 片.png", PNG),
    ]);
    let out = tempfile::tempdir().unwrap();
    let site = out.path().join("site");
    let job = job(notes.path(), &site);
    let fake = Fake::default();
    let preview = job.preview(&fake, &runtime(), &CancelToken::new()).unwrap();
    assert_eq!(preview.pages, 2, "{preview:?}");
    assert_eq!(preview.issues.len(), 1);
    assert_eq!(preview.issues[0].kind, SiteIssueKind::BrokenLink);
    assert!(!preview.replaces_previous);
    assert!(fake.calls.lock().unwrap().is_empty(), "Pandoc never ran");
    assert!(!site.exists());
    assert_eq!(snapshot(out.path()), [], "no staging is left behind");

    let report = run(&job).unwrap();
    assert_eq!(
        (report.pages, report.assets),
        (preview.pages, preview.assets)
    );
    assert_eq!(report.issues, preview.issues);
    let again = job.preview(&fake, &runtime(), &CancelToken::new()).unwrap();
    assert!(again.replaces_previous);
}

#[test]
fn a_preview_refuses_what_a_run_would_refuse_and_can_be_cancelled() {
    let notes = workspace(&[("a.md", b"# A\n")]);
    let foreign = workspace(&[("precious.txt", b"mine")]);
    let fake = Fake::default();
    let error = job(notes.path(), foreign.path())
        .preview(&fake, &runtime(), &CancelToken::new())
        .unwrap_err();
    assert!(matches!(error, ExportError::OutputExists { .. }), "{error}");
    let out = tempfile::tempdir().unwrap();
    let cancel = CancelToken::new();
    cancel.cancel();
    let error = job(notes.path(), &out.path().join("site"))
        .preview(&fake, &runtime(), &cancel)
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
