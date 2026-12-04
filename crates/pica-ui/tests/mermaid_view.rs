//! Mermaid Islands in the editor window: rendering is asynchronous, failures
//! preserve the code fence, and measured-height updates keep the scroll anchor.

#![allow(
    clippy::expect_used,
    reason = "clippy's allow-expect-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use gpui::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, TestAppContext,
    VisualTestContext, Window, px, size,
};
use pica_buffer::{BufferOffset, SelectionSet, TextEdit, Timestamp, Transaction};
use pica_editor::{ProjectionPolicy, ScrollAnchor};
use pica_ui::mermaid::render::MermaidError;
use pica_ui::mermaid::{MermaidKey, render_key};
use pica_ui::{DirtyFlags, EditorView, Theme, WorkspaceModel};
use pica_workspace::{DocumentId, WorkspaceConfig, WorkspaceSession};

const DIAGRAM: &str = "```mermaid\nflowchart LR; A[开始]-->B[Finish]\n```\n\n";

struct Root(Entity<EditorView>);

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::div().size_full().child(self.0.clone())
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    model: Entity<WorkspaceModel>,
    doc: DocumentId,
    view: Entity<EditorView>,
}

fn fixture<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
    hold: bool,
) -> (Fixture, &'a mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("doc.md"), text).expect("write sample");
    let mut session =
        WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
    let path = session.resolve("doc.md").expect("resolve");
    let doc = session.open_document(&path).expect("open");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        let mut store = pica_settings::SettingsStore::in_memory();
        let mut settings = store.settings().clone();
        settings.plugins.mermaid = true;
        store.set_runtime(settings).expect("enable Mermaid");
        pica_ui::SettingsManager::install(store, cx);
    });
    let model = cx.new(|_| WorkspaceModel::new(session));
    let mut view = None;
    let (_, visual) = cx.add_window_view(|window, cx| {
        let opened = EditorView::open(&model, doc, window, cx).expect("view");
        opened.update(cx, |view, _| view.hold_async_for_test(hold));
        view = Some(opened.clone());
        Root(opened)
    });
    visual.simulate_resize(size(px(800.0), px(600.0)));
    let view = view.expect("view was created");
    (
        Fixture {
            _dir: dir,
            model,
            doc,
            view,
        },
        visual,
    )
}

fn pending(fx: &Fixture, cx: &mut VisualTestContext) -> Vec<MermaidKey> {
    fx.view
        .read_with(cx, |view, _| view.take_pending_mermaid_for_test())
}

fn complete(fx: &Fixture, cx: &mut VisualTestContext, key: MermaidKey) {
    let outcome = render_key(&key);
    fx.view.update(cx, |view, cx| {
        view.complete_mermaid_for_test(key, outcome, cx)
    });
    cx.run_until_parked();
}

#[gpui::test]
fn switching_mermaid_off_restores_editable_code_and_releases_the_render(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, &format!("intro\n\n{DIAGRAM}after\n"), true);
    let key = pending(&fx, cx).pop().expect("request while enabled");
    let body = "intro\n\n".len() + DIAGRAM.find("flowchart").expect("body");
    complete(&fx, cx, key.clone());
    assert!(caret_bounds(&fx, cx, body).is_none());

    let set_enabled = |cx: &mut VisualTestContext, enabled| {
        cx.update(|_, cx| {
            let manager = pica_ui::SettingsManager::ensure(cx);
            manager.update(cx, |manager, cx| {
                let mut settings = manager.settings().clone();
                settings.plugins.mermaid = enabled;
                manager
                    .save(settings, cx)
                    .expect("save Mermaid plugin state");
            });
        });
        cx.run_until_parked();
    };
    set_enabled(cx, false);
    assert!(caret_bounds(&fx, cx, body).is_some());
    assert!(pending(&fx, cx).is_empty());
    set_enabled(cx, true);
    assert_eq!(pending(&fx, cx).len(), 1, "the old render was released");
}

fn block_height(fx: &Fixture, cx: &mut VisualTestContext, offset: usize) -> f32 {
    let pane = fx.view.read_with(cx, |view, _| view.pane_id());
    fx.model.read_with(cx, |model, _| {
        let heights = model
            .document(fx.doc)
            .and_then(|document| document.pane(pane))
            .map(|pane| pane.heights().clone())
            .expect("pane");
        let index = heights
            .block_at_offset(BufferOffset::new(offset))
            .expect("block");
        heights.get(index).expect("height").height.get()
    })
}

fn caret_bounds(fx: &Fixture, cx: &mut VisualTestContext, offset: usize) -> Option<(f32, f32)> {
    fx.view.read_with(cx, |view, _| {
        view.caret_bounds(BufferOffset::new(offset))
            .map(|bounds| (f32::from(bounds.origin.x), f32::from(bounds.origin.y)))
    })
}

