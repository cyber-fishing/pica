//! Automated interaction-lifecycle invariant watchdog, deterministic seeded
//! stateful fuzz harness, and core UX contract tests (`#557`).
//!
//! Runs directly against the real headless `rune::Runtime<WorkbenchState>`
//! without mocking input routing or layout. Every fuzz run is 100% deterministic
//! and reproducible via `PICA_FUZZ_SEED=<u64>`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use pica_buffer::Revision;
use pica_editor::ProjectionPolicy;
use pica_settings::AutoSaveMode;
use pica_workspace::DocumentId;
use rune::{Ime, Key};

use crate::layout_audit::AuditRect;
use crate::state::{WindowHost as _, WorkbenchRead as _};
use crate::test_support::{
    FRAME_DT, RICH_AUDIT_MD, TestRuntime, TestWorkbench, cmd_key, cmd_shift_key,
};
use crate::view::EDITOR_KEY;

// ---------------------------------------------------------------------------
// Layer 1: Global per-frame invariant watchdog
// ---------------------------------------------------------------------------

/// Controls which invariants [`assert_workbench_invariants`] enforces for a step.
#[derive(Clone, Copy, Debug)]
pub(crate) struct InvariantOptions<'a> {
    /// Check that all live (non-exiting) full element paths (`el.path`) are unique.
    pub unique_paths: bool,
    /// Check that all live (non-exiting) global Pica keys (`el.key`) are unique.
    pub unique_keys: bool,
    /// Temporary allowlist for known duplicate keys tracked by an open issue (e.g. `#549`).
    pub allowed_duplicate_keys: &'a [&'a str],
    /// When `!rt.pressing()`, assert all transient pointer/drag/resize state is clear.
    pub clean_gestures_when_not_pressing: bool,
}

impl Default for InvariantOptions<'_> {
    fn default() -> Self {
        Self {
            unique_paths: true,
            unique_keys: true,
            allowed_duplicate_keys: &[],
            clean_gestures_when_not_pressing: true,
        }
    }
}

/// Captures `(DocumentId -> (Revision, String))` for every currently open document.
pub(crate) fn snapshot_open_docs(rt: &TestRuntime) -> BTreeMap<DocumentId, (Revision, String)> {
    rt.state
        .workspace
        .open_documents()
        .filter_map(|(id, _)| {
            let doc = rt.state.workspace.document(id)?;
            Some((id, (doc.revision(), doc.text().to_string())))
        })
        .collect()
}

/// Asserts that no open document changed revision or text since `before`.
#[track_caller]
pub(crate) fn assert_docs_unchanged(
    rt: &TestRuntime,
    before: &BTreeMap<DocumentId, (Revision, String)>,
    context: &str,
) {
    let after = snapshot_open_docs(rt);
    assert_eq!(
        before.len(),
        after.len(),
        "[{context}] open document count changed unexpectedly"
    );
    for (id, (prev_rev, prev_text)) in before {
        let (cur_rev, cur_text) = after
            .get(id)
            .unwrap_or_else(|| panic!("[{context}] document {id:?} disappeared"));
        assert_eq!(
            cur_rev, prev_rev,
            "[{context}] document {id:?} revision changed ({prev_rev:?} -> {cur_rev:?})"
        );
        assert_eq!(
            cur_text, prev_text,
            "[{context}] document {id:?} text mutated unexpectedly"
        );
    }
}

/// Internal local sub-element keys emitted by `rune-kit` widgets and
/// path-scoped local subkeys (such as `math-raster-px`) inside uniquely keyed
/// parent containers (unique by `ElementInfo.path`, intentionally shared across
/// sibling instances; `opts.unique_paths` still enforces full path uniqueness).
const RUNE_KIT_LOCAL_SUBKEYS: &[&str] = &[
    "bar",
    "badge",
    "body",
    "box",
    "caret",
    "chevron",
    "close",
    "content",
    "decrement",
    "dot",
    "fill",
    "footer",
    "handle",
    "header",
    "icon",
    "increment",
    "indicator",
    "input",
    "knob",
    "label",
    "math-raster-px",
    "placeholder",
    "prefix",
    "preview-controls",
    "press-hover",
    "press-strip",
    "scroll-bar",
    "split-divider",
    "split-first",
    "split-handle-anchor",
    "split-handle-track",
    "split-panes",
    "split-second",
    "split-spacer-first",
    "split-spacer-second",
    "stepper",
    "suffix",
    "text",
    "thumb",
    "thumb-slot",
    "title",
    "track",
    "value",
    "viewport",
];

fn is_rune_kit_local_subkey(key: &str) -> bool {
    RUNE_KIT_LOCAL_SUBKEYS.contains(&key)
        || ["key", "segment", "option", "item", "step"]
            .iter()
            .any(|prefix| {
                key.strip_prefix(prefix).is_some_and(|rest| {
                    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
                })
            })
}

fn is_rune_chrome_path(path: &str) -> bool {
    path.starts_with("rune-frame/rune-caption/")
        || path.starts_with("rune-frame/rune-headerbar/")
        || path.starts_with("rune-frame/rune-frame-edges/")
        || path.starts_with("rune-frame/rune-resize-edges/")
        || path.contains("/toast-region/toast-")
}

