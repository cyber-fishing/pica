//! Audio and video embeds: content decides the island, a fake backend plays,
//! and playback survives edits above the player (ADR 0004).

#![allow(
    clippy::expect_used,
    reason = "clippy's allow-expect-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AppContext, Context, Entity, EntityInputHandler, IntoElement, Modifiers, MouseButton,
    MouseMoveEvent, ParentElement, Pixels, Point, Render, Styled, TestAppContext,
    VisualTestContext, Window, point, px, size,
};
use pica_buffer::{BufferOffset, Selection, SelectionSet, TextSource};
use pica_editor::ProjectionPolicy;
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
    fixture_sized_configured(cx, markdown, files, height, |_| {})
}

fn fixture_sized_configured<'a>(
    cx: &'a mut TestAppContext,
    markdown: &str,
    files: &[(&str, Vec<u8>)],
    height: f32,
    configure: impl FnOnce(&FakeBackend),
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
    configure(&backend);
    let installed = backend.clone();
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("note_media", true);
            manager.save(settings, cx).expect("enable test plugins");
        });
        pica_ui::keymap::install(cx);
        pica_ui::media::install_backend(Rc::new(installed), cx);
    });
    let model = cx.new(|_| WorkspaceModel::new(session));
    let mut view = None;
    let (_, visual) = cx.add_window_view(|window, cx| {
        let opened = EditorView::open(&model, doc, window, cx).expect("view");
        // Give this view its own render gate: tests in this binary run in
        // parallel, and a shared gate that is full makes a view wait on a
        // retry timer that `run_until_parked` never fires.
        opened.update(cx, |view, _| view.hold_async_for_test(false));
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
fn f6_and_space_operate_visible_players_without_a_mouse(cx: &mut TestAppContext) {
    let markdown = "![a](a.wav)\n\n![b](b.wav)\n\ntail\n";
    let (fx, cx) = fixture(cx, markdown, &[("a.wav", wav()), ("b.wav", wav())]);
    fx.view.update(cx, |view, cx| {
        view.set_selections(SelectionSet::caret(BufferOffset::new(markdown.len())), cx);
    });
    cx.run_until_parked();
    let focus = fx.view.read_with(cx, |view, _| view.focus().clone());
    assert_eq!(fx.backend.opened().len(), 2);
    assert_eq!(visible(&fx, cx), 2);
    let opened = fx.backend.opened();
    let a = opened
        .iter()
        .position(|path| path.file_name().is_some_and(|name| name == "a.wav"))
        .expect("a.wav opened");
    let b = 1 - a;
    cx.update(|window, cx| window.focus(&focus, cx));

    cx.simulate_keystrokes("f6");
    cx.simulate_keystrokes("space");
    assert!(fx.backend.is_playing(a), "F6 then Space plays the first");
    assert!(!fx.backend.is_playing(b));

    cx.simulate_keystrokes("right");
    assert_eq!(fx.backend.position(a), Some(Duration::from_secs(5)));
    cx.simulate_keystrokes("m");
    assert_eq!(fx.backend.commands(a).last(), Some(&"mute"));

    cx.simulate_keystrokes("f6");
    cx.simulate_keystrokes("space");
    assert!(fx.backend.is_playing(b), "the next F6 focuses the second");
    cx.simulate_keystrokes("shift-f6");
    cx.simulate_keystrokes("space");
    assert!(!fx.backend.is_playing(a), "Shift+F6 returns to the first");
    assert!(fx.backend.is_playing(b), "the other player is independent");
}

#[gpui::test]
fn an_ordinary_media_link_never_opens_a_player(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, "[录音](a.wav)\n", &[("a.wav", wav())]);
    assert!(fx.backend.opened().is_empty());
    assert_eq!(visible(&fx, cx), 0);
}

#[gpui::test]
fn projection_theme_and_scrolling_do_not_reset_playback(cx: &mut TestAppContext) {
    let mut markdown = "intro\n\n![a](a.wav)\n\n".to_owned();
    markdown.extend((0..200).map(|index| format!("Paragraph {index} 中文🙂\n\n")));
    let (fx, cx) = fixture_sized(cx, &markdown, &[("a.wav", wav())], 300.0);
    let play = centre_of_play_button(&fx, cx);
    cx.simulate_click(play, Modifiers::none());
    assert!(fx.backend.is_playing(0));

    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::RawSource, cx)
    });
    cx.run_until_parked();
    assert_eq!(visible(&fx, cx), 0, "Source shows the Markdown");
    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::LiveWysiwyg, cx)
    });
    cx.run_until_parked();
    assert_eq!(visible(&fx, cx), 1);
    assert_eq!(fx.backend.opened().len(), 1, "Live did not reopen the file");
    assert!(fx.backend.is_playing(0));

    cx.update(|_, cx| Theme::dark().install(cx));
    fx.view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(fx.backend.opened().len(), 1, "theme kept the same player");
    assert!(fx.backend.is_playing(0));

    fx.view.update(cx, |view, cx| {
        view.reveal(BufferOffset::new(markdown.len()), cx)
    });
    cx.run_until_parked();
    assert!(fx.view.read_with(cx, |view, _| view.stats().scroll_top) > 0.0);
    assert_eq!(visible(&fx, cx), 0, "the island is off screen");
    assert_eq!(fx.backend.opened().len(), 1, "scrolling did not release it");
    assert!(
        fx.backend.is_playing(0),
        "off-screen playback was not reset"
    );

    fx.view
        .update(cx, |view, cx| view.reveal(BufferOffset::ZERO, cx));
    cx.run_until_parked();
    assert_eq!(visible(&fx, cx), 1);
    assert_eq!(fx.backend.opened().len(), 1);
    assert!(fx.backend.is_playing(0));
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
fn unsafe_media_keeps_its_static_fallback_in_live_and_source(cx: &mut TestAppContext) {
    let markdown = "intro\n\n![secret](../secret.wav)\n\ntail\n";
    let (fx, cx) = fixture(cx, markdown, &[]);
    assert!(fx.backend.opened().is_empty());
    assert_eq!(visible(&fx, cx), 0);
    assert_eq!(document_text(&fx, cx), markdown);

    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::RawSource, cx)
    });
    cx.run_until_parked();
    assert_eq!(document_text(&fx, cx), markdown);
    fx.view.update(cx, |view, cx| {
        view.set_projection(ProjectionPolicy::LiveWysiwyg, cx)
    });
    cx.run_until_parked();
    assert_eq!(visible(&fx, cx), 0);
    assert!(fx.backend.opened().is_empty());
}

