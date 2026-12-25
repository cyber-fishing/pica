#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use pica_buffer::{BufferOffset, Revision};
use pica_workbench::render_queue::Slot;

use super::*;
use crate::test_support::wait_until;
use crate::theme::WorkbenchTheme;

fn settle_hub(hub: &RichIslandHub) {
    wait_until(15, 4, "RichIslandHub settle", || {
        hub.poll(1.0);
        hub.is_settled()
    });
    hub.poll(1.0);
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
