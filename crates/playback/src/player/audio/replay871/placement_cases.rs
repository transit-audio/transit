//! The placement witnesses: an output stream rendered by the DAW's own transport and an input
//! stream recorded from, both through their clock workers. Each freezes, beside every fit and read
//! of both streams: the latch (status, host time `T`, output frame, session position, the fallback
//! basis), the wait or failure branch, the placement's deadline, the placement and the evidence it
//! chose, the published input frame, the stored quality (exact or approximate), the heard delay
//! published with the start (the reference shift of a heard take), the press of a punch, and the
//! take as checked at the end and after later refits (a committed take never moves).
//!
//! Each case's workers step on fixed periods (input every 10 ms, output every 20 ms): any step
//! schedule is one the worker can run; the frozen outputs hold for this one.
use super::synth::{DAW, Gen, MS, Mod, OPENED, Script, TICK};
use super::{first_difference, read_fixture, witness};
use crate::device_clock::{Direction, Quality};

pub(super) const OUTPUT: u64 = 51;
pub(super) const INPUT: u64 = 52;

/// A case's streams and schedule.
pub(super) struct Placement {
    pub s: Script,
    pub o: Gen,
    pub i: Gen,
    /// When Record is sent (applied at the next render), and the session sample it starts from.
    pub record: u64,
    pub from: &'static str,
    /// The end of the run.
    pub until: u64,
    pub input_ticks: Vec<(u64, u64)>,
    /// The output's worker period.
    pub output_tick: u64,
    pub duplex: bool,
    /// The input's callbacks run before the output's at one host time (one duplex callback).
    pub shared: bool,
    /// The monitor reader publishes the input frame it reads next at each input callback: the
    /// first frame of the block just captured (a paired duplex reader keeps no backlog).
    pub read_progress: bool,
    /// The press host time a punch's take is armed with.
    pub press: Option<u64>,
}

impl Placement {
    pub(super) fn new(name: &'static str, note: &str) -> Self {
        let mut o = Gen::new("o", OUTPUT, Direction::Output, 48_000, 1_024, 0);
        o.domain = 1;
        let i = Gen::new("i", INPUT, Direction::Input, 48_000, 512, 0);
        let mut s = Script::new(name, note);
        s.note("o: the DAW's output, 48 kHz 1024-frame callbacks, presentation 2 ms after the callback; worker every 20 ms");
        s.note("i: the recorded input, 48 kHz 512-frame callbacks, capture of a block's first frame stamped; worker every 10 ms");
        Self {
            s,
            o,
            i,
            record: OPENED + 1_100 * MS,
            from: "48000",
            until: OPENED + 2_600 * MS,
            input_ticks: Vec::new(),
            output_tick: 4 * TICK,
            duplex: false,
            shared: false,
            read_progress: false,
            press: None,
        }
    }
    /// A case without the default stream notes (the caller writes its own).
    pub(super) fn bare(name: &'static str, note: &str) -> Self {
        let mut p = Self::new(name, note);
        p.s = Script::new(name, note);
        p
    }
    /// Build: callbacks to the end, workers, arm, Record, checks.
    pub(super) fn build(mut self, heard: bool, session: &str, extra: impl FnOnce(&mut Script)) -> Script {
        let s = &mut self.s;
        s.daw("o", "i", heard, session);
        let count = |g: &Gen, until: u64| (0..).take_while(|&k| g.callback(k).0 <= until).count() as u64;
        self.o.callbacks = count(&self.o, self.until);
        self.i.callbacks = count(&self.i, self.until);
        let times = if self.shared {
            // One duplex callback: the capture block is delivered, then the render block asked for.
            let times = s.stream(self.i.clone(), self.i.start);
            s.stream(self.o.clone(), self.o.start);
            times
        } else {
            s.stream(self.o.clone(), self.o.start);
            s.stream(self.i.clone(), self.i.start)
        };
        // An eligible duplex input publishes its position at each callback, and with a monitor
        // reader, the frame it reads next. Inserted right after each input callback.
        let block = u64::from(self.i.frames);
        for (k, t) in times.iter().enumerate() {
            if self.duplex {
                s.after(*t, "obs i ", format!("daw.input-progress next={} block={block}", (k as u64 + 1) * block));
            }
            if self.read_progress {
                s.after(*t, "daw.input-progress ", format!("daw.read-progress frame={}", k as u64 * block));
            }
        }
        s.worker("o", self.o.start + self.output_tick, self.until, self.output_tick);
        if self.input_ticks.is_empty() {
            self.input_ticks.push((self.i.start + 2 * TICK, self.until));
        }
        for (from, to) in &self.input_ticks {
            s.worker("i", *from, *to, 2 * TICK);
        }
        let press = self.press.map_or(String::new(), |p| format!(" press={p}"));
        s.at(OPENED + 50 * MS, DAW, format!("daw.arm i{press}"));
        s.at(self.record, DAW, format!("daw.record from={}", self.from));
        extra(s);
        s.at(self.until, DAW, "daw.check".to_string());
        self.s
    }
}

