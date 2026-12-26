//! Option B's keyed checks K1 and K2 (ADR 0073 gate 2) are store-then-load pairs between Main and
//! the audio callback, Dekker's pattern: Main stores (K1: the consumed ticket, [`Capture::consume`];
//! K2: the capture floor, [`Capture::begin_pass_after`]), fences, then drains the queue; the callback
//! pushes, fences and loads ([`Sink::press_checks`]). For every interleaving, Main's drain sees the
//! push or the callback's check sees Main's store: never neither (neither is a MIDI event lost with
//! no mark). Each test runs the two sides on two threads, round after round, each side delayed by a
//! varying spin so their windows overlap, and counts the rounds in which both saw the other (the
//! race window ran) and those in which neither did (the defect). Store-load reordering happens on
//! x86 too, so the test-only mutations `consume_fence` and `begun_fence` (Main's store weakened to a
//! release store with no fence, `--cfg transit_history_mutation=...`) bite on x86 as on arm64.
#![allow(clippy::unwrap_used)]
use super::*;

/// Rounds per run (about a second): a weakened store shows a push neither side saw about once in
/// tens of thousands of rounds on x86, so fewer rounds do not bite three times of three. A run that
/// already saw neither stops early.
const ROUNDS: u64 = 1_000_000;

fn spin(n: u64) {
    for _ in 0..n {
        std::hint::spin_loop();
    }
}

/// Wait for `cond`, spinning, then yielding (the two threads may not be scheduled together).
fn wait(cond: impl Fn() -> bool) {
    let mut spins = 0u32;
    while !cond() {
        spins = spins.saturating_add(1);
        if spins > 20_000 {
            std::thread::yield_now();
        } else {
            std::hint::spin_loop();
        }
    }
}

/// One round per ticket `t` (from 1): Main runs `main(capture, t)` (its store, its fence, its drain)
/// while the callback pushes one event of ticket `t` and runs `check(press_checks, t)`. Main's drain
/// saw the event when the queue is empty after both sides finished. Returns (rounds, both, neither).
fn race(mut main: impl FnMut(&mut Capture, u64), check: impl Fn((u64, u64), u64) -> bool + Sync) -> (u64, u64, u64) {
    let (mut capture, mut sink) = pair(64);
    let go = AtomicU64::new(0);
    let done = AtomicU64::new(0);
    let stop = AtomicBool::new(false);
    let audio_saw = AtomicBool::new(false);
    let (mut rounds, mut both, mut neither) = (0u64, 0u64, 0u64);
    std::thread::scope(|s| {
        let (go, done, stop, audio_saw, check, sink) = (&go, &done, &stop, &audio_saw, &check, &mut sink);
        s.spawn(move || {
            let mut r = 0u64;
            loop {
                r += 1;
                wait(|| go.load(Ordering::Acquire) >= r || stop.load(Ordering::Acquire));
                if stop.load(Ordering::Acquire) {
                    return;
                }
                spin((r.wrapping_mul(2_654_435_761) >> 7) % 48);
                let event = CapturedEvent { ticket: ticket_of(r), ..fence_event(r) };
                assert!(sink.push(event), "the queue has room");
                let saw = check(sink.press_checks(), r);
                audio_saw.store(saw, Ordering::Relaxed);
                done.store(r, Ordering::Release);
            }
        });
        for r in 1..=ROUNDS {
            go.store(r, Ordering::Release);
            spin((r.wrapping_mul(40_503) >> 3) % 48);
            main(&mut capture, r);
            wait(|| done.load(Ordering::Acquire) >= r);
            let main_saw = capture.queue.slots() == 0;
            while capture.queue.pop().is_ok() {}
            let saw = audio_saw.load(Ordering::Relaxed);
            rounds = r;
            both += u64::from(main_saw && saw);
            neither += u64::from(!main_saw && !saw);
            if neither > 0 && r >= 1_000 {
                break;
            }
        }
        stop.store(true, Ordering::Release);
    });
    (rounds, both, neither)
}

fn fence_event(frame: u64) -> CapturedEvent {
    CapturedEvent {
        frame,
        track: TrackId(1),
        channel: 0,
        message: Message::NoteOn { key: 60, velocity: 100, id: transit_mix::NoteId::NONE },
        approximate: false,
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press: true,
        ticket: 0,
    }
}

/// K1: Main consumes ticket `t` and drains (as `Player::finish_midi_recording`); the callback pushes
/// an event of `t` and checks `consumed`. Never neither.
#[test]
fn k1_a_push_is_seen_by_the_drain_or_its_check_sees_the_consumption() {
    let (rounds, both, neither) = race(
        |capture, t| {
            capture.consume(t);
            let _ = capture.finish();
        },
        |(consumed, _), t| consumed >= t,
    );
    println!("K1 fence stress: {rounds} rounds; {both} rounds saw both; {neither} rounds saw neither");
    assert_eq!(neither, 0, "K1: a push neither side saw ({neither} of {rounds} rounds): the drain missed it and the check missed the consumption");
}

/// K2: Main begins the next pass's capture with floor `t` (its drain discards the earlier pass's
/// events); the callback pushes an event of `t` and checks `begun_after`. Never neither.
#[test]
fn k2_a_push_is_seen_by_the_drain_or_its_check_sees_the_later_capture() {
    let (rounds, both, neither) = race(|capture, t| capture.begin_pass_after(&[], t), |(_, begun), t| begun >= t);
    println!("K2 fence stress: {rounds} rounds; {both} rounds saw both; {neither} rounds saw neither");
    assert_eq!(neither, 0, "K2: a push neither side saw ({neither} of {rounds} rounds): the drain missed it and the check missed the later capture");
}