/// Asserts universal runtime, layout, selection, key-uniqueness, and gesture-state
/// invariants on the active headless `TestRuntime`.
#[track_caller]
pub(crate) fn assert_workbench_invariants(
    rt: &mut TestRuntime,
    opts: InvariantOptions<'_>,
    context: &str,
) {
    // 1. Panic-recovery must never silently swallow a view/handler panic.
    assert!(
        rt.panic_report().is_none(),
        "[{context}] Rune panic recovery tripped: {:?}",
        rt.panic_report()
    );

    // 2. Retained paint region consistency self-check.
    let retained_errors = rt.verify_retained_regions();
    assert!(
        retained_errors.is_empty(),
        "[{context}] retained region integrity errors: {retained_errors:?}"
    );

    // 3. Finite, non-negative element geometry, unique full paths, and unique Pica keys.
    let elements = rt.elements();
    let mut seen_paths: HashMap<String, usize> = HashMap::new();
    let mut seen_keys: HashMap<String, usize> = HashMap::new();
    for el in &elements {
        if el.exiting {
            continue;
        }
        let rect = AuditRect::from_raw(el.rect);
        assert!(
            rect.is_finite_non_negative(),
            "[{context}] invalid non-finite or negative rect {:?} on key={:?} path={:?}",
            el.rect,
            el.key,
            el.path
        );
        if opts.unique_paths {
            *seen_paths.entry(el.path.clone()).or_insert(0) += 1;
        }
        if opts.unique_keys
            && !is_rune_chrome_path(&el.path)
            && let Some(key) = el.key.as_deref()
            && !is_rune_kit_local_subkey(key)
        {
            *seen_keys.entry(key.to_owned()).or_insert(0) += 1;
        }
    }
    if opts.unique_paths {
        let mut dup_paths: Vec<(String, usize)> = seen_paths
            .into_iter()
            .filter(|(_, count)| *count > 1)
            .collect();
        dup_paths.sort_by(|a, b| a.0.cmp(&b.0));
        assert!(
            dup_paths.is_empty(),
            "[{context}] duplicate live element paths in window tree: {dup_paths:?}"
        );
    }
    if opts.unique_keys {
        let mut duplicates: Vec<(String, usize)> = seen_keys
            .into_iter()
            .filter(|(k, count)| *count > 1 && !opts.allowed_duplicate_keys.contains(&k.as_str()))
            .collect();
        duplicates.sort_by(|a, b| a.0.cmp(&b.0));
        let sample_paths: Vec<String> = duplicates
            .first()
            .map(|(k, _)| {
                elements
                    .iter()
                    .filter(|e| !e.exiting && e.key.as_deref() == Some(k.as_str()))
                    .map(|e| e.path.clone())
                    .collect()
            })
            .unwrap_or_default();
        assert!(
            duplicates.is_empty(),
            "[{context}] duplicate live Pica element keys found in window tree (panes={}): {duplicates:?} sample_paths={sample_paths:?}",
            rt.main_win().sub.dock.panes.len(),
        );
    }

    // 4. All open document/pane selections stay within bounds and on UTF-8 char boundaries.
    for (doc_id, _) in rt.state.workspace.open_documents() {
        let Some(doc) = rt.state.workspace.document(doc_id) else {
            continue;
        };
        let text = doc.text().to_string();
        let len = text.len();
        for pane_id in doc.pane_ids() {
            let Some(pane) = doc.pane(pane_id) else {
                continue;
            };
            for sel in pane.selections().iter() {
                let a = sel.anchor.get();
                let h = sel.head.get();
                assert!(
                    a <= len && text.is_char_boundary(a),
                    "[{context}] invalid selection anchor {a} for doc {doc_id:?} len {len}"
                );
                assert!(
                    h <= len && text.is_char_boundary(h),
                    "[{context}] invalid selection head {h} for doc {doc_id:?} len {len}"
                );
            }
            if let Some(marked) = pane.marked_range() {
                let s = marked.start.get();
                let e = marked.end.get();
                assert!(
                    s <= e && e <= len && text.is_char_boundary(s) && text.is_char_boundary(e),
                    "[{context}] invalid IME marked_range {s}..{e} for doc {doc_id:?} len {len}"
                );
            }
        }
    }

    // 5. When no pointer press is held, no transient drag/resize state may linger.
    if opts.clean_gestures_when_not_pressing && !rt.pressing() {
        for (win_key, win) in &rt.state.windows {
            assert!(
                !win.pointer_pressing,
                "[{context}] window {win_key:?} leaked pointer_pressing=true after release"
            );
            assert!(
                win.pointer_anchor.is_none(),
                "[{context}] window {win_key:?} leaked pointer_anchor={:?} after release",
                win.pointer_anchor
            );
            assert!(
                win.pointer_reveal_frozen.is_none(),
                "[{context}] window {win_key:?} leaked pointer_reveal_frozen after release"
            );
            assert!(
                win.sub.dragging_tab.is_none(),
                "[{context}] window {win_key:?} leaked dragging_tab={:?} after release",
                win.sub.dragging_tab
            );
            assert!(
                win.image_resize_preview.is_none(),
                "[{context}] window {win_key:?} leaked image_resize_preview={:?}",
                win.image_resize_preview
            );
            assert!(
                win.sub.table_resize_preview.is_none(),
                "[{context}] window {win_key:?} leaked table_resize_preview={:?}",
                win.sub.table_resize_preview
            );
        }
    }
}

/// Advances idle time on an unfocused window and asserts no busy wake / rebuild loop spins.
#[track_caller]
pub(crate) fn assert_idle_settles_without_busy_loop(rt: &mut TestRuntime, context: &str) {
    rt.window_focus(false);
    rt.frame(FRAME_DT);
    rt.settle_all();
    // Let one-shot startup/fade/scroll timers expire cleanly.
    for _ in 0..30 {
        rt.frame(0.1);
    }
    // Jump across 1.0s of virtual idle time following `next_wake()` deadlines:
    // a healthy idle window has 0 animating frames and no high-frequency busy loop
    // (<= 10 wakes/s), whereas a frame-thrash / self-wake loop fires 15-60+ times/s.
    let mut elapsed = 0.0_f64;
    let mut wake_fires = 0usize;
    let mut animating_frames = 0usize;
    while elapsed < 1.0 && wake_fires <= 20 {
        let step = match rt.next_wake() {
            Some(d) => {
                let secs = d.as_secs_f64();
                if elapsed + secs > 1.0 {
                    1.0 - elapsed
                } else {
                    wake_fires += 1;
                    secs.max(0.001)
                }
            }
            None => 1.0 - elapsed,
        };
        rt.frame(step);
        elapsed += step;
        if rt.animating() {
            animating_frames += 1;
        }
    }
    assert!(
        animating_frames == 0 && wake_fires <= 10,
        "[{context}] idle unfocused window stayed busy (animating={animating_frames}, wake_fires_per_sec={wake_fires}, next_wake={:?}, clock={:.3})",
        rt.next_wake(),
        rt.clock()
    );
}

// ---------------------------------------------------------------------------
// Layer 2: Deterministic Seeded Stateful Fuzz Harness (zero external deps)
// ---------------------------------------------------------------------------

struct SplitMix64(u64);

impl SplitMix64 {
    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn range(&mut self, upper: usize) -> usize {
        if upper <= 1 {
            0
        } else {
            (self.next_u64() as usize) % upper
        }
    }

    fn f32_range(&mut self, lo: f32, hi: f32) -> f32 {
        let unit = ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32);
        lo + (hi - lo) * unit
    }
}

fn boot_fuzz_workbench() -> TestRuntime {
    let long_prose = (0..18)
        .map(|i| {
            format!(
                "第 {i} 段：中英混排测试 **粗体**、`code_{i}`、行内公式 $x_{i}^2 + y_{i}^2$ 与普通文本。\n\n"
            )
        })
        .collect::<String>();
    let second_note = "\
# 第二篇笔记

- [ ] 待办事项一
- [x] 已完成事项二

> [!TIP]
> 提示卡片用于验证切换文档、滚动与浮层组合状态。

```rust
fn demo() -> usize { 42 }
```
";
    let mut rt = TestWorkbench::new()
        .with_files(&[
            ("alpha.md", &format!("{RICH_AUDIT_MD}\n{long_prose}")),
            ("beta.md", second_note),
            ("notes/gamma.md", "# 子目录笔记\n\n简短段落。\n"),
        ])
        .open_markdown("alpha.md")
        .open_markdown("beta.md")
        .boot((1120.0, 700.0), true);
    rt.focus_editor();
    rt
}

fn format_trace(seed: u64, steps: usize, trace: &[String]) -> String {
    let start = trace.len().saturating_sub(30);
    let recent = trace[start..].join("\n  ");
    format!(
        "fuzz seed={seed} steps={steps} (reproduce with: PICA_FUZZ_SEED={seed} PICA_FUZZ_STEPS={steps} cargo test -p pica-ui --lib interaction_audit_tests::fuzz_repro_from_env -- --ignored --nocapture)\nLast steps:\n  {recent}"
    )
}

fn env_seed_salt() -> u64 {
    std::env::var("PICA_SEED")
        .ok()
        .and_then(|s| {
            let t = s.trim();
            t.strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .and_then(|h| u64::from_str_radix(h, 16).ok())
                .or_else(|| t.parse::<u64>().ok())
        })
        .unwrap_or(0)
}