/// A heard take on a validated output clock (no test covered the mapped path for a heard take):
/// the plan's compensation is 960 samples (a latent insert), the heard record is printed at every
/// render, and the heard delay `D_L` is published with the start.
#[test]
fn replay871_heard_take_on_valid_stamps() {
    let p = Placement::new("replay871_heard_take_on_valid_stamps", "a heard take: valid output and input stamps, a 960-sample plan delay");
    witness(&p.build(true, "session.latent=1", |_| {}));
}

/// The measured path: input stamps Measured with a 100 us bound; the observed decision's quality.
#[test]
fn replay871_measured_input_placement() {
    let mut p = Placement::new("replay871_measured_input_placement", "input stamps Measured with a 100 us offset uncertainty");
    p.i.quality = Quality::Measured;
    p.i.unc = Some(100_000);
    witness(&p.build(false, "", |_| {}));
}

/// The estimated path: 256-frame input blocks, one capture stamp 2.05 ms late about half a second
/// before the start: the second before the start spans more than 2 ms, so the start is Estimated on
/// the observed level, never Exact.
#[test]
fn replay871_estimated_on_a_displaced_capture() {
    let mut p = Placement::new("replay871_estimated_on_a_displaced_capture", "input 256-frame blocks, callback 100's capture stamp 2.05 ms late");
    p.i.frames = 256;
    p.record = OPENED + 1_000 * MS;
    p.i.mods = vec![(100, Mod::Frame(2_050_000))];
    witness(&p.build(false, "", |_| {}));
}

/// No validated output clock and a separate input: the start waits a second of output frames, then
/// fails; the placement is never made.
#[test]
fn replay871_no_output_map_waits_then_fails() {
    let mut p = Placement::new("replay871_no_output_map_waits_then_fails", "every output stamp Invalid; a separate input");
    p.o.quality = Quality::Invalid;
    witness(&p.build(false, "", |_| {}));
}

/// Record while the output clock warms up (40 ms after its first callback): the start waits and
/// latches on the first render with a map.
#[test]
fn replay871_record_while_warming_up() {
    let mut p = Placement::new("replay871_record_while_warming_up", "the output opens 1.5 s after the input; Record 40 ms after the output opens");
    p.o.start = OPENED + 1_500 * MS;
    p.record = p.o.start + 40 * MS;
    p.until = p.o.start + 1_600 * MS;
    witness(&p.build(false, "", |_| {}));
}

/// No validated output clock on an eligible duplex device: the latch carries the input ordinal
/// (host time zero, approximate) and the placement falls back to it after the history check. Its
/// geometry is synthetic: the two streams keep separate 1024- and 512-frame cadences, not the one
/// shared callback of a real duplex driver (the `replay871_duplex_*` cases model that).
#[test]
fn replay871_no_output_map_duplex_ordinal_fallback() {
    let mut p =
        Placement::new("replay871_no_output_map_duplex_ordinal_fallback", "every output stamp Invalid; the input publishes its duplex position");
    p.s.note("synthetic duplex geometry: separate 1024- and 512-frame cadences, not one shared driver callback");
    p.o.quality = Quality::Invalid;
    p.duplex = true;
    witness(&p.build(false, "", |_| {}));
}

/// The output map expires around the latch: output observations from 1.0 s to 1.25 s are lost
/// before publication (renders continue), so the start waits until a map is valid again.
#[test]
fn replay871_output_map_expired_at_the_latch() {
    let mut p = Placement::new("replay871_output_map_expired_at_the_latch", "output observations lost from 1.0 s to 1.25 s");
    p.o.mods = (46..59).map(|k| (k, Mod::Lost)).collect();
    p.until = OPENED + 2_700 * MS;
    witness(&p.build(false, "", |_| {}));
}

