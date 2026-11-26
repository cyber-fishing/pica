//! Local Markdown images load off the UI thread, replace their standalone
//! source when ready, and reveal that source again for editing.

#![allow(
    clippy::expect_used,
    reason = "clippy's allow-expect-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use gpui::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, TestAppContext,
    VisualTestContext, Window, px, size,
};
use pica_buffer::{BufferOffset, SelectionSet};
use pica_editor::ProjectionPolicy;
use pica_ui::{EditorView, Theme, WorkspaceModel};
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

fn fixture<'a>(
    cx: &'a mut TestAppContext,
    markdown: &str,
    image: Option<(&str, u32, u32)>,
) -> (Fixture, &'a mut VisualTestContext) {
    fixture_with_hold(cx, markdown, image, false)
}

fn fixture_with_hold<'a>(
    cx: &'a mut TestAppContext,
    markdown: &str,
    image: Option<(&str, u32, u32)>,
    hold: bool,
) -> (Fixture, &'a mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("doc.md"), markdown).expect("write sample");
    if let Some((name, width, height)) = image {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().expect("image parent")).expect("image directory");
        let pixels = image::ImageBuffer::from_pixel(width, height, image::Rgba([20, 80, 200, 255]));
        image::DynamicImage::ImageRgba8(pixels)
            .save(path)
            .expect("PNG");
    }
    let mut session =
        WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
    let path = session.resolve("doc.md").expect("resolve");
    let doc = session.open_document(&path).expect("open");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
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

fn block_height(fx: &Fixture, cx: &mut VisualTestContext, offset: usize) -> f32 {
    let pane = fx.view.read_with(cx, |view, _| view.pane_id());
    fx.model.read_with(cx, |model, _| {
        let heights = model
            .document(fx.doc)
            .and_then(|d| d.pane(pane))
            .map(|pane| pane.heights().clone())
            .expect("pane");
        let index = heights
            .block_at_offset(BufferOffset::new(offset))
            .expect("block");
        heights.get(index).expect("height").height.get()
    })
}

fn caret_at(fx: &Fixture, cx: &mut VisualTestContext, offset: usize) {
    fx.view.update(cx, |view, cx| {
        view.set_selections(SelectionSet::caret(BufferOffset::new(offset)), cx);
    });
}

fn bounds_x(fx: &Fixture, cx: &mut VisualTestContext, offset: usize) -> Option<f32> {
    fx.view.read_with(cx, |view, _| {
        view.caret_bounds(BufferOffset::new(offset))
            .map(|bounds| f32::from(bounds.origin.x))
    })
}

#[gpui::test]
fn a_local_image_loads_async_and_its_source_can_be_revealed(cx: &mut TestAppContext) {
    let text = "intro\n\n![diagram](images/pic.png)\n";
    let at = "intro\n\n".len();
    let (fx, cx) = fixture(cx, text, Some(("images/pic.png", 40, 20)));
    cx.run_until_parked();

    assert_eq!(bounds_x(&fx, cx, at + 3), None, "the source is replaced");
    let expected = 20.0 + Theme::light().block_spacing;
    let height = block_height(&fx, cx, at);
    assert!((height - expected).abs() < 0.5, "{height} vs {expected}");

    caret_at(&fx, cx, at + 3);
    cx.run_until_parked();
    assert!(bounds_x(&fx, cx, at + 3).is_some(), "source is editable");
    assert!(block_height(&fx, cx, at) > height);
}

#[gpui::test]
fn a_percent_encoded_cjk_path_loads(cx: &mut TestAppContext) {
    let text = "intro\n\n![封面](图片/封面%20图.png)\n";
    let at = "intro\n\n".len();
    let (fx, cx) = fixture(cx, text, Some(("图片/封面 图.png", 12, 8)));
    cx.run_until_parked();
    assert_eq!(bounds_x(&fx, cx, at + 2), None);
    assert!((block_height(&fx, cx, at) - 8.0 - Theme::light().block_spacing).abs() < 0.5);
}

#[gpui::test]
fn missing_remote_and_escaping_images_keep_their_alt_text(cx: &mut TestAppContext) {
    for destination in ["missing.png", "https://example.com/a.png", "../outside.png"] {
        let text = format!("intro\n\n![fallback]({destination})\n");
        let at = "intro\n\n".len();
        let (fx, cx) = fixture(cx, &text, None);
        cx.run_until_parked();
        assert!(
            bounds_x(&fx, cx, at + 3).is_some(),
            "{destination} must leave its Markdown projection visible"
        );
    }
}

#[gpui::test]
fn source_mode_never_replaces_an_image(cx: &mut TestAppContext) {
    let text = "intro\n\n![diagram](images/pic.png)\n";
    let at = "intro\n\n".len();
    let (fx, cx) = fixture(cx, text, Some(("images/pic.png", 40, 20)));
    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::RawSource, cx);
    });
    cx.run_until_parked();
    assert!(bounds_x(&fx, cx, at + 3).is_some());
}

