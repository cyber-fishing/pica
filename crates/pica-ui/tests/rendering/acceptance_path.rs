// Opt-in release measurement of "find note -> edit -> review -> return" (issue #295).
// Samples come from scripts/ui_acceptance_samples.py; each round works on a fresh
// temporary copy, so accepting the proposal never writes into the sample tree.
use gpui::{PlatformInput, ScrollEvent, TouchPhase};
use pica_ui::{EditorView, WorkspaceModel};

const PATH_ROUNDS: usize = 3;
const PATH_KEYSTROKES: usize = 12;
const PATH_SCROLL_STEPS: usize = 48;
const PATH_CASES: [&str; 3] = ["small", "tree", "long"];
const PATH_TARGET: &str = "00-target.md";
const PROPOSAL_TEXT: &str = "Agent proposal 🙂\n\n";

/// Timings and frame samples of one pass over the path.
#[derive(Default)]
struct PathRound {
    first_ms: f64,
    interactive_ms: f64,
    review_ms: f64,
    return_ms: f64,
    restored: bool,
    /// Every timed draw of the round: scroll, input, review and return frames.
    frames: Vec<f64>,
    /// Draws that followed a keystroke.
    edit_frames: Vec<f64>,
    /// `FrameStats::elapsed` of the editor after each scroll and input frame.
    prepares: Vec<f64>,
}

impl PathRound {
    fn csv(&self, case: &str, round: usize, chars: usize, files: usize) -> String {
        let sorted = sorted_ms(&self.frames);
        let over = |budget: f64| sorted.iter().filter(|&&m| m > budget).count();
        format!(
            "UI295_PATH,{case},{round},{chars},{files},{:.2},{:.2},{:.2},{:.2},{},{},{:.3},{:.3},{:.3},{:.3},{},{}",
            self.first_ms,
            self.interactive_ms,
            self.review_ms,
            self.return_ms,
            self.restored,
            sorted.len(),
            percentile_ms(&sorted, 0.5),
            percentile_ms(&sorted, 0.95),
            percentile_ms(&sorted_ms(&self.edit_frames), 0.95),
            percentile_ms(&sorted_ms(&self.prepares), 0.95),
            over(1000. / 60.),
            over(1000. / 120.)
        )
    }
}

fn sorted_ms(values: &[f64]) -> Vec<f64> {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted
}

fn timed_draw(window: &mut gpui::Window, cx: &mut gpui::App) -> f64 {
    let start = Instant::now();
    window.draw(cx).clear(cx);
    millis(start)
}

fn prepare_ms(editor: &Entity<EditorView>, cx: &gpui::App) -> f64 {
    editor.read(cx).stats().elapsed.as_secs_f64() * 1000.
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

fn open_path_window(cx: &mut HeadlessAppContext) -> (AnyWindowHandle, Entity<WorkbenchView>) {
    cx.update(|cx| {
        components::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Default::default(),
                    size: size(px(1200.), px(800.)),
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

/// Opens the workspace, clicks the first file row and waits for an editable body.
fn open_target(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    view: &Entity<WorkbenchView>,
    root: &Path,
    round: &mut PathRound,
) -> Entity<EditorView> {
    let expected_bytes = std::fs::metadata(root.join(PATH_TARGET))
        .expect("target")
        .len();
    let started = Instant::now();
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| {
            view.open_folder(root, window, cx).expect("open folder");
            let panel = view.files().expect("files panel").clone();
            panel.update(cx, |p, cx| p.click_row(0, cx));
        });
        window.draw(cx).clear(cx);
    })
    .expect("open note");
    round.first_ms = millis(started);
    cx.run_until_parked();
    render_frames(cx, window);
    let editor = cx.update(|cx| view.read(cx).active_editor().expect("note opened").clone());
    round.interactive_ms = millis(started);
    let opened_bytes = cx.update(|cx| {
        let doc = editor.read(cx).document_id();
        let model = view.read(cx).model().expect("workspace model").read(cx);
        model.document(doc).expect("document").text().len() as u64
    });
    assert_eq!(
        opened_bytes, expected_bytes,
        "row 0 must open {PATH_TARGET}"
    );
    editor
}

fn scroll_frames(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    editor: &Entity<EditorView>,
    round: &mut PathRound,
) {
    for step in 0..PATH_SCROLL_STEPS {
        let dy = if step < PATH_SCROLL_STEPS / 2 {
            -85.
        } else {
            85.
        };
        let (ms, prepare) = cx
            .update_window(window, |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position: point(px(890.), px(420.)),
                        delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                        touch_phase: TouchPhase::Moved,
                        ..Default::default()
                    }),
                    cx,
                );
                (timed_draw(window, cx), prepare_ms(editor, cx))
            })
            .expect("scroll frame");
        round.frames.push(ms);
        round.prepares.push(prepare);
    }
    cx.run_until_parked();
}

