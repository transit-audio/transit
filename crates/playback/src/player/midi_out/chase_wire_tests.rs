//! The controller chase against time on the wire (ADR 0071 C2): what a restoration burst costs the
//! notes that depend on it, and what it costs another port. The output thread's clock is stepped by
//! the test; a port whose driver call returns only once the bytes have left (DIN: 320 us a byte)
//! moves that clock on inside the call ([`MidiClock::send_takes`]), so every figure here is exact.
//! No hardware MIDI is opened.
use super::*;
use crate::player::applied::{self, Lanes, Publisher, fan_out};

/// One byte on a DIN port: 31.25 kbaud, ten bits a byte.
const DIN_BYTE_NS: u64 = 320_000;

/// What a chased channel holds: `Full` is a held sustain pedal, bank MSB and LSB, a program, a pitch
/// bend, modulation and a filter (20 bytes); `Small` a held sustain pedal, a program and a filter
/// (8 bytes).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::player) enum Content {
    Full,
    Small,
}

impl Content {
    pub(in crate::player) fn bytes(self) -> u64 {
        match self {
            Content::Full => 20,
            Content::Small => 8,
        }
    }
}

/// A chase of `channels` channels (0, 1, ...) holding `content`, for `track` stamped `at_ns`, as the
/// audio side pushes it: kind by kind across the channels in the ADR's order (pedals, the bank and
/// program group, bend, then controllers).
pub(in crate::player) fn burst(track: u64, at_ns: u64, channels: u8, content: Content) -> Vec<OutEvent> {
    let restore = |bytes: [u8; 3], len: u8| OutEvent { kind: Kind::Restore { quiet: false }, track, at_ns, bytes, len, delay_ns: 0 };
    let full = content == Content::Full;
    let mut out = Vec::new();
    for c in 0..channels {
        out.push(restore([0xB0 | c, 64, 127], 3));
    }
    for c in 0..channels {
        let bank = if full { [Some(1), Some(2)] } else { [None, None] };
        let group = transit_mix::BankProgram { selecting: bank, program: Some(5), latch: bank };
        out.push(OutEvent { kind: Kind::RestorePatch { quiet: false, group }, ..restore([0xB0 | c, 0, 0], 3) });
    }
    if full {
        for c in 0..channels {
            out.push(restore([0xE0 | c, 0, 72], 3));
        }
        for c in 0..channels {
            out.push(restore([0xB0 | c, 1, 40], 3));
        }
    }
    for c in 0..channels {
        out.push(restore([0xB0 | c, 74, 90], 3));
    }
    out
}

/// A note-on on `channel` for `track` at `at_ns`.
pub(in crate::player) fn note_on(track: u64, at_ns: u64, channel: u8, key: u8) -> OutEvent {
    message(track, at_ns, [0x90 | channel, key, 100])
}

const B: u64 = 1_000 * MS;

/// On one DIN port whose driver call returns once the bytes have left: a chase of `channels` channels
/// of `content` and a note on each channel, all due at one instant. The lateness of each note-on that
/// went out (when it started, ns) and the number withheld.
fn din_lateness(channels: u8, content: Content) -> (Vec<u64>, u64) {
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 0)]);
    s.clock.send_takes("Synth OUT", DIN_BYTE_NS);
    for e in burst(1, B, channels, content).into_iter().chain((0..channels).map(|c| note_on(1, B, c, 60))) {
        assert!(s.playback.push(e));
    }
    s.at(B);
    let sent = s.clock.sent_to("Synth OUT");
    let ons: Vec<u64> = sent.iter().filter(|(_, m)| m[0] & 0xF0 == 0x90).map(|(t, _)| t - B).collect();
    (ons, counts(&s).2)
}