/// Live → Source → the load finishes → Live: the placeholder must not come
/// back from the inactive projection's cache (#56). The test holds the load
/// back and completes it while Source is shown.
#[gpui::test]
fn an_image_finishing_in_source_mode_is_not_restored_as_a_placeholder(cx: &mut TestAppContext) {
    let text = "intro\n\n![diagram](images/pic.png)\n\nlast\n";
    let at = "intro\n\n".len();
    let (fx, cx) = fixture_with_hold(cx, text, Some(("images/pic.png", 40, 20)), true);
    cx.run_until_parked();
    let pending = fx
        .view
        .read_with(cx, |view, _| view.take_pending_media_for_test());
    assert_eq!(pending.len(), 1, "one load was queued");
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.waiting_layouts_for_test()),
        (1, 0),
        "the Live layout is waiting"
    );
    let placeholder = block_height(&fx, cx, at);

    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::RawSource, cx)
    });
    cx.run_until_parked();
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.waiting_layouts_for_test()),
        (0, 1),
        "the pending Live layout is in the inactive cache"
    );

    let key = pending.into_iter().next().expect("key");
    fx.view.update(cx, |view, cx| {
        let outcome = pica_ui::media::load_for_test(&key);
        view.complete_media_for_test(key, outcome, cx);
    });
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.waiting_layouts_for_test()),
        (0, 0),
        "the finished load dropped the inactive placeholder"
    );

    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::LiveWysiwyg, cx)
    });
    cx.run_until_parked();
    let ready = block_height(&fx, cx, at);
    assert!(
        (ready - 20.0).abs() < 30.0 && (ready - placeholder).abs() > 3.0,
        "the decoded image is laid out: {ready} vs placeholder {placeholder}"
    );
}

/// A replaced image is reloaded: after 40×20 becomes 40×120 and the block
/// is laid out again, the height follows the new pixels, not the cached
/// ones (#57).
#[gpui::test]
fn replacing_the_file_behind_an_image_updates_its_height(cx: &mut TestAppContext) {
    let text = "intro\n\n![diagram](pic.png)\n";
    let at = "intro\n\n".len();
    let (fx, cx) = fixture(cx, text, Some(("pic.png", 40, 20)));
    caret_at(&fx, cx, 0);
    cx.run_until_parked();
    cx.run_until_parked();
    let before = block_height(&fx, cx, at);
    assert!((before - 20.0 - Theme::light().block_spacing).abs() < 0.5);

    let path = fx._dir.path().join("pic.png");
    let pixels = image::ImageBuffer::from_pixel(40, 120, image::Rgba([200, 30, 30, 255]));
    image::DynamicImage::ImageRgba8(pixels)
        .save(path)
        .expect("replace");
    // Force the block to be laid out again without changing its source.
    fx.view.update(cx, |view, cx| {
        view.set_selections(SelectionSet::caret(BufferOffset::new(at + 3)), cx);
    });
    cx.run_until_parked();
    caret_at(&fx, cx, 0);
    cx.run_until_parked();
    cx.run_until_parked();
    let after = block_height(&fx, cx, at);
    assert!(
        (after - 120.0 - Theme::light().block_spacing).abs() < 0.5,
        "{after} should follow the 120px image (was {before})"
    );
}

/// A missing image that later appears loads instead of keeping its failure
/// (#57).
#[gpui::test]
fn an_image_created_after_a_failure_loads(cx: &mut TestAppContext) {
    let text = "intro\n\n![diagram](later.png)\n";
    let at = "intro\n\n".len();
    let (fx, cx) = fixture(cx, text, None);
    caret_at(&fx, cx, 0);
    cx.run_until_parked();
    assert!(
        bounds_x(&fx, cx, at + 3).is_some(),
        "a missing image keeps its source"
    );
    let failed = block_height(&fx, cx, at);

    let pixels = image::ImageBuffer::from_pixel(40, 60, image::Rgba([20, 80, 200, 255]));
    image::DynamicImage::ImageRgba8(pixels)
        .save(fx._dir.path().join("later.png"))
        .expect("create");
    fx.view.update(cx, |view, cx| {
        view.set_selections(SelectionSet::caret(BufferOffset::new(at + 3)), cx);
    });
    cx.run_until_parked();
    caret_at(&fx, cx, 0);
    cx.run_until_parked();
    cx.run_until_parked();
    let loaded = block_height(&fx, cx, at);
    assert!(
        (loaded - 60.0 - Theme::light().block_spacing).abs() < 0.5,
        "{loaded} should follow the created image (was {failed})"
    );
}
