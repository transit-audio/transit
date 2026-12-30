//! Record from stopped while following (S7), MIDI at the master's Start: the slice 1
//! harness (the ingress worker's follower, the callback's slot, `Audio::fill` block by block; each
//! callback runs 5 ms before its first frame is presented) with a played instrument, the MIDI lane
//! and the capture. A note the musician plays together with the master's Start is heard (live
//! dispatch plays a late note at the next render frame), so it is in the take, whatever the
//! output latency puts its scheduled frame before the latch; a note played before the Start is
//! not (it belongs to the stopped wait), and neither is the release of a note-on played before it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::Presentation;
use super::follow_tests::{BASE, Ev, LATENCY, Run};
use super::*;
use crate::player::ingress::Packet;
use transit_mix::{EngineEpoch, Message, NoteId, SlotBinding, Source};
use transit_model::{ChannelFormat, Insert, Session, TrackKind};

/// A steady master at `bpm`: Clocks from `BASE`, the Start 1 ms before the Clock half a second in
/// (returned: its time and that first running Clock's arrival), running for `seconds`.
fn steady(bpm: f64, seconds: f64) -> (Vec<(u64, Ev)>, u64, u64) {
    let period = 60e9 / (24.0 * bpm);
    let mut out = Vec::new();
    let mut t = BASE as f64;
    let mut started = None;
    while t < BASE as f64 + seconds * 1e9 {
        if started.is_none() && t >= BASE as f64 + 0.5e9 {
            out.push((t as u64 - 1_000_000, Ev::Start));
            started = Some((t as u64 - 1_000_000, t as u64 + 300_000));
        }
        out.push((t as u64 + 300_000, Ev::Clock));
        t += period;
    }
    out.sort_by_key(|(at, _)| *at);
    let (start, first) = started.unwrap();
    (out, start, first)
}

/// The harness with an instrument track, the MIDI lane and the capture.
struct Keys {
    run: Run,
    lane: action_lane::Control<Packet, ActionResult>,
    _registry: sources::Control,
    token: sources::Token,
    /// One binding per armed instrument track: every key reaches each, as ingress forwards one
    /// keyboard to every track accepting it.
    targets: Vec<SlotBinding>,
    capture: crate::midi_capture::Capture,
}

impl Keys {
    fn new(clock: Presentation) -> Self {
        Self::with(clock, 1, super::follow_tests::BLOCK)
    }

    /// `tracks` instrument tracks on one keyboard, callbacks of `callback` frames after the first.
    fn with(clock: Presentation, tracks: usize, callback: usize) -> Self {
        let mut s = Session::default();
        s.edit.click = false;
        for _ in 0..tracks {
            let track = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
            s.track_mut(track).unwrap().instrument = Some(Insert::new("macro_oscillator"));
        }
        let mut run = Run::with_session(clock, s);
        let (mut registry, sources) = sources::pair(&run.control.sessions.bridge).unwrap();
        let token = registry.register(4).unwrap();
        run.audio.sources = sources;
        let (lane, midi) = action_lane::pair_with_result(&run.control.sessions.bridge);
        run.audio.set_midi(midi);
        let (capture, sink) = crate::midi_capture::pair(crate::midi_capture::CAPACITY);
        run.audio.set_midi_capture(sink);
        run.block(&[], false);
        run.callback = callback;
        let targets = run.control.sessions.active_bindings().into_iter().take(tracks).collect();
        Self { run, lane, _registry: registry, token, targets, capture }
    }

    /// A key played at host time `at` (`on`: a note-on, else its release), with the native ingress
    /// lookahead (128 output frames).
    fn play(&mut self, at: u64, key: u8, on: bool, seq: u64) {
        for target in self.targets.clone() {
            self.send(target, at, key, on, seq);
        }
    }

    fn send(&mut self, target: SlotBinding, at: u64, key: u8, on: bool, seq: u64) {
        let id = NoteId::NONE;
        let message = if on { Message::NoteOn { key, velocity: 100, id } } else { Message::NoteOff { key, velocity: 0, id } };
        self.give(target, at, message, seq);
    }

    /// Any message, as [`Keys::play`] a key.
    fn give(&mut self, target: SlotBinding, at: u64, message: Message, seq: u64) {
        let packet = Packet {
            engine: EngineEpoch(1),
            target,
            source: Source { port: self.token.port(), generation: self.token.generation(), channel: 0 },
            message,
            raw: transit_midi_io::InputEvent { host_arrival_ns: at, backend_time_us: 0, seq, bytes: [0; 3], len: 3 },
            stream: crate::live_controllers::Stream { slot: 0, id: 1 },
            lookahead: 128,
            deliver: true,
        };
        match message {
            Message::NoteOn { .. } => self.lane.send_note(packet, action_lane::NoteKind::On),
            Message::NoteOff { .. } => self.lane.send_note(packet, action_lane::NoteKind::Off),
            _ => self.lane.send_action(packet, None),
        }
        .unwrap();
    }
}

