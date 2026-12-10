//! The preview worker's mailbox and lifetime (#778), driven step by step through [`Inbox`] (the
//! policy the thread runs) and [`Worker`] (inline in tests): no clock. The drag tests run the real
//! worker thread, each step a handshake (the render says it started and waits to be let go).
//!
//! - A newer request for an instance replaces the waiting one: dragging posts many, the mailbox
//!   holds one per instance, and only the newest renders.
//! - A render overtaken by a newer request for its instance is still stored, and the newer one
//!   renders on that editor's next turn: during a drag (posts while a render is in hand, on the real worker thread) the
//!   picture trails the pointer by one render, never goes back, and lands on the newest request.
//! - A render that runs in steps runs whole even when a newer request for its instance waits
//!   (only whole renders are shown); it ends at its next step only when its editor closed, and is
//!   then not stored.
//! - Closing an editor drops its waiting request and its results, and a render in hand for it is
//!   not stored; the thread ends when no editor is open and when the owner is gone.
//! - The editors are served first come, first served: a replaced request keeps its place, a
//!   request posted during its own editor's render goes behind the editors already waiting, so a
//!   busy editor cannot starve another; a closed editor leaves the line.
//! - A thread that could not be started is started by a later `show`, even with an unchanged
//!   request, which is then rendered and collected.

use super::preview::{Inbox, Render, Step, Worker};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

/// A request whose render is its own value, so a test can tell which request a result came from.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Req(u32);

impl Render for Req {
    type Out = u32;
    const THREAD: &'static str = "test-preview";
    fn render(&self) -> u32 {
        self.0
    }
}

/// A request rendered on the real worker thread that holds its render until the test lets it go:
/// it says which request started rendering, then waits, so the test posts while a render is in
/// hand and knows when the worker moved on. Equal when the values are (the gate is shared).
#[derive(Debug, Clone)]
struct Held {
    v: u32,
    gate: Arc<Gate>,
}

#[derive(Debug)]
struct Gate {
    started: Mutex<Sender<u32>>,
    release: Mutex<Receiver<()>>,
}

impl PartialEq for Held {
    fn eq(&self, other: &Held) -> bool {
        self.v == other.v
    }
}

impl Render for Held {
    type Out = u32;
    const THREAD: &'static str = "test-preview-held";
    fn render(&self) -> u32 {
        if let Ok(tx) = self.gate.started.lock() {
            let _ = tx.send(self.v);
        }
        if let Ok(rx) = self.gate.release.lock() {
            let _ = rx.recv();
        }
        self.v
    }
}

/// The gate, the signal of each render starting (its value) and the handle that lets one go.
fn gate() -> (Arc<Gate>, Receiver<u32>, Sender<()>) {
    let (started_tx, started) = channel();
    let (release, release_rx) = channel();
    (Arc::new(Gate { started: Mutex::new(started_tx), release: Mutex::new(release_rx) }), started, release)
}

/// The value the next render that starts was asked for (blocks until one starts).
fn starts(rx: &Receiver<u32>) -> u32 {
    rx.recv().expect("the worker thread runs")
}

/// A request rendered in [`STEPS`] steps on the real worker thread, each held until the test lets
/// it go: it says which step of which request started (`v * 10 + step`), and asks after each step
/// but the last whether to stop. Its picture is (request, steps rendered, whole).
#[derive(Debug, Clone)]
struct Stepped {
    v: u32,
    gate: Arc<Gate>,
}

const STEPS: u32 = 4;

impl PartialEq for Stepped {
    fn eq(&self, other: &Stepped) -> bool {
        self.v == other.v
    }
}

impl Stepped {
    fn step(&self, k: u32) {
        if let Ok(tx) = self.gate.started.lock() {
            let _ = tx.send(self.v * 10 + k);
        }
        if let Ok(rx) = self.gate.release.lock() {
            let _ = rx.recv();
        }
    }
}

