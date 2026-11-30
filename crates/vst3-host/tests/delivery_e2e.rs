//! ADR 0059 R1 through the VST3 adapter's native translation and processing boundary (review round
//! 2): the fixture's events synth records every note event and mapped controller point it receives,
//! by call, apart from its audio output (its record channel), so partitions down to one frame can be
//! inspected. The voice and pedal state is evaluated on those native records with the plug-in
//! reading each frame's points before its events and after them; both must equal the state of the
//! events in arrival order. The fixture maps CC 64 on channel c to parameter 100 + c, and CC 66, 67,
//! 69, 120, 121, 123 to 200, 300, 400, 500, 600, 700 + c.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use transit_dsp::Plugin;
use transit_dsp::event::{Message, NoteId, PluginEvent};

mod common;
use common::fixture_dir;

fn synth(block: usize) -> Box<dyn Plugin> {
    let found = transit_vst3_host::scan_paths(&[fixture_dir().to_path_buf()]);
    let id = found.into_iter().find(|d| d.name == "Fixture Events").unwrap().id;
    let mut p = transit_vst3_host::create(&id).unwrap();
    p.prepare(48_000.0, block, 2);
    assert!(p.load_state(b"REC"), "record mode");
    let _ = p.save_state(); // empty the log of the creation's calls
    p
}

/// One native record at its absolute frame: 1 on, 2 off (a = key, b = note id); 4 point
/// (a = parameter id, b = value x 1e6).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rec {
    frame: u64,
    code: u32,
    a: u32,
    b: i64,
}

/// The records logged since the last read, framed by the calls they arrived in (a call of zero
/// frames is never made: a skipped block leaves no marker).
fn log(p: &mut Box<dyn Plugin>, base: &mut u64) -> Vec<Rec> {
    let state = p.save_state().unwrap();
    let at = state.windows(4).position(|w| w == b"REC1").expect("the record channel");
    let n = u32::from_le_bytes(state[at + 4..at + 8].try_into().unwrap()) as usize;
    let mut out = Vec::new();
    let mut call = *base;
    for k in 0..n {
        let o = at + 8 + 16 * k;
        let f = |i: usize| f32::from_le_bytes(state[o + 4 * i..o + 4 * i + 4].try_into().unwrap());
        let (code, x, a, b) = (f(0) as u32, f(1) as u64, f(2) as u32, f(3) as i64);
        if code == 9 {
            call = *base;
            *base += x;
        } else {
            out.push(Rec { frame: call + x, code, a: a % 1000, b });
        }
    }
    out
}

fn ev(channel: u8, message: Message) -> PluginEvent {
    PluginEvent { channel, note_id: PluginEvent::NO_ID, message }
}
fn on(key: u8) -> PluginEvent {
    ev(0, Message::NoteOn { key, velocity: 100, id: NoteId::NONE })
}
fn off(key: u8) -> PluginEvent {
    ev(0, Message::NoteOff { key, velocity: 0, id: NoteId::NONE })
}
fn cc(n: u8, v: u8) -> PluginEvent {
    ev(0, Message::Control { cc: n, value: v })
}

/// Plays `script` (absolute frame, event) through `p` in blocks of `size` for `total` frames.
/// Returns the native records and the number of events `event` refused.
fn play(p: &mut Box<dyn Plugin>, script: &[(u64, PluginEvent)], size: usize, total: u64) -> (Vec<Rec>, usize) {
    let mut base = 0u64;
    let mut recs = Vec::new();
    let mut refused = 0;
    let mut at = 0u64;
    let mut next = 0;
    let mut io = vec![vec![0.0f32; size], vec![0.0f32; size]];
    while at < total {
        let n = (size as u64).min(total - at);
        while let Some(&(f, e)) = script.get(next) {
            if f >= at + n {
                break;
            }
            if !p.event((f - at) as u32, &e) {
                refused += 1;
            }
            next += 1;
        }
        p.process(&mut io, n as usize);
        recs.extend(log(p, &mut base));
        at += n;
    }
    assert_eq!(transit_vst3_host::UNTRANSLATED.load(std::sync::atomic::Ordering::Relaxed), 0, "nothing dropped in translation");
    (recs, refused)
}

/// The plug-in's voices: held keys and voices still sounding under a pedal (by note id), the
/// sostenuto catch, and every pedal and safety controller per channel's mapped parameter.
#[derive(Default, Debug, Clone, PartialEq)]
struct Voices {
    held: BTreeSet<i64>,
    sustained: BTreeSet<i64>,
    caught: BTreeSet<i64>,
    pedal: BTreeMap<u32, bool>,
}

impl Voices {
    fn down(&self, cc: u32) -> bool {
        self.pedal.get(&cc).copied().unwrap_or(false)
    }
    fn let_go(&mut self) {
        let (sus, sost) = (self.down(64), self.down(66));
        let caught = self.caught.clone();
        self.sustained.retain(|k| sus || (sost && caught.contains(k)));
    }
    fn release(&mut self, id: i64) {
        if self.held.remove(&id) && (self.down(64) || (self.down(66) && self.caught.contains(&id))) {
            self.sustained.insert(id);
        }
    }
    fn apply(&mut self, r: &Rec) {
        match (r.code, r.a / 100) {
            (1, _) => {
                self.held.insert(r.b);
            }
            (2, _) => self.release(r.b),
            (4, 1..=4) => {
                let cc = [0, 64, 66, 67, 69][(r.a / 100) as usize];
                let down = r.b >= 500_000;
                if cc == 66 && down && !self.down(66) {
                    self.caught = self.held.clone();
                }
                self.pedal.insert(cc, down);
                if cc == 66 && !down {
                    self.caught.clear();
                }
                self.let_go();
            }
            (4, 5) => {
                self.held.clear();
                self.sustained.clear();
            }
            (4, 6) => {
                for cc in [64, 66, 67, 69] {
                    self.pedal.insert(cc, false);
                }
                self.caught.clear();
                self.let_go();
            }
            (4, 7) => {
                for id in self.held.clone() {
                    self.release(id);
                }
            }
            _ => {}
        }
    }
    fn sounding(&self) -> usize {
        self.held.len() + self.sustained.len()
    }
}