fn type_frames(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    editor: &Entity<EditorView>,
    round: &mut PathRound,
) {
    for i in 0..PATH_KEYSTROKES {
        let text = if i % 2 == 0 { "河" } else { "a" };
        let (ms, prepare) = cx
            .update_window(window, |_, w, cx| {
                assert!(editor.update(cx, |e, cx| e.insert_text(text, cx)));
                (timed_draw(w, cx), prepare_ms(editor, cx))
            })
            .expect("keystroke frame");
        cx.run_until_parked();
        round.frames.push(ms);
        round.edit_frames.push(ms);
        round.prepares.push(prepare);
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
    let review_start = Instant::now();
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.open_review(window, cx));
    })
    .expect("open review");
    cx.run_until_parked();
    render_frames(cx, window);
    round.review_ms = millis(review_start);
    let draw = cx.update_window(window, |_, w, cx| {
        assert!(
            w.find("agent-diff").visible(),
            "review diff must be visible"
        );
        timed_draw(w, cx)
    });
    round.frames.push(draw.expect("review frame"));

    let return_start = Instant::now();
    cx.update_window(window, |_, window, cx| {
        let review = view.read(cx).review().cloned().expect("review panel");
        let id = review.read(cx).manifests()[0].id;
        review
            .update(cx, |panel, cx| panel.accept(id, cx))
            .expect("accept proposal");
        window.draw(cx).clear(cx);
    })
    .expect("accept and return");
    cx.run_until_parked();
    render_frames(cx, window);
    round.return_ms = millis(return_start);
    let draw = cx.update_window(window, |_, w, cx| timed_draw(w, cx));
    round.frames.push(draw.expect("return frame"));
    round.restored = cx.update(|cx| {
        view.read(cx).active_editor().is_some_and(|e| {
            e.read(cx).selections(cx).primary().head == head_before + PROPOSAL_TEXT.len()
        })
    });
}

/// One full pass over the path in a fresh default-size window.
fn run_path_round(cx: &mut HeadlessAppContext, root: &Path) -> PathRound {
    let mut round = PathRound::default();
    let (window, view) = open_path_window(cx);
    let editor = open_target(cx, window, &view, root, &mut round);
    scroll_frames(cx, window, &editor, &mut round);
    type_frames(cx, window, &editor, &mut round);
    review_and_return(cx, window, &view, &editor, &mut round);
    cx.update_window(window, |_, w, _| w.remove_window())
        .expect("path window");
    cx.run_until_parked();
    round
}

fn measure_path(cx: &mut HeadlessAppContext, samples: &Path) {
    cx.update(|cx| {
        SettingsManager::zoom_editor(pica_settings::ZoomStep::Reset, cx);
        set_locale("zh-CN", cx);
        Theme::light().install(cx);
    });
    println!(
        "UI295_PATH_HEADER,case,round,chars,files,first_ms,interactive_ms,review_ms,return_ms,caret_restored,frames,p50_ms,p95_ms,edit_p95_ms,prepare_p95_ms,over_16_7,over_8_3"
    );
    for case in PATH_CASES {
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
            let row = run_path_round(cx, copy.path()).csv(case, round, chars, files);
            if round > 0 {
                println!("{row}");
            }
        }
    }
}
