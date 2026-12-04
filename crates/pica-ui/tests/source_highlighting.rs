//! Source-mode highlighting on GPUI's test platform.

#![cfg(feature = "syntax-highlighting")]
#![allow(
    clippy::expect_used,
    reason = "clippy's allow-expect-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use gpui::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, TestAppContext,
    VisualTestContext, Window, px, size,
};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_editor::ProjectionPolicy;
use pica_ui::{DirtyFlags, EditorView, Theme, WorkspaceModel};
use pica_workspace::{DocumentId, WorkspaceConfig, WorkspaceSession};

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

fn fixture<'a>(cx: &'a mut TestAppContext, text: &str) -> (Fixture, &'a mut VisualTestContext) {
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
        settings.plugins.set_enabled("code_highlighting", true);
        store
            .set_runtime(settings)
            .expect("enable code highlighting");
        pica_ui::SettingsManager::install(store, cx);
    });
    let model = cx.new(|_| WorkspaceModel::new(session));
    let mut view = None;
    let (_, visual) = cx.add_window_view(|window, cx| {
        let opened = EditorView::open(&model, doc, window, cx).expect("view");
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
}

#[gpui::test]
fn source_scopes_are_async_cached_across_themes_and_invalidated_by_content(
    cx: &mut TestAppContext,
) {
    let source = concat!(
        "> ```rust\r\n",
        "> fn 名() { let 值 = \"😀\"; }\r\n",
        "> ```\r\n",
        "\r\n",
        "```python\r\n",
        "def 函数():\r\n    return \"值\"\r\n",
        "```\r\n",
        "\r\n",
        "```not-a-language\r\n",
        "plain 😀 text\r\n",
        "```\r\n",
    );
    let (fx, cx) = fixture(cx, source);
    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::RawSource, cx);
    });
    cx.run_until_parked();
    let ready = fx.view.read_with(cx, |view, _| view.highlight_stats());
    assert_eq!(ready.ready, 2, "{ready:?}");
    assert_eq!(ready.pending, 0, "{ready:?}");
    assert_eq!(ready.failed, 0, "{ready:?}");
    assert_eq!(ready.cancelled, 0, "{ready:?}");

    cx.update(|_, cx| Theme::dark().install(cx));
    fx.view
        .update(cx, |view, cx| view.invalidate(DirtyFlags::THEME, cx));
    cx.run_until_parked();
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.highlight_stats()),
        ready,
        "theme changes reuse scope IDs"
    );

    for policy in [ProjectionPolicy::LiveWysiwyg, ProjectionPolicy::RawSource] {
        fx.view
            .update(cx, |view, cx| view.set_projection(policy, cx));
        cx.run_until_parked();
    }
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.highlight_stats()),
        ready,
        "projection changes reuse the same content cache"
    );

    let at = source.find("fn 名()").expect("Rust body");
    replace(&fx, cx, at, "fn 名()".len(), "fn 改名()");
    cx.run_until_parked();
    let edited = fx.view.read_with(cx, |view, _| view.highlight_stats());
    assert_eq!(edited.ready, 3, "{edited:?}");
    assert_eq!(edited.pending, 0, "{edited:?}");
    assert_eq!(edited.failed, 0, "{edited:?}");

    cx.update(|_, cx| {
        let manager = pica_ui::SettingsManager::ensure(cx);
        manager.update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("code_highlighting", false);
            manager
                .save(settings, cx)
                .expect("disable code highlighting");
        });
    });
    cx.run_until_parked();
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.highlight_stats()),
        pica_ui::highlight::HighlightCacheStats::default()
    );
}