fn caret_at(fx: &Fixture, cx: &mut VisualTestContext, offset: usize) {
    fx.view.update(cx, |view, cx| {
        view.set_selections(SelectionSet::caret(BufferOffset::new(offset)), cx);
    });
    cx.run_until_parked();
}

fn replace(fx: &Fixture, cx: &mut VisualTestContext, at: usize, len: usize, with: &str) {
    let at = BufferOffset::new(at);
    fx.model.update(cx, |model, cx| {
        model.update_document(fx.doc, cx, |document| {
            document.commit(
                None,
                &Transaction::new(vec![TextEdit::replace(at..at + len, with)]),
                None,
                Timestamp::from_millis(1),
            )
        });
    });
    cx.run_until_parked();
}

#[gpui::test]
fn a_diagram_is_a_placeholder_then_a_cached_image_and_focus_reveals_source(
    cx: &mut TestAppContext,
) {
    let start = "intro\n\n".len();
    let (fx, cx) = fixture(cx, &format!("intro\n\n{DIAGRAM}after\n"), true);
    let keys = pending(&fx, cx);
    assert_eq!(keys.len(), 1);
    assert!(keys[0].source.contains("开始"));
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.waiting_layouts_for_test()),
        (1, 0)
    );
    let placeholder = block_height(&fx, cx, start);
    complete(&fx, cx, keys[0].clone());
    let rendered = block_height(&fx, cx, start);
    assert!(rendered > placeholder + 3.0, "{placeholder} -> {rendered}");
    assert_eq!(
        caret_bounds(
            &fx,
            cx,
            start + DIAGRAM.find("flowchart").expect("diagram body")
        ),
        None
    );
    assert!(pending(&fx, cx).is_empty(), "a cache hit does not rerender");

    fx.view
        .update(cx, |view, cx| view.invalidate(DirtyFlags::LAYOUT, cx));
    cx.run_until_parked();
    assert!(pending(&fx, cx).is_empty(), "a relayout reuses the image");

    let body = start + DIAGRAM.find("flowchart").expect("diagram body");
    caret_at(&fx, cx, body);
    assert!(caret_bounds(&fx, cx, body).is_some(), "source is editable");
    assert!(
        block_height(&fx, cx, start) > rendered,
        "source plus preview"
    );
}

#[gpui::test]
fn a_failed_diagram_keeps_the_code_fence_and_adds_an_error_hint(cx: &mut TestAppContext) {
    let source = "intro\n\n```mermaid\nthis is not a diagram\n```\n\nafter\n";
    let start = "intro\n\n".len();
    let (fx, cx) = fixture(cx, source, true);
    let key = pending(&fx, cx).pop().expect("Mermaid request");
    let placeholder = block_height(&fx, cx, start);
    fx.view.update(cx, |view, cx| {
        view.complete_mermaid_for_test(
            key,
            Err(MermaidError::Parse("invalid diagram for test".into())),
            cx,
        );
    });
    cx.run_until_parked();
    let body = start + source[start..].find("this is").expect("invalid body");
    assert!(
        caret_bounds(&fx, cx, body).is_some(),
        "source stays visible"
    );
    assert!(
        block_height(&fx, cx, start) > placeholder,
        "the error hint has its own line"
    );
    assert!(
        pending(&fx, cx).is_empty(),
        "failures are not retried in paint"
    );
}

#[gpui::test]
fn source_mode_never_requests_a_diagram_and_live_mode_does(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, &format!("intro\n\n{DIAGRAM}after\n"), true);
    let _ = pending(&fx, cx);
    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::RawSource, cx)
    });
    cx.run_until_parked();
    let start = "intro\n\n".len();
    let at = start + DIAGRAM.find("Finish").expect("old label");
    replace(&fx, cx, at, "Finish".len(), "Done");
    assert!(pending(&fx, cx).is_empty(), "Source stays literal");
    assert!(caret_bounds(&fx, cx, at).is_some());

    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::LiveWysiwyg, cx)
    });
    cx.run_until_parked();
    let keys = pending(&fx, cx);
    assert_eq!(keys.len(), 1);
    assert!(keys[0].source.contains("Done"));
}

#[gpui::test]
fn a_theme_change_invalidates_the_cached_diagram(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, &format!("intro\n\n{DIAGRAM}after\n"), true);
    let key = pending(&fx, cx).pop().expect("light request");
    let old_epoch = key.theme_epoch;
    assert!(!key.dark);
    complete(&fx, cx, key.clone());

    fx.view.update(cx, |view, cx| {
        Theme::dark().install(cx);
        view.invalidate(DirtyFlags::THEME, cx);
    });
    cx.run_until_parked();
    let dark = pending(&fx, cx);
    assert_eq!(dark.len(), 1);
    assert_eq!(dark[0].source, key.source);
    assert!(dark[0].dark);
    assert!(dark[0].theme_epoch > old_epoch);
}

