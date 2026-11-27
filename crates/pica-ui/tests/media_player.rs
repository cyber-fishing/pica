//! Audio and video embeds: content decides the island, a fake backend plays,
//! and playback survives edits above the player (ADR 0004).

#![allow(
    clippy::expect_used,
    reason = "clippy's allow-expect-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AppContext, Context, Entity, EntityInputHandler, IntoElement, Modifiers, ParentElement, Pixels,
    Point, Render, Styled, TestAppContext, VisualTestContext, Window, point, px, size,
};
use pica_buffer::{BufferOffset, Selection, SelectionSet, TextSource};
use pica_media::OpenError;
use pica_media::fake::FakeBackend;
use pica_ui::{EditorView, Theme, WorkspaceModel};
use pica_workspace::{DocumentId, WorkspaceConfig, WorkspaceSession};

/// A silent one-second 8 kHz mono WAV: real bytes, so content probing accepts it.
fn wav() -> Vec<u8> {
    let data = vec![0x80_u8; 8000];
    let mut out = b"RIFF".to_vec();
    out.extend((36 + data.len() as u32).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16_u32.to_le_bytes());
    out.extend([1, 0, 1, 0, 0x40, 0x1F, 0, 0, 0x40, 0x1F, 0, 0, 1, 0, 8, 0]);
    out.extend(b"data");
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    out
}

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
    backend: FakeBackend,
    view: Entity<EditorView>,
}

fn fixture<'a>(
    cx: &'a mut TestAppContext,
    markdown: &str,
    files: &[(&str, Vec<u8>)],
) -> (Fixture, &'a mut VisualTestContext) {
    fixture_sized(cx, markdown, files, 600.0)
}

fn fixture_sized<'a>(
    cx: &'a mut TestAppContext,
    markdown: &str,
    files: &[(&str, Vec<u8>)],
    height: f32,
) -> (Fixture, &'a mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("doc.md"), markdown).expect("write sample");
    for (name, bytes) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("directory");
        std::fs::write(path, bytes).expect("file");
    }
    let mut session =
        WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
    let path = session.resolve("doc.md").expect("resolve");
    let doc: DocumentId = session.open_document(&path).expect("open");
    let backend = FakeBackend::new();
    let installed = backend.clone();
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::media::install_backend(Rc::new(installed), cx);
    });
    let model = cx.new(|_| WorkspaceModel::new(session));
    let mut view = None;
    let (_, visual) = cx.add_window_view(|window, cx| {
        let opened = EditorView::open(&model, doc, window, cx).expect("view");
        view = Some(opened.clone());
        Root(opened)
    });
    visual.simulate_resize(size(px(800.0), px(height)));
    visual.run_until_parked();
    (
        Fixture {
            _dir: dir,
            model,
            doc,
            backend,
            view: view.expect("view was created"),
        },
        visual,
    )
}

fn centre_of_play_button(fx: &Fixture, cx: &mut VisualTestContext) -> Point<Pixels> {
    let bounds = fx
        .view
        .read_with(cx, |view, _| view.first_player_bounds_for_test())
        .expect("a player is in view");
    // The play button is the left-most control of the audio bar.
    point(
        bounds.origin.x + px(24.0),
        bounds.origin.y + bounds.size.height / 2.0,
    )
}

#[gpui::test]
fn content_not_extension_makes_an_audio_island_that_opens_and_plays(cx: &mut TestAppContext) {
    // `.png` holds a WAV: the content decides.
    let (fx, cx) = fixture(
        cx,
        "intro\n\n![录音 🙂](音频/录音%20一.png)\n",
        &[("音频/录音 一.png", wav())],
    );
    assert_eq!(fx.backend.opened().len(), 1);
    assert_eq!(fx.backend.live_players(), 1);
    assert_eq!(
        fx.view
            .read_with(cx, |v, _| v.visible_players_for_test().len()),
        1
    );

    let play = centre_of_play_button(&fx, cx);
    cx.simulate_click(play, Modifiers::none());
    assert!(fx.backend.is_playing(0));

    fx.backend.advance(Duration::from_millis(400));
    fx.view
        .update(cx, |view, cx| view.poll_players_for_test(cx));
    cx.simulate_click(play, Modifiers::none());
    assert!(!fx.backend.is_playing(0), "a second press pauses");
}