/// A refit after the take was committed: both clocks step by 5 ms (undeclared) once the placement
/// has committed; the take checked before and after is the same.
#[test]
fn replay871_refit_after_commit() {
    let mut p = Placement::new("replay871_refit_after_commit", "both clocks step +5 ms at 2.65 s, after the placement committed at about 2.2 s");
    p.until = OPENED + 3_200 * MS;
    p.o.mods = vec![(124, Mod::Step(5_000_000))];
    p.i.mods = vec![(248, Mod::Step(5_000_000))];
    let script = p.build(false, "", |s| s.at(OPENED + 2_600 * MS, DAW, "daw.check".to_string()));
    witness(&script);
    // The committed take, checked before the refits and at the end, did not move.
    let expected = read_fixture("replay871_refit_after_commit.expected");
    let takes: Vec<&str> = expected.lines().filter(|l| l.contains(" daw.take ")).map(|l| l.split_once(' ').unwrap().1).collect();
    assert_eq!(takes.len(), 2);
    assert!(takes[0].contains("input=frame="), "the take was placed before the refits: {}", takes[0]);
    assert!(first_difference(takes[0], takes[1]).is_none(), "the committed take moved:\n{}\n{}", takes[0], takes[1]);
}

/// A punch in on the fly: playing from 0, the press at 1.2 s, Record (punch) applied at the next
/// render. The press's output frame (by the output clock) and input frame (on the latch's line).
#[test]
fn replay871_punch_in_on_the_fly() {
    let mut p = Placement::new("replay871_punch_in_on_the_fly", "Play from 0 at 200 ms; press at 1.2 s; punch Record at 1.21 s");
    p.record = OPENED + 1_210 * MS;
    p.from = "punch";
    p.press = Some(OPENED + 1_200 * MS);
    witness(&p.build(false, "", |s| s.at(OPENED + 200 * MS, DAW, "daw.play from=0".to_string())));
}

/// A cycle pass: Record from 96000 with a loop 96000..120000 (half a second): the latch is the
/// loop start, the pass wraps during the run.
#[test]
fn replay871_cycle_pass() {
    let mut p = Placement::new("replay871_cycle_pass", "Record from 96000, loop 96000..120000");
    p.from = "96000 loop=96000..120000";
    witness(&p.build(false, "", |_| {}));
}

/// Separately drifting clocks through placement: input +100 ppm, output -50 ppm.
#[test]
fn replay871_drifting_clocks_placement() {
    let mut p = Placement::new("replay871_drifting_clocks_placement", "input at +100 ppm, output at -50 ppm against host time");
    p.i.ppm = 100;
    p.o.ppm = -50;
    witness(&p.build(false, "", |_| {}));
}

/// Missing and invalid input stamps, each with and without the discontinuity declaration, 300 ms
/// before the start (input callback 75): the fit invalidates on each; the placement history reads
/// the declaration (a new history scope) and an undeclared invalid stamp differently.
fn invalid_input(name: &'static str, zero: bool, disc: bool) {
    let what = if zero { "an all-zero (missing) stamp" } else { "an Invalid stamp keeping its times" };
    let flag = if disc { "with" } else { "without" };
    let mut p = Placement::new(name, &format!("input callback 75: {what}, {flag} the discontinuity declaration"));
    p.i.mods = vec![(75, Mod::Invalid { zero, disc })];
    witness(&p.build(false, "", |_| {}));
}

#[test]
fn replay871_missing_input_stamp_without_declaration() {
    invalid_input("replay871_missing_input_stamp_without_declaration", true, false);
}

#[test]
fn replay871_missing_input_stamp_with_declaration() {
    invalid_input("replay871_missing_input_stamp_with_declaration", true, true);
}

#[test]
fn replay871_invalid_input_stamp_without_declaration() {
    invalid_input("replay871_invalid_input_stamp_without_declaration", false, false);
}

#[test]
fn replay871_invalid_input_stamp_with_declaration() {
    invalid_input("replay871_invalid_input_stamp_with_declaration", false, true);
}

/// A delayed drain at the latch: the input worker does not step from 1.0 s to 1.6 s, so the start's
/// first service, its pin and its drain come late together.
#[test]
fn replay871_delayed_input_drain_at_the_latch() {
    let mut p = Placement::new("replay871_delayed_input_drain_at_the_latch", "the input worker does not step from 1.0 s to 1.6 s");
    p.input_ticks = vec![(OPENED + 2 * TICK, OPENED + 1_000 * MS), (OPENED + 1_600 * MS, p.until)];
    witness(&p.build(false, "", |_| {}));
}

/// Input queue overflow at the latch: the input worker stalls 1.6 s (from 0.8 s), so the 128-entry
/// lane overflows and observations around the start are dropped.
#[test]
fn replay871_input_lane_overflow_at_the_latch() {
    let mut p = Placement::new("replay871_input_lane_overflow_at_the_latch", "the input worker stalls from 0.8 s to 2.4 s: its lane overflows");
    p.until = OPENED + 3_000 * MS;
    p.input_ticks = vec![(OPENED + 2 * TICK, OPENED + 800 * MS), (OPENED + 2_400 * MS, p.until)];
    witness(&p.build(false, "", |_| {}));
}
