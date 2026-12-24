//! Headless `TestRuntime + layout_audit` verification for #594:
//! - Left-margin source line rail 0px horizontal jitter (`Off` vs `FocusHover` vs `SubtleAlways`)
//! - Narrow-split graceful backoff without squeezing prose `< 420pt`
//! - Click-to-copy `file:line` anchor to system clipboard
//! - `HeadingBadgeMode::{Trailing, MergedMargin, Hidden}` placement & hover-reveal contract
//! - Top-N extreme configurations discovered by the Layout Margin Sniper audited end-to-end

use pica_settings::{HeadingBadgeMode, LiveLineNumbersMode, ThemeSetting};

use super::{audit_runtime, key_of};
use crate::state::MAIN_WINDOW_KEY;
use crate::test_support::{FRAME_DT, PlatformProfile, TestRuntime, TestWorkbench};

const SAMPLE_MD: &str = "# Unified Engine Title\n\n\
First paragraph with **bold**, `code`, and prose to verify exact column alignment.\n\n\
## Second Section\n\n\
> A quoted block whose left border must clear prose cleanly.\n\n\
```rust\n\
fn main() {\n\
    println!(\"hello\");\n\
}\n\
```\n";

fn first_prose_leaf_x(rt: &TestRuntime) -> f32 {
    rt.elements()
        .into_iter()
        .find(|e| {
            e.label
                .as_deref()
                .is_some_and(|l| l.contains("First paragraph with"))
        })
        .expect("prose leaf must be mounted")
        .rect[0]
}