/// The state after the records, reading each frame's points before (or after) its note events.
fn read(recs: &[Rec], points_first: bool) -> Voices {
    let mut frames: BTreeMap<u64, Vec<Rec>> = BTreeMap::new();
    for r in recs {
        frames.entry(r.frame).or_default().push(*r);
    }
    let mut v = Voices::default();
    for rs in frames.values() {
        let (points, notes): (Vec<Rec>, Vec<Rec>) = rs.iter().partition(|r| r.code == 4);
        let (a, b) = if points_first { (points, notes) } else { (notes, points) };
        for r in a.iter().chain(b.iter()) {
            v.apply(r);
        }
    }
    v
}

/// Both reading orders give `want`.
fn both(recs: &[Rec], want: &Voices, what: &str) {
    for points_first in [true, false] {
        let got = read(recs, points_first);
        assert_eq!((got.held.len(), got.sustained.len()), (want.held.len(), want.sustained.len()), "{what}, points first: {points_first}");
        assert_eq!(got.pedal.values().filter(|d| **d).count(), want.pedal.values().filter(|d| **d).count(), "{what} pedals");
    }
}

/// The frame a note stops sounding in both reading orders (None: still sounding).
fn end_of(recs: &[Rec], key_id: i64) -> [Option<u64>; 2] {
    [true, false].map(|points_first| {
        let mut frames: BTreeMap<u64, Vec<Rec>> = BTreeMap::new();
        for r in recs {
            frames.entry(r.frame).or_default().push(*r);
        }
        let mut v = Voices::default();
        let mut started = false;
        for (f, rs) in frames {
            let (points, notes): (Vec<Rec>, Vec<Rec>) = rs.iter().partition(|r| r.code == 4);
            let (a, b) = if points_first { (points, notes) } else { (notes, points) };
            for r in a.iter().chain(b.iter()) {
                v.apply(r);
            }
            let sounding = v.held.contains(&key_id) || v.sustained.contains(&key_id);
            started |= sounding;
            if started && !sounding {
                return Some(f);
            }
        }
        None
    })
}

const SIZES: [usize; 4] = [1, 7, 64, 512];

#[test]
fn five_press_cycles_sustain_a_note_to_the_third_release_at_every_size_and_through_skipped_calls() {
    let mut script = Vec::new();
    for c in 0..5u64 {
        script.push((c * 20, cc(64, 127)));
        script.push((c * 20 + 10, cc(64, 0)));
    }
    script.push((5, on(60)));
    script.push((45, off(60)));
    script.sort_by_key(|(f, _)| *f);
    for size in SIZES {
        let mut p = synth(size);
        let (recs, refused) = play(&mut p, &script, size, 128);
        assert_eq!(refused, 0);
        let presses = recs.iter().filter(|r| r.code == 4 && r.a == 100 && r.b == 1_000_000).count();
        assert_eq!(presses, 5, "every press reached the plug-in at size {size}");
        let id = recs.iter().find(|r| r.code == 1).unwrap().b;
        assert_eq!(end_of(&recs, id), [Some(50), Some(50)], "sustained to the third release at size {size}");
    }
    // Through three skipped calls: the cycles of the skipped blocks arrive at offset 0, each one.
    let mut p = synth(64);
    let mut base = 0;
    let mut io = vec![vec![0.0f32; 64]; 2];
    for _ in 0..3 {
        for e in [cc(64, 127), cc(64, 0), cc(66, 127), cc(66, 0)] {
            assert!(p.event(0, &e));
        }
        p.process(&mut io, 0);
    }
    p.process(&mut io, 64);
    let recs = log(&mut p, &mut base);
    let edges: Vec<(u32, i64)> = recs.iter().filter(|r| r.code == 4).map(|r| (r.a, r.b)).collect();
    assert_eq!(edges.len(), 12, "every edge of the three skipped cycles: {edges:?}");
    // The fixture lists its points per parameter queue; by frame they are the arrival order.
    let mut by_frame: Vec<(u64, u32, i64)> = recs.iter().filter(|r| r.code == 4).map(|r| (r.frame, r.a, r.b)).collect();
    by_frame.sort_unstable();
    let want: Vec<(u64, u32, i64)> = (0..12u64).map(|f| (f, [100, 100, 200, 200][(f % 4) as usize], [1_000_000, 0][(f % 2) as usize])).collect();
    assert_eq!(by_frame, want, "each edge on its own frame (3b), in arrival order");
    both(&recs, &Voices::default(), "after the cycles");
}