/// Record pressed while the master is stopped; keys played around its Start: note 60 together
/// with the Start's first Clock (released 100 ms later), note 62 50 ms before the Start (released
/// 30 ms before it), note 64 20 ms before the Start and released 0.5 ms after it (before its
/// first Clock). The take holds note 60, its note-on at the latch (the take's start) or its own
/// frame just after it, its release after it; nothing of notes 62 and 64.
fn record_at_the_start(clock: Presentation) {
    let (script, start_at, first) = steady(120.0, 2.0);
    let mut k = Keys::new(clock);
    let (mut start, publisher) = start::pair(EngineEpoch(1));
    k.run.audio.transport.record_start = publisher;
    k.capture.begin_pass(&[1]);
    let reader = start.prepare().unwrap();
    let mut pressed = false;
    let mut keys = [
        (start_at - 50_000_000, 62, true),
        (start_at - 30_000_000, 62, false),
        (start_at - 20_000_000, 64, true),
        (start_at + 500_000, 64, false),
        (first, 60, true),
        (first + 100_000_000, 60, false),
    ];
    keys.sort_by_key(|k| k.0);
    let (mut next, mut seq, mut latch) = (0, 0, None);
    while k.run.presented_at(k.run.next_frame()) < first + 400_000_000 {
        let now = k.run.presented_at(k.run.next_frame()).saturating_sub(LATENCY);
        // Record, once the stopped master's Clocks are followed (the master owns the transport).
        if !pressed && now >= BASE + 200_000_000 {
            assert!(k.run.audio.follow.active() && !k.run.audio.transport.playing, "{clock:?}: following a stopped master");
            let record = Command::Record { ticket: reader.ticket(), from: Some(0), end: None, looped: None, count_in: None };
            k.run.control.send_action(record, true).unwrap();
            pressed = true;
        }
        while let Some(&(at, key, on)) = keys.get(next).filter(|e| e.0 <= now) {
            k.play(at, key, on, seq);
            (next, seq) = (next + 1, seq + 1);
        }
        k.run.block(&script, false);
        while k.lane.reclaim().is_some() {}
        if latch.is_none() {
            latch = k.run.audio.transport.follow_pass;
        }
    }
    assert_eq!(next, keys.len(), "{clock:?}: every key was played");
    assert!(k.run.audio.transport.recording, "{clock:?}: the held Record latched with the master's Start");
    let (pass, latch_frame, _) = latch.expect("the pass latched at the followed start");
    k.capture.poll();
    let got: Vec<(u64, Message)> = k.capture.events().iter().filter(|e| u64::from(e.ticket) == pass).map(|e| (e.frame, e.message)).collect();
    eprintln!("{clock:?}: latch frame {latch_frame}; captured {got:?}");
    let keyed =
        |key: u8| got.iter().filter(|(_, m)| matches!(m, Message::NoteOn { key: k, .. } | Message::NoteOff { key: k, .. } if *k == key)).count();
    // With the device map, the output latency (5 ms) is more than the ingress lookahead (128
    // frames): the note's scheduled frame is before the latch and it goes in at the latch. Without
    // it (the callback-entry fallback) its frame is the lookahead after the callback's first frame.
    let at = if clock == Presentation::Map { latch_frame..=latch_frame } else { latch_frame..=latch_frame + 128 };
    assert!(
        got.iter().any(|(f, m)| at.contains(f) && matches!(m, Message::NoteOn { key: 60, .. })),
        "{clock:?}: the note played with the master's Start is not in the take at its start ({at:?}): {got:?}"
    );
    assert!(got.iter().any(|(f, m)| *f > latch_frame && matches!(m, Message::NoteOff { key: 60, .. })), "{clock:?}: note 60's release: {got:?}");
    assert_eq!((keyed(60), keyed(62), keyed(64)), (2, 0, 0), "{clock:?}: notes 60, 62, 64 in the take: {got:?}");
}

#[test]
fn a_note_played_with_the_masters_start_is_in_the_take_at_its_start_and_one_before_the_start_is_not() {
    for clock in [Presentation::Map, Presentation::Entry] {
        record_at_the_start(clock);
    }
}

