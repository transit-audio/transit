//! The preview worker's mailbox and lifetime (#778), driven step by step through [`Inbox`] (the
//! policy the thread runs) and [`Worker`] (inline in tests): no thread, no clock.
//!
//! - A newer request for an instance replaces the waiting one: dragging posts many, the mailbox
//!   holds one per instance, and only the newest renders.
//! - A render overtaken by a newer request for its instance is not stored; the newer one renders
//!   next.
//! - Closing an editor drops its waiting request and its results, and a render in hand for it is
//!   not stored; the thread ends when no editor is open and when the owner is gone.
//! - The editors are served first come, first served: a replaced request keeps its place, a
//!   request posted during its own editor's render goes behind the editors already waiting, so a
//!   busy editor cannot starve another; a closed editor leaves the line.
//! - A thread that could not be started is started by a later `show`, even with an unchanged
//!   request, which is then rendered and collected.

use super::preview::{Inbox, Render, Step, Worker};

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
fn a_render_overtaken_by_a_newer_request_is_not_stored() {
    let mut inbox = Inbox::default();
    inbox.post(1, Req(10));
    assert_eq!(inbox.next(), Step::Render(1, Req(10)));
    // While 10 renders, the knob moves twice.
    inbox.post(1, Req(11));
    inbox.post(1, Req(12));
    assert!(!inbox.keep(1), "the render of 10 is dropped: a newer request waits");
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