fn run_fuzz_seed(seed: u64, steps: usize) {
    let mut rng = SplitMix64::new(seed);
    let mut rt = boot_fuzz_workbench();
    let mut trace = Vec::with_capacity(steps);

    let viewports = [
        (1280.0_f32, 760.0_f32),
        (1024.0, 680.0),
        (860.0, 560.0),
        (1120.0, 700.0),
    ];
    let typed_chars = ['a', 'b', ' ', '中', '文', '*', '#', '-', '1'];

    for step in 0..steps {
        let (vw, vh) = rt.viewport();
        let action = rng.range(112);
        let desc = match action {
            // 0..18: Click inside document viewport
            0..=17 => {
                if let Some(rect) = rt
                    .elements()
                    .into_iter()
                    .find(|e| {
                        !e.exiting
                            && e.key.as_deref().is_some_and(|k| {
                                k == "document-scroll" || k.ends_with("-document-scroll")
                            })
                    })
                    .map(|e| e.rect)
                {
                    let x = rng.f32_range(
                        rect[0] + 12.0,
                        (rect[0] + rect[2] - 24.0).max(rect[0] + 16.0),
                    );
                    let y = rng.f32_range(
                        rect[1] + 12.0,
                        (rect[1] + rect[3] - 16.0).max(rect[1] + 16.0),
                    );
                    rt.pointer_move(x, y);
                    rt.pointer_down(x, y);
                    rt.frame(FRAME_DT);
                    rt.pointer_up(x, y);
                    rt.frame(FRAME_DT);
                    format!("#{step} click({x:.1}, {y:.1})")
                } else {
                    rt.frame(FRAME_DT);
                    format!("#{step} click(no document-scroll)")
                }
            }
            // 18..30: Drag-select inside document (including dragging past viewport / window edge)
            18..=29 => {
                if let Some(rect) = rt
                    .elements()
                    .into_iter()
                    .find(|e| {
                        !e.exiting
                            && e.key.as_deref().is_some_and(|k| {
                                k == "document-scroll" || k.ends_with("-document-scroll")
                            })
                    })
                    .map(|e| e.rect)
                {
                    let x0 = rng.f32_range(
                        rect[0] + 40.0,
                        (rect[0] + rect[2] - 40.0).max(rect[0] + 48.0),
                    );
                    let y0 = rng.f32_range(
                        rect[1] + 24.0,
                        (rect[1] + rect[3] * 0.6).max(rect[1] + 32.0),
                    );
                    let leave_window = rng.range(3) == 0;
                    let (x1, y1) = if leave_window {
                        let y_out = if rng.range(2) == 0 { -28.0 } else { vh + 36.0 };
                        (x0 + rng.f32_range(-80.0, 80.0), y_out)
                    } else {
                        (
                            rng.f32_range(
                                rect[0] + 24.0,
                                (rect[0] + rect[2] - 24.0).max(rect[0] + 32.0),
                            ),
                            rng.f32_range(
                                rect[1] + 16.0,
                                (rect[1] + rect[3] - 16.0).max(rect[1] + 24.0),
                            ),
                        )
                    };
                    rt.pointer_move(x0, y0);
                    rt.pointer_down(x0, y0);
                    rt.frame(FRAME_DT);
                    rt.pointer_move((x0 + x1) * 0.5, (y0 + y1) * 0.5);
                    rt.frame(FRAME_DT);
                    rt.pointer_move(x1, y1);
                    if leave_window {
                        rt.pointer_leave();
                    }
                    rt.frame(FRAME_DT);
                    rt.pointer_up(x1, y1);
                    rt.frame(FRAME_DT);
                    format!(
                        "#{step} drag(({x0:.1},{y0:.1})->({x1:.1},{y1:.1}) leave={leave_window})"
                    )
                } else {
                    rt.frame(FRAME_DT);
                    format!("#{step} drag(no document-scroll)")
                }
            }
            // 30..42: Scroll wheel
            30..=41 => {
                let delta = if rng.range(2) == 0 { -180.0 } else { 180.0 };
                rt.wheel(vw * 0.55, vh * 0.5, delta);
                rt.frame(FRAME_DT);
                rt.frame(0.05);
                format!("#{step} wheel({delta})")
            }
            // 42..58: Typing & basic editing keys (when editor focused)
            42..=57 => {
                let kind = rng.range(6);
                match kind {
                    0..=2 => {
                        let ch = typed_chars[rng.range(typed_chars.len())];
                        rt.press_key(Key::Text(ch.to_string()));
                        format!("#{step} type({ch:?})")
                    }
                    3 => {
                        rt.press_key(Key::Backspace);
                        format!("#{step} key(Backspace)")
                    }
                    4 => {
                        rt.press_key(Key::Enter);
                        format!("#{step} key(Enter)")
                    }
                    _ => {
                        let (arrow, name) = match rng.range(4) {
                            0 => (Key::Left, "Left"),
                            1 => (Key::Right, "Right"),
                            2 => (Key::Up, "Up"),
                            _ => (Key::Down, "Down"),
                        };
                        rt.press_key(arrow);
                        format!("#{step} key({name})")
                    }
                }
            }
            // 58..68: Undo / Redo / SelectAll / Escape
            58..=67 => match rng.range(4) {
                0 => {
                    rt.press(cmd_key('z'));
                    format!("#{step} cmd(z)")
                }
                1 => {
                    rt.press(cmd_shift_key('z'));
                    format!("#{step} cmd_shift(z)")
                }
                2 => {
                    rt.press(cmd_key('a'));
                    format!("#{step} cmd(a)")
                }
                _ => {
                    rt.press_key(Key::Escape);
                    format!("#{step} key(Escape)")
                }
            },
            // 68..78: Open / toggle overlays (Find, Palette, QuickOpen, Settings) and dismiss
            68..=77 => match rng.range(5) {
                0 => {
                    rt.press(cmd_key('f'));
                    format!("#{step} toggle(Find)")
                }
                1 => {
                    rt.press(cmd_key('k'));
                    format!("#{step} toggle(Palette)")
                }
                2 => {
                    rt.press(cmd_key('p'));
                    format!("#{step} toggle(QuickOpen)")
                }
                3 => {
                    rt.press(cmd_key(','));
                    format!("#{step} toggle(Settings)")
                }
                _ => {
                    rt.press_key(Key::Escape);
                    rt.press_key(Key::Escape);
                    format!("#{step} dismiss(Escape x2)")
                }
            },
            // 78..85: Switch projection policy (Live / Source / Reading)
            78..=84 => {
                let policy = [
                    ProjectionPolicy::LiveWysiwyg,
                    ProjectionPolicy::RawSource,
                    ProjectionPolicy::Reading,
                ][rng.range(3)];
                rt.set_projection(policy);
                format!("#{step} projection({policy:?})")
            }
            // 85..90: Window resize
            85..=89 => {
                let next_vp = viewports[rng.range(viewports.len())];
                rt.set_viewport(next_vp, 1.0);
                rt.frame(FRAME_DT);
                format!("#{step} resize({next_vp:?})")
            }
            // 90..95: Window blur / refocus
            90..=94 => {
                let focused = rng.range(2) == 0;
                rt.window_focus(focused);
                rt.frame(FRAME_DT);
                format!("#{step} window_focus({focused})")
            }
            // 95..98: IME preedit / commit / disabled cycle
            95..=97 => {
                rt.ime_frame(Ime::Enabled);
                rt.ime_frame(Ime::Preedit("拼音".to_owned(), Some((0, 6)), Vec::new()));
                if rng.range(2) == 0 {
                    rt.ime_frame(Ime::Commit("拼音".to_owned()));
                } else {
                    rt.ime_frame(Ime::Preedit(String::new(), None, Vec::new()));
                    rt.ime_frame(Ime::Disabled);
                }
                format!("#{step} ime_cycle")
            }
            // 98..100: Advance virtual clock
            98..=99 => {
                rt.frame(0.25);
                format!("#{step} advance_clock(0.25s)")
            }
            // 100..104: Copy current selection (selecting a slice if empty)
            100..=103 => {
                rt.press(cmd_shift_key('l'));
                rt.press(cmd_key('c'));
                format!("#{step} clipboard_copy")
            }
            // 104..108: Cut and immediately paste back in place
            104..=107 => {
                rt.press(cmd_key('x'));
                rt.press(cmd_key('v'));
                format!("#{step} clipboard_cut_paste")
            }
            // 108..112: Format active document
            _ => {
                rt.with_tx(|s, tx| {
                    let _ =
                        crate::commands::execute(s, tx, crate::commands::CommandId::FormatDocument);
                });
                format!("#{step} format_document")
            }
        };
        trace.push(desc);

        // Enforce all hard universal invariants after every step (single and split panes alike).
        let ctx = format_trace(seed, steps, &trace);
        assert_workbench_invariants(&mut rt, InvariantOptions::default(), &ctx);
    }

    // Close overlays cleanly and verify idle window settles without busy wake loops.
    for _ in 0..3 {
        rt.press_key(Key::Escape);
    }
    let ctx = format_trace(seed, steps, &trace);
    assert_idle_settles_without_busy_loop(&mut rt, &ctx);
}