#[test]
fn every_pair_of_controller_borne_voice_events_reaches_its_own_parameter_on_successive_frames() {
    let kinds: [(u8, u8, u32); 7] = [(64, 127, 100), (66, 127, 200), (67, 127, 300), (69, 127, 400), (120, 0, 500), (121, 0, 600), (123, 0, 700)];
    for a in kinds {
        for b in kinds {
            if a.0 == b.0 {
                continue;
            }
            let mut p = synth(64);
            let (recs, refused) =
                play(&mut p, &[(3, ev(2, Message::Control { cc: a.0, value: a.1 })), (3, ev(2, Message::Control { cc: b.0, value: b.1 }))], 64, 64);
            assert_eq!(refused, 0);
            let mut points: Vec<(u64, u32)> = recs.iter().filter(|r| r.code == 4 && r.a >= 100).map(|r| (r.frame, r.a)).collect();
            points.sort_unstable(); // the fixture lists points per parameter queue
            // CC 121 after a press also releases that pedal (an implied release, on its own frame).
            let mapped: Vec<u32> = points.iter().map(|x| x.1).collect();
            let frames: Vec<u64> = points.iter().map(|x| x.0).collect();
            assert_eq!(frames, (3..3 + points.len() as u64).collect::<Vec<_>>(), "{a:?} {b:?}: {points:?}");
            let ia = mapped.iter().position(|m| *m == a.2 + 2).expect("first controller's parameter (channel 2)");
            let ib = mapped.iter().rposition(|m| *m == b.2 + 2).expect("second controller's parameter");
            assert!(ia < ib, "arrival order: {points:?}");
        }
    }
}

#[test]
fn capacity_cases_refuse_nothing_at_every_size() {
    for size in SIZES {
        // 200 sounding notes; 200 offs over frames 0..200, then 200 ons over 200..400.
        let mut p = synth(size);
        let mut script = Vec::new();
        for k in 0..200u16 {
            script.push((0, ev((k % 16) as u8, Message::NoteOn { key: (k / 16) as u8, velocity: 90, id: NoteId::NONE })));
        }
        for k in 0..200u16 {
            script.push((1 + u64::from(k), ev((k % 16) as u8, Message::NoteOff { key: (k / 16) as u8, velocity: 0, id: NoteId::NONE })));
        }
        for k in 0..200u16 {
            script.push((201 + u64::from(k), ev((k % 16) as u8, Message::NoteOn { key: 20 + (k / 16) as u8, velocity: 90, id: NoteId::NONE })));
        }
        let (recs, refused) = play(&mut p, &script, size, 512);
        assert_eq!(refused, 0, "200/200 at size {size}");
        // The native sequences: the 200 first ons, each off at its frame with its on's id and
        // key, then each replacement on at its frame (notes only: nothing is separated).
        let ons: Vec<&Rec> = recs.iter().filter(|r| r.code == 1 && r.frame == 0).collect();
        let offs: Vec<&Rec> = recs.iter().filter(|r| r.code == 2).collect();
        let later: Vec<&Rec> = recs.iter().filter(|r| r.code == 1 && r.frame > 0).collect();
        assert_eq!((ons.len(), offs.len(), later.len()), (200, 200, 200), "size {size}");
        for k in 0..200usize {
            assert_eq!((offs[k].frame, offs[k].a, offs[k].b), (1 + k as u64, ons[k].a, ons[k].b), "off {k} at size {size}");
            assert_eq!((later[k].frame, later[k].a), (201 + k as u64, 20 + (k / 16) as u32), "replacement on {k} at size {size}");
        }
        let v = read(&recs, true);
        assert_eq!(v.sounding(), 200);
        // 256 notes and 64 pedals held, then 96 x CC 121 on channel 0 with presses of its four pedals.
        let mut p = synth(size);
        let mut script = Vec::new();
        for k in 0..256u16 {
            script.push((0, ev((k % 16) as u8, Message::NoteOn { key: (k / 16) as u8, velocity: 90, id: NoteId::NONE })));
        }
        for ch in 0..16u8 {
            for n in [64, 66, 67, 69] {
                script.push((0, ev(ch, Message::Control { cc: n, value: 127 })));
            }
        }
        let mut f = 1u64;
        for _ in 0..96 {
            script.push((f, cc(121, 0)));
            f += 1;
            for n in [64, 66, 67, 69] {
                script.push((f, cc(n, 127)));
                f += 1;
            }
        }
        let (recs, refused) = play(&mut p, &script, size, 1024);
        assert_eq!(refused, 0, "96 x CC 121 at size {size}");
        // Channel 0's pedal and reset points by frame, after its four first presses: per cycle the
        // four implied releases (oldest first), the reset, then the four presses, each on its own
        // frame (3b), in that order.
        let mut ch0: Vec<(u64, u32, i64)> =
            recs.iter().filter(|r| r.code == 4 && [100, 200, 300, 400, 600].contains(&r.a)).map(|r| (r.frame, r.a, r.b)).collect();
        ch0.sort_unstable();
        let cycles: Vec<(u32, i64)> = ch0.iter().skip(4).map(|x| (x.1, x.2)).collect();
        let one = [(100, 0), (200, 0), (300, 0), (400, 0), (600, 0), (100, 1_000_000), (200, 1_000_000), (300, 1_000_000), (400, 1_000_000)];
        assert_eq!(cycles, one.repeat(96), "channel 0's releases, resets and presses at size {size}");
        assert!(ch0.windows(2).all(|w| w[0].0 < w[1].0), "each on its own frame at size {size}");
        let v = read(&recs, true);
        assert!([64, 66, 67, 69].iter().all(|c| v.down(*c)), "channel 0's pedals end pressed at size {size}");
    }
}

