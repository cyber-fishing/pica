// Opt-in release measurement of "find note -> edit -> review -> return" (issue #295).
// Samples come from scripts/ui_acceptance_samples.py; each round works on a fresh
// temporary copy, so accepting the proposal never writes into the sample tree.
use gpui::{PlatformInput, ScrollEvent, TouchPhase};
use pica_ui::{EditorView, WorkspaceModel};

const PATH_ROUNDS: usize = 3;
const PATH_KEYSTROKES: usize = 12;
const PATH_SCROLL_STEPS: usize = 48;
/// Sample name and whether its target note is taller than the viewport. Only
/// notes that overflow are scrolled; the others record no scroll frames.
const PATH_CASES: [(&str, bool); 3] = [("small", false), ("tree", false), ("long", true)];
const PATH_TARGET: &str = "00-target.md";
const PROPOSAL_TEXT: &str = "Agent proposal 🙂\n\n";

fn timed_draw(window: &mut gpui::Window, cx: &mut gpui::App) -> f64 {
    let start = Instant::now();
    window.draw(cx).clear(cx);
    millis(start)
}

fn prepare_ms(editor: &Entity<EditorView>, cx: &gpui::App) -> f64 {
    editor.read(cx).stats().elapsed.as_secs_f64() * 1000.
}

/// Times `input` from before the event until the frame has settled: the first
/// draw, every task it queued (`run_until_parked`) and a final draw.
fn settled_frame(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    editor: &Entity<EditorView>,
    input: impl FnOnce(&mut gpui::Window, &mut gpui::App),
) -> InputFrame {
    let start = Instant::now();
    let (event, paint, prepare) = cx
        .update_window(window, |_, w, cx| {
            let event_start = Instant::now();
            input(w, cx);
            let event = millis(event_start);
            (event, timed_draw(w, cx), prepare_ms(editor, cx))
        })
        .expect("input frame");
    let first = millis(start);
    let drain_start = Instant::now();
    cx.run_until_parked();
    let drain = millis(drain_start);
    let redraw = cx
        .update_window(window, |_, w, cx| timed_draw(w, cx))
        .expect("settled frame");
    InputFrame {
        settled: millis(start),
        event,
        paint,
        first,
        drain,
        redraw,
        prepare,
    }
}

/// Runs `action` and draws once; returns when it started and how long the
/// action plus that first (transition) frame took.
fn transition_frame(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    action: impl FnOnce(&mut gpui::Window, &mut gpui::App),
) -> (Instant, f64) {
    let start = Instant::now();
    cx.update_window(window, |_, w, cx| {
        action(w, cx);
        w.draw(cx).clear(cx);
    })
    .expect("transition frame");
    (start, millis(start))
}

fn rpc_result(
    model: &mut WorkspaceModel,
    id: u64,
    method: &str,
    params: serde_json::Value,
    cx: &mut gpui::Context<WorkspaceModel>,
) -> serde_json::Value {
    let request =
        serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    let response = model
        .handle_live_message(&request.to_string(), cx)
        .expect("live MCP response");
    serde_json::from_str(&response).expect("live MCP JSON")
}

/// Queues one pending Agent proposal at the document start through the Live MCP boundary.
fn queue_agent_proposal(model: &mut WorkspaceModel, cx: &mut gpui::Context<WorkspaceModel>) {
    model.set_mcp_mode(pica_mcp::WriteMode::ReviewRequired);
    let init = serde_json::json!({"protocolVersion": "2025-06-18", "clientInfo": {"name": "acceptance-path"}});
    rpc_result(model, 1, "initialize", init, cx);
    let read = serde_json::json!({"name": "doc_read", "arguments": {"path": PATH_TARGET}});
    let read = rpc_result(model, 2, "tools/call", read, cx);
    let revision = read["result"]["structuredContent"]["revision"]
        .as_u64()
        .expect("revision");
    let apply = serde_json::json!({"name": "doc_apply_edits", "arguments": {
        "path": PATH_TARGET,
        "expected_revision": revision,
        "edits": [{"range": {"start": 0, "end": 0}, "replacement": PROPOSAL_TEXT}]
    }});
    let applied = rpc_result(model, 3, "tools/call", apply, cx).to_string();
    assert!(applied.contains("pending_review"), "{applied}");
}

fn copy_case(source: &Path) -> tempfile::TempDir {
    let copy = tempfile::tempdir().expect("round workspace");
    for entry in std::fs::read_dir(source).expect("sample directory") {
        let entry = entry.expect("sample entry");
        std::fs::copy(entry.path(), copy.path().join(entry.file_name())).expect("copy sample");
    }
    copy
}