// ---------------------------------------------------------------------------
// Active CI Invariant, Fuzz & Contract Tests (must stay 100% green on main)
// ---------------------------------------------------------------------------

#[test]
fn rich_document_satisfies_all_invariants_across_modes_and_themes() {
    for dark in [true, false] {
        let mut rt = TestWorkbench::new()
            .with_file("audit.md", RICH_AUDIT_MD)
            .open_markdown("audit.md")
            .boot_strict((1200.0, 760.0), dark);
        for policy in [
            ProjectionPolicy::LiveWysiwyg,
            ProjectionPolicy::RawSource,
            ProjectionPolicy::Reading,
        ] {
            rt.set_projection(policy);
            rt.settle_frames(3);
            let ctx = format!("dark={dark} policy={policy:?}");
            assert_workbench_invariants(&mut rt, InvariantOptions::default(), &ctx);
        }
        assert_idle_settles_without_busy_loop(&mut rt, &format!("idle dark={dark}"));
    }
}

#[test]
fn read_only_mode_keeps_document_immutable_under_typing_and_edit_shortcuts() {
    let mut rt = TestWorkbench::new()
        .with_file("ro.md", "# 只读测试\n\n第一行正文。\n")
        .open_markdown("ro.md")
        .projection(ProjectionPolicy::Reading)
        .boot((1000.0, 650.0), true);
    rt.focus_editor();
    let before = snapshot_open_docs(&rt);

    for ch in ['x', 'y', '中'] {
        rt.press_key(Key::Text(ch.to_string()));
    }
    rt.press_key(Key::Backspace);
    rt.press_key(Key::Delete);
    rt.press_key(Key::Enter);
    rt.press(cmd_key('x'));
    rt.press(cmd_key('b'));

    assert_docs_unchanged(&rt, &before, "read-only typing & shortcuts");
    assert_workbench_invariants(&mut rt, InvariantOptions::default(), "read-only end");
}

#[test]
fn normal_editor_drag_select_cleans_all_gesture_state_on_release() {
    let mut rt = TestWorkbench::new()
        .with_file(
            "drag.md",
            "Alpha beta gamma delta epsilon zeta.\n\nSecond paragraph here.\n",
        )
        .open_markdown("drag.md")
        .boot((1000.0, 650.0), true);
    rt.focus_editor();

    let leaf_rect = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.text
                    .as_deref()
                    .is_some_and(|t| t.contains("Alpha beta gamma"))
        })
        .expect("presented text leaf")
        .rect;

    let x0 = leaf_rect[0] + 8.0;
    let y0 = leaf_rect[1] + leaf_rect[3] * 0.5;
    let x1 = leaf_rect[0] + 120.0;
    rt.pointer_move(x0, y0);
    rt.pointer_down(x0, y0);
    rt.settle_frames(3);
    rt.pointer_move(x1, y0);
    rt.settle_frames(3);
    rt.pointer_up(x1, y0);
    rt.settle_frames(3);

    let sel = rt.primary_selection(rt.active_doc());
    assert!(
        sel.anchor != sel.head,
        "in-bounds drag over text must produce a non-empty selection: {sel:?}"
    );
    assert_workbench_invariants(&mut rt, InvariantOptions::default(), "post-drag release");
}

#[test]
fn overlay_escape_restores_focus_without_corrupting_document() {
    let mut rt = TestWorkbench::new()
        .with_file("note.md", "# Overlay Focus\n\nBody text.\n")
        .open_markdown("note.md")
        .boot((1100.0, 700.0), true);
    rt.focus_editor();
    let before = snapshot_open_docs(&rt);

    // Command Palette open -> Escape
    rt.press(cmd_key('k'));
    assert!(rt.main_win().palette.is_open());
    rt.press_key(Key::Escape);
    assert!(!rt.main_win().palette.is_open());
    assert!(
        rt.element(EDITOR_KEY).focused,
        "Escape from Command Palette must return focus to editor"
    );

    // Quick Open -> Escape
    rt.press(cmd_key('p'));
    assert!(rt.main_win().sub.quick_open.is_open());
    rt.press_key(Key::Escape);
    assert!(!rt.main_win().sub.quick_open.is_open());
    assert!(
        rt.element(EDITOR_KEY).focused,
        "Escape from Quick Open must return focus to editor"
    );

    assert_docs_unchanged(&rt, &before, "palette & quick-open round-trip");
    assert_workbench_invariants(&mut rt, InvariantOptions::default(), "overlay round-trip");
}

#[test]
fn idle_unfocused_window_reaches_settled_with_zero_busy_wakes() {
    let mut rt = TestWorkbench::new()
        .with_file("idle.md", RICH_AUDIT_MD)
        .open_markdown("idle.md")
        .boot((1100.0, 700.0), true);
    assert_idle_settles_without_busy_loop(&mut rt, "idle unfocused rich doc");
}

#[test]
fn fuzz_deterministic_12_seeds_workbench_invariants() {
    let _locale = crate::i18n::lock_global_locale_for_test();
    let salt = env_seed_salt();
    for seed in 1..=12_u64 {
        run_fuzz_seed(seed ^ salt, 100);
    }
}

#[test]
#[ignore = "nightly deep fuzz; configure with PICA_FUZZ_SEEDS and PICA_FUZZ_STEPS"]
fn fuzz_deep_nightly() {
    let salt = env_seed_salt();
    let seeds: u64 = std::env::var("PICA_FUZZ_SEEDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(100);
    let steps: usize = std::env::var("PICA_FUZZ_STEPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(400);
    for seed in 1..=seeds {
        run_fuzz_seed(
            (seed.wrapping_mul(0x517C_C1B7_2722_0A95) ^ seed) ^ salt,
            steps,
        );
    }
}

#[test]
#[ignore = "on-demand single-seed replay via PICA_FUZZ_SEED and PICA_FUZZ_STEPS"]
fn fuzz_repro_from_env() {
    let seed: u64 = std::env::var("PICA_FUZZ_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let steps: usize = std::env::var("PICA_FUZZ_STEPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200);
    run_fuzz_seed(seed, steps);
}

// ---------------------------------------------------------------------------
// Open-Bug Contract Sentinels (remove #[ignore] as each tracked issue is fixed)
// ---------------------------------------------------------------------------

#[test]
fn sentinel_546_drag_outside_window_auto_scrolls_and_extends_selection() {
    let body = (0..80)
        .map(|i| format!("Line {i:02} — dragging beyond the window bottom must auto-scroll.\n\n"))
        .collect::<String>();
    let mut rt = TestWorkbench::new()
        .with_file("long.md", &body)
        .open_markdown("long.md")
        .boot((1000.0, 560.0), true);
    rt.focus_editor();

    let first_rect = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains("Line 00")))
        .expect("Line 00 leaf")
        .rect;

    let x0 = first_rect[0] + 10.0;
    let y0 = first_rect[1] + first_rect[3] * 0.5;
    rt.pointer_move(x0, y0);
    rt.pointer_down(x0, y0);
    rt.settle_frames(3);
    // Drag past the bottom of the window and hold still while advancing frames.
    rt.pointer_move(x0, 640.0);
    rt.pointer_leave();
    for _ in 0..30 {
        rt.frame(FRAME_DT);
    }
    let scrolled_y = rt.main_win().editor_scroll_y.get();
    rt.pointer_up(x0, 640.0);
    rt.settle_frames(3);

    assert!(
        scrolled_y > 80.0,
        "dragging outside window bottom must continuously auto-scroll (got scroll_y={scrolled_y})"
    );
    let sel = rt.primary_selection(rt.active_doc());
    assert!(
        sel.head.get() > 200,
        "selection head must extend into newly scrolled content (got {sel:?})"
    );
}