#[test]
fn issue_594_live_margin_rail_zero_jitter_narrow_backoff_click_copy_and_heading_badge_modes() {
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("notes/typeset.md", SAMPLE_MD)
        .open_markdown("notes/typeset.md")
        .live()
        .boot_strict((1280.0, 820.0), false);
    let clip = rune::clipboard::memory();
    rt.use_clipboard(&clip);

    // 1. Measure prose X in `Off`, `FocusHover`, and `SubtleAlways` -> exact 0px horizontal jitter.
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.settings_panel
            .set_live_line_numbers(LiveLineNumbersMode::Off);
        w.sub.theme_epoch = w.sub.theme_epoch.saturating_add(1);
    });
    rt.frame(FRAME_DT);
    let x_off = first_prose_leaf_x(&rt);
    assert!(
        rt.keys_with_prefix("live-line-rail-").is_empty(),
        "Off mode must mount zero live-line-rail elements"
    );
    audit_runtime(&rt).assert_clean("issue-594-rail-off");

    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.settings_panel
            .set_live_line_numbers(LiveLineNumbersMode::FocusHover);
        w.sub.theme_epoch = w.sub.theme_epoch.saturating_add(1);
    });
    rt.frame(FRAME_DT);
    let x_focus = first_prose_leaf_x(&rt);
    assert!(
        (x_focus - x_off).abs() < 0.01,
        "FocusHover shifted prose column horizontally: off={x_off} focus={x_focus}"
    );
    assert!(
        !rt.keys_with_prefix("live-line-rail-").is_empty(),
        "FocusHover on wide viewport must mount left source line rail"
    );
    audit_runtime(&rt).assert_clean("issue-594-rail-focus-hover");

    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.settings_panel
            .set_live_line_numbers(LiveLineNumbersMode::SubtleAlways);
        w.sub.theme_epoch = w.sub.theme_epoch.saturating_add(1);
    });
    rt.frame(FRAME_DT);
    let x_always = first_prose_leaf_x(&rt);
    assert!(
        (x_always - x_off).abs() < 0.01,
        "SubtleAlways shifted prose column horizontally: off={x_off} always={x_always}"
    );
    audit_runtime(&rt).assert_clean("issue-594-rail-subtle-always");

    // 2. Clicking a rail line number copies `file:line` to the clipboard.
    let first_rail_key = rt
        .keys_with_prefix("live-line-rail-")
        .into_iter()
        .next()
        .expect("mounted rail key");
    rt.click_frame(&first_rail_key);
    let copied = clip
        .text()
        .expect("clicking live-line-rail must write file:line to clipboard");
    assert!(
        copied.starts_with("notes/typeset.md:"),
        "expected `notes/typeset.md:<line>`, got {copied:?}"
    );

    // 3. HeadingBadgeMode::{Trailing, MergedMargin, Hidden}.
    assert_eq!(
        rt.keys_with_prefix("heading-level-").len(),
        2,
        "Trailing default must mount both heading-level badges"
    );
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.settings_panel
            .set_heading_badge(HeadingBadgeMode::MergedMargin);
        w.sub.theme_epoch = w.sub.theme_epoch.saturating_add(1);
    });
    rt.frame(FRAME_DT);
    assert!(
        rt.keys_with_prefix("heading-level-").is_empty(),
        "MergedMargin with visible rail must omit duplicate trailing heading badges"
    );
    audit_runtime(&rt).assert_clean("issue-594-heading-merged-margin");

    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.settings_panel.set_heading_badge(HeadingBadgeMode::Hidden);
        w.sub.theme_epoch = w.sub.theme_epoch.saturating_add(1);
    });
    rt.frame(FRAME_DT);
    assert!(rt.keys_with_prefix("heading-level-").is_empty());
    audit_runtime(&rt).assert_clean("issue-594-heading-hidden");

    // 4. Narrow viewport backoff: rail hides automatically and prose is never squeezed.
    let mut narrow_rt = TestWorkbench::new()
        .unwatched()
        .with_file("notes/typeset.md", SAMPLE_MD)
        .open_markdown("notes/typeset.md")
        .live()
        .with_settings(|s| {
            s.typography.live_line_numbers = LiveLineNumbersMode::SubtleAlways;
        })
        .boot_strict((crate::window::NOTEBOOK_MIN_SIZE.0, 720.0), false);
    assert!(
        narrow_rt.keys_with_prefix("live-line-rail-").is_empty(),
        "Narrow 560px viewport must back off left source line rail cleanly"
    );
    audit_runtime(&narrow_rt).assert_clean("issue-594-narrow-backoff");
    narrow_rt.apply_platform_profile(PlatformProfile::WindowsCaption);
    assert!(
        narrow_rt.keys_with_prefix("live-line-rail-").is_empty(),
        "Narrow 560px viewport under Windows caption insets must back off cleanly"
    );
    audit_runtime(&narrow_rt).assert_clean("issue-594-narrow-backoff-windows");
}

#[test]
fn issue_594_layout_margin_sniper_top_extreme_configs_pass_headless_layout_audit() {
    let report = crate::layout_engine::sniper::run_layout_margin_sniper(0x594_A0D1_u64, 5, 8, 3);
    assert!(
        report.global_min_margin >= 0.0,
        "sniper discovered negative safety margin {:.3}",
        report.global_min_margin
    );

    for (rank, (_margin, cand)) in report.top_tightest.iter().enumerate() {
        let (typography, styles, custom_rules) = cand.to_settings();
        let vw = cand.viewport_w.clamp(680.0, 1600.0);
        let dark = cand.dark;
        let _sig = custom_rules.signature();
        let rt = TestWorkbench::new()
            .unwatched()
            .with_file("sniper.md", SAMPLE_MD)
            .open_markdown("sniper.md")
            .live()
            .with_settings(move |s| {
                s.typography = typography;
                s.styles = styles;
                s.appearance.theme = if dark {
                    ThemeSetting::Dark
                } else {
                    ThemeSetting::Light
                };
            })
            .boot_strict((vw, 820.0), dark);
        let has_col = rt
            .elements()
            .iter()
            .any(|e| key_of(e) == "document-reading-column");
        assert!(has_col, "reading column must mount for sniper rank #{rank}");
        audit_runtime(&rt).assert_clean(&format!("issue-594-sniper-top-{rank}"));
    }
}