#[test]
fn a_separation_at_every_frame_falls_behind_with_bounded_service_through_the_adapter() {
    for total in [1204u64, 4000] {
        let mut script = Vec::new();
        for f in 0..total {
            let key = ((f / 2) % 128) as u8;
            if f % 2 == 0 {
                script.push((f, cc(64, 127)));
                script.push((f, on(key)));
            } else {
                script.push((f, cc(64, 0)));
                script.push((f, off(key)));
            }
        }
        for size in SIZES {
            let mut p = synth(size);
            let (recs, refused) = play(&mut p, &script, size, total + 2600);
            // A refused start's note-off matches nothing and is not delivered; a refused press's
            // release is an ordinary pedal value and is. So at most every other event is delivered.
            assert!(recs.len() + refused <= script.len() && recs.len() + 2 * refused >= script.len(), "delivered {} refused {refused}", recs.len());
            let last = recs.iter().map(|r| r.frame).max().unwrap();
            let served: BTreeSet<u64> = recs.iter().map(|r| r.frame).collect();
            assert!((0..=last).all(|f| served.contains(&f)), "a frame served nothing at size {size}");
            assert!(last - (total - 1) <= 2480, "delay {} at size {size}", last - (total - 1));
            if total == 1204 && size == 1 {
                assert_eq!(refused, 0, "604 entries by frame 1,204 at block size 1");
            }
            if total == 4000 {
                assert!(refused > 0, "a sustained stream refuses starts at size {size}");
            }
            both(&recs, &Voices::default(), &format!("stream {total} at size {size}"));
        }
    }
}

/// Plays one 256-frame block per entry of `blocks`, its events admitted in the order listed (at
/// their offsets in that block): the native records of every block.
fn blocks(p: &mut Box<dyn Plugin>, blocks: &[&[(u32, PluginEvent)]]) -> Vec<Rec> {
    let (mut base, mut recs) = (0u64, Vec::new());
    let mut io = vec![vec![0.0f32; 256]; 2];
    for events in blocks {
        for (offset, e) in *events {
            assert!(p.event(*offset, e), "admitted: {e:?}");
        }
        p.process(&mut io, 256);
        recs.extend(log(p, &mut base));
    }
    assert_eq!(transit_vst3_host::UNTRANSLATED.load(std::sync::atomic::Ordering::Relaxed), 0);
    recs
}

/// One step of a block: an event admitted at its offset, All MIDI Notes Off (the panic), or Stop's
/// share (All MIDI Notes Off, then `reset`).
#[derive(Clone, Copy)]
enum Step {
    At(u32, PluginEvent),
    Panic,
    Stop,
    /// A call the adapter skips (no frames): what is queued moves to offset 0, in arrival order.
    Skip,
}

/// [`blocks`] with panics and Stops between admissions.
fn steps(p: &mut Box<dyn Plugin>, blocks: &[&[Step]]) -> Vec<Rec> {
    let (mut base, mut recs) = (0u64, Vec::new());
    let mut io = vec![vec![0.0f32; 256]; 2];
    for block in blocks {
        for step in *block {
            match *step {
                Step::At(offset, e) => assert!(p.event(offset, &e), "admitted: {e:?}"),
                Step::Panic => p.all_notes_off(),
                Step::Stop => {
                    p.all_notes_off();
                    p.reset();
                }
                Step::Skip => p.process(&mut io, 0),
            }
        }
        p.process(&mut io, 256);
        recs.extend(log(p, &mut base));
    }
    assert_eq!(transit_vst3_host::UNTRANSLATED.load(std::sync::atomic::Ordering::Relaxed), 0);
    recs
}

