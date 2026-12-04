//! Opt-in GPUI first-frame memory baseline for issue #129.
//!
//! Run one fresh process per corpus with `PICA_MEMORY_BASELINE_FILE` pointing
//! at a generated fixture. This uses GPUI's deterministic test shaper, not a
//! production GPU/font stack; `headless_projection` is deliberately a different
//! phase in the companion pica-editor example.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::print_stdout,
    reason = "an explicit performance report needs fixture failures and stdout"
)]

use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, TestAppContext,
    VisualContext, Window, px, size,
};
use pica_editor::DocumentSession;
use pica_ui::{EditorView, FrameStats, Theme, WorkspaceModel};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};

#[derive(Clone, Copy, Debug)]
struct Memory {
    rss_bytes: u64,
    vm_hwm_bytes: u64,
}

#[cfg(target_os = "linux")]
fn memory() -> io::Result<Option<Memory>> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let field = |name: &str| {
        status
            .lines()
            .find(|line| line.starts_with(name))
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|value| value.parse::<u64>().ok())
            .and_then(|kib| kib.checked_mul(1024))
    };
    Ok(Some(Memory {
        rss_bytes: field("VmRSS:").expect("Linux VmRSS"),
        vm_hwm_bytes: field("VmHWM:").expect("Linux VmHWM"),
    }))
}

#[cfg(not(target_os = "linux"))]
fn memory() -> io::Result<Option<Memory>> {
    Ok(None)
}

struct Root(Entity<EditorView>);

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::div().size_full().child(self.0.clone())
    }
}

fn report(
    path: &Path,
    source_bytes: usize,
    phase: &str,
    elapsed: Duration,
    document: &DocumentSession,
    frame: Option<FrameStats>,
) {
    let memory = memory().expect("memory sample");
    let tree = document.syntax();
    let diagnostics = tree.diagnostic_cache_stats();
    let green_bytes = tree.green_memory_bytes();
    println!(
        "{}",
        serde_json::json!({
            "schema": 1,
            "backend": "gpui-test-fixed-pitch",
            "corpus": path.file_stem().and_then(|name| name.to_str()),
            "source_bytes": source_bytes,
            "phase": phase,
            "elapsed_ms": elapsed.as_secs_f64() * 1000.0,
            "frame_prepare_ms": frame.map(|stats| stats.elapsed.as_secs_f64() * 1000.0),
            "visible_blocks": frame.map(|stats| stats.visible_blocks),
            "shaped_leaves": frame.map(|stats| stats.shaped_leaves),
            "rss_bytes": memory.map(|value| value.rss_bytes),
            "vm_hwm_bytes": memory.map(|value| value.vm_hwm_bytes),
            "green_bytes": green_bytes,
            "green_bytes_per_source_byte": green_bytes as f64 / source_bytes as f64,
            "diagnostic_cache_entries": diagnostics.entries,
            "diagnostic_cache_hits": diagnostics.hits,
            "diagnostic_cache_misses": diagnostics.misses,
        })
    );
}

#[gpui::test]
#[ignore = "explicit release-mode memory baseline with a generated corpus"]
fn gpui_first_frame_memory(cx: &mut TestAppContext) {
    let path = std::env::var_os("PICA_MEMORY_BASELINE_FILE")
        .map(std::path::PathBuf::from)
        .expect("set PICA_MEMORY_BASELINE_FILE to a generated memory_baseline fixture");
    let source_bytes = std::fs::metadata(&path).expect("fixture metadata").len() as usize;
    let root = path.parent().expect("fixture parent");
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .expect("UTF-8 name");

    let started = Instant::now();
    let mut session = WorkspaceSession::open(root, WorkspaceConfig::default()).expect("workspace");
    let workspace_path = session.resolve(name).expect("resolve fixture");
    let doc = session
        .open_document(&workspace_path)
        .expect("parse fixture");
    let parse_elapsed = started.elapsed();
    report(
        &path,
        source_bytes,
        "parse",
        parse_elapsed,
        session.document(doc).expect("parsed document"),
        None,
    );

    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("markdown_checks", true);
            manager.save(settings, cx).expect("enable test plugin");
        });
        pica_ui::keymap::install(cx);
    });
    let model = cx.new(|_| WorkspaceModel::new(session));
    let mut view = None;
    let started = Instant::now();
    let (_, visual) = cx.add_window_view(|window, cx| {
        let opened = EditorView::open(&model, doc, window, cx).expect("editor");
        view = Some(opened.clone());
        Root(opened)
    });
    let view = view.expect("editor was created");
    // Define the first frame at the add_window_view return boundary, before
    // resize/focus can schedule more work on the deterministic test host.
    let first = view.read_with(visual, |view, _| view.stats());
    assert!(first.visible_blocks > 0, "no GPUI frame: {first:?}");
    let first_elapsed = started.elapsed();
    model.read_with(visual, |model, _| {
        report(
            &path,
            source_bytes,
            "gpui_test_first_frame",
            first_elapsed,
            model.document(doc).expect("document"),
            Some(first),
        );
    });

    let started = Instant::now();
    visual.simulate_resize(size(px(1200.0), px(700.0)));
    visual.focus(&view);
    visual.run_until_parked();
    model.update(visual, |model, cx| {
        drop(model.diagnostics(doc, cx));
    });
    visual.run_until_parked();
    model.update(visual, |model, cx| {
        drop(model.diagnostics(doc, cx));
    });
    visual.run_until_parked();
    let stable_elapsed = started.elapsed();
    let stable_frame = view.read_with(visual, |view, _| view.stats());
    model.read_with(visual, |model, _| {
        report(
            &path,
            source_bytes,
            "cache_stable",
            stable_elapsed,
            model.document(doc).expect("document"),
            Some(stable_frame),
        );
    });
}