/// A master at `period` ns per Clock whose running count's first Clock arrives at `first`: the
/// stopped Clocks before it from `BASE` on, the Start `start_before` ns before it, its running
/// Clocks at `first` plus each of `running` (ns), then on at the period until `until`.
fn master(period: f64, first: u64, start_before: u64, running: &[u64], until: u64) -> Vec<(u64, Ev)> {
    let mut out = vec![(first - start_before, Ev::Start)];
    let mut t = first as f64 - period;
    while t >= BASE as f64 {
        out.push((t as u64, Ev::Clock));
        t -= period;
    }
    out.extend(running.iter().map(|o| (first + o, Ev::Clock)));
    let mut t = (first + running.last().copied().unwrap_or(0)) as f64 + period;
    while t < until as f64 {
        out.push((t as u64, Ev::Clock));
        t += period;
    }
    out.sort_by_key(|(at, _)| *at);
    out
}

/// Host time at which callback `j` (after the first, `BLOCK`-frame one) runs, on `k`'s device.
fn callback_at(k: &Keys, j: u64) -> u64 {
    let frame = super::follow_tests::BLOCK as u64 + j * k.run.callback as u64;
    k.run.presented_at(frame).saturating_sub(LATENCY)
}

/// Record pressed while the master is stopped, the keys played as they arrive, until `until`:
/// the pass, its latch frame and its captured events, with the snapshot the latching callback
/// adopted.
fn record(
    k: &mut Keys,
    script: &[(u64, Ev)],
    keys: &[(u64, u8, bool)],
    until: u64,
) -> (u64, u64, Vec<crate::midi_capture::CapturedEvent>, Option<super::follow::FollowSnapshot>) {
    let (mut start, publisher) = start::pair(EngineEpoch(1));
    k.run.audio.transport.record_start = publisher;
    k.capture.begin_pass(&[1]);
    let reader = start.prepare().unwrap();
    let mut keys = keys.to_vec();
    keys.sort_by_key(|k| k.0);
    let (mut next, mut seq, mut latch, mut pressed, mut adopted) = (0, 0, None, false, None);
    while k.run.presented_at(k.run.next_frame()) < until {
        let now = k.run.presented_at(k.run.next_frame()).saturating_sub(LATENCY);
        if !pressed && now >= BASE + 200_000_000 {
            assert!(k.run.audio.follow.active() && !k.run.audio.transport.playing, "following a stopped master");
            let record = Command::Record { ticket: reader.ticket(), from: Some(0), end: None, looped: None, count_in: None };
            k.run.control.send_action(record, true).unwrap();
            pressed = true;
        }
        while let Some(&(at, key, on)) = keys.get(next).filter(|e| e.0 <= now) {
            k.play(at, key, on, seq);
            (next, seq) = (next + 1, seq + 1);
        }
        k.run.block(script, false);
        while k.lane.reclaim().is_some() {}
        if latch.is_none() {
            latch = k.run.audio.transport.follow_pass;
            if latch.is_some() {
                adopted = k.run.slot.read().ok().flatten();
            }
        }
    }
    assert_eq!(next, keys.len(), "every key was played");
    assert!(k.run.audio.transport.recording, "the held Record latched with the master's Start");
    let (pass, latch_frame, _) = latch.expect("the pass latched at the followed start");
    k.capture.poll();
    let got = k.capture.events().iter().filter(|e| u64::from(e.ticket) == pass).copied().collect();
    (pass, latch_frame, got, adopted)
}

/// Two armed instrument tracks on one keyboard and channel; a short note played with the master's
/// first running Clock and released 18 ms later, both before the callback that latches the
/// Record (2,048-frame callbacks at 48 kHz, 120 BPM). Each track's take holds the note-on and its
/// release, the release at or after the note-on and no more than the played 18 ms after it (both
/// arrived before the latch, so both are placed at the take's start).
#[test]
fn two_tracks_on_one_keyboard_each_keep_a_short_note_played_with_the_masters_start() {
    for clock in [Presentation::Map, Presentation::Entry] {
        let mut k = Keys::with(clock, 2, 2048);
        // The first running Clock 22.2 ms after callback 12 runs: alone before callback 13 (the
        // next one comes 20.8 ms later), the release 18 ms after it before callback 13 too.
        let first = callback_at(&k, 12) + 22_200_000;
        let period = 60e9 / (24.0 * 120.0);
        assert!(first + 18_000_000 <= callback_at(&k, 13) && first + period as u64 > callback_at(&k, 13));
        let script = master(period, first, 1_000_000, &[0], first + 600_000_000);
        let keys = [(first, 60, true), (first + 18_000_000, 60, false)];
        let (_, latch, got, _) = record(&mut k, &script, &keys, first + 400_000_000);
        let tracks: Vec<_> = k.targets.iter().map(|t| t.0).collect();
        eprintln!("{clock:?}: latch {latch}; captured {:?}", got.iter().map(|e| (e.track, e.frame, e.message)).collect::<Vec<_>>());
        for track in tracks {
            let mine: Vec<_> = got.iter().filter(|e| e.track == track).collect();
            let on = mine.iter().filter(|e| matches!(e.message, Message::NoteOn { key: 60, .. })).map(|e| e.frame).collect::<Vec<_>>();
            let off = mine.iter().filter(|e| matches!(e.message, Message::NoteOff { key: 60, .. })).map(|e| e.frame).collect::<Vec<_>>();
            assert_eq!((on.len(), off.len()), (1, 1), "{clock:?}: track {track:?} holds the note-on and its release: {mine:?}");
            assert!(off[0] >= on[0] && off[0] - on[0] <= 864, "{clock:?}: track {track:?}: the release within the played 18 ms: {on:?} {off:?}");
        }
    }
}