/// ADR 0059, Decision 4: the panic (and Stop, which does what the panic does before its reset)
/// releases everything owned at its own boundary, so a note-off already queued for a later frame
/// of a note it releases is settled there: delivered at offset 0 of the next call, never at its old
/// frame, where it would end a note admitted after the panic. (Pedal releases are not moved at
/// these boundaries yet: pedal_boundary_parity_e2e.rs pins them to the base.)
#[test]
fn the_panic_and_stop_settle_a_queued_note_off_so_later_playing_is_untouched() {
    let mut fails = Vec::new();
    for (what, boundary) in [("panic", Step::Panic), ("stop", Step::Stop)] {
        // Note A, its off queued at 192, the boundary, note B on the same key at 24, B's off at 556.
        let recs =
            steps(&mut synth(256), &[&[Step::At(0, on(60))], &[Step::At(192, off(60)), boundary, Step::At(24, on(60))], &[Step::At(44, off(60))]]);
        let ons: Vec<i64> = recs.iter().filter(|r| r.code == 1).map(|r| r.b).collect();
        let mut got: Vec<(u64, u32, u32, i64)> = recs.iter().map(|r| (r.frame, r.code, r.a, r.b)).collect();
        got.sort_unstable();
        let (a, b) = (ons.first().copied().unwrap_or(-1), ons.get(1).copied().unwrap_or(-1));
        expect(
            &mut fails,
            got,
            vec![(0, 1, 60, a), (256, 2, 60, a), (280, 1, 60, b), (556, 2, 60, b)],
            &format!("{what}: A's off at offset 0 with its id, nothing at 448"),
        );
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// Note-offs CC 123 moves are delivered at one frame in their arrival order (each keeps its own
/// arrival number), with their ids: offs queued as 64 at 150, 60 at 200, 62 at 100 arrive as 64,
/// 60, 62.
#[test]
fn moved_note_offs_keep_arrival_order() {
    let mut fails = Vec::new();
    // Three notes; their offs queued at 150, 200 and 100 in that arrival order; CC 123 at 0.
    let recs =
        blocks(&mut synth(256), &[&[(0, on(60)), (0, on(62)), (0, on(64))], &[(150, off(64)), (200, off(60)), (100, off(62)), (0, cc(123, 0))]]);
    let ons: Vec<(u32, i64)> = recs.iter().filter(|r| r.code == 1).map(|r| (r.a, r.b)).collect();
    let offs: Vec<(u64, u32, i64)> = recs.iter().filter(|r| r.code == 2).map(|r| (r.frame, r.a, r.b)).collect();
    let id = |k: u32| ons.iter().find(|(key, _)| *key == k).map_or(-1, |(_, id)| *id);
    expect(&mut fails, offs, [64u32, 60, 62].iter().map(|k| (256, *k, id(*k))).collect(), "offs at 256 in arrival order, with their ids");
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// Records a mismatch instead of stopping, so one run shows every case's native record.
fn expect<T: PartialEq + std::fmt::Debug>(fails: &mut Vec<String>, got: T, want: T, what: &str) {
    if got != want {
        fails.push(format!("{what}\n   got: {got:?}\n  want: {want:?}"));
    }
}

/// ADR 0059, Decisions 1 and 3b, for notes with CC 123 and CC 120: note A's off is queued at 192 when the controller at
/// 0 ends A; it reaches the plug-in at the controller's frame with A's note id, and nothing is sent
/// at 192. Note B on the same key starts at 24 and ends at its own off (48, or in the next block).
#[test]
fn all_notes_off_and_all_sound_off_supersede_a_queued_note_off() {
    let mut fails = Vec::new();
    for (n, param) in [(123u8, 700u32), (120, 500)] {
        for held in [false, true] {
            let mut p = synth(256);
            let second: &[(u32, PluginEvent)] =
                if held { &[(192, off(60)), (0, cc(n, 0)), (24, on(60))] } else { &[(192, off(60)), (0, cc(n, 0)), (24, on(60)), (48, off(60))] };
            let third: &[(u32, PluginEvent)] = if held { &[(44, off(60))] } else { &[] };
            let recs = blocks(&mut p, &[&[(0, on(60))], second, third]);
            let ons: Vec<&Rec> = recs.iter().filter(|r| r.code == 1).collect();
            let (a, b) = (ons[0].b, ons[1].b);
            assert_ne!(a, b);
            let mut got: Vec<(u64, u32, u32, i64)> = recs.iter().map(|r| (r.frame, r.code, r.a, r.b)).collect();
            got.sort_unstable();
            let b_off = if held { 556 } else { 304 };
            expect(
                &mut fails,
                got,
                vec![(0, 1, 60, a), (256, 2, 60, a), (257, 4, param, 0), (280, 1, 60, b), (b_off, 2, 60, b)],
                &format!("CC {n}, B held: {held}: A's off at the controller's frame with its id, nothing at 448"),
            );
            expect(&mut fails, end_of(&recs, b), [Some(b_off), Some(b_off)], &format!("CC {n}, B held: {held}: B ends at its own off"));
            both(&recs, &Voices::default(), &format!("CC {n}"));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

#[test]
fn a_call_that_applies_its_first_k_events_and_fails_leaves_nothing_after_stop() {
    for k in 0..=4u32 {
        let mut p = synth(64);
        let mut base = 0;
        let mut io = vec![vec![0.0f32; 64]; 2];
        assert!(p.event(0, &cc(64, 127)));
        assert!(p.event(0, &on(60)));
        p.process(&mut io, 64);
        let mut recs = log(&mut p, &mut base);
        assert!(p.load_state(format!("STOP:{k}").as_bytes()));
        for e in [cc(64, 0), cc(64, 127), off(60), on(62)] {
            assert!(p.event(0, &e));
        }
        p.process(&mut io, 64); // applies its first k records, then fails
        assert_eq!(p.process_errors(), 1, "k = {k}");
        // The fixture reads a call's note events before its parameter points, so the failed call's
        // native order is [off A, on B, pedal up, pedal down] (not the arrival order): k = 1 cuts
        // inside the notes, k = 3 inside the points. Its record channel shows exactly that prefix.
        let failed = log(&mut p, &mut base);
        let id_a = recs.iter().find(|r| r.code == 1 && r.a == 60).unwrap().b;
        let got: Vec<(u32, u32)> = failed.iter().map(|r| (r.code, r.a)).collect();
        let want: Vec<(u32, u32)> = [(2, 60), (1, 62), (4, 100), (4, 100)].into_iter().take(k as usize).collect();
        assert_eq!(got, want, "k = {k}: the applied prefix: {failed:?}");
        let values: Vec<i64> = failed.iter().filter(|r| r.code == 4).map(|r| r.b).collect();
        assert_eq!(values, [0, 1_000_000][..values.len()], "the up, then the down");
        if let Some(r) = failed.iter().find(|r| r.code == 2) {
            assert_eq!(r.b, id_a, "the applied off carries A's note id");
        }
        let id_b = failed.iter().find(|r| r.code == 1).map(|r| r.b);
        recs.extend(failed);
        // Before Stop, the next call already carries the owed releases: the pedal's up (the
        // handed press and the handed release are both owed again) and the notes' offs.
        p.process(&mut io, 64);
        let owed = log(&mut p, &mut base);
        assert!(owed.iter().any(|r| r.code == 4 && r.a == 100 && r.b == 0), "k = {k}: the owed pedal release reached the plug-in: {owed:?}");
        let offs: BTreeSet<u32> = owed.iter().filter(|r| r.code == 2).map(|r| r.a).collect();
        assert_eq!(offs, BTreeSet::from([60, 62]), "k = {k}: the owed note-offs");
        if let Some(b) = id_b {
            assert!(owed.iter().any(|r| r.code == 2 && r.a == 62 && r.b == b), "k = {k}: the recovery releases B's identity");
        }
        recs.extend(owed);
        p.all_notes_off();
        p.reset();
        p.process(&mut io, 64);
        p.process(&mut io, 64);
        recs.extend(log(&mut p, &mut base));
        both(&recs, &Voices::default(), &format!("k = {k}"));
        assert_eq!(transit_vst3_host::UNTRANSLATED.load(std::sync::atomic::Ordering::Relaxed), 0);
    }
}

/// ADR 0059 R1-h, a moved note-off through a skipped call carries as on the base: the moved
/// note-off keeps its place among the events admitted before the boundary (its arrival number),
/// so the skipped call's carry delivers exactly what the base delivers. The scripts: CC 123 with a
/// later note of the key queued before it, and the panic with poly pressure queued after the off.
/// Each case states the base's record (taken at 2e60c3a3 with the same script); records are in the
/// fixture's order within a call (notes, then points).
#[test]
fn a_moved_note_off_through_a_skipped_call_carries_as_on_the_base() {
    let mut fails = Vec::new();
    let pressure = ev(0, Message::PolyPressure { key: 60, value: 64, id: NoteId::NONE });
    let first: &[Step] = &[Step::At(0, on(60))];
    let with_cc: &[Step] = &[Step::At(192, off(60)), Step::At(220, on(60)), Step::At(240, off(60)), Step::At(100, cc(123, 0)), Step::Skip];
    let with_panic: &[Step] = &[Step::At(192, off(60)), Step::At(150, pressure), Step::Panic, Step::Skip];
    for (what, second) in [("CC 123", with_cc), ("the panic", with_panic)] {
        let recs = steps(&mut synth(256), &[first, second]);
        let ids: Vec<i64> = recs.iter().filter(|r| r.code == 1).map(|r| r.b).collect();
        let (a, b) = (ids.first().copied().unwrap_or(-1), ids.get(1).copied().unwrap_or(-1));
        let got: Vec<(u64, u32, u32, i64)> = recs.iter().map(|r| (r.frame, r.code, r.a, r.b)).collect();
        let main: Vec<(u64, u32, u32, i64)> = if what == "CC 123" {
            vec![(0, 1, 60, a), (256, 2, 60, a), (256, 1, 60, b), (256, 2, 60, b), (257, 4, 700, 0)]
        } else {
            vec![(0, 1, 60, a), (256, 2, 60, a), (256, 3, 60, -1)]
        };
        expect(&mut fails, got, main, &format!("{what}: the record equals the base's"));
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// A moved note-off beside an already-queued pedal-up at the panic and Stop (rounds 8 and 10):
/// (i) through a skipped call the carry delivers exactly what the base delivers (A's off at frame
/// 0, the up at 1 by 3b's separation); (ii) with both queued at 192 and no skipped call, both are
/// settled at the boundary in their arrival order (A's off at 0, the up at 1), since the panic and
/// Stop move queued pedal releases as well as note-offs (ADR 0059, Decision 1): the base gives A's
/// off 192 and the up 193. The pedal ends up and the note ends as on the base, and no event of the
/// pair arrives later than on the base. Each case states the base's record (taken at 2e60c3a3 with
/// the same script); records are sorted by frame, code and parameter.
#[test]
fn a_moved_note_off_beside_a_queued_pedal_up_carries_as_on_the_base_and_moves_only_without_a_skipped_call() {
    let mut fails = Vec::new();
    let first: &[Step] = &[Step::At(0, cc(64, 127)), Step::At(0, on(60))];
    for (what, boundary) in [("panic", Step::Panic), ("stop", Step::Stop)] {
        let carried: &[Step] = &[Step::At(100, off(60)), Step::At(192, cc(64, 0)), boundary, Step::Skip];
        let same_frame: &[Step] = &[Step::At(192, off(60)), Step::At(192, cc(64, 0)), boundary];
        for (case, second) in [("(i) through a skipped call", carried), ("(ii) at one frame", same_frame)] {
            let recs = steps(&mut synth(256), &[first, second]);
            let a = recs.iter().find(|r| r.code == 1).map_or(-1, |r| r.b);
            let mut got: Vec<(u64, u32, u32, i64)> = recs.iter().map(|r| (r.frame, r.code, r.a, r.b)).collect();
            got.sort_unstable();
            let start = [(0, 4, 100, 1_000_000), (1, 1, 60, a)];
            let (tail, main_tail) = if case.starts_with("(i)") {
                ([(256, 2, 60, a), (257, 4, 100, 0)], [(256, 2, 60, a), (257, 4, 100, 0)])
            } else {
                ([(256, 2, 60, a), (257, 4, 100, 0)], [(448, 2, 60, a), (449, 4, 100, 0)])
            };
            let want: Vec<(u64, u32, u32, i64)> = start.iter().copied().chain(tail).collect();
            let main: Vec<(u64, u32, u32, i64)> = start.iter().copied().chain(main_tail).collect();
            let what = format!("{what}, {case}");
            let state = |r: &[(u64, u32, u32, i64)]| {
                let recs: Vec<Rec> = r.iter().map(|x| Rec { frame: x.0, code: x.1, a: x.2, b: x.3 }).collect();
                [true, false].map(|first| {
                    let v = read(&recs, first);
                    (v.sounding(), v.down(64))
                })
            };
            expect(&mut fails, state(&got), state(&main), &format!("{what}: the pedal ends up and the note ends, as on the base"));
            for code in [2u32, 4] {
                let at = |r: &[(u64, u32, u32, i64)]| r.iter().filter(|x| x.1 == code && x.0 >= 256).map(|x| x.0).max().unwrap_or(0);
                expect(&mut fails, at(&got) <= at(&main), true, &format!("{what}: event {code} no later than on the base"));
            }
            expect(&mut fails, got, want, &format!("{what}: the record"));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// A moved note-off after controller-borne voice events queued after it, through a skipped call
/// (rounds 9 and 10): (a) three pedal-ups already queued after note A's off; (b) a CC 123 queued
/// after it; (c) an open pedal's release the boundary itself owes. The moved note-off keeps its
/// place among the events admitted before the boundary, so the carry delivers exactly what the base
/// delivers (round 9's differences of 3, 1 and 1 frames are gone). Each case states the base's
/// record (taken at 2e60c3a3 with the same script); records are sorted by frame, code and parameter.
#[test]
fn a_moved_note_off_before_queued_controller_events_through_a_skipped_call_carries_as_on_the_base() {
    let mut fails = Vec::new();
    for (what, boundary) in [("panic", Step::Panic), ("stop", Step::Stop)] {
        let three_first: &[Step] = &[Step::At(0, cc(64, 127)), Step::At(1, cc(66, 127)), Step::At(2, cc(67, 127)), Step::At(3, on(60))];
        let three: &[Step] =
            &[Step::At(100, off(60)), Step::At(150, cc(64, 0)), Step::At(180, cc(66, 0)), Step::At(192, cc(67, 0)), boundary, Step::Skip];
        let cc_first: &[Step] = &[Step::At(0, on(60))];
        let cc_second: &[Step] = &[Step::At(100, off(60)), Step::At(150, cc(123, 0)), boundary, Step::Skip];
        let owed_first: &[Step] = &[Step::At(0, cc(64, 127)), Step::At(1, on(60))];
        let owed_second: &[Step] = &[Step::At(100, off(60)), boundary, Step::Skip];
        let cases: [(&str, &[Step], &[Step]); 3] = [
            ("(a) three queued pedal-ups", three_first, three),
            ("(b) a queued CC 123", cc_first, cc_second),
            ("(c) an owed pedal release", owed_first, owed_second),
        ];
        for (case, first, second) in cases {
            let recs = steps(&mut synth(256), &[first, second]);
            let a = recs.iter().find(|r| r.code == 1).map_or(-1, |r| r.b);
            let mut got: Vec<(u64, u32, u32, i64)> = recs.iter().map(|r| (r.frame, r.code, r.a, r.b)).collect();
            got.sort_unstable();
            let main: Vec<(u64, u32, u32, i64)> = if case.starts_with("(a)") {
                vec![
                    (0, 4, 100, 1_000_000),
                    (1, 4, 200, 1_000_000),
                    (2, 4, 300, 1_000_000),
                    (3, 1, 60, a),
                    (256, 2, 60, a),
                    (257, 4, 100, 0),
                    (258, 4, 200, 0),
                    (259, 4, 300, 0),
                ]
            } else if case.starts_with("(b)") {
                vec![(0, 1, 60, a), (256, 2, 60, a), (257, 4, 700, 0)]
            } else {
                vec![(0, 4, 100, 1_000_000), (1, 1, 60, a), (256, 2, 60, a), (257, 4, 100, 0)]
            };
            expect(&mut fails, got, main, &format!("{what}, {case}: the record equals the base's"));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// ADR 0059 R1-h, a moved note-off keeps its carried order (round 10): sustain down and note A were
/// delivered; A's off at 100, sustain up at 150, a second press at 160 and value 80 at 170 are
/// queued; the panic (or Stop), a skipped call, a normal call. The panic cancels the unhanded
/// second press, and value 80, a value of that cancelled press, is discarded at delivery (ADR 0059,
/// Decision 1, "Pedals"; Stop's reset drops it on both). The moved note-off keeps its place among
/// the events admitted before the boundary, so the carry delivers A's off at 0 and the up at 1.
/// The base, which kept one point per parameter and offset, gave the up and the 80 one point, 80:
/// the pedal stayed down with no reservation and A sustained. Each case states the base's record
/// (taken at 2e60c3a3 with the same script) and what is delivered now.
#[test]
fn a_moved_note_off_keeps_its_carried_order_so_a_later_pedal_value_cannot_sustain_it() {
    let mut fails = Vec::new();
    let first: &[Step] = &[Step::At(0, cc(64, 127)), Step::At(0, on(60))];
    for (what, boundary) in [("panic", Step::Panic), ("stop", Step::Stop)] {
        let second: &[Step] =
            &[Step::At(100, off(60)), Step::At(150, cc(64, 0)), Step::At(160, cc(64, 127)), Step::At(170, cc(64, 80)), boundary, Step::Skip];
        let recs = steps(&mut synth(256), &[first, second]);
        let a = recs.iter().find(|r| r.code == 1).map_or(-1, |r| r.b);
        let mut got: Vec<(u64, u32, u32, i64)> = recs.iter().map(|r| (r.frame, r.code, r.a, r.b)).collect();
        got.sort_unstable();
        let base_last = if what == "panic" { 629_921 } else { 0 };
        let main = [(0, 4, 100, 1_000_000), (1, 1, 60, a), (256, 2, 60, a), (257, 4, 100, base_last)];
        let main: Vec<Rec> = main.iter().map(|x| Rec { frame: x.0, code: x.1, a: x.2, b: x.3 }).collect();
        expect(&mut fails, read(&main, true).down(64), what == "panic", &format!("{what}: the base left the pedal down at the panic"));
        let want = vec![(0, 4, 100, 1_000_000), (1, 1, 60, a), (256, 2, 60, a), (257, 4, 100, 0)];
        let recs: Vec<Rec> = got.iter().map(|x| Rec { frame: x.0, code: x.1, a: x.2, b: x.3 }).collect();
        for first in [true, false] {
            let v = read(&recs, first);
            expect(&mut fails, (v.sounding(), v.down(64)), (0, false), &format!("{what}: A ends and the pedal is up (points first: {first})"));
        }
        expect(&mut fails, got, want, &format!("{what}: the record"));
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// ADR 0059 R1-h, several moved note-offs keep their own arrival numbers (round 11): sustain down
/// and notes 60, 62, 64 (reserved in that order) were delivered; off 62 at 100, off 64 at 150,
/// sustain up at 175 and off 60 at 200 are queued; the panic (or Stop); a skipped call. The moved
/// offs are carried in their arrival order among the events admitted before the boundary, so the
/// plug-in receives exactly the base's record: offs 62 and 64 at frame 0, the up at 1, off 60 at 2.
/// Records are in the fixture's order within a call (the note list, then the parameter list), not
/// sorted. Each case states the base's complete record (taken at 2e60c3a3 with the same script).
#[test]
fn several_moved_note_offs_carry_in_arrival_order_as_on_the_base() {
    let mut fails = Vec::new();
    let first: &[Step] = &[Step::At(0, cc(64, 127)), Step::At(0, on(60)), Step::At(0, on(62)), Step::At(0, on(64))];
    for (what, boundary) in [("panic", Step::Panic), ("stop", Step::Stop)] {
        let three: &[Step] =
            &[Step::At(100, off(62)), Step::At(150, off(64)), Step::At(175, cc(64, 0)), Step::At(200, off(60)), boundary, Step::Skip];
        let recs = steps(&mut synth(256), &[first, three]);
        let got: Vec<(u64, u32, u32, i64)> = recs.iter().map(|r| (r.frame, r.code, r.a, r.b)).collect();
        let main = vec![
            (1, 1, 60, 1),
            (1, 1, 62, 2),
            (1, 1, 64, 3),
            (0, 4, 100, 1_000_000),
            (256, 2, 62, 2),
            (256, 2, 64, 3),
            (258, 2, 60, 1),
            (257, 4, 100, 0),
        ];
        expect(&mut fails, got, main, &format!("{what}: the base's record"));
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// ADR 0059 R1-h, moved note-offs at CC 120 and CC 123 (round 11): (a) a note-on at the
/// controller's frame admitted before it, its off queued for 192: the off moves to the controller's
/// frame after its own start, and 3b puts the controller one frame later (the base delivers the off
/// at 192); (b) two held notes, off 62 queued at 150 and off 60 at 200, then the controller at 0:
/// both move to 0 in their arrival order, off 62 then off 60, and the controller follows at 1 (the
/// base delivers the offs at 150 and 200). Records are in the fixture's order within a call (the
/// note list, then the parameter list), not sorted. Each case states the base's record (taken at
/// 2e60c3a3 with the same script).
#[test]
fn moved_note_offs_at_cc_120_and_123_follow_their_start_and_their_arrival_order() {
    let mut fails = Vec::new();
    for (n, param) in [(120u8, 500u32), (123, 700)] {
        let start: &[Step] = &[Step::At(100, on(60)), Step::At(192, off(60)), Step::At(100, cc(n, 0))];
        let got: Vec<(u64, u32, u32, i64)> = steps(&mut synth(256), &[start]).iter().map(|r| (r.frame, r.code, r.a, r.b)).collect();
        let _main = [(100, 1, 60, 0), (192, 2, 60, 0), (101, 4, param, 0)];
        expect(&mut fails, got, vec![(100, 1, 60, 0), (100, 2, 60, 0), (101, 4, param, 0)], &format!("CC {n}: a start at the controller's frame"));
        let held: &[Step] = &[Step::At(0, on(60)), Step::At(0, on(62))];
        let offs: &[Step] = &[Step::At(150, off(62)), Step::At(200, off(60)), Step::At(0, cc(n, 0))];
        let got: Vec<(u64, u32, u32, i64)> = steps(&mut synth(256), &[held, offs]).iter().map(|r| (r.frame, r.code, r.a, r.b)).collect();
        let _main = [(0, 1, 60, 0), (0, 1, 62, 1), (406, 2, 62, 1), (456, 2, 60, 0), (256, 4, param, 0)];
        expect(
            &mut fails,
            got,
            vec![(0, 1, 60, 0), (0, 1, 62, 1), (256, 2, 62, 1), (256, 2, 60, 0), (257, 4, param, 0)],
            &format!("CC {n}: offs in arrival order"),
        );
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}