#[gpui::test]
fn keyboard_seeks_and_editing_above_keeps_the_same_playing_player(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "intro\n\n![a](a.wav)\n", &[("a.wav", wav())]);
    let play = centre_of_play_button(&fx, cx);
    cx.simulate_click(play, Modifiers::none());
    assert!(fx.backend.is_playing(0));

    fx.view
        .update(cx, |view, cx| view.player_key_for_test("right", false, cx));
    assert_eq!(fx.backend.position(0), Some(Duration::from_secs(5)));

    // Type above the embed: the embed's block moves, the player stays.
    fx.view.update(cx, |view, cx| {
        view.set_selections(SelectionSet::caret(BufferOffset::ZERO), cx);
        assert!(view.insert_text("new first line\n\n", cx));
    });
    cx.run_until_parked();
    assert_eq!(fx.backend.opened().len(), 1, "no second player was opened");
    assert_eq!(fx.backend.live_players(), 1);
    assert!(fx.backend.is_playing(0), "playback was not reset");
    assert_eq!(
        fx.view
            .read_with(cx, |v, _| v.visible_players_for_test().len()),
        1
    );
}

#[gpui::test]
fn retargeting_or_deleting_the_embed_releases_its_player(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(
        cx,
        "![a](a.wav)\n\n![b](b.wav)\n",
        &[("a.wav", wav()), ("b.wav", wav())],
    );
    assert_eq!(fx.backend.live_players(), 2);
    // `(a.wav)` becomes `(xa.wav)`: a.wav is no longer embedded.
    fx.view.update(cx, |view, cx| {
        view.set_selections(SelectionSet::caret(BufferOffset::new(5)), cx);
        view.insert_text("x", cx);
    });
    cx.run_until_parked();
    assert_eq!(fx.backend.live_players(), 1);
    let opened = fx.backend.opened();
    let a = opened
        .iter()
        .position(|p| p.ends_with("a.wav"))
        .expect("a.wav");
    assert!(fx.backend.is_released(a));
    assert!(!fx.backend.is_released(1 - a));
    // Deleting the second embed's whole line releases the other one.
    fx.view.update(cx, |view, cx| {
        let end = BufferOffset::new("![a](xa.wav)\n\n![b](b.wav)".len());
        view.set_selections(
            SelectionSet::single(Selection::new(
                BufferOffset::new("![a](xa.wav)\n\n".len()),
                end,
            )),
            cx,
        );
        view.insert_text("", cx);
    });
    cx.run_until_parked();
    assert_eq!(fx.backend.live_players(), 0);
}

#[gpui::test]
fn a_mismatched_extension_stays_a_plain_link_and_opens_nothing(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(
        cx,
        "![video](fake.mp4)\n",
        &[("fake.mp4", b"plain text, not a video".to_vec())],
    );
    assert_eq!(fx.backend.opened().len(), 0);
    assert!(
        fx.view
            .read_with(cx, |v, _| v.visible_players_for_test().is_empty())
    );
}

#[gpui::test]
fn an_unsupported_file_shows_a_placeholder_and_is_never_reopened(cx: &mut TestAppContext) {
    let dir_files = [("a.wav", wav()), ("b.wav", wav())];
    let (fx, cx) = fixture(cx, "![a](a.wav)\n\ntail\n", &dir_files);
    assert_eq!(fx.backend.opened().len(), 1);
    // The next open fails; a retry would succeed and show up as a second open.
    fx.backend
        .fail_next_open(OpenError::Unsupported("no codec".into()));
    fx.view.update(cx, |view, cx| {
        view.set_selections(SelectionSet::caret(BufferOffset::new(13)), cx);
        view.insert_text("![b](b.wav)\n\n", cx);
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }
    assert_eq!(fx.backend.opened().len(), 1, "the failure is final");
    assert_eq!(
        fx.view
            .read_with(cx, |v, _| v.visible_players_for_test().len()),
        2
    );
    assert_eq!(fx.view.read_with(cx, |v, _| v.open_players_for_test()), 1);
}

#[gpui::test]
fn a_missing_file_keeps_its_alt_text_and_is_not_retried(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "![a](gone.m4a)\n", &[]);
    assert_eq!(fx.backend.opened().len(), 0);
    // Nothing exists to classify, so the ordinary image projection (alt text)
    // stays and there is no retry loop.
    for _ in 0..3 {
        cx.run_until_parked();
    }
    assert_eq!(fx.backend.opened().len(), 0);
    assert_eq!(fx.view.read_with(cx, |v, _| v.open_players_for_test()), 0);
}

#[gpui::test]
fn a_crlf_document_gets_its_player(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(
        cx,
        "intro\r\n\r\n![x](a.wav)\r\n\r\ntail\r\n",
        &[("a.wav", wav())],
    );
    assert_eq!(fx.backend.live_players(), 1);
    assert_eq!(
        fx.view
            .read_with(cx, |v, _| v.visible_players_for_test().len()),
        1
    );
}