/// The master's Start, Clock and downbeat note arrive together and four running Clocks reach
/// transit before one 2,048-frame callback (48 kHz, 200 BPM, arrivals 0, 13, 24.5, 37.5 ms with
/// ordinary jitter): the note that arrived with the first running Clock is in the take.
#[test]
fn a_note_with_the_first_clock_is_in_the_take_when_several_clocks_arrive_before_the_callback() {
    for clock in [Presentation::Map, Presentation::Entry] {
        let mut k = Keys::with(clock, 1, 2048);
        let first = callback_at(&k, 12) + 2_000_000;
        let running = [0, 13_000_000, 24_500_000, 37_500_000];
        assert!(first + running[3] <= callback_at(&k, 13) && first + running[3] + 12_500_000 > callback_at(&k, 13));
        let script = master(12_500_000.0, first, 100_000, &running, first + 600_000_000);
        let keys = [(first, 60, true), (first + 100_000_000, 60, false)];
        let (_, latch, got, adopted) = record(&mut k, &script, &keys, first + 400_000_000);
        let reconstructed = adopted.and_then(|s| Some(s.clock.newest_ns? as f64 - s.clock.period_ns? * (s.clock.ticks? - 1) as f64));
        eprintln!(
            "{clock:?}: latch {latch}; adopted {adopted:?}; newest less the Clocks at the period: {:?} ns after the first Clock; captured {:?}",
            reconstructed.map(|r| r - first as f64),
            got.iter().map(|e| (e.frame, e.message)).collect::<Vec<_>>()
        );
        assert!(got.iter().any(|e| matches!(e.message, Message::NoteOn { key: 60, .. })), "{clock:?}: the downbeat note is in the take: {got:?}");
    }
}

/// The opposite side: arrivals 0, 12, 25.5, 37.5 ms, the Start 0.1 ms before the first Clock and
/// a note 0.2 ms before it (before the Start): that note is not in the take; the note with the
/// first Clock is.
#[test]
fn a_note_before_the_start_stays_out_when_several_clocks_arrive_before_the_callback() {
    for clock in [Presentation::Map, Presentation::Entry] {
        let mut k = Keys::with(clock, 1, 2048);
        let first = callback_at(&k, 12) + 2_000_000;
        let running = [0, 12_000_000, 25_500_000, 37_500_000];
        assert!(first + running[3] <= callback_at(&k, 13) && first + running[3] + 12_500_000 > callback_at(&k, 13));
        let script = master(12_500_000.0, first, 100_000, &running, first + 600_000_000);
        let keys = [(first - 200_000, 62, true), (first, 60, true), (first + 100_000_000, 60, false), (first + 120_000_000, 62, false)];
        let (_, latch, got, adopted) = record(&mut k, &script, &keys, first + 400_000_000);
        let reconstructed = adopted.and_then(|s| Some(s.clock.newest_ns? as f64 - s.clock.period_ns? * (s.clock.ticks? - 1) as f64));
        eprintln!(
            "{clock:?}: latch {latch}; adopted {adopted:?}; newest less the Clocks at the period: {:?} ns after the first Clock; captured {:?}",
            reconstructed.map(|r| r - first as f64),
            got.iter().map(|e| (e.frame, e.message)).collect::<Vec<_>>()
        );
        assert!(got.iter().any(|e| matches!(e.message, Message::NoteOn { key: 60, .. })), "{clock:?}: the note with the first Clock is in: {got:?}");
        assert!(!got.iter().any(|e| matches!(e.message, Message::NoteOn { key: 62, .. })), "{clock:?}: the note before the Start is out: {got:?}");
    }
}