#[gpui::test]
fn unsupported_and_corrupt_states_survive_projection_and_theme_changes(cx: &mut TestAppContext) {
    for (error, status) in [
        (
            OpenError::Unsupported("no codec".into()),
            "media.unsupported",
        ),
        (OpenError::Corrupt("bad stream".into()), "media.corrupt"),
    ] {
        let files = [("a.wav", wav()), ("b.wav", wav())];
        let (fx, cx) = fixture(cx, "![a](a.wav)\n\ntail\n", &files);
        assert_eq!(fx.backend.opened().len(), 1, "the good player opened");
        fx.backend.fail_next_open(error);
        fx.view.update(cx, |view, cx| {
            view.set_selections(SelectionSet::caret(BufferOffset::new(13)), cx);
            view.insert_text("![b](b.wav)\n\n", cx);
        });
        for _ in 0..5 {
            cx.run_until_parked();
        }
        let status_keys =
            |view: &EditorView, _: &gpui::App| view.displayed_player_statuses_for_test();
        let expected = vec![None, Some(status)];
        assert_eq!(visible(&fx, cx), 2);
        assert_eq!(fx.view.read_with(cx, status_keys), expected);
        assert_eq!(fx.backend.opened().len(), 1, "failure was not retried");
        assert_eq!(
            fx.view
                .read_with(cx, |view, _| view.open_players_for_test()),
            1
        );

        fx.view.update(cx, |view, cx| {
            view.set_projection(ProjectionPolicy::RawSource, cx)
        });
        cx.run_until_parked();
        assert_eq!(visible(&fx, cx), 0);
        fx.view.update(cx, |view, cx| {
            view.set_projection(ProjectionPolicy::LiveWysiwyg, cx)
        });
        cx.run_until_parked();
        assert_eq!(fx.view.read_with(cx, status_keys), expected);

        cx.update(|_, cx| Theme::dark().install(cx));
        fx.view.update(cx, |_, cx| cx.notify());
        for _ in 0..3 {
            cx.run_until_parked();
        }
        assert_eq!(fx.view.read_with(cx, status_keys), expected);
        assert_eq!(fx.backend.opened().len(), 1, "failure was not retried");
    }
}

