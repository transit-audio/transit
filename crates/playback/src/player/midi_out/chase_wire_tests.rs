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

/// The first and the last note-on's lateness, in ns, on one DIN port whose driver call returns once
/// the bytes have left: a chase of `channels` channels of `content` and a note on each channel, all
/// due at one instant.
fn din_lateness(channels: u8, content: Content) -> (u64, u64, usize) {
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 0)]);
    s.clock.send_takes("Synth OUT", DIN_BYTE_NS);
    for e in burst(1, B, channels, content).into_iter().chain((0..channels).map(|c| note_on(1, B, c, 60))) {
        assert!(s.playback.push(e));
    }
    s.at(B);
    let sent = s.clock.sent_to("Synth OUT");
    let ons: Vec<u64> = sent.iter().filter(|(_, m)| m[0] & 0xF0 == 0x90).map(|(t, _)| t - B).collect();
    assert_eq!(ons.len(), usize::from(channels), "every note went out");
    (ons[0], ons[ons.len() - 1], sent.len())
}

/// Stage 1 as built: the chase goes out kind by kind across the port's channels, then the notes, so
/// the first note on every channel waits behind the whole burst. Measured on the stepped clock: the
/// first note-on starts after exactly the burst's bytes at 320 us (its own 0.96 ms follows): 1, 4 and
/// 16 channels of 8 bytes 2.56, 10.24, 40.96 ms; of 20 bytes 6.4, 25.6, 102.4 ms.
#[test]
fn on_a_din_port_the_first_dependent_note_waits_behind_the_whole_burst() {
    for (content, figures) in [(Content::Small, [2_560_000, 10_240_000, 40_960_000]), (Content::Full, [6_400_000, 25_600_000, 102_400_000])] {
        for (channels, want) in [1u8, 4, 16].into_iter().zip(figures) {
            let (first, last, _) = din_lateness(channels, content);
            assert_eq!(first, want, "{channels} channels of {} bytes", content.bytes());
            assert_eq!(last, want + (u64::from(channels) - 1) * 960_000, "the last note behind the others");
            eprintln!("stage 1, DIN, {channels:>2} channels x {:>2} bytes: first note +{first} ns, last +{last} ns", content.bytes());
        }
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
            Destination { track: TrackId(1), port: port_of(&synth), channel: MidiOutChannel::AsRecorded, offset_ns: 0, echo: false, device: false },
            Destination { track: TrackId(2), port: port_of(&drums), channel: MidiOutChannel::AsRecorded, offset_ns: 0, echo: false, device: false },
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
    (want[10], want[11]) = (19_440_001, 9_023_335);
    assert_eq!(late, want);
    assert_eq!(drum_blocking, 24_440_000);
}