fn open_path_window(
    cx: &mut HeadlessAppContext,
    dimensions: gpui::Size<Pixels>,
) -> (AnyWindowHandle, Entity<WorkbenchView>) {
    cx.update(|cx| {
        components::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Default::default(),
                    size: dimensions,
                })),
                focus: false,
                show: false,
                ..Default::default()
            },
            cx,
            |window, cx| cx.new(|cx| WorkbenchView::new(window, cx)),
        )
    })
    .expect("path window")
}

/// Opens the workspace outside the timer, then times clicking the first file
/// row: `first_ms` ends at the first frame drawn with that row selected, and
/// `interactive_ms` once the target is open in an editable editor.
fn open_target(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    view: &Entity<WorkbenchView>,
    root: &Path,
    round: &mut PathRound,
) -> Entity<EditorView> {
    let (opened, _) = transition_frame(cx, window, |window, cx| {
        view.update(cx, |view, cx| view.open_folder(root, window, cx))
            .expect("open folder");
    });
    cx.run_until_parked();
    render_frames(cx, window);
    round.open_ms = millis(opened);

    let started = Instant::now();
    // The frame is drawn after the selection changed, so a visible target
    // row plus the panel's selection means the frame shows the selected row.
    let (row, selected) = cx
        .update_window(window, |_, window, cx| {
            let panel = view.read(cx).files().expect("files panel").clone();
            panel.update(cx, |p, cx| p.click_row(0, cx));
            window.draw(cx).clear(cx);
            let selected = panel.read(cx).selected_path().map(ToString::to_string);
            (window.find(("file-row", 0usize)), selected)
        })
        .expect("click target row");
    round.first_ms = millis(started);
    assert!(
        row.visible() && row.label() == Some(PATH_TARGET),
        "the first frame must show the target row: {row:?}"
    );
    assert_eq!(selected.as_deref(), Some(PATH_TARGET), "the clicked row must be selected");
    cx.run_until_parked();
    render_frames(cx, window);
    let editor = cx.update(|cx| view.read(cx).active_editor().expect("note opened").clone());
    round.interactive_ms = millis(started);
    let opened_path = cx.update(|cx| {
        let doc = editor.read(cx).document_id();
        let model = view.read(cx).model().expect("workspace model").read(cx);
        model.session().document_path(doc).map(ToString::to_string)
    });
    assert_eq!(opened_path.as_deref(), Some(PATH_TARGET), "row 0 must open the target");
    editor
}

/// Scrolls down then back up; asserts the viewport really moved.
fn scroll_frames(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    editor: &Entity<EditorView>,
    round: &mut PathRound,
) {
    let top = cx.update(|cx| editor.read(cx).scroll_anchor(cx));
    for step in 0..PATH_SCROLL_STEPS {
        let dy = if step < PATH_SCROLL_STEPS / 2 { -85. } else { 85. };
        let frame = settled_frame(cx, window, editor, |window, cx| {
            let viewport = window.viewport_size();
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: point(viewport.width * 0.74, viewport.height * 0.52),
                    delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                    touch_phase: TouchPhase::Moved,
                    ..Default::default()
                }),
                cx,
            );
        });
        round.scroll.push(frame);
        if step + 1 == PATH_SCROLL_STEPS / 2 {
            let lower = cx.update(|cx| editor.read(cx).scroll_anchor(cx));
            assert_ne!(lower, top, "scrolling must move the viewport");
        }
    }
}

fn type_frames(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    editor: &Entity<EditorView>,
    round: &mut PathRound,
) {
    for i in 0..PATH_KEYSTROKES {
        let text = if i % 2 == 0 { "河" } else { "a" };
        let frame = settled_frame(cx, window, editor, |_, cx| {
            assert!(editor.update(cx, |e, cx| e.insert_text(text, cx)));
        });
        round.input.push(frame);
    }
}

/// Queues a proposal, opens the review page, accepts it and checks the caret came back.
fn review_and_return(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    view: &Entity<WorkbenchView>,
    editor: &Entity<EditorView>,
    round: &mut PathRound,
) {
    let head_before = cx.update(|cx| editor.read(cx).selections(cx).primary().head);
    cx.update(|cx| {
        let model = view.read(cx).model().cloned().expect("workspace model");
        model.update(cx, queue_agent_proposal);
    });
    render_frames(cx, window);
    let (review_start, frame) = transition_frame(cx, window, |window, cx| {
        window.click("status-review", cx);
    });
    round.review_frame_ms = frame;
    cx.run_until_parked();
    render_frames(cx, window);
    round.review_ms = millis(review_start);
    cx.update_window(window, |_, w, _| {
        assert!(w.find("agent-diff").visible(), "review diff must be visible");
    })
    .expect("review frame");

    let (return_start, frame) = transition_frame(cx, window, |window, cx| {
        window.click("agent-accept", cx);
    });
    round.return_frame_ms = frame;
    cx.run_until_parked();
    render_frames(cx, window);
    round.return_ms = millis(return_start);
    round.restored = cx.update(|cx| {
        view.read(cx).active_editor().is_some_and(|e| {
            e.read(cx).selections(cx).primary().head == head_before + PROPOSAL_TEXT.len()
        })
    });
}