/// Stage 1 sent the chase kind by kind across the port's channels, then the notes: every channel's
/// first note waited behind the whole burst (1, 4, 16 channels of 8 bytes 2.56, 10.24, 40.96 ms;
/// of 20 bytes 6.4, 25.6, 102.4 ms; measured at the commit before the bound). Stage 2: channel by
/// channel, each note right behind its own channel's state, played when it starts within 6 ms,
/// else withheld: of 8-byte channels the first plays 2.56 ms late and the second would start at
/// 6.08 ms; a 20-byte channel takes 6.4 ms, so none of those plays on DIN.
#[test]
fn on_a_din_port_a_note_plays_within_the_bound_behind_its_own_channel_or_is_withheld() {
    for (content, channels, played, withheld) in [
        (Content::Small, 1u8, vec![2_560_000], 0),
        (Content::Small, 4, vec![2_560_000], 3),
        (Content::Small, 16, vec![2_560_000], 15),
        (Content::Full, 1, vec![], 1),
        (Content::Full, 4, vec![], 4),
        (Content::Full, 16, vec![], 16),
    ] {
        let got = din_lateness(channels, content);
        eprintln!("stage 2, DIN, {channels:>2} channels x {:>2} bytes: played at {:?} ns, {} withheld", content.bytes(), got.0, got.1);
        assert_eq!(got, (played, withheld), "{channels} channels of {} bytes", content.bytes());
    }
}

/// The output thread with three ports on the stepped clock: "Clock OUT" (Clock only), "Synth" (an
/// external synth, track 1) and "Drums" (track 2's notes), idle Clock at 120 BPM after the
/// acknowledged guard.
struct Rig {
    clock: MidiClock,
    out: Out,
    playback: Producer,
    _publisher: Publisher,
    _ledger: applied::Consumer,
}

/// One Clock period at 120 BPM, ns (the grid rounds each tick up).
fn grid(origin: u64, j: u64) -> u64 {
    origin + (j * 1_000_000_000).div_ceil(48)
}

impl Rig {
    fn new() -> Self {
        let fake = Fake::default();
        let clock_port = fake.add_output("Clock OUT");
        let synth = fake.add_output("Synth");
        let drums = fake.add_output("Drums");
        let clock = MidiClock::new(T0);
        let (mut out, playback, _echo) = Out::new();
        {
            let _stepped = install(&clock);
            out.start(fake.io(), HostOrigin::default()).unwrap();
        }
        let (publisher, Lanes { ledger, sender }) = fan_out(1);
        let book = Arc::new(crate::plan_bridge::MapBook::default());
        book.issue(transit_mix::PlanGeneration::EMPTY, Arc::new(transit_time::TempoMap::default()), transit_mix::PlanGeneration::EMPTY);
        out.sync_bind(sender, book);
        let clock_only = sync::PortConfig { clock: true, idle_clock: true, ..sync::PortConfig::default() };
        out.sync_outputs(vec![sync_host::SyncOutput { port: port_of(&clock_port), config: clock_only }]);
        out.sync_idle_tempo(120.0);
        out.configure(vec![
            Destination {
                track: TrackId(1),
                port: port_of(&synth),
                channel: MidiOutChannel::AsRecorded,
                offset_ns: 0,
                echo: false,
                silent: false,
                device: false,
            },
            Destination {
                track: TrackId(2),
                port: port_of(&drums),
                channel: MidiOutChannel::AsRecorded,
                offset_ns: 0,
                echo: false,
                silent: false,
                device: false,
            },
        ]);
        clock.settle();
        if let Some((revision, _)) = out.sync_status().guard {
            let instance = out.sync_instance();
            assert!(out.sync_guard(instance, revision, crate::player::MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() }));
        }
        clock.settle();
        Self { clock, out, playback, _publisher: publisher, _ledger: ledger }
    }

    fn step_until(&self, until: u64) {
        while let Some(due) = self.clock.next_due().filter(|&d| d <= until) {
            self.clock.step_to(due.max(self.clock.now_ns()));
        }
        self.clock.step_to(until.max(self.clock.now_ns()));
    }
}

/// What another port gets around a chase burst on "Synth" under main's rule (every entry due at a
/// pass's start is sent in one batch): the instants of "Clock OUT"'s Clocks, and the "Drums" note's
/// lateness in ns. The burst is four full channels (80 bytes) and a note on each, due 10 ms before
/// a Clock; the drum note is due 5 ms into the burst. `wire_ns` is the Synth driver call's time a
/// byte (0: it returns at once).
fn cross_port(wire_ns: u64) -> (Vec<u64>, u64) {
    let mut rig = Rig::new();
    rig.clock.send_takes("Synth", wire_ns);
    // The idle grid, read from its first Clocks.
    rig.step_until(rig.clock.now_ns() + 50 * MS);
    let ticks: Vec<u64> = rig.clock.sent_to("Clock OUT").iter().filter(|(_, m)| m[0] == 0xF8).map(|(t, _)| *t).collect();
    assert!(ticks.len() >= 2, "idle Clock runs: {ticks:?}");
    let at = grid(ticks[0], 10) - 10 * MS;
    for e in burst(1, at, 4, Content::Full).into_iter().chain((0..4).map(|c| note_on(1, at, c, 60))) {
        assert!(rig.playback.push(e));
    }
    assert!(rig.playback.push(note_on(2, at + 5 * MS, 9, 36)));
    rig.clock.settle();
    rig.step_until(grid(ticks[0], 14));
    let clocks = rig.clock.sent_to("Clock OUT").iter().filter(|(_, m)| m[0] == 0xF8).map(|(t, _)| *t - ticks[0]).collect();
    let drum = rig.clock.sent_to("Drums").iter().find(|(_, m)| m[0] == 0x99).map(|(t, _)| *t).unwrap();
    drop(rig.out);
    (clocks, drum - (at + 5 * MS))
}