impl Render for Stepped {
    type Out = (u32, u32, bool);
    const THREAD: &'static str = "test-preview-stepped";
    fn render(&self) -> (u32, u32, bool) {
        self.render_until(&|| false)
    }
    fn render_until(&self, stop: &dyn Fn() -> bool) -> (u32, u32, bool) {
        for k in 1..=STEPS {
            self.step(k);
            if k < STEPS && stop() {
                return (self.v, k, false);
            }
        }
        (self.v, STEPS, true)
    }
}

#[test]
fn a_render_overtaken_by_a_newer_request_runs_whole_and_only_a_closed_editor_ends_one_early() {
    // A pad drag at a high Damping: each strike render is up to four seconds of audio. A render
    // cut short is not its request's picture (it drew a ring that stopped dead where the render
    // stopped), so a render whose request a newer one overtook runs to its end and is shown whole.
    let ctx = egui::Context::default();
    let (g, started, release) = gate();
    let req = |v| Stepped { v, gate: Arc::clone(&g) };
    let mut w: Worker<Stepped> = Worker::threaded();
    w.show(&ctx, 1, req(1));
    assert_eq!(starts(&started), 11, "the first request's first step");
    for v in 2..=4 {
        // The pointer moves during step 1 of request v - 1: that render still runs every step.
        w.show(&ctx, 1, req(v));
        for k in 2..=STEPS {
            release.send(()).expect("the step waits");
            assert_eq!(starts(&started), (v - 1) * 10 + k, "an overtaken render is not cut");
        }
        release.send(()).expect("the last step waits");
        assert_eq!(starts(&started), v * 10 + 1, "the newer request renders next");
        assert_eq!(w.show(&ctx, 1, req(v)), Some(&(v - 1, STEPS, true)), "the overtaken render is shown whole");
    }
    // The editor closes during step 1 of request 4: that render ends at its next step and is not
    // stored. Another editor's request is the signal that the worker moved on.
    w.retain(|_| false);
    release.send(()).expect("the step waits");
    w.show(&ctx, 2, req(9));
    assert_eq!(starts(&started), 91, "the closed editor's render ended after one step");
    assert!(!w.holds(1), "nothing is kept for the closed editor");
    for k in 2..=STEPS {
        release.send(()).expect("the step waits");
        assert_eq!(starts(&started), 90 + k, "the open editor's newest request renders whole");
    }
    release.send(()).expect("the last step waits");
}

#[test]
fn a_drag_shows_each_finished_render_while_newer_requests_keep_arriving() {
    // #778: dragging the pad posts a newer request during every render. Each finished render is
    // shown, so the picture trails the pointer by one render instead of freezing until it stops.
    let ctx = egui::Context::default();
    let (g, started, release) = gate();
    let held = |v| Held { v, gate: Arc::clone(&g) };
    let mut w: Worker<Held> = Worker::threaded();
    assert_eq!(w.show(&ctx, 1, held(0)), None, "nothing rendered yet");
    assert_eq!(starts(&started), 0, "the first request renders");
    for v in 1..=5 {
        // The pointer moves while the render of v - 1 is in hand.
        w.show(&ctx, 1, held(v));
        release.send(()).expect("the render waits");
        assert_eq!(starts(&started), v, "the newer request renders next");
        // The render of v - 1 finished with a newer request already waiting: it is shown.
        assert_eq!(w.show(&ctx, 1, held(v)), Some(&(v - 1)), "the picture trails the pointer by one render");
    }
    // The pointer stops: the last render finishes. Another editor's request is the signal that the
    // worker moved on (it is served after the last render is stored).
    w.show(&ctx, 2, held(100));
    release.send(()).expect("the render waits");
    assert_eq!(starts(&started), 100);
    assert_eq!(w.show(&ctx, 1, held(5)), Some(&5), "the picture lands on the final request");
    release.send(()).expect("the render waits");
}

