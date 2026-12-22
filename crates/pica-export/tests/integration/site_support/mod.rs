//! Helpers shared by the static site tests: a fake environment that writes
//! the AST JSON where Pandoc would write the HTML, workspace builders, and
//! readers of the written pages.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use pica_export::{
    CancelToken, ExportEnvironment, ExportError, ExportRequest, ExportTheme, ReadyRuntime,
    RuntimeStatus, SiteJob, SiteReport, collect_listed_files, collect_pages, collect_visibility,
};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use serde_json::Value;

/// Writes the AST JSON of a page to its output and counts the calls.
#[derive(Default)]
pub struct Fake {
    pub calls: Mutex<Vec<PathBuf>>,
    pub cancel_after: Mutex<Option<(usize, CancelToken)>>,
}

impl ExportEnvironment for Fake {
    fn status(&self) -> RuntimeStatus {
        RuntimeStatus::Ready(runtime())
    }

    fn recheck(&self) -> RuntimeStatus {
        self.status()
    }

    fn html_cache_fingerprint(&self, _: &ReadyRuntime) -> Option<[u8; 32]> {
        Some([1; 32])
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

pub fn runtime() -> ReadyRuntime {
    ReadyRuntime::for_tests("/opt/export-runtime")
}

pub fn workspace(files: &[(&str, &[u8])]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, content) in files {
        let full = dir.path().join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, content).unwrap();
    }
    dir
}

pub fn job(root: &Path, output: &Path) -> SiteJob {
    let session = WorkspaceSession::open(root, WorkspaceConfig::default()).unwrap();
    SiteJob {
        root: session.root().to_path_buf(),
        pages: collect_pages(&session).unwrap(),
        visibility: collect_visibility(&session).unwrap(),
        listed_files: collect_listed_files(&session).unwrap(),
        output: output.to_path_buf(),
        title: "我的笔记".to_owned(),
        theme: ExportTheme::Light,
        base_url: None,
        nojekyll: true,
        strict: false,
        timeout: Duration::from_secs(60),
        note_css: String::new(),
        custom_syntax: pica_markdown::CustomSyntaxRuleSet::default(),
        workspace_glossary: Vec::new(),
        glossary_mode: pica_export::GlossaryExportMode::default(),
    }
}

pub fn run(job: &SiteJob) -> Result<SiteReport, ExportError> {
    job.run(
        &Fake::default(),
        &runtime(),
        &CancelToken::new(),
        &mut |_| {},
    )
}

/// The `Link` and `Image` URLs inside the article of a written page (the
/// page's own content, without the sidebar, breadcrumbs and pager).
pub fn article_urls(output: &Path, page: &str) -> Vec<String> {
    let json: Value =
        serde_json::from_str(&std::fs::read_to_string(output.join(page)).unwrap()).unwrap();
    let article = find_div(&json, "pica-article").expect("an article");
    let mut out = Vec::new();
    collect_urls(article, &mut out);
    out
}

pub fn find_div<'a>(value: &'a Value, class: &str) -> Option<&'a Value> {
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
pub fn urls(output: &Path, page: &str) -> Vec<String> {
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