#[gpui::test]
fn every_mermaid_leaf_in_one_container_uses_its_own_cst_runs(cx: &mut TestAppContext) {
    let source = concat!(
        "> ```mermaid\n",
        "> flowchart LR; A[One]-->B\n",
        "> ```\n",
        ">\n",
        "> ```mermaid\n",
        "> flowchart LR; C[Two]-->D\n",
        "> ```\n",
    );
    let (fx, cx) = fixture(cx, source, true);
    let keys = pending(&fx, cx);
    assert_eq!(keys.len(), 2, "{keys:?}");
    assert!(keys.iter().any(|key| key.source.contains("One")));
    assert!(keys.iter().any(|key| key.source.contains("Two")));
    assert!(
        keys.iter()
            .all(|key| !key.source.starts_with('>') && !key.source.contains("\n>"))
    );
}

#[gpui::test]
fn an_overlong_code_line_uses_the_cached_error_fallback(cx: &mut TestAppContext) {
    let source = format!(
        "intro\n\n```mermaid\nflowchart LR; A[{}]-->B\n```\n\nafter\n",
        "界".repeat(22_000)
    );
    let (fx, cx) = fixture(cx, &source, true);
    let key = pending(&fx, cx).pop().expect("oversized request");
    assert!(key.source.len() > pica_ui::mermaid::render::MAX_SOURCE_BYTES);
    complete(&fx, cx, key);
    let body = source.find("flowchart").expect("diagram body");
    assert!(caret_bounds(&fx, cx, body).is_some());
    assert!(pending(&fx, cx).is_empty(), "the failure is cached");
}

#[gpui::test]
fn crlf_cjk_and_emoji_source_survive_extraction_and_rendering(cx: &mut TestAppContext) {
    let source = concat!(
        "intro\r\n\r\n```mermaid\r\n",
        "flowchart LR\r\n",
        "A[开始 🙂]-->B[结束]\r\n",
        "```\r\n\r\nafter\r\n",
    );
    let (fx, cx) = fixture(cx, source, true);
    let key = pending(&fx, cx).pop().expect("CRLF Mermaid request");
    assert!(key.source.contains("\r\n"), "{:?}", key.source);
    assert!(key.source.contains("开始 🙂"));
    complete(&fx, cx, key);
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.waiting_layouts_for_test()),
        (0, 0)
    );
}

fn paragraphs(count: usize) -> String {
    (0..count)
        .map(|index| format!("Paragraph {index} of filler text.\n\n"))
        .collect()
}

#[gpui::test]
fn async_height_completion_does_not_move_the_scroll_anchor(cx: &mut TestAppContext) {
    let pre = paragraphs(10);
    let text = format!("{pre}{DIAGRAM}after diagram\n\n{}", paragraphs(60));
    let (fx, cx) = fixture(cx, &text, true);
    let pane = fx.view.read_with(cx, |view, _| view.pane_id());
    let after = pre.len() + DIAGRAM.len();
    let below = after + "after diagram\n\n".len();
    fx.model.update(cx, |model, _| {
        model.update_pane(fx.doc, pane, |state| {
            state.set_scroll_anchor(ScrollAnchor {
                offset: BufferOffset::new(after),
                viewport_offset_y: pica_editor::Pixels::new(100.0),
            });
        });
    });
    fx.view
        .update(cx, |view, cx| view.invalidate(DirtyFlags::SCROLL, cx));
    cx.run_until_parked();
    let key = pending(&fx, cx).pop().expect("visible diagram request");
    let anchor = |fx: &Fixture, cx: &mut VisualTestContext| {
        fx.model.read_with(cx, |model, _| {
            model
                .document(fx.doc)
                .and_then(|document| document.pane(pane))
                .map(|state| state.scroll_anchor())
        })
    };
    let placeholder = block_height(&fx, cx, pre.len());
    let before = (anchor(&fx, cx), caret_bounds(&fx, cx, below));
    complete(&fx, cx, key);
    let after = (anchor(&fx, cx), caret_bounds(&fx, cx, below));
    assert!(block_height(&fx, cx, pre.len()) > placeholder + 3.0);
    assert_eq!(before.0, after.0, "the anchor itself stays fixed");
    assert!(before.1.is_some());
    assert_eq!(before.1, after.1, "the paragraph below does not jump");
}

#[gpui::test]
fn the_real_background_pipeline_finishes_without_the_test_completion_seam(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, &format!("intro\n\n{DIAGRAM}after\n"), false);
    cx.run_until_parked();
    assert!(pending(&fx, cx).is_empty());
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.waiting_layouts_for_test()),
        (0, 0)
    );
    let body = "intro\n\n".len() + DIAGRAM.find("flowchart").expect("diagram body");
    assert_eq!(caret_bounds(&fx, cx, body), None);
}