/// One track's notes of key 60 as placement pairs them: the events in capture order, stably
/// sorted by frame; a release closes the earliest held note of its key, one with none held is
/// ignored. (note-on frame, release frame).
fn pairs(got: &[crate::midi_capture::CapturedEvent], track: transit_model::TrackId) -> Vec<(u64, u64)> {
    let mut mine: Vec<_> = got.iter().filter(|e| e.track == track).collect();
    mine.sort_by_key(|e| e.frame);
    let (mut held, mut out) = (Vec::new(), Vec::new());
    for e in mine {
        match e.message {
            Message::NoteOn { key: 60, .. } => held.push(e.frame),
            Message::NoteOff { key: 60, .. } if !held.is_empty() => out.push((held.remove(0), e.frame)),
            _ => {}
        }
    }
    out
}

/// Two armed tracks, 64-frame callbacks, a 120 BPM session following a steady 60 BPM master, no
/// device clock map (the callback-entry fallback): key 60 held from before the master's first
/// running Clock, released after it but before the callback that latches the Record (its note-on
/// is out, its release is replayed), then played again in the next callback interval and held
/// 200 ms (0.2 beat, 4,800 session samples at 120 BPM as followed). On each track the new note
/// keeps its own release: the replayed release of the excluded note sits at the take's start and
/// does not close it.
#[test]
fn a_replayed_release_does_not_close_the_note_played_again_in_the_next_callback() {
    let mut k = Keys::with(Presentation::Entry, 2, 64);
    let first = callback_at(&k, 460) + 200_000;
    let script = master(1e9 / 24.0, first, 1_000_000, &[0], first + 600_000_000);
    let again = callback_at(&k, 461) + 500_000;
    assert!(first + 500_000 < callback_at(&k, 461), "the release before the latching callback");
    let keys = [(first - 100_000_000, 60, true), (first + 500_000, 60, false), (again, 60, true), (again + 200_000_000, 60, false)];
    let (_, latch, got, _) = record(&mut k, &script, &keys, first + 400_000_000);
    eprintln!("latch {latch}; captured {:?}", got.iter().map(|e| (e.track, e.frame, e.message)).collect::<Vec<_>>());
    for track in k.targets.iter().map(|t| t.0).collect::<Vec<_>>() {
        let notes = pairs(&got, track);
        eprintln!("track {track:?}: notes {notes:?}");
        assert_eq!(notes.len(), 1, "track {track:?}: one note, the one played again: {notes:?}");
        let (on, off) = notes[0];
        assert!((4_320..=5_280).contains(&(off - on)), "track {track:?}: the note played again keeps its own release (about 4,800): {notes:?}");
    }
}

/// The same with a device clock map (5 ms output latency): key 60 held from before the first
/// running Clock, released before the latching callback (replayed at the latch), and played again
/// just after that callback ran, held 200 ms. Its mapped position is before the latch; on each
/// track it keeps its own release (about 4,800 session samples), not the replayed one.
#[test]
fn a_note_played_again_just_after_the_latch_keeps_its_own_release_with_a_device_map() {
    let mut k = Keys::with(Presentation::Map, 2, 64);
    let first = callback_at(&k, 460) + 200_000;
    let script = master(1e9 / 24.0, first, 1_000_000, &[0], first + 600_000_000);
    let again = callback_at(&k, 461) + 10_000;
    let keys = [(first - 100_000_000, 60, true), (first + 500_000, 60, false), (again, 60, true), (again + 200_000_000, 60, false)];
    let (_, latch, got, _) = record(&mut k, &script, &keys, first + 400_000_000);
    eprintln!("latch {latch}; captured {:?}", got.iter().map(|e| (e.track, e.frame, e.message)).collect::<Vec<_>>());
    for track in k.targets.iter().map(|t| t.0).collect::<Vec<_>>() {
        let notes = pairs(&got, track);
        eprintln!("track {track:?}: notes {notes:?}");
        assert_eq!(notes.len(), 1, "track {track:?}: one note, the one played again: {notes:?}");
        let (on, off) = notes[0];
        assert!((4_320..=5_280).contains(&(off - on)), "track {track:?}: the note played again keeps its own release (about 4,800): {notes:?}");
    }
}
/// The take's start is the earliest position: no event of a followed take is placed before the
/// latch (what was replayed goes exactly at it, what is captured live and mapped before it is
/// placed at it), and positions never decrease in arrival order, so placement's stable sort keeps
/// arrival order. 64-frame callbacks, a 120 BPM session, the master at 60 and at 120 BPM, both
/// presentations: key 59 played after the first running Clock and before the latching callback
/// (replayed); keys 60 to 64 each just after one of the five callbacks that follow the latching
/// one ran (the earliest a live event can arrive), released 30 ms later.
#[test]
fn no_event_of_a_followed_take_is_placed_before_the_latch_or_out_of_arrival_order() {
    for clock in [Presentation::Map, Presentation::Entry] {
        for bpm in [60.0, 120.0] {
            let mut k = Keys::with(clock, 1, 64);
            let first = callback_at(&k, 460) + 200_000;
            let script = master(60e9 / (24.0 * bpm), first, 1_000_000, &[0], first + 600_000_000);
            let mut keys = vec![(first + 300_000, 59, true), (first + 400_000, 59, false)];
            for i in 0..5u8 {
                let at = callback_at(&k, 461 + u64::from(i)) + 10_000;
                keys.extend([(at, 60 + i, true), (at + 30_000_000, 60 + i, false)]);
            }
            let (_, latch, got, _) = record(&mut k, &script, &keys, first + 400_000_000);
            let placed: Vec<_> = got.iter().map(|e| (e.frame, e.message)).collect();
            assert_eq!(got.len(), keys.len(), "{clock:?} {bpm}: every key captured: {placed:?}");
            // Each event with its arrival (every key and direction is played once).
            let mut arrived: Vec<(u64, u64)> = got
                .iter()
                .map(|e| {
                    let (key, on) = match e.message {
                        Message::NoteOn { key, .. } => (key, true),
                        Message::NoteOff { key, .. } => (key, false),
                        _ => (0, false),
                    };
                    let at = keys.iter().find(|k| k.1 == key && k.2 == on).map(|k| k.0).expect("a played key");
                    if key == 59 {
                        assert_eq!(e.frame, latch, "{clock:?} {bpm}: a replayed event exactly at the latch: {placed:?}");
                    }
                    assert!(e.frame >= latch, "{clock:?} {bpm}: an event before the latch {latch}: {placed:?}");
                    (at, e.frame)
                })
                .collect();
            arrived.sort_by_key(|a| a.0);
            eprintln!("{clock:?} {bpm}: latch {latch}; (arrival, frame) {arrived:?}");
            assert!(arrived.windows(2).all(|w| w[0].1 <= w[1].1), "{clock:?} {bpm}: a position decreases in arrival order: {arrived:?}");
        }
    }
}