#[gpui::test]
fn an_initial_backend_failure_still_has_a_stable_placeholder(cx: &mut TestAppContext) {
    let markdown = "intro\n\n![a](a.wav)\n\ntail\n";
    let (fx, cx) = fixture_sized_configured(cx, markdown, &[("a.wav", wav())], 600.0, |backend| {
        backend.fail_next_open(OpenError::Unsupported("no codec".into()))
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }
    assert_eq!(visible(&fx, cx), 1);
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.displayed_player_statuses_for_test()),
        [Some("media.unsupported")]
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

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend(kind);
    out.extend(body);
    out
}

/// A tiny ISO BMFF file with a video track: content probing calls it video.
fn mp4() -> Vec<u8> {
    let mut hdlr = vec![0_u8; 8];
    hdlr.extend(b"vide");
    hdlr.extend([0_u8; 12]);
    let mdia = boxed(b"mdia", &boxed(b"hdlr", &hdlr));
    [
        boxed(b"ftyp", b"isom\0\0\0\0isom"),
        boxed(b"moov", &boxed(b"trak", &mdia)),
    ]
    .concat()
}

#[gpui::test]
fn a_video_embed_never_plays_without_input(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(
        cx,
        "intro\n\n![clip](clip.mp4)\n\ntail\n",
        &[("clip.mp4", mp4())],
    );
    fx.backend.set_video_size((320, 180));
    for _ in 0..5 {
        fx.backend.advance(Duration::from_secs(2));
        fx.view
            .update(cx, |view, cx| view.poll_players_for_test(cx));
        cx.run_until_parked();
    }
    assert_eq!(fx.backend.opened().len(), 1);
    assert!(
        fx.backend.commands(0).is_empty(),
        "{:?}",
        fx.backend.commands(0)
    );
    assert!(!fx.backend.is_playing(0));
    assert_eq!(fx.backend.position(0), Some(Duration::ZERO));
}

#[gpui::test]
fn the_press_that_focuses_the_editor_does_not_toggle_a_video(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(
        cx,
        "intro\n\n![clip](clip.mp4)\n\ntail\n",
        &[("clip.mp4", mp4())],
    );
    let bounds = fx
        .view
        .read_with(cx, |view, _| view.first_player_bounds_for_test())
        .expect("a video island");
    // The picture, well above the control bar.
    let picture = point(bounds.origin.x + px(40.0), bounds.origin.y + px(10.0));
    cx.simulate_click(picture, Modifiers::none());
    assert!(
        fx.backend.commands(0).is_empty(),
        "a focusing press only focuses"
    );
    cx.simulate_click(picture, Modifiers::none());
    assert_eq!(
        fx.backend.commands(0),
        ["play"],
        "a press on a focused editor toggles"
    );
}