#[test]
fn sentinel_548_non_editor_button_space_and_typing_must_not_mutate_background_doc() {
    let mut rt = TestWorkbench::new()
        .with_file("bg.md", "# Background\n\nDo not corrupt me.\n")
        .open_markdown("bg.md")
        .boot((1100.0, 700.0), true);
    rt.focus_editor();
    let before = snapshot_open_docs(&rt);

    // Expand navigation and move focus off the editor onto non-text buttons.
    rt.open_navigation();
    rt.with_tx(|_, tx| tx.focus("activity-files", false));
    assert!(
        !rt.element(EDITOR_KEY).focused,
        "editor must not be focused when activity-files has focus"
    );
    rt.press_key(Key::Backspace);
    rt.press_key(Key::Text("Z".to_owned()));
    assert_docs_unchanged(&rt, &before, "typing while activity-files is focused");

    // Focus a persistent toolbar toggle button: Space/Enter activate the button,
    // never mutating the background document.
    rt.with_tx(|_, tx| tx.focus(crate::window::INSPECTOR_TOGGLE_KEY, false));
    assert!(!rt.element(EDITOR_KEY).focused);
    rt.press_key(Key::Text(" ".to_owned()));
    rt.press_key(Key::Enter);
    rt.press_key(Key::Backspace);
    rt.press_key(Key::Text("Z".to_owned()));

    assert_docs_unchanged(&rt, &before, "typing while non-editor button is focused");
}

#[test]
fn wave2_548_settings_and_overlays_never_leak_keys_to_background_doc() {
    let mut rt = TestWorkbench::new()
        .with_file("bg.md", "# Background\n\nKeep intact.\n")
        .open_markdown("bg.md")
        .boot((1100.0, 700.0), true);
    rt.focus_editor();
    let before = snapshot_open_docs(&rt);

    rt.press(cmd_key(','));
    assert!(rt.main_win().settings_panel.is_open());
    rt.press_key(Key::Text("abc".to_owned()));
    rt.press_key(Key::Backspace);
    rt.press_key(Key::Enter);
    rt.press_key(Key::Text(" ".to_owned()));
    assert!(!rt.has_key("settings-close"));
    rt.click_frame("close-surface-tab-page:settings");
    assert!(!rt.main_win().settings_panel.is_open());

    assert_docs_unchanged(&rt, &before, "settings modal typing & escape");
    assert!(
        rt.element(EDITOR_KEY).focused,
        "closing Settings must return focus to editor"
    );
}

#[test]
fn wave2_552_ime_read_only_zombie_commit_and_tab_switch_guards() {
    // 1. Read-only mode must ignore IME and never lock out shortcuts.
    let mut ro = TestWorkbench::new()
        .with_file("ro.md", "# Read Only\n\nBody.\n")
        .open_markdown("ro.md")
        .projection(ProjectionPolicy::Reading)
        .boot((1000.0, 650.0), true);
    ro.focus_editor();
    let ro_before = snapshot_open_docs(&ro);
    ro.ime_frame(Ime::Enabled);
    ro.ime_frame(Ime::Preedit("中文".to_owned(), Some((0, 6)), Vec::new()));
    assert!(
        ro.main_win().composition_doc().is_none(),
        "IME preedit in read-only mode must not enter composition state"
    );
    ro.ime_frame(Ime::Commit("中文".to_owned()));
    assert_docs_unchanged(&ro, &ro_before, "IME in read-only mode");
    ro.press(cmd_key('k'));
    assert!(
        ro.main_win().palette.is_open(),
        "shortcuts must remain responsive after read-only IME events"
    );

    // 2. Cancelled preedit must drop a stale OS zombie commit, while a fresh composition works.
    let mut rt = TestWorkbench::new()
        .with_files(&[("a.md", "Alpha\n"), ("b.md", "Beta\n")])
        .open_markdown("a.md")
        .open_markdown("b.md")
        .boot((1100.0, 700.0), true);
    rt.focus_editor();
    let before = snapshot_open_docs(&rt);

    rt.ime_frame(Ime::Enabled);
    rt.ime_frame(Ime::Preedit("拼音".to_owned(), Some((0, 6)), Vec::new()));
    assert!(rt.main_win().composition_doc().is_some());
    rt.with_tx(|s, tx| {
        assert!(crate::input::key(s, &rune::KeyEvent::from(Key::Escape), tx));
    });
    assert!(rt.main_win().composition_doc().is_none());
    // Stale OS commit after Escape cancel must be dropped.
    rt.ime_frame(Ime::Commit("拼音".to_owned()));
    assert_docs_unchanged(&rt, &before, "zombie commit after Escape cancel");

    // A fresh preedit + commit works normally.
    rt.ime_frame(Ime::Preedit("新".to_owned(), Some((0, 3)), Vec::new()));
    rt.ime_frame(Ime::Commit("新".to_owned()));
    let active_text = rt
        .state
        .workspace
        .document(rt.active_doc())
        .unwrap()
        .text()
        .to_string();
    assert!(
        active_text.contains('新'),
        "fresh IME commit after zombie guard must insert text (got {active_text:?})"
    );

    // 3. Switching tabs while composing cancels IME cleanly.
    rt.ime_frame(Ime::Preedit("切".to_owned(), Some((0, 3)), Vec::new()));
    assert!(rt.main_win().composition_doc().is_some());
    let first_doc = rt.main_win().pane.tabs().tabs()[0];
    rt.with_tx(|s, _| {
        s.route(crate::state::MAIN_WINDOW_KEY, |w| {
            let _ = w.activate(first_doc);
        });
    });
    assert!(
        rt.main_win().composition_doc().is_none(),
        "switching tabs must cancel active IME composition"
    );
}

#[test]
fn wave2_553_overlay_z_order_escape_and_toggle_symmetry() {
    let mut rt = TestWorkbench::new()
        .with_file("z.md", "# Z-Order\n\nParagraph text.\n")
        .open_markdown("z.md")
        .boot((1100.0, 700.0), true);
    rt.focus_editor();

    // Mod+Shift+P toggles Command Palette symmetrically; Mod+P toggles Quick Open symmetrically.
    rt.press(cmd_shift_key('p'));
    assert!(rt.main_win().palette.is_open());
    rt.press(cmd_shift_key('p'));
    assert!(!rt.main_win().palette.is_open());
    assert!(rt.element(EDITOR_KEY).focused);

    rt.press(cmd_key('p'));
    assert!(rt.main_win().sub.quick_open.is_open());
    if cfg!(any(target_os = "macos", target_os = "ios")) {
        rt.press(cmd_key('p'));
    } else {
        rt.press_key(Key::Escape);
    }
    assert!(!rt.main_win().sub.quick_open.is_open());
    assert!(rt.element(EDITOR_KEY).focused);

    // Stacked Find + Export drawer + Export format dropdown unwind strictly top-down.
    rt.press(cmd_key('f'));
    assert!(rt.main_win().find.is_open());
    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            crate::state::MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::ExportDocument,
            tx,
        );
    });
    rt.settle_frames(2);
    assert!(rt.main_win().sub.export_panel.is_open());
    // Open the format picker dropdown inside Export panel.
    let picker_key = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("export-format"))
        })
        .and_then(|e| e.key)
        .expect("export-format trigger key");
    rt.click_frame(&picker_key);
    assert!(rt.main_win().sub.export_panel.format_picker_is_open());

    // Esc 1: closes format dropdown only.
    rt.press_key(Key::Escape);
    assert!(!rt.main_win().sub.export_panel.format_picker_is_open());
    assert!(rt.main_win().sub.export_panel.is_open());
    assert!(rt.main_win().find.is_open());

    // Esc 2: closes Export drawer only.
    rt.press_key(Key::Escape);
    assert!(!rt.main_win().sub.export_panel.is_open());
    assert!(rt.main_win().find.is_open());

    // Esc 3: closes Find and restores editor focus.
    rt.press_key(Key::Escape);
    assert!(!rt.main_win().find.is_open());
    assert!(rt.element(EDITOR_KEY).focused);
}