/// The same take read at its arrival stamps (`frame - lead`, how placement reads a HEARD track's
/// events, ADR 0073 amendment 2026-12-12 Part 1.1): no live event's arrival is before the latch,
/// a replayed event arrives exactly at it, and arrivals never decrease in arrival order.
#[test]
fn no_arrival_of_a_followed_take_is_before_the_latch_or_out_of_arrival_order() {
    for clock in [Presentation::Map, Presentation::Entry] {
        for bpm in [60.0, 120.0] {
            let mut k = Keys::with(clock, 1, 64);
            let first = callback_at(&k, 460) + 200_000;
            let script = master(60e9 / (24.0 * bpm), first, 1_000_000, &[0], first + 600_000_000);
            let mut keys = vec![(first + 300_000, 59, true), (first + 400_000, 59, false)];
            for i in 0..5u8 {
                let at = callback_at(&k, 461 + u64::from(i)) + 10_000;
                keys.extend([(at, 60 + i, true), (at + 30_000_000, 60 + i, false)]);
            }
            let (_, latch, got, _) = record(&mut k, &script, &keys, first + 400_000_000);
            let placed: Vec<_> = got.iter().map(|e| (e.frame, e.lead, e.message)).collect();
            assert_eq!(got.len(), keys.len(), "{clock:?} {bpm}: every key captured: {placed:?}");
            let mut arrived: Vec<(u64, u64)> = got
                .iter()
                .map(|e| {
                    let (key, on) = match e.message {
                        Message::NoteOn { key, .. } => (key, true),
                        Message::NoteOff { key, .. } => (key, false),
                        _ => (0, false),
                    };
                    let at = keys.iter().find(|k| k.1 == key && k.2 == on).map(|k| k.0).expect("a played key");
                    let arrival = e.frame.saturating_sub(u64::from(e.lead));
                    if key == 59 {
                        assert_eq!(arrival, latch, "{clock:?} {bpm}: a replayed event arrives exactly at the latch: {placed:?}");
                    }
                    assert!(arrival >= latch, "{clock:?} {bpm}: an arrival before the latch {latch}: {placed:?}");
                    (at, arrival)
                })
                .collect();
            arrived.sort_by_key(|a| a.0);
            eprintln!("{clock:?} {bpm}: latch {latch}; (arrival, arrival stamp) {arrived:?}");
            assert!(arrived.windows(2).all(|w| w[0].1 <= w[1].1), "{clock:?} {bpm}: an arrival stamp decreases in arrival order: {arrived:?}");
        }
    }
}

