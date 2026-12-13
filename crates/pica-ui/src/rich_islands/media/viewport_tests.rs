#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::rich_islands::async_store::lock;
use crate::test_support::{MINIMAL_PNG_BYTES, TestWorkbench, minimal_wav_bytes, wait_until};
use pica_editor::ProjectionPolicy;
use rune::Env;

fn note(source: &str) -> TestWorkbench {
    TestWorkbench::new()
        .with_file("note.md", source)
        .unwatched()
        .enable_plugin(pica_workbench::plugins::ids::NOTE_MEDIA)
        .open_markdown("note.md")
        .projection(ProjectionPolicy::Reading)
}

#[test]
fn large_note_media_rechecks_the_last_edit_even_after_input_stops() {
    let source = format!("![封面](a.png)\n\n{}\n", "正文".repeat(12000));
    let (_tmp, state) = note(&source)
        .with_file("a.png", MINIMAL_PNG_BYTES)
        .with_file("b.png", MINIMAL_PNG_BYTES)
        .live()
        .into_state();
    let mut rt = crate::window::app(state).headless_runtime((1024., 768.), Env::new(false, 1.));
    rt.frame(0.);
    let window_key = crate::state::MAIN_WINDOW_KEY;
    let latest = |s: &crate::state::WorkbenchState| {
        s.windows[window_key].sub.last_media_sync.as_ref().unwrap()[0].revision
    };
    let before = latest(&rt.state);
    let offset = pica_buffer::BufferOffset::new(source.find("a.png").unwrap());
    rt.update(|s, _| {
        assert!(s.select_buffer_range(offset..offset + 1, false));
        assert!(s.insert_text("b"));
    });
    rt.frame(0.05);
    assert_eq!(
        latest(&rt.state),
        before,
        "revision-only scans should coalesce"
    );
    assert!(
        rt.next_wake()
            .is_some_and(|delay| delay.as_secs_f64() <= 0.41)
    );
    rt.frame(0.45);
    assert!(
        latest(&rt.state) > before,
        "stale media after the last keystroke"
    );
    assert!(
        rt.state
            .app
            .islands
            .media
            .snapshot("note.md", "a.png")
            .is_none()
    );
    assert!(
        rt.state
            .app
            .islands
            .media
            .snapshot("note.md", "b.png")
            .is_some()
    );
}

#[test]
fn virtual_media_reloads_after_jumping_to_end_and_back_without_dropping_player() {
    let src = format!(
        "# 图文\n\n![封面](first.png)\n\n![播客](music.wav)\n\n{}![结尾](last.png)\n",
        "中间段落\n\n".repeat(160)
    );
    let (_tmp, state) = note(&src)
        .with_file("first.png", MINIMAL_PNG_BYTES)
        .with_file("last.png", MINIMAL_PNG_BYTES)
        .with_file("music.wav", minimal_wav_bytes(8000, 80000))
        .into_state();
    let mut rt = crate::window::app(state).headless_runtime((1100., 900.), Env::new(false, 1.));
    rt.frame(0.);
    let store = rt.state.app.islands.media.clone();
    let ready = |path| {
        matches!(
            store.snapshot("note.md", path),
            Some(MediaSlot::ImageReady { .. })
        )
    };
    wait_until(8, 4, "first image and player", || {
        rt.frame(1. / 60.);
        ready("first.png") && store.player("note.md", "music.wav").is_some()
    });
    assert!(store.snapshot("note.md", "last.png").is_none());
    let player = store.player("note.md", "music.wav").unwrap();
    player.play();
    let (x, y) = rt.find("document-scroll").unwrap();
    for (delta, wanted, old) in [
        (-50000., "last.png", "first.png"),
        (50000., "first.png", "last.png"),
    ] {
        rt.wheel(x, y, delta);
        wait_until(8, 4, wanted, || {
            rt.frame(1. / 60.);
            ready(wanted) && store.snapshot("note.md", old).is_none()
        });
        assert!(player.is_playing());
    }
    player.stop();
}

#[test]
fn encoded_backlog_stops_before_poll_and_resumes_as_decode_slots_open() {
    let mut fixture = TestWorkbench::new();
    let mut src = String::new();
    for i in 0..12 {
        let path = format!("images/{i}.png");
        fixture = fixture.with_file(&path, MINIMAL_PNG_BYTES);
        src.push_str(&format!("![]({path})\n\n"));
    }
    let (_tmp, state) = fixture
        .with_file("note.md", src)
        .unwatched()
        .open_markdown("note.md")
        .projection(ProjectionPolicy::Reading)
        .into_state();
    let path = state.workspace.resolve("note.md").unwrap();
    let media = state.workspace.media_files(&path);
    use crate::state::WorkbenchRead as _;
    let (doc, pane) = state
        .document_and_pane(state.active_document().unwrap())
        .unwrap();
    let embeds = detect_media_embeds(doc, pane);
    let store = MediaIslandStore::new_silent_for_test();
    store.sync_media("win", "note.md", doc.revision(), &media, &embeds, 760.);
    wait_until(8, 4, "bounded read backlog", || {
        lock(&store.shared.inner).in_flight_fetches == 0
    });
    {
        let inner = lock(&store.shared.inner);
        assert_eq!(inner.queued_fetches.len(), 12 - MAX_IN_FLIGHT_FETCHES);
        assert_eq!(
            inner
                .slots
                .values()
                .filter(|e| matches!(e.state, store::EntryState::FetchedImage { .. }))
                .count(),
            MAX_IN_FLIGHT_FETCHES
        );
    }
    wait_until(8, 4, "all reads resume", || {
        store.poll(1.);
        store.is_settled()
    });
    for e in embeds {
        assert!(matches!(
            store.snapshot("note.md", &e.destination),
            Some(MediaSlot::ImageReady { .. })
        ));
    }
}

#[test]
fn split_panes_request_both_ends_without_loading_the_gap() {
    use crate::state::WorkbenchRead as _;
    let gap = "段落\n\n".repeat(90);
    let src = format!("![](start.png)\n\n{gap}![](middle.png)\n\n{gap}![](end.png)\n");
    let (_tmp, mut state) = note(&src).into_state();
    let id = state.active_document().unwrap();
    let doc = state.workspace.document_mut(id).unwrap();
    let a = doc.attach_pane();
    let b = doc.attach_pane();
    let total = doc.syntax().top_level_count();
    let mut views = MediaViewports::default();
    views.observe(id, a, 0..10);
    views.observe(id, b, total - 10..total);
    let left = (ProjectionPolicy::Reading, views.range(id, a, total));
    let right = (ProjectionPolicy::LiveWysiwyg, views.range(id, b, total));
    let store = MediaIslandStore::new_silent_for_test();
    let both = views.sync_document(id, doc, "note.md", &store, &[left.clone(), right]);
    assert_eq!(
        both.iter()
            .map(|e| e.destination.as_str())
            .collect::<Vec<_>>(),
        ["start.png", "end.png"]
    );
    views.retain(&[(id, a)]);
    let only = views.sync_document(id, doc, "note.md", &store, &[left]);
    assert_eq!(only.len(), 1);
    assert_eq!(only[0].destination, "start.png");
    assert_eq!(views.range(id, b, total), 0..16);
    assert!(
        views
            .sync_document(id, doc, "note.md", &store, &[])
            .is_empty()
    );
}