#[gpui::test]
fn space_typed_next_to_an_island_is_text_not_a_player_command(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(
        cx,
        "intro\n\n![clip](clip.mp4)\n\ntail\n",
        &[("clip.mp4", mp4())],
    );
    let focus = fx.view.read_with(cx, |view, _| view.focus().clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    // Caret at the end of the embed's line: adjacent to the island.
    let end = "intro\n\n![clip](clip.mp4)".len();
    fx.view.update(cx, |view, cx| {
        view.set_selections(SelectionSet::caret(BufferOffset::new(end)), cx);
    });
    cx.simulate_keystrokes("space");
    cx.run_until_parked();
    assert!(
        fx.backend.commands(0).is_empty(),
        "{:?}",
        fx.backend.commands(0)
    );
    assert!(
        document_text(&fx, cx).contains("![clip](clip.mp4) "),
        "the space was typed"
    );
}

fn track_point(fx: &Fixture, cx: &VisualTestContext, fraction: f32) -> Point<Pixels> {
    let (left, right, y) = fx
        .view
        .read_with(cx, |view, _| view.progress_track_for_test())
        .expect("a progress track");
    point(px(left + (right - left) * fraction), px(y))
}

fn drag_to(fx: &Fixture, cx: &mut VisualTestContext, fraction: f32) {
    let position = track_point(fx, cx, fraction);
    drag_point(cx, position);
}

fn drag_point(cx: &mut VisualTestContext, position: Point<Pixels>) {
    cx.simulate_event(MouseMoveEvent {
        position,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::none(),
    });
    cx.run_until_parked();
}

fn shown(fx: &Fixture, cx: &mut VisualTestContext) -> Duration {
    fx.view
        .read_with(cx, |view, _| view.displayed_player_for_test())
        .expect("a ready player")
        .position
}

fn scrub_fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let (fx, cx) = fixture(cx, "intro\n\n![a](a.wav)\n\ntail\n", &[("a.wav", wav())]);
    // The doc is 60 s long in the fake; seeks complete only when told to.
    fx.backend.delay_seeks(true);
    (fx, cx)
}