#[gpui::test]
fn an_embed_in_a_list_item_gets_a_player(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "- ![x](a.wav)\n\ntail\n", &[("a.wav", wav())]);
    assert_eq!(fx.backend.live_players(), 1);
    assert_eq!(
        fx.view
            .read_with(cx, |v, _| v.visible_players_for_test().len()),
        1
    );
}

#[gpui::test]
fn an_embed_in_a_quote_gets_a_player(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "> ![x](a.wav)\n\ntail\n", &[("a.wav", wav())]);
    assert_eq!(fx.backend.live_players(), 1);
    assert_eq!(
        fx.view
            .read_with(cx, |v, _| v.visible_players_for_test().len()),
        1
    );
}

#[gpui::test]
fn more_visible_players_than_the_budget_stay_open_without_churn(cx: &mut TestAppContext) {
    let names: Vec<String> = (0..10).map(|n| format!("p{n}.wav")).collect();
    let mut markdown: String = names.iter().map(|n| format!("![{n}]({n})\n\n")).collect();
    markdown.push_str("tail\n");
    let files: Vec<(&str, Vec<u8>)> = names.iter().map(|n| (n.as_str(), wav())).collect();
    let (fx, cx) = fixture_sized(cx, &markdown, &files, 1600.0);
    // A caret touching an embed shows its source, so park it on the last line.
    fx.view.update(cx, |view, cx| {
        view.set_selections(SelectionSet::caret(BufferOffset::new(markdown.len())), cx);
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }
    assert_eq!(
        fx.view
            .read_with(cx, |v, _| v.visible_players_for_test().len()),
        10
    );
    assert_eq!(
        fx.backend.live_players(),
        10,
        "no visible player was evicted"
    );
    assert_eq!(fx.backend.opened().len(), 10, "and none was reopened");
}

fn document_text(fx: &Fixture, cx: &mut VisualTestContext) -> String {
    fx.model.read_with(cx, |model, _| {
        let document = model.document(fx.doc).expect("document");
        document
            .text()
            .slice(BufferOffset::ZERO..document.text().end())
            .into_owned()
    })
}

fn visible(fx: &Fixture, cx: &mut VisualTestContext) -> usize {
    fx.view
        .read_with(cx, |v, _| v.visible_players_for_test().len())
}

/// Caret movement, typing and IME composition right before and after an
/// island inside a container keep the text exact and the island honest.
#[gpui::test]
fn editing_next_to_an_island_in_a_list_item(cx: &mut TestAppContext) {
    edit_next_to_island(cx, "- ");
}

#[gpui::test]
fn editing_next_to_an_island_in_a_quote(cx: &mut TestAppContext) {
    edit_next_to_island(cx, "> ");
}

fn edit_next_to_island(cx: &mut TestAppContext, marker: &str) {
    {
        let text = format!("{marker}![x](a.wav)\n\ntail\n");
        let start = marker.len();
        let end = start + "![x](a.wav)".len();
        let (fx, cx) = fixture(cx, &text, &[("a.wav", wav())]);
        fx.view.update(cx, |view, cx| {
            view.set_selections(SelectionSet::caret(BufferOffset::new(text.len())), cx);
        });
        cx.run_until_parked();
        assert_eq!(
            visible(&fx, cx),
            1,
            "{marker:?}: island with the caret away"
        );

        // Caret right before the island: its source is shown, no island.
        fx.view.update(cx, |view, cx| {
            view.set_selections(SelectionSet::caret(BufferOffset::new(start)), cx);
        });
        cx.run_until_parked();
        assert_eq!(
            visible(&fx, cx),
            0,
            "{marker:?}: caret before reveals source"
        );

        // IME composition at that spot: the marked text lands before the
        // embed and the rest is untouched; committing keeps it exact.
        fx.view.update_in(cx, |view, window, cx| {
            view.replace_and_mark_text_in_range(None, "你", None, window, cx);
        });
        assert_eq!(
            document_text(&fx, cx),
            format!("{marker}你![x](a.wav)\n\ntail\n")
        );
        fx.view.update_in(cx, |view, window, cx| {
            view.replace_text_in_range(None, "你好", window, cx);
        });
        assert_eq!(
            document_text(&fx, cx),
            format!("{marker}你好![x](a.wav)\n\ntail\n")
        );

        // Typing after the island (caret at its end, after the new text).
        let after = end + "你好".len();
        fx.view.update(cx, |view, cx| {
            view.set_selections(SelectionSet::caret(BufferOffset::new(after)), cx);
            assert!(view.insert_text("!", cx));
        });
        assert_eq!(
            document_text(&fx, cx),
            format!("{marker}你好![x](a.wav)!\n\ntail\n")
        );
        cx.run_until_parked();
        // The paragraph now has other text, so it is not a standalone embed.
        assert_eq!(visible(&fx, cx), 0, "{marker:?}: no island among text");
    }
}
