#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use pica_buffer::{BufferMetadata, BufferOffset, Revision, Rope, Selection, SelectionSet};
use pica_editor::DocumentSession;
use pica_workbench::render_queue::Slot;
use pica_workspace::{WorkspaceConfig, WorkspaceSession};

use super::*;
use crate::plugins::{PluginTransition, ids};
use crate::theme::WorkbenchTheme;

fn settle_hub(hub: &RichIslandHub) {
    let start = Instant::now();
    while !hub.is_settled() {
        hub.poll(1.0);
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "RichIslandHub did not settle in time"
        );
        thread::sleep(Duration::from_millis(4));
    }
    hub.poll(1.0);
}

fn wav_bytes(sample_rate: u32, frames: usize) -> Vec<u8> {
    let data_bytes = (frames * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    out.resize(44 + data_bytes as usize, 0);
    out
}

#[test]
fn hub_installs_waker_polls_all_stores_and_syncs_theme_epoch() {
    let hub = RichIslandHub::new_for_test();
    let wakes = Arc::new(AtomicUsize::new(0));
    hub.install_waker({
        let wakes = Arc::clone(&wakes);
        Arc::new(move || {
            wakes.fetch_add(1, Ordering::SeqCst);
        })
    });

    let theme = WorkbenchTheme::new(false);
    let math_key = MathKey::new("a^2 + b^2 = c^2", true, 18.0, theme.ink, 1.0);
    assert!(matches!(hub.math.lookup(&math_key), Slot::Pending));

    let _ = hub
        .mermaid
        .render_card("hub-m", "flowchart TD\n  A --> B", theme, 640.0);

    let code = CodeSource::from_plain(
        "fn add(a: i32, b: i32) -> i32 { a + b }",
        BufferOffset::ZERO,
    )
    .unwrap();
    let _ = hub.highlight.lookup(&code, "rust", Revision::new(1));

    settle_hub(&hub);
    assert!(wakes.load(Ordering::SeqCst) >= 1);
    assert!(matches!(hub.math.lookup(&math_key), Slot::Ready(_)));
    assert_eq!(hub.mermaid.cached_len(), 1);
    assert!(hub.budget.total_bytes() > 0);

    // Theme epoch update clears Mermaid outcomes without touching syntax highlight cache.
    hub.sync_theme_epoch(7);
    assert_eq!(hub.mermaid.cached_len(), 0);
    #[cfg(feature = "syntax-highlighting")]
    assert_eq!(hub.highlight.stats().ready, 1);
}

#[test]
fn hub_shared_memory_budget_coordinates_eviction_and_idle_release() {
    let hub = RichIslandHub::with_budget_for_test(64 * 1024);
    let theme = WorkbenchTheme::new(false);

    let math_key = MathKey::new(
        "\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}",
        true,
        22.0,
        theme.ink,
        2.0,
    );
    let _ = hub.math.lookup(&math_key);
    let _ = hub.mermaid.render_card(
        "budget-m",
        "flowchart LR\n  A[Alpha] --> B[Beta] --> C[Gamma]",
        theme,
        640.0,
    );
    settle_hub(&hub);

    // Combined cache footprint is bounded by the shared 64 KiB cap after enforcement.
    assert!(
        hub.budget.total_bytes() <= hub.budget.limit_bytes(),
        "total_bytes {} exceeded limit {}",
        hub.budget.total_bytes(),
        hub.budget.limit_bytes()
    );

    // Releasing idle caches zeroes every subsystem account cleanly.
    hub.release_idle_caches();
    assert_eq!(hub.budget.total_bytes(), 0);
    assert_eq!(hub.math.resident_bytes(), 0);
    assert_eq!(hub.mermaid.resident_bytes(), 0);
}

#[test]
fn hub_apply_plugin_transition_targets_only_disabled_subsystems() {
    let hub = RichIslandHub::new_for_test();
    let theme = WorkbenchTheme::new(false);

    // Populate Mermaid, Math, Highlight, and an active playing WAV audio embed.
    let math_key = MathKey::new("E = mc^2", true, 18.0, theme.ink, 1.0);
    let _ = hub.math.lookup(&math_key);
    let _ = hub
        .mermaid
        .render_card("hub-t", "flowchart LR\n  X --> Y", theme, 640.0);
    let code = CodeSource::from_plain("let x = 1;", BufferOffset::ZERO).unwrap();
    let _ = hub.highlight.lookup(&code, "rust", Revision::new(1));

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ws");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("note.md"), "# note\n").unwrap();
    fs::write(root.join("sound.wav"), wav_bytes(8_000, 32_000)).unwrap();
    let ws = WorkspaceSession::open(&root, WorkspaceConfig::default()).unwrap();
    let note = ws.resolve("note.md").unwrap();
    let media = ws.media_files(&note);
    let src = "![voice](sound.wav)\n";
    let mut doc = DocumentSession::new(
        Rope::from(src),
        BufferMetadata::default(),
        WorkspaceConfig::default().dialect,
    );
    let pane = doc.attach_pane();
    doc.pane_mut(pane)
        .unwrap()
        .set_selections(SelectionSet::single(Selection::caret(BufferOffset::new(
            src.len(),
        ))));
    let embeds = detect_media_embeds(&doc, doc.pane(pane).unwrap());
    hub.media.sync_media(
        "win",
        "note.md",
        doc.revision(),
        &media,
        &embeds,
        IMAGE_BOX_POINTS,
    );

    settle_hub(&hub);
    assert_eq!(hub.mermaid.cached_len(), 1);
    let player = hub.media.player("note.md", "sound.wav").unwrap();
    player.play();
    assert!(player.is_playing());

    // Disabling only Mermaid and Media leaves Math and Highlight intact.
    let before = pica_workbench::plugins::all_plugins_enabled();
    let mut after = before.clone();
    after.set_enabled(ids::MERMAID, false);
    after.set_enabled(ids::MEDIA_PREVIEW, false);
    let diff = PluginTransition::compute(&before, &after);
    hub.apply_plugin_transition(&diff);

    assert_eq!(hub.mermaid.cached_len(), 0);
    assert!(
        !player.is_playing(),
        "media plugin disable must stop active players"
    );
    assert!(matches!(hub.math.lookup(&math_key), Slot::Ready(_)));
    #[cfg(feature = "syntax-highlighting")]
    assert_eq!(hub.highlight.stats().ready, 1);

    // Now disable Math and Code Highlighting.
    let mut after_more = after.clone();
    after_more.set_enabled(ids::MATH_PREVIEW, false);
    after_more.set_enabled(ids::CODE_HIGHLIGHTING, false);
    let diff2 = PluginTransition::compute(&after, &after_more);
    hub.apply_plugin_transition(&diff2);
    assert!(matches!(hub.math.lookup(&math_key), Slot::Pending));
    assert_eq!(hub.highlight.stats().ready, 0);

    // Clean up background work from the re-triggered lookup.
    hub.clear_all();
}