/// Main's whole-due-batch rule with the chase: when the Synth's driver call blocks for wire time, the
/// burst (80 bytes, 25.6 ms) and its four notes (3.84 ms) hold the thread for 29.44 ms from the
/// burst's instant: the Clock due 10 ms in goes out 19.44 ms late and the next one 9.02 ms late
/// (the sender's catch-up spacing), the drum note due 5 ms in 24.44 ms late. When the call returns at once, the Clocks are where they are without the burst and the
/// drum note is on time.
#[test]
fn another_ports_clock_and_notes_wait_for_a_blocking_burst_and_not_for_one_that_returns() {
    let (blocking, drum_blocking) = cross_port(DIN_BYTE_NS);
    let (at_once, drum_at_once) = cross_port(0);
    assert_eq!(blocking.len(), at_once.len(), "{blocking:?} against {at_once:?}");
    let late: Vec<u64> = blocking.iter().zip(&at_once).map(|(b, a)| b - a).collect();
    eprintln!("cross-port Clock lateness, blocking driver against at once: {late:?}; drum note +{drum_blocking} ns (at once +{drum_at_once} ns)");
    eprintln!("Clock instants at once (from the first): {at_once:?}");
    assert_eq!(drum_at_once, 0);
    // The Clock due inside the burst goes out when the batch ends (1 ns of the grid's rounding); the
    // next one keeps the sender's shortest catch-up interval after it (half a period, 10.42 ms).
    let mut want = vec![0; late.len()];
    (want[10], want[11]) = (15_600_001, 5_183_335);
    assert_eq!(late, want);
    assert_eq!(drum_blocking, 20_600_000);
}

/// A note-off on `channel` for `track` at `at_ns`.
fn note_off(track: u64, at_ns: u64, channel: u8, key: u8) -> OutEvent {
    message(track, at_ns, [0x80 | channel, key, 64])
}

/// The worker's (restore_late, max_restore_late_ns, withheld) counters.
fn counts(s: &Scheduler) -> (u64, u64, u64) {
    let c = &s.worker.counters;
    (c.restore_late.load(Ordering::Relaxed), c.max_restore_late_ns.load(Ordering::Relaxed), c.withheld.load(Ordering::Relaxed))
}

/// Stage 2, the order: four small channels (8 bytes each) restored on a DIN port, only channel 3 with
/// a note due now (the others' notes 50 ms later). Channel 3's state goes first and its note right
/// behind it, 2.56 ms late within the bound, not behind the whole 10.24 ms burst; inside each channel
/// the chase's order holds.
#[test]
fn the_channel_whose_note_is_due_first_is_restored_first_and_its_note_follows_it() {
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 0)]);
    let notes = [note_on(1, B, 3, 60), note_on(1, B + 50 * MS, 0, 60), note_on(1, B + 50 * MS, 1, 60), note_on(1, B + 50 * MS, 2, 60)];
    for e in burst(1, B, 4, Content::Small).into_iter().chain(notes) {
        assert!(s.playback.push(e));
    }
    let wire = s.at(B);
    let channel_3 = [vec![0xB3, 64, 127], vec![0xC3, 5], vec![0xB3, 74, 90], vec![0x93, 60, 100]];
    assert_eq!(wire[..4], channel_3, "channel 4's state, then its note: {wire:?}");
    assert_eq!(wire.len(), 4 + 3 * 3, "then the other channels' state");
    assert_eq!(counts(&s), (1, 2_560_000, 0));
    let wire = s.at(B + 50 * MS);
    assert_eq!(wire.len(), 16, "the later notes on time: {wire:?}");
    assert_eq!(counts(&s).2, 0);
}