/// The master stops and starts again under a recorded keyboard, through the callback and the MIDI lane, with the
/// records of the pass's parts installed. Each note is in the part it was heard in, where playback was as it arrived.
/// One released in the pause has no release, one played into the pause is counted, and a controller moved in the pause
/// is the first state of the next part. Nothing is allocated or freed.
#[test]
fn the_keys_of_a_pass_lie_in_the_parts_they_were_heard_in() {
    use super::pass_boundary::{Boundary, Captured, Spot, What, boundaries};
    const MS: u64 = 1_000_000;
    for callback in [128, 512, 2_048] {
        let mut k = Keys::with(Presentation::Map, 1, callback);
        let (callback_side, mut staging) = boundaries();
        k.run.audio.set_pass_boundaries(callback_side);
        let (mut start, publisher) = start::pair(EngineEpoch(1));
        k.run.audio.transport.record_start = publisher;
        k.capture.begin_pass(&[1]);
        let reader = start.prepare().unwrap();
        let ([mut records, _], mut events) = staging.stage(reader.ticket().sequence(), None).unwrap();
        let script = {
            let mut out = master(60e9 / (24.0 * 120.0), BASE + 500 * MS, MS, &[0], BASE + 2_200 * MS);
            out.extend([(BASE + 1_000 * MS, Ev::Stop), (BASE + 1_300 * MS, Ev::Start)]);
            out.sort_by_key(|(at, _)| *at);
            out
        };
        let on = |key| Message::NoteOn { key, velocity: 100, id: NoteId::NONE };
        let off = |key| Message::NoteOff { key, velocity: 0, id: NoteId::NONE };
        let bend = Message::PitchBend { value: 100 };
        let played = [
            (700, on(60)),
            (1_150, off(60)),
            (1_160, on(61)),
            (1_170, bend),
            (1_400, off(61)),
            (1_500, on(62)),
            (1_600, off(62)),
            (1_700, on(61)),
            (1_750, off(61)),
        ];
        let (mut next, mut pressed) = (0, false);
        while k.run.presented_at(k.run.next_frame()) < BASE + 2_000 * MS {
            let now = k.run.presented_at(k.run.next_frame()).saturating_sub(LATENCY);
            if !std::mem::replace(&mut pressed, now >= BASE + 200 * MS) && pressed {
                let record = Command::Record { ticket: reader.ticket(), from: Some(0), end: None, looped: None, count_in: None };
                k.run.control.send_action(record, true).unwrap();
            }
            while let Some(&(ms, message)) = played.get(next).filter(|e| BASE + e.0 * MS <= now) {
                k.give(k.targets[0], BASE + ms * MS, message, next as u64);
                next += 1;
            }
            k.run.block(&script, true);
            while k.lane.reclaim().is_some() {}
        }
        let mut told: Vec<Boundary> = Vec::new();
        assert!(records.read(|b| told.push(b)).engaged());
        let begins: Vec<_> =
            told.iter().filter_map(|b| if let What::Begin { position } = b.what { Some((b.output_frame, position)) } else { None }).collect();
        assert_eq!((told.len(), begins.len()), (3, 2), "{told:?}");
        let (mut notes, mut nowhere, mut states) = (Vec::new(), Vec::new(), Vec::new());
        let losses = events.read(|captured| match captured {
            // Played into the pause: for a track placed by arrival, in no part.
            Captured::Event(e) if e.spots[1] == Spot::Nowhere => nowhere.push(e.event.message),
            Captured::Event(e) => {
                let Spot::Part { part, position } = e.spots[1] else { panic!("{e:?}") };
                let (frame, from) = begins[usize::from(part)];
                let expected = from + (e.event.frame - u64::from(e.event.lead)) as i64 - frame as i64;
                assert!((position - expected).abs() <= 2, "{callback} frames: {e:?} at {position}, not {expected}");
                notes.push((part, e.event.message));
            }
            Captured::State { part, entry, .. } => states.push((part, entry.message)),
            Captured::GivenUp(track) => panic!("no fill failed: {track:?}"),
        });
        // The release at 1,400 is of a note of the pause. It is given out as it came: what it ends is settled as the take is built.
        let expected = [(0, on(60)), (1, off(61)), (1, on(62)), (1, off(62)), (1, on(61)), (1, off(61))];
        assert_eq!(notes, expected, "{callback} frames");
        assert_eq!(states, [(1, bend)], "{callback} frames");
        assert_eq!((nowhere, losses), (vec![on(61)], None), "{callback} frames");
        assert!(k.run.measured().iter().all(|h| h.allocs == 0 && h.frees == 0), "{callback} frames");
    }
}