#[test]
fn the_final_picture_is_the_newest_requests_and_never_goes_back() {
    // A drag whose requests replace one another while a render is in hand and while the panel
    // does not look: what is shown only moves forward, and lands on the newest request.
    let ctx = egui::Context::default();
    let (g, started, release) = gate();
    let held = |v| Held { v, gate: Arc::clone(&g) };
    let mut w: Worker<Held> = Worker::threaded();
    w.show(&ctx, 1, held(0));
    assert_eq!(starts(&started), 0);
    let mut last = None;
    let mut newest = 0;
    for step in 1..=4 {
        // Three moves during each render: only the newest of them renders next.
        for d in 1..=3 {
            newest = step * 10 + d;
            let shown = w.show(&ctx, 1, held(newest)).copied();
            assert!(shown >= last, "the picture never goes back to an older request ({shown:?} after {last:?})");
            last = shown;
        }
        release.send(()).expect("the render waits");
        assert_eq!(starts(&started), newest, "a replaced request never renders");
    }
    w.show(&ctx, 2, held(1000));
    release.send(()).expect("the render waits");
    assert_eq!(starts(&started), 1000);
    assert_eq!(w.show(&ctx, 1, held(newest)), Some(&newest), "the final picture is the newest request's");
    release.send(()).expect("the render waits");
}

#[test]
fn a_newer_request_replaces_the_waiting_one_and_the_mailbox_stays_bounded() {
    let mut inbox = Inbox::default();
    inbox.post(1, Req(10));
    assert!(inbox.claim_start(), "the first request starts the thread");
    // A drag: a thousand posts for instance 1 and a few for instance 2, none rendered yet.
    for v in 11..1011 {
        inbox.post(1, Req(v));
        assert!(!inbox.claim_start(), "a running thread is not started again");
    }
    inbox.post(2, Req(20));
    inbox.post(2, Req(21));
    assert_eq!(inbox.waiting(), 2, "one waiting request per instance, however many were posted");
    assert_eq!(inbox.next(), Step::Render(1, Req(1010)), "only the newest request of instance 1 renders");
    assert!(inbox.keep(1));
    assert_eq!(inbox.next(), Step::Render(2, Req(21)));
    assert!(inbox.keep(2));
    assert_eq!(inbox.next(), Step::Wait, "editors are open, nothing waits: the thread waits");
    assert!(inbox.running());
    // Negative control: without a newer post the waiting request is the one posted.
    let mut one = Inbox::default();
    one.post(7, Req(70));
    assert_eq!(one.next(), Step::Render(7, Req(70)));
}

#[test]
fn a_render_overtaken_by_a_newer_request_is_stored_and_the_newest_renders_next() {
    let mut inbox = Inbox::default();
    inbox.post(1, Req(10));
    assert_eq!(inbox.next(), Step::Render(1, Req(10)));
    // While 10 renders, the knob moves twice.
    inbox.post(1, Req(11));
    inbox.post(1, Req(12));
    assert!(inbox.keep(1), "the render of 10 is shown while 12 waits (#778: the picture follows a drag)");
    assert_eq!(inbox.next(), Step::Render(1, Req(12)), "the newest renders next");
    assert!(inbox.keep(1), "nothing newer: the render of 12 is stored");
}

