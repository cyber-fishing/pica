use std::sync::Barrier;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::test_support::wait_until;

fn counting_waker() -> (Waker, Arc<AtomicUsize>) {
    let count = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&count);
    let waker: Waker = Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    (waker, count)
}

#[test]
fn task_slot_generation_fences_stale_and_cancelled_results() {
    let mut slot: TaskSlot<Arc<str>> = TaskSlot::new();
    let (waker, wakes) = counting_waker();
    slot.install_waker(waker);

    // Start task A blocked behind a barrier, then supersede it with task B.
    let gate_a = Arc::new(Barrier::new(2));
    let gate_a_worker = Arc::clone(&gate_a);
    let stale: Arc<str> = Arc::from("stale-a");
    let weak = Arc::downgrade(&stale);
    slot.start("test-stale-a", move || {
        gate_a_worker.wait();
        stale
    })
    .unwrap();
    assert!(slot.is_running());

    // Superseding bumps generation; task B finishes first.
    slot.start("test-fresh-b", || Arc::from("fresh-b")).unwrap();

    let mut received = None;
    wait_until(5, 2, "fresh task B result", || {
        if let Some(val) = slot.poll() {
            received = Some(val);
            true
        } else {
            false
        }
    });
    assert_eq!(received.as_deref(), Some("fresh-b"));
    assert!(!slot.is_running());
    wait_until(5, 2, "fresh worker wake", || {
        wakes.load(Ordering::SeqCst) == 1
    });
    gate_a.wait();
    wait_until(5, 2, "stale result freed", || weak.upgrade().is_none());
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert_eq!(slot.poll(), None);
    assert!(!slot.is_running());
}

#[test]
fn progress_task_slot_coalesces_bursty_wakes_and_tracks_latest_progress() {
    let mut slot: ProgressTaskSlot<u32, &'static str> = ProgressTaskSlot::new();
    let (waker, wakes) = counting_waker();
    slot.install_waker(waker);

    let burst_done = Arc::new(Barrier::new(2));
    let burst_done_worker = Arc::clone(&burst_done);
    let resume_worker = Arc::new(Barrier::new(2));
    let resume_worker_bg = Arc::clone(&resume_worker);

    slot.start("test-progress-coalesce", Some(0), move |reporter| {
        for step in 1..=50 {
            reporter.report(step);
        }
        burst_done_worker.wait();
        resume_worker_bg.wait();
        reporter.report(99);
        "done"
    })
    .unwrap();

    // Wait until all 50 progress events have been emitted before polling once.
    burst_done.wait();
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        1,
        "50 bursty progress updates before UI poll must coalesce into 1 wake"
    );
    assert!(slot.poll_progress());
    assert_eq!(slot.latest_progress(), Some(&50));

    // Polling again while idle must NOT wake (C-9) and must report no change.
    let wakes_after_drain = wakes.load(Ordering::SeqCst);
    assert!(!slot.poll_progress());
    assert_eq!(wakes.load(Ordering::SeqCst), wakes_after_drain);

    // Allow worker to emit one more progress update and finish.
    resume_worker.wait();
    let mut finished = None;
    wait_until(5, 2, "progress task finish", || {
        let p = slot.poll();
        if p.finished.is_some() {
            finished = p.finished;
            true
        } else {
            false
        }
    });
    assert_eq!(finished, Some("done"));
    assert!(!slot.is_running());
    assert_eq!(slot.latest_progress(), None);
}

#[test]
fn invariant_c9_poll_never_invokes_waker_synchronously() {
    let shared_waker = WakerSlot::new();
    let (waker, wakes) = counting_waker();
    shared_waker.install(waker);

    let mut task: TaskSlot<u32> = TaskSlot::with_waker(shared_waker.clone());
    let mut prog: ProgressTaskSlot<u32, u32> = ProgressTaskSlot::with_waker(shared_waker.clone());
    let mut events: EventChannel<u32> = EventChannel::with_waker(shared_waker);

    // Idle polls: zero wakes.
    for _ in 0..10 {
        assert_eq!(task.poll(), None);
        assert!(!prog.poll_progress());
        assert_eq!(prog.poll_result(), None);
        let combined = prog.poll();
        assert_eq!(combined.progress, None);
        assert_eq!(combined.finished, None);
        assert_eq!(events.try_recv(), None);
    }
    assert_eq!(wakes.load(Ordering::SeqCst), 0);

    // Polls while consuming injected results: still zero synchronous wakes.
    task.inject(42);
    prog.inject_result(7);
    assert_eq!(task.poll(), Some(42));
    assert_eq!(prog.poll_result(), Some(7));
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        0,
        "Invariant C-9 violated: poll/inject invoked Waker synchronously"
    );
}

#[test]
fn a_late_cancelled_result_is_freed_without_polling_the_inactive_panel() {
    let mut slot = TaskSlot::new();
    let (start, allow) = mpsc::sync_channel(0);
    let (signal, dropped) = mpsc::channel();
    struct Payload(mpsc::Sender<()>);
    impl Drop for Payload {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }
    slot.start("test-cancel-drop", move || {
        allow.recv().unwrap();
        Payload(signal)
    })
    .unwrap();
    slot.cancel();
    start.send(()).unwrap();
    assert!(
        dropped
            .recv_timeout(std::time::Duration::from_secs(2))
            .is_ok()
    );
    assert!(slot.poll().is_none());
}

#[test]
fn progress_before_a_frame_retains_only_the_latest_snapshot() {
    let mut slot = ProgressTaskSlot::new();
    let data = Arc::new([1u8; 128]);
    let worker_data = data.clone();
    let (send, recv) = mpsc::sync_channel(0);
    let (resume, paused) = mpsc::channel();
    slot.start("test-progress-memory", None, move |reporter| {
        for _ in 0..10_000 {
            reporter.report(worker_data.clone());
        }
        drop(worker_data);
        send.send(()).unwrap();
        let _ = paused.recv();
    })
    .unwrap();
    recv.recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    let retained = Arc::strong_count(&data);
    slot.cancel();
    resume.send(()).unwrap();
    assert_eq!(retained, 2);
    assert_eq!(Arc::strong_count(&data), 1);
}