/// The host stopped following (EXT off) while the slot still holds the followed source, as it does
/// until the ingress worker takes the end of following: on the host's word the callback follows
/// nothing from its next commands on. A Record from stopped is not held for the master's Start: it
/// starts transit's own transport and records. The master's Start, still published in the slot
/// half a second in, moves nothing.
#[test]
fn a_record_after_the_host_stopped_following_is_transits_own_whatever_the_slot_holds() {
    for clock in [Presentation::Map, Presentation::Entry] {
        let (script, _, first) = steady(120.0, 2.0);
        let mut k = Keys::new(clock);
        let (mut start, publisher) = start::pair(EngineEpoch(1));
        k.run.audio.transport.record_start = publisher;
        k.capture.begin_pass(&[1]);
        let reader = start.prepare().unwrap();
        let mut pressed = false;
        while k.run.presented_at(k.run.next_frame()) < first + 200_000_000 {
            let now = k.run.presented_at(k.run.next_frame()).saturating_sub(LATENCY);
            if !pressed && now >= BASE + 200_000_000 {
                assert!(k.run.audio.follow.active() && !k.run.audio.transport.playing, "{clock:?}: following a stopped master");
                k.run.audio.shared.follow_cycle.set_released(true);
                let record = Command::Record { ticket: reader.ticket(), from: Some(0), end: None, looped: None, count_in: None };
                k.run.control.send_action(record, true).unwrap();
                pressed = true;
            }
            k.run.block(&script, false);
            while k.lane.reclaim().is_some() {}
            if pressed {
                assert!(!k.run.audio.follow.active(), "{clock:?}: nothing is followed on the host's word");
                assert!(k.run.audio.transport.follow_record.is_none(), "{clock:?}: the Record is not held for the master's Start");
                assert!(k.run.audio.transport.follow_pass.is_none(), "{clock:?}: no pass latched at a followed start");
            }
        }
        assert!(pressed, "{clock:?}: Record was pressed");
        assert!(k.run.slot.read().ok().flatten().is_some(), "{clock:?}: the slot still holds the source");
        assert!(k.run.audio.transport.playing && k.run.audio.transport.recording, "{clock:?}: transit's own transport records");
    }
}

/// The host's word and its command, written and submitted after a callback's actions service was
/// entered and before that service drains the action lane: the host stops following (it writes
/// its word first) and submits a Record from stopped, and the service that pops the Record is the
/// one already under way. The command meets the word written before it: it is not held for the
/// master's Start and then withdrawn, it records on transit's own transport.
///
/// The order is forced at the callback's own point between the two (`PressHookAt::BeforeActions`),
/// where both of the host's flags are written (it follows no clock, and no master owns transport:
/// either one read early would hold the Record); the Record is in the lane before the callback runs, which the
/// callback cannot tell from one pushed right after the word (it sees the lane only at the pop).
#[test]
fn a_record_meets_the_hosts_word_written_before_it_within_one_actions_service() {
    for clock in [Presentation::Map, Presentation::Entry] {
        let (script, _, first) = steady(120.0, 2.0);
        let mut k = Keys::new(clock);
        // The host follows: its master owns transport, until the host says otherwise below.
        k.run.audio.shared.follow_cycle.set_owned(true);
        let (mut start, publisher) = start::pair(EngineEpoch(1));
        k.run.audio.transport.record_start = publisher;
        k.capture.begin_pass(&[1]);
        let reader = start.prepare().unwrap();
        let mut pressed = false;
        while k.run.presented_at(k.run.next_frame()) < first + 200_000_000 {
            let now = k.run.presented_at(k.run.next_frame()).saturating_sub(LATENCY);
            if !pressed && now >= BASE + 200_000_000 {
                assert!(k.run.audio.follow.active() && !k.run.audio.transport.playing, "{clock:?}: following a stopped master");
                let record = Command::Record { ticket: reader.ticket(), from: Some(0), end: None, looped: None, count_in: None };
                k.run.control.send_action(record, true).unwrap();
                let shared = Arc::clone(&k.run.audio.shared);
                k.run.audio.press_hook = Some(Box::new(move |at| {
                    if at == PressHookAt::BeforeActions {
                        shared.follow_cycle.set_released(true);
                        shared.follow_cycle.set_owned(false);
                    }
                }));
                pressed = true;
            }
            k.run.block(&script, false);
            while k.lane.reclaim().is_some() {}
            if pressed {
                assert!(k.run.audio.transport.follow_record.is_none(), "{clock:?}: the Record is held for a master the host gave up");
                assert!(k.run.audio.transport.follow_pass.is_none(), "{clock:?}: no pass latched at a followed start");
            }
        }
        assert!(pressed, "{clock:?}: Record was pressed");
        assert!(k.run.audio.transport.playing && k.run.audio.transport.recording, "{clock:?}: transit's own transport records");
    }
}
