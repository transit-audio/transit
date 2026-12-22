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

/// Every placement case's lead-in: Record is sent this long after the streams open (enough input
/// history for the observed decision's second before the start, and a settled output fit).
pub(super) const LEAD: u64 = 400 * MS;
/// How long a case runs after Record when its placement commits promptly: past the commit and a
/// check.
pub(super) const SETTLE: u64 = 300 * MS;
/// How long a case runs after Record when it shows the one-second wait or placement deadline.
pub(super) const DEADLINE: u64 = 1_150 * MS;

/// The index of `g`'s first callback delivered at or after host time `t`.
pub(super) fn callback_at(g: &Gen, t: u64) -> u64 {
    (0..).find(|&k| g.callback(k).0 >= t).unwrap_or(0)
}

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
    /// The input stream stops delivering here (a stream that closes), if before the end.
    pub input_until: Option<u64>,
    /// The output stream stops delivering here, if before the end.
    pub output_until: Option<u64>,
}

impl Placement {
    pub(super) fn new(name: &'static str, note: &str) -> Self {
        let mut o = Gen::new("o", OUTPUT, Direction::Output, 48_000, 1_024, 0);
        o.domain = 1;
        let i = Gen::new("i", INPUT, Direction::Input, 48_000, 1_024, 0);
        let mut s = Script::new(name, note);
        s.note("o: the DAW's output, 48 kHz 1024-frame callbacks, presentation 2 ms after the callback; worker every 20 ms");
        s.note("i: the recorded input, 48 kHz 1024-frame callbacks, capture of a block's first frame stamped; worker every 10 ms");
        Self {
            s,
            o,
            i,
            record: OPENED + LEAD,
            from: "48000",
            until: OPENED + LEAD + SETTLE,
            input_ticks: Vec::new(),
            output_tick: 4 * TICK,
            duplex: false,
            shared: false,
            read_progress: false,
            press: None,
            input_until: None,
            output_until: None,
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
        self.o.callbacks = count(&self.o, self.output_until.unwrap_or(self.until));
        self.i.callbacks = count(&self.i, self.input_until.unwrap_or(self.until));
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
        s.worker("o", self.o.start + self.output_tick, self.output_until.unwrap_or(self.until), self.output_tick);
        if self.input_ticks.is_empty() {
            self.input_ticks.push((self.i.start + 2 * TICK, self.input_until.unwrap_or(self.until)));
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

/// The estimated path: 256-frame input blocks, one capture stamp 2.05 ms late 300 ms before the
/// start: the second before the start spans more than 2 ms, so the start is Estimated on the
/// observed level, never Exact.
#[test]
fn replay871_estimated_on_a_displaced_capture() {
    let mut p =
        Placement::new("replay871_estimated_on_a_displaced_capture", "input 256-frame blocks, one capture stamp 2.05 ms late 300 ms before Record");
    p.i.frames = 256;
    let k = callback_at(&p.i, p.record - 300 * MS);
    p.i.mods = vec![(k, Mod::Frame(2_050_000))];
    witness(&p.build(false, "", |_| {}));
}

/// No validated output clock and a separate input: the start waits a second of output frames, then
/// fails; the placement is never made.
#[test]
fn replay871_no_output_map_waits_then_fails() {
    let mut p = Placement::new("replay871_no_output_map_waits_then_fails", "every output stamp Invalid; a separate input");
    p.o.quality = Quality::Invalid;
    p.until = p.record + DEADLINE;
    witness(&p.build(false, "", |_| {}));
}

/// Record while the output clock warms up (40 ms after its first callback): the start waits and
/// latches on the first render with a map.
#[test]
fn replay871_record_while_warming_up() {
    let mut p = Placement::new("replay871_record_while_warming_up", "the output opens 400 ms after the input; Record 40 ms after the output opens");
    p.o.start = OPENED + LEAD;
    p.record = p.o.start + 40 * MS;
    p.until = p.record + 150 * MS + SETTLE;
    witness(&p.build(false, "", |_| {}));
}

/// No validated output clock on an eligible duplex device: the latch carries the input ordinal
/// (host time zero, approximate) and the placement falls back to it after the history check. Its
/// geometry is synthetic: the two streams keep separate cadences (each 1024 frames, not aligned), not
/// the one shared callback of a real duplex driver (the `replay871_duplex_*` cases model that).
#[test]
fn replay871_no_output_map_duplex_ordinal_fallback() {
    let mut p =
        Placement::new("replay871_no_output_map_duplex_ordinal_fallback", "every output stamp Invalid; the input publishes its duplex position");
    p.s.note("synthetic duplex geometry: separate, unaligned cadences, not one shared driver callback");
    p.o.quality = Quality::Invalid;
    p.duplex = true;
    witness(&p.build(false, "", |_| {}));
}

/// The output map expires around the latch: output observations from 120 ms before Record to
/// 140 ms after it are lost before publication (renders continue), so the start waits until a map
/// is valid again.
#[test]
fn replay871_output_map_expired_at_the_latch() {
    let mut p = Placement::new(
        "replay871_output_map_expired_at_the_latch",
        "Record at 1.1 s; output observations lost from callback 46 (0.98 s) to 58 (1.24 s)",
    );
    // This case keeps its original 1.1 s lead-in: the latch's host time it gives is the one a
    // truncating conversion moves by 1 ns (a frozen take-level detection).
    p.record = OPENED + 1_100 * MS;
    p.o.mods = (46..59).map(|k| (k, Mod::Lost)).collect();
    p.until = p.record + 800 * MS;
    witness(&p.build(false, "", |_| {}));
}

/// A refit after the take was committed: both clocks step by 5 ms (undeclared) once the placement
/// has committed; the take checked before and after is the same.
#[test]
fn replay871_refit_after_commit() {
    let mut p =
        Placement::new("replay871_refit_after_commit", "the take checked 350 ms after Record; both clocks step +5 ms at 400 ms; checked again");
    let step = p.record + 400 * MS;
    p.until = step + 300 * MS;
    p.o.mods = vec![(callback_at(&p.o, step), Mod::Step(5_000_000))];
    p.i.mods = vec![(callback_at(&p.i, step), Mod::Step(5_000_000))];
    let check = p.record + 350 * MS;
    let script = p.build(false, "", |s| s.at(check, DAW, "daw.check".to_string()));
    witness(&script);
    // The committed take, checked before the refits and at the end, did not move.
    let expected = read_fixture("replay871_refit_after_commit.expected");
    let takes: Vec<&str> = expected.lines().filter(|l| l.contains(" daw.take ")).map(|l| l.split_once(' ').unwrap().1).collect();
    assert_eq!(takes.len(), 2);
    assert!(takes[0].contains("input=frame="), "the take was placed before the refits: {}", takes[0]);
    assert!(first_difference(takes[0], takes[1]).is_none(), "the committed take moved:\n{}\n{}", takes[0], takes[1]);
}

/// A punch in on the fly: playing from 0, the press 10 ms before Record (punch), applied at the next
/// render. The press's output frame (by the output clock) and input frame (on the latch's line).
#[test]
fn replay871_punch_in_on_the_fly() {
    let mut p = Placement::new("replay871_punch_in_on_the_fly", "Play from 0 at 200 ms; the press at 1.2 s; punch Record at 1.21 s");
    // This case keeps its original lead-in: the latch's host time it gives is the one a truncating
    // conversion moves by 1 ns (a frozen take-level detection).
    p.record = OPENED + 1_210 * MS;
    p.until = p.record + SETTLE;
    p.from = "punch";
    p.press = Some(p.record - 10 * MS);
    witness(&p.build(false, "", |s| s.at(OPENED + 200 * MS, DAW, "daw.play from=0".to_string())));
}

/// A cycle pass: Record from 96000 with a loop 96000..120000 (half a second): the latch is the
/// loop start, the pass wraps during the run.
#[test]
fn replay871_cycle_pass() {
    let mut p = Placement::new("replay871_cycle_pass", "Record from 96000, loop 96000..120000, run past the first wrap");
    p.from = "96000 loop=96000..120000";
    p.until = p.record + 600 * MS;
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
/// before the start: the fit invalidates on each; the placement history reads the declaration (a
/// new history scope) and an undeclared invalid stamp differently.
fn invalid_input(name: &'static str, zero: bool, disc: bool) {
    let what = if zero { "an all-zero (missing) stamp" } else { "an Invalid stamp keeping its times" };
    let flag = if disc { "with" } else { "without" };
    let mut p = Placement::new(name, &format!("one input callback 300 ms before Record: {what}, {flag} the discontinuity declaration"));
    let k = callback_at(&p.i, p.record - 300 * MS);
    p.i.mods = vec![(k, Mod::Invalid { zero, disc })];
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

/// A delayed drain at the latch: the input worker does not step from 100 ms before Record to
/// 500 ms after it, so the start's first service, its pin and its drain come late together.
#[test]
fn replay871_delayed_input_drain_at_the_latch() {
    let mut p =
        Placement::new("replay871_delayed_input_drain_at_the_latch", "the input worker does not step from 100 ms before Record to 500 ms after it");
    let resume = p.record + 500 * MS;
    p.until = resume + SETTLE;
    p.input_ticks = vec![(OPENED + 2 * TICK, p.record - 100 * MS), (resume, p.until)];
    witness(&p.build(false, "", |_| {}));
}

/// Input queue overflow at the latch: the input worker stalls 1.6 s (from 300 ms before Record), so
/// the 128-entry lane (1.37 s of 512-frame blocks) overflows and observations around the start are
/// dropped.
#[test]
fn replay871_input_lane_overflow_at_the_latch() {
    let mut p =
        Placement::new("replay871_input_lane_overflow_at_the_latch", "the input worker stalls 1.6 s from 300 ms before Record: its lane overflows");
    // 512-frame input blocks, so 128 entries fill in 1.37 s.
    p.i.frames = 512;
    p.s.note("i here in 512-frame callbacks");
    let (stall, resume) = (p.record - 300 * MS, p.record + 1_300 * MS);
    p.until = resume + SETTLE;
    p.input_ticks = vec![(OPENED + 2 * TICK, stall), (resume, p.until)];
    witness(&p.build(false, "", |_| {}));
}