/// Stage 2, the bound: a full channel (20 bytes, 6.4 ms on DIN) and a three-note chord due at once.
/// The state cannot have left within 6 ms: the whole chord is withheld, the state still goes out,
/// the chord's note-offs are dropped (no note-off for a note never sent), the track and port are
/// reported once, and the channel's next note plays on time.
#[test]
fn beyond_the_bound_a_chord_is_withheld_whole_with_its_note_offs_and_reported_once() {
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 0)]);
    let chord = [60, 64, 67];
    for e in burst(1, B, 1, Content::Full).into_iter().chain(chord.map(|k| note_on(1, B, 0, k))).chain(chord.map(|k| note_off(1, B + 100 * MS, 0, k)))
    {
        assert!(s.playback.push(e));
    }
    let wire = s.at(B);
    assert_eq!(wire.len(), 7, "the state, no note: {wire:?}");
    assert!(wire.iter().all(|m| m[0] & 0xF0 != 0x90));
    assert_eq!(counts(&s), (0, 0, 3));
    assert!(s.playback.push(note_on(1, B + 200 * MS, 0, 62)));
    assert!(s.playback.push(note_off(1, B + 300 * MS, 0, 62)));
    let wire = s.at(B + 300 * MS);
    assert_eq!(wire[7..], [vec![0x90, 62, 100], vec![0x80, 62, 64]], "the offs of the withheld chord dropped; the next note plays");
    assert_eq!(counts(&s).2, 3);
    assert_eq!(s.worker.withheld_on, [(1, 1, 0, transit_mix::WithheldWhy::Restoring)], "one report for the track and its port, in the first run");
}

/// The same chord at a Fast port's assumed rate (21 us a byte): four full channels (80 bytes) leave
/// in 1.68 ms, so every chord plays, late within the bound. A withheld note's report clears at Stop.
#[test]
fn at_the_assumed_fast_rate_four_full_channels_play_late_within_the_bound() {
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 0)]);
    let port = port_of(&s.key);
    s.worker.rates = vec![(port, WireRate::Fast)];
    s.worker.ports.iter_mut().for_each(|p| p.rate = WireRate::Fast);
    for e in burst(1, B, 4, Content::Full).into_iter().chain((0..4).map(|c| note_on(1, B, c, 60))) {
        assert!(s.playback.push(e));
    }
    let wire = s.at(B);
    assert_eq!(wire.iter().filter(|m| m[0] & 0xF0 == 0x90).count(), 4);
    let (late, max, withheld) = counts(&s);
    assert_eq!((late, withheld), (4, 0));
    // The last channel's note starts behind 80 bytes of state and three earlier notes.
    assert_eq!(max, (80 + 9) * FAST_BYTE_NS);
}

/// With nothing restored, a batch is never reordered and no note is held back, even when the port's
/// wire is busy (a dense chord on DIN): what main sends.
#[test]
fn with_nothing_restored_nothing_is_reordered_or_held_back() {
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 0)]);
    let events: Vec<OutEvent> = (0..16).map(|c| note_on(1, B, c, 60)).chain([message(1, B, [0xB0, 74, 3])]).collect();
    for e in &events {
        assert!(s.playback.push(*e));
    }
    let wire = s.at(B);
    assert_eq!(wire, events.iter().map(|e| e.message().to_vec()).collect::<Vec<_>>());
    assert_eq!(counts(&s), (0, 0, 0));
}

/// The host hands the wire rates over every frame: an unchanged list is not sent to the worker
/// again, a changed one is (counted in the control queue before the worker starts).
#[test]
fn an_unchanged_wire_rate_list_is_not_sent_again() {
    let (mut out, _playback, _echo) = Out::new();
    let synth = MidiOutPort { backend: "fake".into(), name: "Synth".into(), ordinal: 0, id: String::new() };
    let usb = vec![(synth.clone(), WireRate::Fast)];
    out.wire_rates(usb.clone());
    out.wire_rates(usb.clone());
    out.wire_rates(Vec::new());
    out.wire_rates(Vec::new());
    out.wire_rates(usb);
    let sent: Vec<usize> = out
        .receive
        .as_ref()
        .unwrap()
        .try_iter()
        .filter_map(|c| match c {
            Control::WireRates(r) => Some(r.len()),
            _ => None,
        })
        .collect();
    assert_eq!(sent, [1, 0, 1], "each change once");
}