#[test]
fn sentinel_549_split_pane_right_doc_accepts_click_and_emits_zero_duplicate_keys() {
    let mut rt = TestWorkbench::new()
        .with_files(&[
            ("left.md", "# Left\n\nLeft body paragraph.\n"),
            ("right.md", "# Right\n\nRight body paragraph target.\n"),
        ])
        .open_markdown("left.md")
        .open_markdown("right.md")
        .boot((1280.0, 720.0), true);

    // Split right so both panes render side-by-side.
    rt.press(cmd_key('\\'));
    rt.settle_frames(4);

    assert_workbench_invariants(&mut rt, InvariantOptions::default(), "split pane keys");
}

#[test]
fn sentinel_550_sidebar_resize_double_click_resets_to_default_width() {
    let mut rt = TestWorkbench::new()
        .with_file("a.md", "# A\n")
        .open_markdown("a.md")
        .boot((1200.0, 700.0), true);
    rt.open_navigation();
    let initial_w = rt.main_win().sub.sidebar_width;
    let rect = rt.element_rect("sidebar-resize-handle");
    let (cx, cy) = (rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5);

    // Double-click the resize handle.
    rt.pointer_move(cx, cy);
    rt.pointer_down(cx, cy);
    rt.frame(FRAME_DT);
    rt.pointer_up(cx, cy);
    rt.frame(FRAME_DT);
    rt.pointer_down(cx, cy);
    rt.frame(FRAME_DT);
    rt.pointer_up(cx, cy);
    rt.settle_frames(3);

    let after_w = rt.main_win().sub.sidebar_width;
    assert!(
        (after_w - initial_w).abs() < 2.0,
        "double-click must reset sidebar to default width (~{initial_w}), not clamp to min_w (got {after_w})"
    );
}

#[test]
fn sentinel_551_after_delay_autosave_schedules_wake_when_unfocused() {
    let mut rt = TestWorkbench::new()
        .with_file("auto.md", "# Auto\n\nInitial.\n")
        .open_markdown("auto.md")
        .auto_save(AutoSaveMode::AfterDelay)
        .boot((1000.0, 650.0), true);
    rt.focus_editor();

    rt.press_key(Key::Text("!".to_owned()));
    // Blur immediately before the 1s autosave delay expires and settle UI transitions.
    rt.window_focus(false);
    rt.frame(FRAME_DT);
    rt.settle_all();
    rt.frame(0.1);

    assert!(
        rt.state
            .workspace
            .document(rt.active_doc())
            .unwrap()
            .is_dirty(),
        "document should still be pending AfterDelay autosave"
    );
    assert!(
        rt.next_wake()
            .is_some_and(|d| d <= Duration::from_millis(1_100)),
        "pending AfterDelay autosave must schedule tx.wake_at within ~1s even when unfocused (got {:?})",
        rt.next_wake()
    );
}

#[test]
fn wave3_551_save_flow_workspace_isolation_and_external_delete() {
    use crate::state::MAIN_WINDOW_KEY;
    let mut rt = TestWorkbench::new()
        .with_files(&[("doc.md", "Initial text\n"), ("solo.md", "Solo\n")])
        .open_markdown("doc.md")
        .boot((1100.0, 700.0), true);
    let doc_id = rt.active_doc();

    // 1. Auxiliary window closing while async save is in flight must NOT deadlock workspace.is_saving.
    let aux_key = rt.state.allocate_window_key(MAIN_WINDOW_KEY);
    rt.state.add_window(&aux_key).expect("add aux window");
    let solo_id = rt.state.route_open(&aux_key, "solo.md").expect("open solo");
    let shared_id = rt
        .state
        .route_open(&aux_key, "doc.md")
        .expect("open shared doc in aux");
    assert_eq!(shared_id, doc_id);

    // Split solo.md inside aux window (pane_ids().count() == 2) — still owned ONLY by aux window!
    assert!(rt.state.doc_only_in_window(&aux_key, solo_id));
    assert!(!rt.state.doc_only_in_window(&aux_key, doc_id));
    let aux_split_pane = rt
        .state
        .workspace
        .document_mut(solo_id)
        .unwrap()
        .attach_pane();
    assert_eq!(
        rt.state
            .workspace
            .document(solo_id)
            .unwrap()
            .pane_ids()
            .count(),
        2
    );
    assert!(
        rt.state.doc_only_in_window(&aux_key, solo_id),
        "split doc held only in aux window must still be guarded on aux close"
    );
    let _ = rt
        .state
        .workspace
        .document_mut(solo_id)
        .unwrap()
        .detach_pane(aux_split_pane);

    // Start async save from aux window, close aux window before worker finishes, verify completion.
    let gate = std::sync::Arc::new(std::sync::Barrier::new(2));
    rt.state.app.save_flow.set_write_gate(Some(gate.clone()));
    rt.with_tx(|s, tx| {
        s.route(&aux_key, |w| {
            assert!(w.insert_text("from-aux "));
            assert!(w.start_save_active(tx));
        });
    });
    assert!(rt.state.workspace.is_saving(doc_id));
    rt.state.remove_window(&aux_key);
    gate.wait();
    rt.state.app.save_flow.set_write_gate(None);
    assert!(
        rt.settle_until(3000, 3, |r| !r.state.workspace.is_saving(doc_id)
            && !r.state.app.save_flow.has_in_flight()),
        "closing aux window mid-save must not leave shared document stuck in saving=true"
    );
    assert!(
        !rt.state.workspace.document(doc_id).unwrap().is_dirty(),
        "completed save must clear dirty flag after aux window closed"
    );

    // 2. External deletion of an open file must surface error/conflict instead of silently swallowing Err.
    let rel_doc = rt
        .state
        .workspace
        .document_path(doc_id)
        .expect("doc path")
        .clone();
    let abs_doc = rt.state.workspace.absolute(&rel_doc);
    std::fs::remove_file(&abs_doc).expect("delete open doc on disk");
    rt.with_tx(|s, tx| {
        crate::workbench_host::reconcile_open_documents(s, MAIN_WINDOW_KEY, tx);
    });
    assert!(
        rt.main_win().sub.save_errors.contains_key(&doc_id)
            || rt.main_win().sub.autosave.is_conflicted(doc_id),
        "external file deletion must surface a conflict or error to the user"
    );

    // 3. Returning to launcher / switching workspace must clear app.inline_review.
    rt.state
        .app
        .inline_review
        .set_view_mode(crate::agent_inline_review::InlineDiffViewMode::Split);
    let gen_before = rt.state.app.inline_review.generation();
    assert!(gen_before > 0);
    rt.state
        .return_to_launcher()
        .expect("return to launcher clears inline_review");
    assert_eq!(
        rt.state.app.inline_review.generation(),
        0,
        "workspace switch / launcher return must reset app.inline_review"
    );
}