#[test]
fn closing_an_editor_drops_its_request_and_a_render_in_hand_and_the_thread_ends() {
    let mut inbox = Inbox::default();
    inbox.post(1, Req(10));
    inbox.post(2, Req(20));
    assert_eq!(inbox.next(), Step::Render(1, Req(10)));
    // Editor 1 closes while its render is in hand; editor 2 closes with its request waiting.
    inbox.forget(1);
    inbox.forget(2);
    assert!(!inbox.keep(1), "a render for a closed editor is not stored");
    assert_eq!(inbox.waiting(), 0, "the closed editor's waiting request is gone");
    assert_eq!(inbox.next(), Step::Exit, "no editor open: the thread ends");
    assert!(!inbox.running());
    // A later post starts a new thread.
    inbox.post(3, Req(30));
    assert!(inbox.claim_start());
    // The owner goes (shutdown) with a request waiting and a render in hand: nothing more renders
    // or is stored, and the thread ends.
    inbox.post(4, Req(40));
    assert_eq!(inbox.next(), Step::Render(3, Req(30)));
    inbox.close();
    assert!(!inbox.keep(3));
    assert_eq!(inbox.next(), Step::Exit);
    inbox.post(5, Req(50));
    assert!(!inbox.claim_start(), "a closed mailbox starts nothing");
    assert_eq!(inbox.waiting(), 0);
    // Negative control: with an editor still open the thread waits instead of ending.
    let mut open = Inbox::default();
    open.post(1, Req(10));
    open.post(2, Req(20));
    open.forget(2);
    assert_eq!(open.next(), Step::Render(1, Req(10)));
    assert_eq!(open.next(), Step::Wait);
}

#[test]
fn the_worker_prunes_a_closed_editors_results() {
    let ctx = egui::Context::default();
    let mut w: Worker<Req> = Worker::default();
    assert_eq!(w.show(&ctx, 1, Req(10)), Some(&10));
    assert_eq!(w.show(&ctx, 2, Req(20)), Some(&20));
    assert_eq!(w.show(&ctx, 1, Req(11)), Some(&11), "a changed request renders anew");
    assert_eq!(w.show(&ctx, 1, Req(11)), Some(&11), "an unchanged one is not posted again");
    assert!(w.holds(1) && w.holds(2));
    // Editor 1 closes: everything kept for it goes; editor 2 keeps its result.
    w.retain(|u| u == 2);
    assert!(!w.holds(1), "the closed editor's request and results are gone");
    assert!(w.holds(2));
    assert_eq!(w.sent(1), None);
    assert_eq!(w.show(&ctx, 2, Req(20)), Some(&20), "the open editor's result stays");
    // Reopened, the editor posts its request again and gets a fresh render.
    assert_eq!(w.show(&ctx, 1, Req(11)), Some(&11));
    // Every editor closes.
    w.retain(|_| false);
    assert!(!w.holds(1) && !w.holds(2));
    // Negative control: keeping every editor keeps everything.
    let mut k: Worker<Req> = Worker::default();
    k.show(&ctx, 1, Req(10));
    k.retain(|_| true);
    assert!(k.holds(1));
}

#[test]
fn a_busy_editor_does_not_starve_another() {
    let mut inbox = Inbox::default();
    inbox.post(1, Req(10));
    inbox.post(2, Req(20));
    assert_eq!(inbox.next(), Step::Render(1, Req(10)));
    // Editor 1 is busy (followed automation): a new request arrives during each of its renders.
    // Editor 2's request waits unchanged; it is served next, ahead of editor 1's newer request.
    inbox.post(1, Req(11));
    assert_eq!(inbox.order(), vec![2, 1], "a request posted during its own render goes behind");
    assert_eq!(inbox.next(), Step::Render(2, Req(20)), "editor 2 is served despite editor 1's updates");
    assert!(inbox.keep(2));
    for v in 12..20 {
        // Editor 2 waits again while editor 1 renders and posts anew: editor 1 goes behind it.
        assert_eq!(inbox.next(), Step::Render(1, Req(v - 1)));
        inbox.post(2, Req(v + 100));
        inbox.post(1, Req(v));
        assert_eq!(inbox.next(), Step::Render(2, Req(v + 100)), "editor 2 every other render");
        assert!(inbox.keep(2));
    }
    // Negative control: with editor 2 quiet, editor 1's requests follow one another.
    assert_eq!(inbox.next(), Step::Render(1, Req(19)));
    inbox.post(1, Req(20));
    assert_eq!(inbox.next(), Step::Render(1, Req(20)));
    assert_eq!(inbox.next(), Step::Wait);
}

