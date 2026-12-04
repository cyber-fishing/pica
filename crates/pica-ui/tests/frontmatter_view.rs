//! Live frontmatter is a structured metadata island backed by the shared Rope.

#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration tests fail loudly when the real GPUI control is missing"
)]

use gpui::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, TestAppContext,
    VisualContext, VisualTestContext, Window, px, size,
};
use gpui_kit::test::TestWindowExt as _;
use pica_editor::{FrontmatterDraft, ProjectionPolicy};
use pica_ui::{EditorView, Theme, WorkspaceModel, bind_keys};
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
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("workspace_tools", true);
            manager.save(settings, cx).expect("enable metadata tools");
        });
        bind_keys(cx);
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
    visual.focus(&view);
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

fn settle(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
}

fn source(fx: &Fixture, cx: &mut VisualTestContext) -> String {
    fx.model.read_with(cx, |model, _| {
        model.document(fx.doc).expect("document").text().to_string()
    })
}

fn card_present(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| !window.find_all("frontmatter-card").is_empty())
}

fn undo(fx: &Fixture, cx: &mut VisualTestContext) {
    let pane = fx.view.read_with(cx, |view, _| view.pane_id());
    fx.model.update(cx, |model, cx| {
        model.update_document(fx.doc, cx, |document| document.undo(Some(pane)))
    });
    settle(cx);
}

#[gpui::test]
fn the_draft_switch_preserves_source_and_is_one_shared_undo_step(cx: &mut TestAppContext) {
    let original = "---\r\n# keep\r\ntitle: \"笔记 🙂\" # title\r\nDraft: 'yes' # state\r\ntags: [一, two]\r\n---\r\n# 正文 🙂\r\n";
    let (fx, cx) = fixture(cx, original);
    settle(cx);
    assert!(card_present(cx));

    let second = cx.update(|window, cx| {
        let pane = fx.view.read(cx).pane_id();
        EditorView::open_split(&fx.model, fx.doc, pane, window, cx).expect("split")
    });
    cx.update(|window, cx| window.click("frontmatter-draft", cx));
    settle(cx);
    assert_eq!(
        source(&fx, cx),
        original.replace("Draft: 'yes'", "Draft: false")
    );
    assert_eq!(
        fx.model.read_with(cx, |model, _| model
            .document(fx.doc)
            .and_then(|document| pica_editor::frontmatter_metadata(
                document.syntax(),
                document.text()
            ))
            .map(|metadata| pica_editor::frontmatter_draft(&metadata))),
        Some(FrontmatterDraft::Ready)
    );
    assert_eq!(
        second.read_with(cx, |view, cx| view.selections(cx)),
        fx.view.read_with(cx, |view, cx| view.selections(cx))
    );
    assert_eq!(
        std::fs::read_to_string(fx._dir.path().join("doc.md")).expect("disk"),
        original
    );

    cx.simulate_keystrokes("secondary-z");
    settle(cx);
    assert_eq!(
        source(&fx, cx),
        original,
        "one keyboard Undo restores CRLF, comments and quotes after clicking the switch"
    );
}

#[gpui::test]
fn toml_and_missing_frontmatter_use_the_same_standard_draft_transaction(cx: &mut TestAppContext) {
    let toml = "+++\n# keep\ntitle = \"笔记 🙂\"\n\n[owner]\nname = \"甲\" # person\n+++\nbody\n";
    let (fx, cx) = fixture(cx, toml);
    settle(cx);
    assert!(card_present(cx));
    cx.update(|window, cx| window.click("frontmatter-draft", cx));
    settle(cx);
    assert!(
        source(&fx, cx).contains("draft = true"),
        "{}",
        source(&fx, cx)
    );
    assert!(source(&fx, cx).contains("name = \"甲\" # person"));
    undo(&fx, cx);
    assert_eq!(source(&fx, cx), toml);

    fx.view.update(cx, |view, cx| {
        view.set_draft(false, cx).expect("ready state");
        view.toggle_draft(cx).expect("draft again");
    });
    settle(cx);
    assert!(source(&fx, cx).contains("draft = true"));

    let (missing, cx) = fixture(cx, "# 标题 🙂\r\nbody\r\n");
    settle(cx);
    assert!(!card_present(cx));
    missing.view.update(cx, |view, cx| {
        view.toggle_draft(cx).expect("create frontmatter");
    });
    settle(cx);
    assert_eq!(
        source(&missing, cx),
        "---\r\ndraft: true\r\n---\r\n\r\n# 标题 🙂\r\nbody\r\n"
    );
    assert!(card_present(cx));
    undo(&missing, cx);
    assert_eq!(source(&missing, cx), "# 标题 🙂\r\nbody\r\n");
}

#[gpui::test]
fn malformed_or_unclosed_frontmatter_stays_source_and_cannot_be_guessed_away(
    cx: &mut TestAppContext,
) {
    for sample in [
        "---\ntitle: [broken\n---\nbody\n",
        "---\ntitle: open\nbody\n",
    ] {
        let (fx, cx) = fixture(cx, sample);
        settle(cx);
        assert!(!card_present(cx), "source fallback for {sample:?}");
        fx.view.update(cx, |view, cx| {
            assert!(view.toggle_draft(cx).is_err());
        });
        assert_eq!(source(&fx, cx), sample);
    }
}

#[gpui::test]
fn an_unclear_draft_is_visible_but_its_switch_is_disabled(cx: &mut TestAppContext) {
    let sample = "---\ntitle: Keep this metadata visible\ndraft: perhaps\n---\nbody\n";
    let (fx, cx) = fixture(cx, sample);
    settle(cx);
    assert!(card_present(cx));
    cx.update(|window, cx| window.click("frontmatter-draft", cx));
    settle(cx);
    assert_eq!(source(&fx, cx), sample);
    fx.view.update(cx, |view, cx| {
        assert!(view.toggle_draft(cx).is_err());
    });
    assert_eq!(source(&fx, cx), sample);
}

#[gpui::test]
fn publication_wording_is_conservative_and_source_editing_remains_available(
    cx: &mut TestAppContext,
) {
    let (fx, cx) = fixture(
        cx,
        "---\ntitle: Visible only if workspace rules allow\n---\nbody\n",
    );
    settle(cx);
    let status = cx.update(|window, _| {
        window
            .find("frontmatter-publication")
            .label()
            .map(str::to_owned)
    });
    assert_eq!(
        status,
        Some("Frontmatter allows publishing; workspace rules still apply".to_owned())
    );
    cx.update(|window, cx| window.click("frontmatter-source", cx));
    settle(cx);
    assert!(!card_present(cx));
    assert_eq!(
        fx.view.read_with(cx, |view, cx| view.projection(cx)),
        ProjectionPolicy::RawSource
    );
}