#[gpui::test]
fn a_drag_shows_its_own_position_until_the_backend_catches_up(cx: &mut TestAppContext) {
    let (fx, cx) = scrub_fixture(cx);
    let start = track_point(&fx, cx, 0.25);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    drag_to(&fx, cx, 0.75);
    assert_eq!(
        fx.backend.position(0),
        Some(Duration::ZERO),
        "backend still at the old place"
    );
    let target = shown(&fx, cx);
    assert!(
        (target.as_secs_f32() - 45.0).abs() < 1.0,
        "the bar shows the drag position, not the polled one: {target:?}"
    );

    cx.simulate_mouse_up(
        track_point(&fx, cx, 0.75),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    // Released, the backend has not completed the seek: no snap-back.
    fx.view
        .update(cx, |view, cx| view.poll_players_for_test(cx));
    cx.run_until_parked();
    assert!((shown(&fx, cx).as_secs_f32() - 45.0).abs() < 1.0);
    let commands = fx.backend.commands(0);
    assert_eq!(
        commands.iter().filter(|c| **c == "seek_exact").count(),
        1,
        "exactly one exact seek on release: {commands:?}"
    );
    assert_eq!(commands.last(), Some(&"seek_exact"));

    // Once the backend reports the position, the bar follows the player.
    fx.backend.finish_seeks();
    fx.view
        .update(cx, |view, cx| view.poll_players_for_test(cx));
    cx.run_until_parked();
    assert!((shown(&fx, cx).as_secs_f32() - 45.0).abs() < 1.0);
    assert!(!fx.backend.is_playing(0), "paused stays paused");
}

#[gpui::test]
fn a_click_jumps_exactly_to_the_point(cx: &mut TestAppContext) {
    let (fx, cx) = scrub_fixture(cx);
    let at = track_point(&fx, cx, 0.5);
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(fx.backend.commands(0).last(), Some(&"seek_exact"));
    fx.backend.finish_seeks();
    let position = fx.backend.position(0).expect("player").as_secs_f32();
    assert!((position - 30.0).abs() < 1.0, "{position}");
}

#[gpui::test]
fn preview_seeks_while_dragging_are_throttled(cx: &mut TestAppContext) {
    let (fx, cx) = scrub_fixture(cx);
    cx.simulate_mouse_down(
        track_point(&fx, cx, 0.0),
        MouseButton::Left,
        Modifiers::none(),
    );
    for step in 1..=100 {
        let position = track_point(&fx, cx, step as f32 / 100.0);
        cx.simulate_event(MouseMoveEvent {
            position,
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::none(),
        });
    }
    let previews = fx
        .backend
        .commands(0)
        .iter()
        .filter(|c| **c == "seek")
        .count();
    assert!(previews <= 3, "100 moves made {previews} preview seeks");
}

#[gpui::test]
fn a_drag_keeps_tracking_outside_the_island_and_never_selects_text(cx: &mut TestAppContext) {
    let (fx, cx) = scrub_fixture(cx);
    cx.simulate_mouse_down(
        track_point(&fx, cx, 0.1),
        MouseButton::Left,
        Modifiers::none(),
    );
    let (_, right, y) = fx
        .view
        .read_with(cx, |v, _| v.progress_track_for_test())
        .expect("track");
    // Far to the right of the track and well below the island.
    drag_point(cx, point(px(right + 200.0), px(y + 300.0)));
    let target = shown(&fx, cx);
    assert!(
        (target.as_secs_f32() - 60.0).abs() < 0.5,
        "clamped to the end: {target:?}"
    );
    let selection = fx.view.read_with(cx, |v, cx| v.selections(cx).primary());
    assert!(selection.is_empty(), "no text selection was started");
}

#[gpui::test]
fn escape_cancels_a_drag_back_to_where_it_started(cx: &mut TestAppContext) {
    let (fx, cx) = scrub_fixture(cx);
    cx.simulate_mouse_down(
        track_point(&fx, cx, 0.0),
        MouseButton::Left,
        Modifiers::none(),
    );
    drag_to(&fx, cx, 0.8);
    assert!(shown(&fx, cx) > Duration::from_secs(40));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    fx.backend.finish_seeks();
    assert_eq!(shown(&fx, cx), Duration::ZERO);
    assert_eq!(fx.backend.position(0), Some(Duration::ZERO));
    // The release afterwards does nothing.
    cx.simulate_mouse_up(
        track_point(&fx, cx, 0.8),
        MouseButton::Left,
        Modifiers::none(),
    );
    let seeks = fx
        .backend
        .commands(0)
        .iter()
        .filter(|c| **c == "seek_exact")
        .count();
    assert_eq!(seeks, 1, "only the cancel's seek back to the start");
}

#[gpui::test]
fn playing_keeps_playing_through_a_scrub(cx: &mut TestAppContext) {
    let (fx, cx) = scrub_fixture(cx);
    let play = centre_of_play_button(&fx, cx);
    cx.simulate_click(play, Modifiers::none());
    assert!(fx.backend.is_playing(0));
    cx.simulate_mouse_down(
        track_point(&fx, cx, 0.2),
        MouseButton::Left,
        Modifiers::none(),
    );
    drag_to(&fx, cx, 0.6);
    cx.simulate_mouse_up(
        track_point(&fx, cx, 0.6),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    assert!(fx.backend.is_playing(0), "playback was not interrupted");
}

#[gpui::test]
fn disabling_note_media_releases_players_and_preserves_the_embed(cx: &mut TestAppContext) {
    let markdown = "intro\n\n![recording](recording.wav)\n";
    let (fx, cx) = fixture(cx, markdown, &[("recording.wav", wav())]);
    assert_eq!(fx.backend.live_players(), 1);
    let set_enabled = |cx: &mut VisualTestContext, enabled| {
        cx.update(|_, cx| {
            pica_ui::SettingsManager::ensure(cx).update(cx, |manager, cx| {
                let mut settings = manager.settings().clone();
                settings.plugins.set_enabled("note_media", enabled);
                manager.save(settings, cx).expect("save plugin choice");
            });
        });
        cx.run_until_parked();
    };
    set_enabled(cx, false);
    assert_eq!(fx.backend.live_players(), 0);
    assert!(
        fx.view
            .read_with(cx, |view, _| view.visible_players_for_test().is_empty())
    );
    assert_eq!(
        fx.model.read_with(cx, |model, _| {
            model.document(fx.doc).expect("note").text().to_string()
        }),
        markdown
    );
    set_enabled(cx, true);
    assert_eq!(fx.backend.live_players(), 1);
}