#[test]
fn a_replaced_request_keeps_its_place_in_line() {
    let mut inbox = Inbox::default();
    inbox.post(1, Req(10));
    inbox.post(2, Req(20));
    inbox.post(3, Req(30));
    // Editor 1 replaces its waiting request twice: it stays first, with its newest request.
    inbox.post(1, Req(11));
    inbox.post(1, Req(12));
    assert_eq!(inbox.order(), vec![1, 2, 3], "each editor in line once, in arrival order");
    assert_eq!(inbox.waiting(), 3);
    assert_eq!(inbox.next(), Step::Render(1, Req(12)));
    // Editor 2 replaces its request while editor 1 renders: still ahead of editor 3.
    inbox.post(2, Req(21));
    assert_eq!(inbox.next(), Step::Render(2, Req(21)));
    assert_eq!(inbox.next(), Step::Render(3, Req(30)));
    assert_eq!(inbox.next(), Step::Wait);
}

#[test]
fn a_closed_editor_leaves_the_line() {
    let mut inbox = Inbox::default();
    inbox.post(1, Req(10));
    inbox.post(2, Req(20));
    inbox.post(3, Req(30));
    inbox.forget(2);
    assert_eq!(inbox.order(), vec![1, 3], "the closed editor's place in line is gone");
    assert_eq!(inbox.waiting(), 2);
    // Reopened, it joins the end of the line.
    inbox.post(2, Req(22));
    assert_eq!(inbox.order(), vec![1, 3, 2]);
    // Through the worker: `retain` drops a closed editor from the mailbox and from the line.
    let ctx = egui::Context::default();
    let mut w: Worker<Req> = Worker::default();
    w.fail_next_starts(2);
    assert_eq!(w.show(&ctx, 1, Req(10)), None);
    assert_eq!(w.show(&ctx, 2, Req(20)), None);
    assert!(w.waiting(1) && w.waiting(2), "no thread: both requests wait");
    w.retain(|u| u == 2);
    assert!(!w.waiting(1) && !w.holds(1), "the closed editor's request is gone");
    assert_eq!(w.show(&ctx, 2, Req(20)), Some(&20), "the open editor is served");
    assert!(!w.holds(1));
}

#[test]
fn a_failed_start_is_retried_for_an_unchanged_request() {
    let ctx = egui::Context::default();
    let mut w: Worker<Req> = Worker::default();
    w.fail_next_starts(2);
    assert_eq!(w.show(&ctx, 1, Req(10)), None, "no thread could start: nothing rendered");
    assert!(w.waiting(1), "the request stays waiting");
    assert_eq!(w.retries(), 1, "a retry frame was asked for");
    // The next frame, the same request: not posted again, but the start is tried again (and fails).
    assert_eq!(w.show(&ctx, 1, Req(10)), None);
    assert_eq!(w.retries(), 2);
    // The frame after: the start succeeds, the unchanged request renders and is collected.
    assert_eq!(w.show(&ctx, 1, Req(10)), Some(&10));
    assert!(!w.waiting(1));
    assert_eq!(w.retries(), 2, "no retry once a thread ran");
    // Nothing waits: a later frame starts nothing and asks for no retry.
    assert_eq!(w.show(&ctx, 1, Req(10)), Some(&10));
    assert_eq!(w.retries(), 2);
    // The mailbox's side: a failed start leaves the thread stopped, so the next claim starts one.
    let mut inbox = Inbox::default();
    inbox.post(1, Req(10));
    assert!(inbox.claim_start());
    inbox.start_failed();
    assert!(!inbox.running());
    assert!(inbox.claim_start(), "a waiting request with no thread is claimed again");
    assert_eq!(inbox.next(), Step::Render(1, Req(10)));
}
