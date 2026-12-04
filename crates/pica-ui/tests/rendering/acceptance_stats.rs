// Per-round statistics of the #295 path measurement (see acceptance_path.rs).

const PATH_HEADER: &str = "UI295_PATH_HEADER,case,round,chars,files,open_ms,first_ms,interactive_ms,review_ms,return_ms,caret_restored,scroll_frames,scroll_p50_ms,scroll_p95_ms,scroll_paint_p95_ms,scroll_over_16_7,scroll_over_8_3,interaction_frames,interaction_p50_ms,interaction_p95_ms,input_p95_ms,input_paint_p95_ms,review_frame_ms,return_frame_ms,interaction_over_16_7,interaction_over_8_3,prepare_p95_ms";
const INPUT_HEADER: &str = "UI393_INPUT_HEADER,case,round,checks,event_p50_ms,event_p95_ms,paint_p50_ms,paint_p95_ms,first_p50_ms,first_p95_ms,drain_p50_ms,drain_p95_ms,redraw_p50_ms,redraw_p95_ms,settled_p50_ms,settled_p95_ms";

/// One input's cost. `settled` runs from before the input event through the
/// first draw, `run_until_parked` and a final draw; `paint` is that first draw
/// alone.
struct InputFrame {
    settled: f64,
    event: f64,
    paint: f64,
    first: f64,
    drain: f64,
    redraw: f64,
    /// `FrameStats::elapsed` of the editor in the first draw after the input.
    prepare: f64,
}

/// Timings and frame samples of one pass over the path.
#[derive(Default)]
struct PathRound {
    /// Opening the workspace (folder scan) and settling; excluded from `first_ms`.
    open_ms: f64,
    first_ms: f64,
    interactive_ms: f64,
    review_ms: f64,
    return_ms: f64,
    restored: bool,
    /// Empty when the target note fits the viewport and there is nothing to scroll.
    scroll: Vec<InputFrame>,
    input: Vec<InputFrame>,
    /// From the review action through its first draw, before anything settles.
    review_frame_ms: f64,
    /// From accepting the proposal through the first draw of the return.
    return_frame_ms: f64,
}

impl PathRound {
    fn input_csv(&self, case: &str, round: usize, checks: &str) -> String {
        let mut row = format!("UI393_INPUT,{case},{round},{checks}");
        let stages: [fn(&InputFrame) -> f64; 6] = [
            |frame| frame.event,
            |frame| frame.paint,
            |frame| frame.first,
            |frame| frame.drain,
            |frame| frame.redraw,
            |frame| frame.settled,
        ];
        for stage in stages {
            let values = sorted_ms(self.input.iter().map(stage));
            row.push(',');
            row.push_str(&stat(&values, 0.5));
            row.push(',');
            row.push_str(&stat(&values, 0.95));
        }
        row
    }

    fn csv(&self, case: &str, round: usize, chars: usize, files: usize) -> String {
        let scroll = sorted_ms(self.scroll.iter().map(|f| f.settled));
        let scroll_paint = sorted_ms(self.scroll.iter().map(|f| f.paint));
        let input = sorted_ms(self.input.iter().map(|f| f.settled));
        let input_paint = sorted_ms(self.input.iter().map(|f| f.paint));
        let transitions = [self.review_frame_ms, self.return_frame_ms];
        let interaction = sorted_ms(input.iter().copied().chain(transitions));
        let prepares = sorted_ms(self.scroll.iter().chain(&self.input).map(|f| f.prepare));
        format!(
            "UI295_PATH,{case},{round},{chars},{files},{:.2},{:.2},{:.2},{:.2},{:.2},{},{},{},{},{},{},{},{},{},{},{},{},{:.3},{:.3},{},{},{}",
            self.open_ms,
            self.first_ms,
            self.interactive_ms,
            self.review_ms,
            self.return_ms,
            self.restored,
            scroll.len(),
            stat(&scroll, 0.5),
            stat(&scroll, 0.95),
            stat(&scroll_paint, 0.95),
            over(&scroll, 1000. / 60.),
            over(&scroll, 1000. / 120.),
            interaction.len(),
            stat(&interaction, 0.5),
            stat(&interaction, 0.95),
            stat(&input, 0.95),
            stat(&input_paint, 0.95),
            self.review_frame_ms,
            self.return_frame_ms,
            over(&interaction, 1000. / 60.),
            over(&interaction, 1000. / 120.),
            stat(&prepares, 0.95),
        )
    }
}

fn sorted_ms(values: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut sorted: Vec<f64> = values.collect();
    sorted.sort_by(f64::total_cmp);
    sorted
}

/// A percentile of `sorted`, or an empty cell when nothing was measured.
fn stat(sorted: &[f64], fraction: f64) -> String {
    if sorted.is_empty() {
        String::new()
    } else {
        format!("{:.3}", percentile_ms(sorted, fraction))
    }
}

fn over(sorted: &[f64], budget: f64) -> usize {
    sorted.iter().filter(|&&ms| ms > budget).count()
}