#[test]
fn wave3_556_search_phase_and_multi_window_ownership() {
    use crate::state::MAIN_WINDOW_KEY;
    let mut rt = TestWorkbench::new()
        .with_file("needle.md", "# Title\n\nFind this needle token.\n")
        .open_markdown("needle.md")
        .boot((1100.0, 700.0), true);

    // 1. SearchHost::is_searching must settle to false after search finishes, even with query text.
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.search_host.search_mut().set_query("needle");
        w.search_host.schedule_search(&s.workspace);
    });
    assert!(
        rt.settle_until(3000, 3, |r| {
            !r.state.windows[MAIN_WINDOW_KEY].search_host.is_searching()
        }),
        "SearchHost::is_searching() must become false once the search worker finishes"
    );
    assert_eq!(rt.main_win().search_host.search().query(), "needle");

    // 2. GitHub host ownership and focused_or_main_window_key respect secondary windows.
    let aux_key = rt.state.allocate_window_key(MAIN_WINDOW_KEY);
    rt.state.add_window(&aux_key).expect("add aux window");
    rt.state
        .windows
        .get_mut(MAIN_WINDOW_KEY)
        .unwrap()
        .window_focused = false;
    rt.state.windows.get_mut(&aux_key).unwrap().window_focused = true;
    assert_eq!(rt.state.focused_or_main_window_key(), aux_key);

    rt.state.app.github.set_owner_window(&aux_key);
    assert!(
        rt.state
            .app
            .github
            .owns_window(&aux_key, |k| rt.state.windows.contains_key(k))
    );
    assert!(
        !rt.state
            .app
            .github
            .owns_window(MAIN_WINDOW_KEY, |k| rt.state.windows.contains_key(k))
    );
    // Closing the owning window falls back cleanly to MAIN_WINDOW_KEY.
    rt.state.remove_window(&aux_key);
    assert!(
        rt.state
            .app
            .github
            .owns_window(MAIN_WINDOW_KEY, |k| rt.state.windows.contains_key(k))
    );
}

#[test]
fn wave4_546_drag_autoscroll_up_escape_and_split_pane_isolation() {
    use crate::state::MAIN_WINDOW_KEY;
    let body = (0..80)
        .map(|i| format!("Line {i:02} — continuous edge drag auto-scroll target paragraph.\n\n"))
        .collect::<String>();

    // 1. Upward drag outside top edge auto-scrolls upward, extends selection backward,
    //    and Escape cleanly stops auto-scroll with zero leaked gestures.
    let mut rt = TestWorkbench::new()
        .with_file("long.md", &body)
        .open_markdown("long.md")
        .boot((1000.0, 560.0), true);
    rt.focus_editor();
    rt.with_tx(|s, tx| {
        let key = s.windows[MAIN_WINDOW_KEY].active_scroll_key();
        tx.scroll_to_instant(key, 0.0, 500.0);
    });
    rt.settle_frames(5);
    let start_y = rt.main_win().editor_scroll_y.get();
    assert!(start_y > 400.0, "precondition scroll_y={start_y}");

    let vp = rt.element_rect(&rt.main_win().active_scroll_key());
    let x0 = vp[0] + vp[2] * 0.4;
    let y0 = vp[1] + vp[3] * 0.5;
    rt.pointer_move(x0, y0);
    rt.pointer_down(x0, y0);
    rt.settle_frames(3);
    rt.pointer_move(x0, -32.0);
    rt.pointer_leave();
    for _ in 0..24 {
        rt.frame(FRAME_DT);
    }
    let after_up_y = rt.main_win().editor_scroll_y.get();
    assert!(
        after_up_y < start_y - 80.0,
        "dragging above window top must auto-scroll upward (before={start_y}, after={after_up_y})"
    );
    let sel_up = rt.primary_selection(rt.active_doc());
    assert!(
        sel_up.head < sel_up.anchor,
        "upward drag auto-scroll must extend selection backward (got {sel_up:?})"
    );

    // Pressing Escape mid-drag cancels the active drag cleanly without releasing pointer first.
    rt.press_key(Key::Escape);
    rt.settle_frames(3);
    assert!(
        !rt.main_win().pointer_pressing && rt.main_win().pointer_drag_scroll.is_none(),
        "Escape must cancel active drag auto-scroll cleanly"
    );
    rt.pointer_up(x0, -32.0);
    rt.settle_frames(3);
    assert_workbench_invariants(
        &mut rt,
        InvariantOptions::default(),
        "wave4_546 upward + Esc",
    );

    // 2. Split pane: dragging past the bottom of the right pane auto-scrolls ONLY the right pane.
    let mut split = TestWorkbench::new()
        .with_files(&[("left.md", &body), ("right.md", &body)])
        .open_markdown("left.md")
        .boot((1280.0, 620.0), true);
    split.press(cmd_key('\\'));
    split.with_tx(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "right.md", false, tx)
            .unwrap();
    });
    split.settle_frames(5);
    let slots = split.main_win().sub.dock.pane_order();
    assert_eq!(slots.len(), 2);
    let (left_slot, right_slot) = (slots[0], slots[1]);
    let right_scroll_key = format!("{}-document-scroll", right_slot.key());
    let rvp = split.element_rect(&right_scroll_key);
    let rx = rvp[0] + rvp[2] * 0.4;
    let ry = rvp[1] + 72.0;

    split.pointer_move(rx, ry);
    split.pointer_down(rx, ry);
    split.settle_frames(3);
    split.pointer_move(rx, 700.0);
    split.pointer_leave();
    for _ in 0..25 {
        split.frame(FRAME_DT);
    }
    let left_y = split.main_win().sub.dock.panes[&left_slot].scroll_y.get();
    let right_y = split.main_win().sub.dock.panes[&right_slot].scroll_y.get();
    split.pointer_up(rx, 700.0);
    split.settle_frames(3);

    assert!(
        right_y > 80.0,
        "right split pane must auto-scroll when dragging past its bottom (got {right_y})"
    );
    assert!(
        left_y.abs() < 1.0,
        "left split pane must remain unaffected during right-pane drag auto-scroll (got {left_y})"
    );
    assert_workbench_invariants(&mut split, InvariantOptions::default(), "wave4_546 split");
}