/// One full pass over the path in a fresh window.
fn run_path_round(
    cx: &mut HeadlessAppContext,
    root: &Path,
    scrolls: bool,
    dimensions: gpui::Size<Pixels>,
    check_pane_width: bool,
) -> PathRound {
    let mut round = PathRound::default();
    let (window, view) = open_path_window(cx, dimensions);
    let editor = open_target(cx, window, &view, root, &mut round);
    if check_pane_width {
        let pane_width = cx.update(|cx| view.read(cx).editor_pane_sizes(cx)[0]);
        assert!((pane_width - 520.).abs() < 1., "observed pane {pane_width}");
    }
    let overflows = cx.update(|cx| editor.read(cx).scrollbar().is_some());
    assert_eq!(overflows, scrolls, "{PATH_TARGET} overflow under {root:?}");
    if scrolls {
        scroll_frames(cx, window, &editor, &mut round);
    }
    type_frames(cx, window, &editor, &mut round);
    review_and_return(cx, window, &view, &editor, &mut round);
    cx.update_window(window, |_, w, _| w.remove_window())
        .expect("path window");
    cx.run_until_parked();
    round
}

/// The cases named in `PICA_UI_ACCEPTANCE_CASES` (comma-separated), or all.
fn selected_cases() -> Vec<(&'static str, bool)> {
    let Ok(names) = std::env::var("PICA_UI_ACCEPTANCE_CASES") else {
        return PATH_CASES.to_vec();
    };
    let wanted: Vec<&str> = names.split(',').map(str::trim).collect();
    let picked: Vec<_> = PATH_CASES
        .into_iter()
        .filter(|(case, _)| wanted.contains(case))
        .collect();
    assert_eq!(picked.len(), wanted.len(), "unknown acceptance case in {names:?}");
    picked
}

fn measure_path(cx: &mut HeadlessAppContext, samples: &Path) {
    let layout = std::env::var("PICA_UI_ACCEPTANCE_LAYOUT").unwrap_or_else(|_| "default".into());
    let (width, height, locale, theme, zoom_steps) = match layout.as_str() {
        "default" => Some((1200., 800., "zh-CN", Theme::light(), 0)),
        "compact" => Some((720., 480., "en", Theme::dark(), 0)),
        "zoomed" => Some((824., 650., "zh-CN", Theme::light(), 4)),
        _ => None,
    }
    .expect("PICA_UI_ACCEPTANCE_LAYOUT must be default, compact, or zoomed");
    let checks = std::env::var("PICA_UI_ACCEPTANCE_CHECKS").unwrap_or_else(|_| "on".into());
    assert!(matches!(checks.as_str(), "on" | "off"), "unknown Markdown checks option: {checks}");
    cx.update(|cx| {
        SettingsManager::ensure(cx).update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("markdown_checks", checks == "on");
            manager.save(settings, cx).expect("acceptance settings");
        });
        SettingsManager::zoom_editor(pica_settings::ZoomStep::Reset, cx);
        for _ in 0..zoom_steps {
            SettingsManager::zoom_editor(pica_settings::ZoomStep::In, cx);
        }
        set_locale(locale, cx);
        theme.install(cx);
    });
    println!("{PATH_HEADER}");
    println!("{INPUT_HEADER}");
    for (case, scrolls) in selected_cases() {
        let source = samples.join(case);
        let files = std::fs::read_dir(&source)
            .expect("sample directory")
            .count();
        let chars = std::fs::read_to_string(source.join(PATH_TARGET))
            .expect("target note")
            .chars()
            .count();
        // Round 0 warms caches and the renderer; its numbers are discarded.
        for round in 0..=PATH_ROUNDS {
            let copy = copy_case(&source);
            let measured = run_path_round(
                cx,
                copy.path(),
                scrolls,
                size(px(width), px(height)),
                layout == "zoomed",
            );
            if round > 0 {
                println!("{}", measured.csv(case, round, chars, files));
                println!("{}", measured.input_csv(case, round, &checks));
            }
        }
    }
}
