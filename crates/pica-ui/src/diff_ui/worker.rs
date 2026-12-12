use rune::{Latest, Waker};

use super::{ComputedLineDiff, compute_line_diff};

/// Latest-wins off-thread diff worker backed by Rune's `Latest` executor.
#[derive(Default)]
pub(crate) struct BackgroundDiffWorker {
    generation: u64,
    worker: Latest<(u64, String, ComputedLineDiff)>,
}

impl BackgroundDiffWorker {
    /// Installs the UI runtime waker so completed diffs trigger `poll()`.
    pub(crate) fn set_waker(&mut self, waker: Waker) {
        self.worker.set_waker(waker);
    }

    /// Submits a diff job off the UI thread, superseding any older in-flight job.
    pub(crate) fn request(
        &mut self,
        path: String,
        before: String,
        after: String,
        context_lines: usize,
    ) -> u64 {
        self.generation = self.generation.saturating_add(1);
        let gen_id = self.generation;
        self.worker.request(
            (gen_id, path, before, after, context_lines),
            |(g, p, a, b, ctx): (u64, String, String, String, usize)| {
                (g, p, compute_line_diff(&a, &b, ctx))
            },
        );
        gen_id
    }

    /// Ignore an unfinished diff when the viewer is closed or replaced.
    pub(super) fn cancel(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.worker.cancel();
    }

    /// Polls for the latest completed diff matching the active generation.
    pub(crate) fn take_latest(&mut self) -> Option<(String, ComputedLineDiff)> {
        let (gen_id, path, diff) = self.worker.take()?;
        (gen_id == self.generation).then_some((path, diff))
    }
}