#[test]
fn wave4_549_split_pane_first_click_widgets_and_resource_isolation() {
    use crate::state::MAIN_WINDOW_KEY;
    let mut rt = TestWorkbench::new()
        .with_files(&[
            (
                "left.md",
                "# Left\n\n- [ ] left task item\n\nLeft click paragraph.\n",
            ),
            (
                "right.md",
                "# Right\n\n- [ ] right task item\n\nRight click paragraph.\n",
            ),
        ])
        .with_binary_files(&[("photo.png", crate::test_support::MINIMAL_PNG_BYTES)])
        .open_markdown("left.md")
        .live()
        .boot((1280.0, 720.0), true);

    let left_doc = rt.active_doc();
    rt.press(cmd_key('\\'));
    rt.with_tx(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "right.md", false, tx)
            .unwrap();
    });
    rt.settle_frames(5);
    let right_doc = rt.active_doc();
    assert_ne!(left_doc, right_doc);
    let slots = rt.main_win().sub.dock.pane_order();
    assert_eq!(slots.len(), 2);
    let (left_slot, right_slot) = (slots[0], slots[1]);
    assert_eq!(rt.main_win().sub.dock.active_pane, right_slot);

    // 1. First click on unfocused LEFT pane's text focuses left pane and places caret immediately.
    let left_leaf = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.text
                    .as_deref()
                    .is_some_and(|t| t.contains("Left click paragraph"))
        })
        .expect("left paragraph leaf")
        .rect;
    let lx = left_leaf[0] + 40.0;
    let ly = left_leaf[1] + left_leaf[3] * 0.5;
    rt.pointer_move(lx, ly);
    rt.pointer_down(lx, ly);
    rt.settle_frames(3);
    rt.pointer_up(lx, ly);
    rt.settle_frames(3);
    assert_eq!(
        rt.main_win().sub.dock.active_pane,
        left_slot,
        "first click on unfocused left split pane must focus left pane"
    );
    assert!(
        rt.caret_head(left_doc) > 0,
        "first click on unfocused left split pane must place caret inside paragraph"
    );

    // 2. First click on unfocused RIGHT pane's task checkbox toggles it without needing two clicks.
    let right_cb_key = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with(&format!("{}-task-checkbox-", right_slot.key())))
        })
        .and_then(|e| e.key)
        .expect("scoped right-pane task checkbox key");
    rt.click_settle(&right_cb_key);
    assert!(
        rt.doc_text(right_doc).contains("- [x] right task item"),
        "first click on unfocused right pane checkbox must toggle task (got {:?})",
        rt.doc_text(right_doc)
    );
    assert_workbench_invariants(
        &mut rt,
        InvariantOptions::default(),
        "wave4_549 docs + widgets",
    );

    // 3. Same resource opened in two split panes gets independent per-pane ResourceTabState
    //    entries and emits zero duplicate global keys.
    rt.with_tx(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "photo.png", false, tx)
            .unwrap();
    });
    rt.settle_frames(4);
    let res_path = rt.state.workspace.resolve("photo.png").unwrap();
    let active_slot = rt.main_win().sub.dock.active_pane;
    rt.with_tx(|s, tx| {
        crate::workbench_host::split_tab_right(
            s,
            MAIN_WINDOW_KEY,
            active_slot,
            &crate::dock::PaneTab::Resource(res_path.clone()),
            tx,
        );
    });
    rt.settle_frames(5);
    let res_count = rt
        .main_win()
        .sub
        .resource_tabs
        .keys()
        .filter(|(_, p)| p == &res_path)
        .count();
    assert_eq!(
        res_count, 2,
        "splitting a resource tab must create independent per-pane resource_tabs entries"
    );
    assert_workbench_invariants(
        &mut rt,
        InvariantOptions::default(),
        "wave4_549 split resource",
    );
}

#[test]
fn wave4_550_double_click_word_drag_and_drag_cancel_cleanup() {
    // 1. Double-click + drag selects by whole-word granularity.
    let mut rt = TestWorkbench::new()
        .with_file("words.md", "Alpha beta gamma delta epsilon.\n")
        .open_markdown("words.md")
        .boot((1000.0, 600.0), true);
    rt.focus_editor();
    let leaf = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.text
                    .as_deref()
                    .is_some_and(|t| t.contains("Alpha beta gamma"))
        })
        .expect("words leaf")
        .rect;
    let y = leaf[1] + leaf[3] * 0.5;
    let x_start = leaf[0] + 12.0; // inside "Alpha"
    let x_end = leaf[0] + 85.0; // inside "gamma"
    rt.pointer_move(x_start, y);
    rt.pointer_down(x_start, y);
    rt.frame(FRAME_DT);
    rt.pointer_up(x_start, y);
    rt.frame(FRAME_DT);
    // Second press + drag forward without releasing.
    rt.pointer_down(x_start, y);
    rt.settle_frames(2);
    rt.pointer_move(x_end, y);
    rt.settle_frames(3);
    rt.pointer_up(x_end, y);
    rt.settle_frames(3);

    let selected = rt.state.selected_text().unwrap_or_default();
    assert!(
        selected.starts_with("Alpha") && selected.len() >= "Alpha beta".len(),
        "double-click + drag must extend selection at whole-word granularity (got {selected:?})"
    );
    assert!(
        !selected.ends_with(' ') && selected.chars().all(|c| c.is_alphanumeric() || c == ' '),
        "word-drag selection should snap to word boundary (got {selected:?})"
    );
    assert_workbench_invariants(&mut rt, InvariantOptions::default(), "wave4_550 word drag");

    // 2. Sidebar resize drag cancelled by Escape restores original width cleanly.
    rt.open_navigation();
    let before_w = rt.main_win().sub.sidebar_width;
    let hrect = rt.element_rect("sidebar-resize-handle");
    let (hx, hy) = (hrect[0] + hrect[2] * 0.5, hrect[1] + hrect[3] * 0.5);
    rt.pointer_move(hx, hy);
    rt.pointer_down(hx, hy);
    rt.frame(FRAME_DT);
    rt.pointer_move(hx + 70.0, hy);
    rt.frame(FRAME_DT);
    rt.press_key(Key::Escape);
    rt.settle_frames(3);
    let after_cancel_w = rt.main_win().sub.sidebar_width;
    assert!(
        (after_cancel_w - before_w).abs() < 2.0,
        "Escape during sidebar resize must restore original width (before={before_w}, after={after_cancel_w})"
    );
    rt.pointer_up(hx + 70.0, hy);
    rt.settle_frames(3);

    // 3. Split tab drag cancelled by Escape clears `dragging_tab` cleanly with zero gesture leaks.
    rt.press(cmd_key('\\'));
    rt.settle_frames(4);
    let tab_key = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("pane-") && k.contains("-tab-doc:"))
        })
        .and_then(|e| e.key)
        .expect("split pane tab key");
    let trect = rt.element_rect(&tab_key);
    let (tx0, ty0) = (trect[0] + trect[2] * 0.5, trect[1] + trect[3] * 0.5);
    rt.pointer_move(tx0, ty0);
    rt.pointer_down(tx0, ty0);
    rt.frame(FRAME_DT);
    rt.pointer_move(tx0 + 40.0, ty0);
    rt.frame(FRAME_DT);
    assert!(
        rt.main_win().sub.dragging_tab.is_some(),
        "dragging a split tab past threshold must enter dragging_tab state"
    );
    rt.press_key(Key::Escape);
    rt.settle_frames(3);
    assert!(
        rt.main_win().sub.dragging_tab.is_none(),
        "cancelling a tab drag via Escape must clear dragging_tab"
    );
    rt.pointer_up(tx0 + 40.0, ty0);
    rt.settle_frames(3);
    assert_workbench_invariants(
        &mut rt,
        InvariantOptions::default(),
        "wave4_550 tab drag cancel",
    );
}

#[test]
fn structural_enter_above_memoized_blocks_never_duplicates_live_keys() {
    for policy in [ProjectionPolicy::LiveWysiwyg, ProjectionPolicy::RawSource] {
        let mut rt = TestWorkbench::new()
            .with_file(
                "shift.md",
                "# Heading\n\nFirst paragraph.\n\nSecond paragraph.\n\nThird paragraph.\n",
            )
            .open_markdown("shift.md")
            .projection(policy)
            .boot((1100.0, 720.0), true);
        rt.focus_editor();
        assert_workbench_invariants(
            &mut rt,
            InvariantOptions::default(),
            &format!("shift-initial({policy:?})"),
        );
        // Pressing Enter repeatedly at the top splits/inserts blocks ahead of memoized
        // suffix blocks (`mblk-*-s*`); shifted blocks must refresh their inner keys and
        // never collide with the newly inserted block's `block-*` / `leaf-b*` keys.
        for step in 0..4 {
            rt.press_key(Key::Enter);
            assert_workbench_invariants(
                &mut rt,
                InvariantOptions::default(),
                &format!("shift-enter-{step}({policy:?})"),
            );
        }
    }
}
