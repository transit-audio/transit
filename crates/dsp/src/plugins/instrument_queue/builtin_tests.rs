//! ADR 0059 R1-b's acceptance scenarios for the built-in instruments (Decision 6, the built-ins'
//! row and its tests), written once and run through each real instrument: every instrument's own
//! test module implements [`Probe`] over its own state (the keys it holds, the voices its pedal
//! keeps, its controllers) and calls these with a factory. The assertions are on what the
//! instrument did with what it received (held, kept and pedal state, controllers, rendered
//! output) and on its ledger, never only on counts of accepted events.

use super::builtin::Queue;
use super::delivery::{ORDINARY, Refusals};
use super::ledger::{ENTRIES, Ledger, Owner};
use crate::Plugin;
use crate::event::{Message, NoteId, PluginEvent};

/// What a test reads of a built-in's queue.
pub(crate) struct View<'a> {
    pub ledger: &'a Ledger,
    pub refusals: Refusals,
    pub ordinary: usize,
    pub len: usize,
    pub capacity: usize,
    /// Bytes of one queued item.
    pub item_bytes: usize,
}

/// The view of `q`.
pub(crate) fn view<K: Copy + super::builtin::Logged>(q: &Queue<K>) -> View<'_> {
    View {
        ledger: q.ledger(),
        refusals: q.refusals,
        ordinary: q.ordinary(),
        len: q.len(),
        capacity: q.capacity(),
        item_bytes: std::mem::size_of::<super::builtin::Item<K>>(),
    }
}

/// What a test reads of a built-in instrument.
pub(crate) trait Probe: Plugin {
    /// A key holds a voice down (not only the pedal).
    fn holds(&self, key: u8) -> bool;
    /// The sustain pedal keeps `key` sounding after its note-off.
    fn kept(&self, key: u8) -> bool;
    /// The sustain pedal is down.
    fn pedal_down(&self) -> bool;
    /// Pitch bend (-1..1) and the mod wheel (0..1).
    fn bend_wheel(&self) -> (f32, f32);
    /// The instrument's event queue.
    fn queue(&self) -> View<'_>;
    /// Note-ons the instrument has applied, where it counts them (an instrument-side witness that a
    /// start reached it even when a zero-length note renders nothing).
    fn note_ons(&self) -> Option<u64> {
        None
    }
    /// Events offset past a call's end wait for the next call (the four DSP instruments). The
    /// Sampler instead hands its whole queue to each call, its core acting on such an event after
    /// the call's last frame.
    fn carries(&self) -> bool {
        true
    }
}

pub(crate) const BLOCK: usize = 256;

pub(crate) fn on(key: u8, voice: i32) -> PluginEvent {
    PluginEvent { channel: 0, note_id: voice, message: Message::NoteOn { key, velocity: 100, id: NoteId::NONE } }
}

pub(crate) fn off(key: u8, voice: i32) -> PluginEvent {
    PluginEvent { channel: 0, note_id: voice, message: Message::NoteOff { key, velocity: 0, id: NoteId::NONE } }
}

pub(crate) fn cc(cc: u8, value: u8) -> PluginEvent {
    PluginEvent { channel: 0, note_id: PluginEvent::NO_ID, message: Message::Control { cc, value } }
}

fn bend(value: u16) -> PluginEvent {
    PluginEvent { channel: 0, note_id: PluginEvent::NO_ID, message: Message::PitchBend { value } }
}

/// Renders `frames` in blocks of `block`; returns the left channel.
pub(crate) fn render(p: &mut impl Plugin, frames: usize, block: usize) -> Vec<f32> {
    let mut io = vec![vec![0.0f32; block]; 2];
    let mut out = Vec::with_capacity(frames);
    while out.len() < frames {
        let n = block.min(frames - out.len());
        p.process(&mut io, n);
        out.extend_from_slice(&io[0][..n]);
    }
    out
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

/// Fills the ordinary allowance with pitch bends at offset 0 (the next ordinary event is refused).
fn fill_allowance<P: Probe>(p: &mut P) {
    let room = ORDINARY - p.queue().ordinary;
    for _ in 0..room {
        assert!(p.event(0, &bend(8192)), "an ordinary event within the allowance");
    }
    assert!(!p.event(0, &bend(8192)), "the allowance is full");
}

fn outstanding<P: Probe>(p: &P) -> usize {
    p.queue().ledger.outstanding()
}

/// Two voices of one key, the first note-off admitted and the second at a full ordinary allowance:
/// both admitted, the key ends only at the second, Stop leaves nothing.
pub(crate) fn two_voices_of_one_key_end_at_a_full_allowance<P: Probe>(make: impl Fn() -> P) {
    let mut p = make();
    assert!(p.event(0, &on(60, PluginEvent::NO_ID)));
    assert!(p.event(3, &on(60, PluginEvent::NO_ID)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.holds(60), "the key sounds");
    assert_eq!(outstanding(&p), 2, "two entries");
    fill_allowance(&mut p);
    assert!(p.event(0, &off(60, PluginEvent::NO_ID)), "the first owned release at a full allowance");
    render(&mut p, BLOCK, BLOCK);
    assert!(p.holds(60), "the second note keeps the key down");
    assert_eq!(outstanding(&p), 1);
    fill_allowance(&mut p);
    assert!(p.event(0, &off(60, PluginEvent::NO_ID)), "the second owned release at a full allowance");
    render(&mut p, BLOCK, BLOCK);
    assert!(!p.holds(60) && !p.kept(60), "both voices ended");
    assert_eq!(outstanding(&p), 0, "nothing owned");
    p.all_notes_off();
    p.reset();
    assert_eq!(peak(&render(&mut p, 4 * BLOCK, BLOCK)), 0.0, "Stop leaves nothing sounding");
    assert_eq!(outstanding(&p), 0);
}

/// The full ledger refuses the next start at once (a note-on or a pedal press) and admits every
/// owned release; a release of nothing is accepted as nothing.
pub(crate) fn a_full_ledger_refuses_the_next_start<P: Probe>(make: impl Fn() -> P) {
    let mut p = make();
    for i in 0..ENTRIES {
        assert!(p.event(0, &on((i % 128) as u8, PluginEvent::NO_ID)), "start {i}");
    }
    assert!(!p.event(0, &on(1, PluginEvent::NO_ID)), "a note-on past the ledger is refused");
    assert!(!p.event(0, &cc(64, 127)), "a pedal press past the ledger is refused");
    assert_eq!(p.queue().refusals.starts, 2, "both refusals counted");
    assert!(!p.pedal_down());
    for i in 0..ENTRIES {
        assert!(p.event(1, &off((i % 128) as u8, PluginEvent::NO_ID)), "owned release {i}");
    }
    assert!(p.event(2, &off(1, PluginEvent::NO_ID)), "a release of nothing is accepted");
    render(&mut p, BLOCK, BLOCK);
    assert_eq!(outstanding(&p), 0, "every entry freed by its release");
    assert!((0..128).all(|k| !p.holds(k)), "no key held");
    assert!(p.queue().len == 0);
    assert!(p.event(0, &on(60, PluginEvent::NO_ID)), "the ledger takes starts again");
}

/// All MIDI Notes Off with owned voices and the pedal, at a full ordinary allowance: every owned
/// release reaches the instrument, a start still queued is cancelled with its release, nothing is
/// reset (tails sound on), and nothing stays held or kept; Stop does the same, then the reset.
pub(crate) fn the_panic_releases_without_a_reset_and_stop_resets<P: Probe>(make: impl Fn() -> P) {
    for stop in [false, true] {
        let mut p = make();
        assert!(p.event(0, &on(60, PluginEvent::NO_ID)));
        assert!(p.event(0, &on(64, 9)));
        assert!(p.event(0, &cc(64, 127)));
        render(&mut p, BLOCK, BLOCK);
        assert!(p.event(0, &off(64, 9)));
        render(&mut p, BLOCK, BLOCK);
        assert!(p.holds(60) && p.kept(64) && p.pedal_down(), "60 held, 64 kept by the pedal");
        // A start the instrument has not been handed yet, early enough in the next block for every
        // instrument's internal block to reach it.
        assert!(p.event(100, &on(67, PluginEvent::NO_ID)));
        fill_allowance(&mut p);
        p.all_notes_off();
        if stop {
            p.reset();
        }
        let out = render(&mut p, BLOCK, BLOCK);
        assert!((0..128).all(|k| !p.holds(k) && !p.kept(k)), "nothing held or kept (stop: {stop})");
        assert!(!p.pedal_down(), "the pedal released");
        assert!(!p.holds(67), "the queued start was cancelled with its release");
        assert_eq!(outstanding(&p), 0, "every owed release delivered");
        if stop {
            assert_eq!(peak(&out), 0.0, "Stop's reset ends the tails");
        } else {
            assert!(peak(&out) > 0.0, "the panic is no reset: the tails sound on");
        }
        // A later note-off of a released note matches nothing.
        assert!(p.event(0, &off(60, PluginEvent::NO_ID)));
        assert!(p.queue().len == 0);
    }
}

/// Key 60 with voice id 42, then an anonymous key 60: the anonymous note-off releases the
/// anonymous entry and the off for 42 releases 42's, in both orders; the key ends at the second.
pub(crate) fn identified_and_anonymous_releases_keep_their_pairing<P: Probe>(make: impl Fn() -> P) {
    for anonymous_first in [true, false] {
        let mut p = make();
        assert!(p.event(0, &on(60, 42)));
        assert!(p.event(1, &on(60, PluginEvent::NO_ID)));
        render(&mut p, BLOCK, BLOCK);
        let (first, second) = if anonymous_first { (PluginEvent::NO_ID, 42) } else { (42, PluginEvent::NO_ID) };
        assert!(p.event(0, &off(60, first)));
        render(&mut p, BLOCK, BLOCK);
        assert!(p.holds(60), "one note of the key still open");
        let left: Vec<i32> = p
            .queue()
            .ledger
            .iter()
            .filter_map(|(_, e)| match e.owner {
                Owner::Note { voice, .. } => Some(voice),
                Owner::Pedal { .. } => None,
            })
            .collect();
        assert_eq!(left, vec![second], "the off for {first} released its own entry");
        assert!(p.event(0, &off(60, second)));
        render(&mut p, BLOCK, BLOCK);
        assert!(!p.holds(60), "both voices ended");
        assert_eq!(outstanding(&p), 0);
    }
}

/// Safety controllers at a full ordinary allowance: `event` true; CC 121 releases the pedal and
/// resets bend and the wheel (forwarded from its slot); a second CC 121 before the call keeps its
/// implied releases while its forwarding is refused and counted; CC 123 releases every owned note;
/// CC 120 silences a voice the pedal keeps.
pub(crate) fn safety_controllers_take_their_slots<P: Probe>(make: impl Fn() -> P) {
    let mut p = make();
    assert!(p.event(0, &on(60, PluginEvent::NO_ID)));
    assert!(p.event(0, &on(64, PluginEvent::NO_ID)));
    assert!(p.event(0, &bend(12_000)));
    assert!(p.event(0, &cc(1, 100)));
    assert!(p.event(0, &cc(64, 127)));
    render(&mut p, BLOCK, BLOCK);
    let (b, w) = p.bend_wheel();
    assert!(b > 0.0 && w > 0.0 && p.pedal_down());
    fill_allowance(&mut p);
    assert!(p.event(0, &cc(121, 0)), "CC 121 at a full allowance");
    assert!(p.event(1, &cc(64, 127)), "a new press");
    assert!(p.event(2, &cc(121, 0)), "a second CC 121 before the call: its implied release is kept");
    assert_eq!(p.queue().refusals.forwarding, 1, "its own forwarding refused and counted");
    render(&mut p, BLOCK, BLOCK);
    assert_eq!(p.bend_wheel(), (0.0, 0.0), "bend and the wheel reset by the forwarded CC 121");
    assert!(!p.pedal_down(), "both presses released");
    assert_eq!(outstanding(&p), 2, "only the notes stay owned");
    fill_allowance(&mut p);
    assert!(p.event(0, &cc(123, 0)), "CC 123 at a full allowance");
    render(&mut p, BLOCK, BLOCK);
    assert!(!p.holds(60) && !p.holds(64), "every owned note released");
    assert_eq!(outstanding(&p), 0);
    // CC 120 with a voice the pedal keeps.
    assert!(p.event(0, &on(62, PluginEvent::NO_ID)));
    assert!(p.event(0, &cc(64, 127)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.event(0, &off(62, PluginEvent::NO_ID)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.kept(62));
    fill_allowance(&mut p);
    assert!(p.event(0, &cc(120, 0)), "CC 120 at a full allowance");
    render(&mut p, BLOCK, BLOCK);
    assert!(!p.kept(62), "the kept voice silenced");
    // CC 120 implies the notes' releases only (ADR 0059, Decision 1): the press stays owned.
    assert_eq!(outstanding(&p), 1, "the press is owned until its release");
    assert!(p.event(0, &cc(64, 0)));
    render(&mut p, BLOCK, BLOCK);
    assert!(!p.pedal_down());
    assert_eq!(outstanding(&p), 0);
}

/// Five sustain press cycles inside one call, a note released inside the third: every press is
/// admitted and the note is kept to the third release at block sizes 1, 7, 64 and 512 (the output
/// equals the same note released at the third release with no pedal); then a press, 100 values of
/// the down class, its release and a second press: the second press admitted.
pub(crate) fn pedal_cycles_keep_the_note_to_the_third_release<P: Probe>(make: impl Fn() -> P) {
    let cycles = [(10u32, 20u32), (30, 40), (50, 60), (70, 80), (90, 100)];
    let frames = 4_096;
    for size in [1usize, 7, 64, 512] {
        let play = |pedal: bool| {
            let mut p = make();
            let mut script: Vec<(u32, PluginEvent)> =
                vec![(0, on(60, PluginEvent::NO_ID)), (if pedal { 55 } else { 60 }, off(60, PluginEvent::NO_ID))];
            if pedal {
                for (down, up) in cycles {
                    script.push((down, cc(64, 127)));
                    script.push((up, cc(64, 0)));
                }
            }
            script.sort_by_key(|(at, _)| *at);
            let mut out = Vec::new();
            let mut io = vec![vec![0.0f32; size]; 2];
            while out.len() < frames {
                let start = out.len() as u32;
                let n = size.min(frames - out.len());
                for (at, ev) in script.iter().filter(|(at, _)| (start..start + n as u32).contains(at)) {
                    assert!(p.event(at - start, ev), "every event admitted at block size {size}");
                }
                p.process(&mut io, n);
                out.extend(io[0][..n].iter().map(|x| x.to_bits()));
            }
            assert_eq!(outstanding(&p), 0, "every press and the note released (block size {size})");
            out
        };
        assert!(play(true) == play(false), "block size {size}: the note sounds as if released at the third pedal release");
    }
    let mut p = make();
    assert!(p.event(0, &cc(64, 127)));
    for i in 0..100u8 {
        assert!(p.event(1, &cc(64, 64 + i % 64)), "a value of the down class is ordinary");
    }
    assert!(p.event(2, &cc(64, 0)), "the release");
    assert!(p.event(3, &cc(64, 127)), "the second press admitted");
    assert_eq!(outstanding(&p), 2);
    render(&mut p, BLOCK, BLOCK);
    assert!(p.pedal_down());
    assert_eq!(outstanding(&p), 1, "the second press is owned");
}

/// Order at one frame: with the pedal up, CC 64 = 127, note-off A, CC 64 = 100 keeps A; note-off A
/// then CC 64 = 127 ends A; CC 64 values 0, 127, 0 at one offset leave the pedal released; a
/// note-off given an earlier offset than its note-on: `an_early_offset_note_starts_then_releases`.
pub(crate) fn one_frame_keeps_arrival_order<P: Probe>(make: impl Fn() -> P) {
    let mut p = make();
    assert!(p.event(0, &on(60, PluginEvent::NO_ID)));
    render(&mut p, BLOCK, BLOCK);
    for ev in [cc(64, 127), off(60, PluginEvent::NO_ID), cc(64, 100)] {
        assert!(p.event(5, &ev));
    }
    render(&mut p, BLOCK, BLOCK);
    assert!(p.kept(60) && p.pedal_down(), "A sustains");
    assert!(p.event(5, &cc(64, 0)));
    render(&mut p, BLOCK, BLOCK);
    assert!(!p.kept(60));

    let mut p = make();
    assert!(p.event(0, &on(60, PluginEvent::NO_ID)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.event(5, &off(60, PluginEvent::NO_ID)));
    assert!(p.event(5, &cc(64, 127)));
    render(&mut p, BLOCK, BLOCK);
    assert!(!p.holds(60) && !p.kept(60) && p.pedal_down(), "A ends before the press");

    let mut p = make();
    assert!(p.event(0, &cc(64, 127)));
    render(&mut p, BLOCK, BLOCK);
    for v in [0u8, 127, 0] {
        assert!(p.event(9, &cc(64, v)));
    }
    render(&mut p, BLOCK, BLOCK);
    assert!(!p.pedal_down(), "the pedal ends released");
    assert_eq!(outstanding(&p), 0);
}

/// ADR 0057's capacity examples refuse nothing: 200 sounding notes, 200 note-offs over frames 0 to
/// 199 then 200 note-ons over frames 200 to 399, at block sizes 1, 7, 64 and 512; 256 sounding
/// notes and the pedal down, then 96 times CC 121 followed by a press, one event a frame.
pub(crate) fn capacity_cases_refuse_nothing<P: Probe>(make: impl Fn() -> P) {
    for size in [1usize, 7, 64, 512] {
        let mut p = make();
        for k in 0..200u32 {
            assert!(p.event(0, &on((k % 128) as u8, k as i32)));
        }
        render(&mut p, size, size);
        let mut script: Vec<(u32, PluginEvent)> = Vec::new();
        for k in 0..200u32 {
            script.push((k, off((k % 128) as u8, k as i32)));
            script.push((200 + k, on((k % 128) as u8, 1_000 + k as i32)));
        }
        let mut done = 0u32;
        while done < 400 {
            for (at, ev) in script.iter().filter(|(at, _)| (done..done + size as u32).contains(at)) {
                assert!(p.event(at - done, ev), "block size {size}: nothing refused");
            }
            render(&mut p, size, size);
            done += size as u32;
        }
        // Events past an instrument's last internal block boundary wait for the next one.
        render(&mut p, BLOCK, size);
        assert_eq!(p.queue().refusals, Refusals::default(), "block size {size}");
        assert_eq!(outstanding(&p), 200, "200 notes sound at the end");
    }
    for size in [1usize, 7, 64, 512] {
        let mut p = make();
        for k in 0..256u32 {
            assert!(p.event(0, &on((k % 128) as u8, k as i32)));
        }
        assert!(p.event(0, &cc(64, 127)));
        render(&mut p, size, size);
        let mut script: Vec<(u32, PluginEvent)> = Vec::new();
        for i in 0..96u32 {
            script.push((2 * i, cc(121, 0)));
            script.push((2 * i + 1, cc(64, 127)));
        }
        let mut done = 0u32;
        while done < 192 {
            for (at, ev) in script.iter().filter(|(at, _)| (done..done + size as u32).contains(at)) {
                assert!(p.event(at - done, ev), "block size {size}: nothing refused");
            }
            render(&mut p, size, size);
            done += size as u32;
        }
        render(&mut p, BLOCK, size);
        assert_eq!(p.queue().refusals, Refusals::default(), "block size {size}");
        assert!(p.pedal_down(), "the last press holds");
        assert_eq!(outstanding(&p), 257);
    }
}

/// Storage accounting (ADR 0059, Decision 1: a built-in keeps the ledger and the slots, with no
/// native list): the queue holds [`QUEUE`] items of `item_bytes` each, allocated at construction,
/// beside the ledger's 704 entries and free stack. Returns the bytes of both.
pub(crate) fn storage_is_accounted<P: Probe>(make: impl Fn() -> P, item_bytes: usize) -> usize {
    use super::builtin::QUEUE;
    use super::ledger::Entry;
    let p = make();
    assert_eq!(p.queue().item_bytes, item_bytes, "one queued item");
    assert_eq!(p.queue().capacity, QUEUE, "the queue as constructed");
    assert_eq!(QUEUE, 2 * 704 + 1_024 + 48 + 1);
    assert_eq!(std::mem::size_of::<Option<Entry>>(), 24, "one ledger entry");
    let ledger = ENTRIES * (std::mem::size_of::<Option<Entry>>() + std::mem::size_of::<u16>());
    assert_eq!(ledger, 18_304);
    QUEUE * item_bytes + ledger
}

/// An omni instrument (every channel plays it) pairs as before R1-b across channels: a note-off on
/// another channel than its note-on ends the key, and CC 123 on any channel releases every owned
/// note, as the instrument itself releases every key.
pub(crate) fn omni_pairs_across_channels<P: Probe>(make: impl Fn() -> P) {
    let on_ch = |ch: u8, key: u8| PluginEvent { channel: ch, ..on(key, PluginEvent::NO_ID) };
    let off_ch = |ch: u8, key: u8| PluginEvent { channel: ch, ..off(key, PluginEvent::NO_ID) };
    let mut p = make();
    assert!(p.event(0, &on_ch(0, 60)));
    assert!(p.event(0, &on_ch(2, 62)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.event(0, &off_ch(1, 60)), "a note-off on channel 1");
    render(&mut p, BLOCK, BLOCK);
    assert!(!p.holds(60), "it ends channel 0's note");
    assert_eq!(outstanding(&p), 1);
    assert!(p.event(0, &PluginEvent { channel: 5, ..cc(123, 0) }), "CC 123 on channel 5");
    render(&mut p, BLOCK, BLOCK);
    assert!(!p.holds(62), "every key released");
    assert_eq!(outstanding(&p), 0, "and every owned note with it");
}

/// Every release class at a full ordinary allowance (ADR 0059, Decision 7's evidence for R2): an
/// owned note-off, an owned pedal release and a release of nothing are each accepted (`true`), and
/// the owned voice and pedal end.
pub(crate) fn releases_are_accepted_at_a_full_allowance<P: Probe>(make: impl Fn() -> P) {
    let mut p = make();
    assert!(p.event(0, &on(60, PluginEvent::NO_ID)));
    assert!(p.event(0, &cc(64, 127)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.holds(60) && p.pedal_down());
    fill_allowance(&mut p);
    assert!(p.event(0, &off(60, PluginEvent::NO_ID)), "an owned note-off");
    assert!(p.event(1, &cc(64, 0)), "an owned pedal release");
    assert!(p.event(2, &off(61, PluginEvent::NO_ID)), "a release of nothing");
    render(&mut p, BLOCK, BLOCK);
    assert!(!p.holds(60) && !p.kept(60) && !p.pedal_down(), "the voice and the pedal ended");
    assert_eq!(outstanding(&p), 0);
}

/// A note-off given an earlier offset than its own note-on (Decision 1: the release never goes
/// ahead of its start, and a zero-length note is kept, since it can be a drum hit): both reach the
/// instrument, the start first. Witnesses: the instrument renders exactly what the same note
/// struck and released at frame 100 in that order renders; and the start is observable, either
/// audibly (the output is not silence) or, where a zero-length note renders nothing, by the
/// instrument's own count of applied note-ons.
pub(crate) fn an_early_offset_note_starts_then_releases<P: Probe>(make: impl Fn() -> P) {
    let (early, ons) = {
        let mut p = make();
        assert!(p.event(100, &on(60, PluginEvent::NO_ID)));
        assert!(p.event(50, &off(60, PluginEvent::NO_ID)));
        let out = render(&mut p, 8 * BLOCK, BLOCK);
        assert!(!p.holds(60), "the release followed the start");
        assert_eq!(outstanding(&p), 0);
        (out, p.note_ons())
    };
    let ordered = {
        let mut p = make();
        assert!(p.event(100, &on(60, PluginEvent::NO_ID)));
        assert!(p.event(100, &off(60, PluginEvent::NO_ID)));
        render(&mut p, 8 * BLOCK, BLOCK)
    };
    let bits = |x: &[f32]| x.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
    assert!(bits(&early) == bits(&ordered), "the start, then its release, at frame 100");
    assert!(peak(&early) > 0.0 || ons == Some(1), "the start reached the instrument (output {}, note-ons {ons:?})", peak(&early));
}

/// Safety controllers and the sustain pedal on another channel than the notes: each acts on the
/// whole instrument (an omni instrument folds every channel into one; the Sampler's core keeps one
/// sustain pedal and its All Notes Off, All Sound Off and Reset All Controllers act on every
/// voice), and the ledger settles exactly what the instrument released, on every channel, so a
/// later note of a released key ends at its own note-off.
pub(crate) fn controllers_act_across_channels<P: Probe>(make: impl Fn() -> P) {
    let on_ch = |ch: u8, key: u8| PluginEvent { channel: ch, ..on(key, PluginEvent::NO_ID) };
    let off_ch = |ch: u8, key: u8| PluginEvent { channel: ch, ..off(key, PluginEvent::NO_ID) };
    let cc_ch = |ch: u8, n: u8, v: u8| PluginEvent { channel: ch, ..cc(n, v) };
    let mut p = make();
    assert!(p.event(0, &on_ch(1, 60)));
    assert!(p.event(0, &on_ch(2, 62)));
    assert!(p.event(0, &cc_ch(1, 64, 127)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.holds(60) && p.holds(62) && p.pedal_down());
    assert_eq!(outstanding(&p), 3);
    // CC 64 released on another channel than its press.
    assert!(p.event(0, &cc_ch(2, 64, 0)));
    render(&mut p, BLOCK, BLOCK);
    assert!(!p.pedal_down(), "the pedal is up");
    assert_eq!(outstanding(&p), 2, "and its press settled");
    // CC 123 on channel 0 releases the notes of channels 1 and 2.
    assert!(p.event(0, &cc_ch(0, 123, 0)));
    render(&mut p, BLOCK, BLOCK);
    assert!(!p.holds(60) && !p.holds(62), "every key released");
    assert_eq!(outstanding(&p), 0, "every released note settled, on every channel");
    // A new note of a released key ends at its own note-off.
    assert!(p.event(0, &on_ch(1, 60)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.event(0, &off_ch(1, 60)));
    render(&mut p, BLOCK, BLOCK);
    assert!(!p.holds(60), "the new note ended at its note-off");
    assert_eq!(outstanding(&p), 0);
    // CC 120 on channel 4 silences a voice the pedal (pressed on channel 3) keeps on channel 1.
    assert!(p.event(0, &on_ch(1, 64)));
    assert!(p.event(0, &cc_ch(3, 64, 127)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.event(0, &off_ch(1, 64)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.kept(64));
    assert!(p.event(0, &cc_ch(4, 120, 0)));
    render(&mut p, BLOCK, BLOCK);
    assert!(!p.kept(64) && !p.holds(64), "the kept voice silenced");
    assert_eq!(outstanding(&p), 1, "the press stays owned (CC 120 implies notes)");
    // CC 121 on channel 5 releases the pedal pressed on channel 3.
    assert!(p.event(0, &cc_ch(3, 64, 127)));
    assert!(p.event(1, &cc_ch(5, 121, 0)));
    render(&mut p, BLOCK, BLOCK);
    assert!(!p.pedal_down(), "the pedal released");
    assert_eq!(outstanding(&p), 0, "the press settled");
}

/// All MIDI Notes Off with a sustain press and a value change of it still queued: the press is
/// cancelled, and so is the value change whose meaning depended on it, so after the action the
/// pedal is up and a note played next is not sustained.
pub(crate) fn the_panic_cancels_a_queued_press_with_its_values<P: Probe>(make: impl Fn() -> P) {
    let mut p = make();
    assert!(p.event(0, &cc(64, 127)), "a press (a start)");
    assert!(p.event(100, &cc(64, 100)), "a value change of it (ordinary)");
    p.all_notes_off();
    render(&mut p, BLOCK, BLOCK);
    assert!(!p.pedal_down(), "no pedal down after the action");
    assert_eq!(outstanding(&p), 0);
    assert!(p.event(0, &on(60, PluginEvent::NO_ID)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.event(0, &off(60, PluginEvent::NO_ID)));
    render(&mut p, BLOCK, BLOCK);
    assert!(!p.holds(60) && !p.kept(60), "the next note is not sustained");
}

/// All MIDI Notes Off with releases already queued later in the block: they act at the action's
/// boundary, before anything admitted after it, so an old pedal-up cannot release a new press and
/// an old note-off cannot end a new note; and the pedal is up from the action's frame on.
pub(crate) fn the_panic_settles_queued_releases_at_its_boundary<P: Probe>(make: impl Fn() -> P) {
    // An old pedal-up and a new press.
    let mut p = make();
    assert!(p.event(0, &cc(64, 127)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.event(100, &cc(64, 0)), "the old press's release, at frame 100");
    p.all_notes_off();
    assert!(p.event(0, &cc(64, 127)), "a new press after the action");
    render(&mut p, BLOCK, BLOCK);
    assert!(p.pedal_down(), "the new press holds: the old release acted at the action");
    assert_eq!(outstanding(&p), 1, "only the new press is owned");
    assert!(p.event(0, &on(60, PluginEvent::NO_ID)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.event(0, &off(60, PluginEvent::NO_ID)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.kept(60), "a note under the new press is sustained");
    // The pedal is up from the action's frame, before the old release's frame.
    let mut p = make();
    assert!(p.event(0, &cc(64, 127)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.event(200, &cc(64, 0)));
    p.all_notes_off();
    render(&mut p, 48, 48);
    assert!(!p.pedal_down(), "the pedal is up right after the action");
    render(&mut p, BLOCK, BLOCK);
    assert_eq!(outstanding(&p), 0);
    // An old note-off and a new note of its key.
    let mut p = make();
    assert!(p.event(0, &on(60, PluginEvent::NO_ID)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.event(100, &off(60, PluginEvent::NO_ID)), "the old note's release, at frame 100");
    p.all_notes_off();
    assert!(p.event(0, &on(60, PluginEvent::NO_ID)), "the key struck again after the action");
    render(&mut p, BLOCK, BLOCK);
    assert!(p.holds(60), "the new note sounds on");
    assert_eq!(outstanding(&p), 1);
    assert!(p.event(0, &off(60, PluginEvent::NO_ID)));
    render(&mut p, BLOCK, BLOCK);
    assert!(!p.holds(60));
    assert_eq!(outstanding(&p), 0);
}

/// All MIDI Notes Off leaves events it does not settle at their own frames (Decision 4 settles
/// queued starts, their dependent pedal values and the releases of what the action itself
/// releases, nothing else): a pitch bend and a CC 120 queued at frame 100 during the release tails
/// the action starts act at frame 100, as when queued after the action.
pub(crate) fn the_panic_keeps_unrelated_events_at_their_frames<P: Probe>(make: impl Fn() -> P) {
    for safety in [false, true] {
        let late = if safety { cc(120, 0) } else { bend(12_000) };
        let play = |queue_first: bool| {
            let mut p = make();
            assert!(p.event(0, &on(60, PluginEvent::NO_ID)));
            assert!(p.event(0, &on(64, PluginEvent::NO_ID)));
            render(&mut p, BLOCK, BLOCK);
            if queue_first {
                assert!(p.event(100, &late));
                p.all_notes_off();
            } else {
                p.all_notes_off();
                assert!(p.event(100, &late));
            }
            // Controller state at frame 99, where the instrument keeps later events for the next
            // call; otherwise one call covers frame 100.
            let first = if p.carries() { 99 } else { BLOCK };
            let mut out = render(&mut p, first, first);
            if !safety && p.carries() {
                assert_eq!(p.bend_wheel().0, 0.0, "the bend has not acted by frame 99");
            }
            out.extend(render(&mut p, 8 * BLOCK - first, BLOCK));
            if !safety {
                assert!(p.bend_wheel().0 > 0.0, "the bend acted at its frame");
            }
            out
        };
        let kept = play(true);
        let after = play(false);
        assert!(peak(&after) > 0.0, "the tails sound");
        let bits = |x: &[f32]| x.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
        assert!(
            bits(&kept) == bits(&after),
            "a {} queued before the action acts at frame 100 (safety: {safety})",
            if safety { "CC 120" } else { "bend" }
        );
    }
}

/// A safety controller that ends a note whose own release is already queued later settles that
/// release at the controller: the stale release neither keeps the note owned nor holds the key, so
/// a later note of the key ends at its own note-off (CC 123 and CC 120, anonymous and identified
/// notes): A delivered; A's off queued at 192, the controller at 0, B on at 24 and off at 48.
pub(crate) fn a_safety_controller_settles_a_queued_release<P: Probe>(make: impl Fn() -> P) {
    for controller in [123u8, 120] {
        for (a, b) in [(PluginEvent::NO_ID, PluginEvent::NO_ID), (7, 8)] {
            let mut p = make();
            assert!(p.event(0, &on(60, a)));
            render(&mut p, BLOCK, BLOCK);
            assert!(p.event(192, &off(60, a)), "A's release, queued late");
            assert!(p.event(0, &cc(controller, 0)));
            assert!(p.event(24, &on(60, b)));
            assert!(p.event(48, &off(60, b)));
            render(&mut p, 128, 128);
            assert!(!p.holds(60) && !p.kept(60), "B ended at its own note-off (CC {controller}, ids {a}/{b})");
            assert_eq!(outstanding(&p), 0, "nothing owned once the controller ended A (CC {controller}, ids {a}/{b})");
            render(&mut p, 2 * BLOCK, BLOCK);
            assert!(!p.holds(60));
            assert_eq!(outstanding(&p), 0);
        }
    }
    // CC 121 and a press whose release is queued later: a new press after the controller holds
    // past the old release's frame.
    let mut p = make();
    assert!(p.event(0, &cc(64, 127)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.event(192, &cc(64, 0)), "the old press's release, queued late");
    assert!(p.event(0, &cc(121, 0)));
    assert!(p.event(24, &cc(64, 127)), "a new press");
    render(&mut p, 128, 128);
    assert!(p.pedal_down());
    assert_eq!(outstanding(&p), 1, "only the new press is owned");
    render(&mut p, 2 * BLOCK, BLOCK);
    assert!(p.pedal_down(), "the old release no longer lifts the new press");
    assert_eq!(outstanding(&p), 1);
}

/// The delivery-log lines with offset `o` delivered within frames `from..to`, as (frame, rest).
fn delivered_at(log: &[String], o: usize, from: u64, to: u64) -> Vec<String> {
    log.iter()
        .filter_map(|l| {
            let rest = l.strip_prefix("f=")?;
            let (f, rest) = rest.split_once(' ')?;
            let f: u64 = f.parse().ok()?;
            let rest = rest.strip_prefix(&format!("o={o} "))?;
            (from..to).contains(&f).then(|| rest.to_string())
        })
        .collect()
}

/// A safety controller that ends notes (CC 123, CC 120) or a pedal press (CC 121) whose releases
/// are already queued for later frames moves those same releases to its frame ahead of itself,
/// oldest reservation first, with their payload (the release velocity) and identity, and leaves
/// nothing at their former frames (ADR 0059, Decision 1, safety controllers: the sentence for
/// hosted and built-in instruments alike). Observed through the instrument's delivery log.
pub(crate) fn a_safety_controller_moves_queued_releases_with_their_payload<P: Probe>(make: impl Fn() -> P) {
    for controller in [123u8, 120] {
        let mut p = make();
        p.observe_delivery(true);
        assert!(p.event(0, &on(60, PluginEvent::NO_ID)));
        assert!(p.event(0, &on(62, PluginEvent::NO_ID)));
        render(&mut p, BLOCK, BLOCK);
        let vel = |key: u8, velocity: u8| PluginEvent {
            channel: 0,
            note_id: PluginEvent::NO_ID,
            message: Message::NoteOff { key, velocity, id: NoteId::NONE },
        };
        assert!(p.event(192, &vel(60, 90)), "60's release, velocity 90, queued late");
        assert!(p.event(190, &vel(62, 91)), "62's release, velocity 91, queued late");
        assert!(p.event(0, &cc(controller, 0)));
        render(&mut p, BLOCK, BLOCK);
        let log = p.delivery_log();
        let at0 = delivered_at(&log, 0, BLOCK as u64, 2 * BLOCK as u64);
        let releases: Vec<&String> = at0.iter().filter(|l| l.starts_with("release#")).collect();
        assert_eq!(releases.len(), 2, "CC {controller}: both releases at the controller's frame: {at0:?}");
        assert!(
            releases[0].contains("key=60 vel=90") && releases[1].contains("key=62 vel=91"),
            "CC {controller}: oldest reservation first, payload kept: {releases:?}"
        );
        let names = ["all-sound-off", "reset-controllers", "all-notes-off"];
        let slot = names[match controller {
            120 => 0,
            121 => 1,
            _ => 2,
        }];
        let pos = |needle: &str| at0.iter().position(|l| l.contains(needle)).unwrap_or(usize::MAX);
        assert!(pos("key=62 vel=91") < pos(&format!("{slot}-slot")), "CC {controller}: ahead of the controller: {at0:?}");
        for o in [190, 192] {
            assert!(delivered_at(&log, o, BLOCK as u64, 3 * BLOCK as u64).is_empty(), "CC {controller}: nothing at the former frame {o}");
        }
        assert_eq!(outstanding(&p), 0);
    }
    // CC 121 and a queued pedal release: the same release at the controller's frame.
    let mut p = make();
    p.observe_delivery(true);
    assert!(p.event(0, &cc(64, 127)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.event(192, &cc(64, 30)), "the press's release (value 30), queued late");
    assert!(p.event(0, &cc(121, 0)));
    render(&mut p, BLOCK, BLOCK);
    let log = p.delivery_log();
    let at0 = delivered_at(&log, 0, BLOCK as u64, 2 * BLOCK as u64);
    let pos = |needle: &str| at0.iter().position(|l| l.contains(needle)).unwrap_or(usize::MAX);
    assert!(pos("release#") < pos("reset-controllers-slot"), "CC 121: the pedal's release ahead of it: {at0:?}");
    assert!(at0.iter().any(|l| l.starts_with("release#") && l.contains("sustain up")), "CC 121: the release itself, not bookkeeping: {at0:?}");
    assert!(delivered_at(&log, 192, BLOCK as u64, 3 * BLOCK as u64).is_empty(), "CC 121: nothing at the former frame");
    assert!(!p.pedal_down());
    assert_eq!(outstanding(&p), 0);
}

/// A pedal state that CC 121 or a panic ends takes its queued pedal values with it, down-class
/// and up-class, values after its queued release included; a press admitted after the boundary
/// keeps its own values.
pub(crate) fn a_boundary_cancels_the_values_of_the_pedal_it_ends<P: Probe>(make: impl Fn() -> P) {
    // CC 121: the old press's value at 100 and its release at 192, then CC 121 at 0.
    let mut p = make();
    p.observe_delivery(true);
    assert!(p.event(0, &cc(64, 127)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.event(100, &cc(64, 100)), "a value of the old press");
    assert!(p.event(192, &cc(64, 0)), "its release");
    assert!(p.event(200, &cc(64, 30)), "an up-class value after its release");
    assert!(p.event(0, &cc(121, 0)));
    render(&mut p, BLOCK, BLOCK);
    render(&mut p, BLOCK, BLOCK);
    assert!(!p.pedal_down(), "CC 121 left the pedal up");
    assert_eq!(outstanding(&p), 0);
    let log = p.delivery_log();
    let values: Vec<&String> = log.iter().filter(|l| l.contains(" value sustain")).collect();
    assert!(values.is_empty(), "the ended press's values (down at 100, up at 200) are cancelled: {values:?}");
    // CC 121, then a new press with its own value: the new press and its value survive.
    let mut p = make();
    p.observe_delivery(true);
    assert!(p.event(0, &cc(64, 127)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.event(100, &cc(64, 100)), "a value of the old press");
    assert!(p.event(0, &cc(121, 0)));
    assert!(p.event(24, &cc(64, 127)), "a new press after CC 121");
    assert!(p.event(50, &cc(64, 110)), "its own value");
    render(&mut p, BLOCK, BLOCK);
    assert!(p.pedal_down(), "the new press holds");
    assert_eq!(outstanding(&p), 1);
    let log = p.delivery_log();
    let values: Vec<&String> = log.iter().filter(|l| l.contains(" value sustain")).collect();
    assert!(values.iter().any(|l| l.contains(" o=50 ")), "the new press's value delivered: {values:?}");
    assert!(!values.iter().any(|l| l.contains(" o=100 ")), "the old press's value cancelled: {values:?}");
    // A value of the old press before CC 121's frame acts before it, and stays.
    let mut p = make();
    p.observe_delivery(true);
    assert!(p.event(0, &cc(64, 127)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.event(10, &cc(64, 90)), "a value before the controller");
    assert!(p.event(20, &cc(121, 0)));
    render(&mut p, BLOCK, BLOCK);
    let log = p.delivery_log();
    assert!(log.iter().any(|l| l.contains(" o=10 value sustain down")), "the value before CC 121 is delivered: {log:?}");
    assert!(!p.pedal_down());
    // A panic: the old press's release at 192 and an up-class value at 200, then a new press at 24.
    let mut p = make();
    assert!(p.event(0, &cc(64, 127)));
    render(&mut p, BLOCK, BLOCK);
    assert!(p.event(192, &cc(64, 0)));
    assert!(p.event(200, &cc(64, 30)), "an up-class value after the release");
    p.all_notes_off();
    assert!(p.event(24, &cc(64, 127)), "a new press after the panic");
    render(&mut p, BLOCK, BLOCK);
    render(&mut p, BLOCK, BLOCK);
    assert!(p.pedal_down(), "no stale value lifts the new press");
    assert_eq!(outstanding(&p), 1);
}
