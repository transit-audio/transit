//! The deterministic generator of the #871 traces: synthetic device streams (integer arithmetic
//! only, no randomness, nothing captured from a machine) and the timed script of worker steps,
//! reads, conversion queries and DAW actions around them. The generated list is ordered once, here,
//! by (host time, event class, insertion order); the committed trace is that order, and no
//! consumer reorders it.
use super::{FORMAT, SOURCE};
use crate::device_clock::service::replay871::{direction, quality};
use crate::device_clock::{Direction, Quality, Stamp};

/// The compatibility profile the expectations are frozen under (checked against the code's own
/// constants by `replay871_profile_header_matches_the_code`).
pub(super) const PROFILE: &str = concat!(
    "horizon_ns=100000000 fit_points=64 fit_spacing_ns=4000000 min_fit_span_ns=100000000 ",
    "step_recovery_points=4 rate_gate=0.995..1.005 host_slope_gate=0.995..1.005 max_residual_ns=2000000 ",
    "max_estimate_backstep_ns=2000000 lane=128 drain=128"
);

/// Event classes at one host time, in the order they run.
pub(super) const OPEN: u8 = 0;
pub(super) const CALLBACK: u8 = 1;
pub(super) const STEP: u8 = 2;
pub(super) const READ: u8 = 3;
pub(super) const DAW: u8 = 4;

/// The worker's park period.
pub(super) const TICK: u64 = 5_000_000;
pub(super) const MS: u64 = 1_000_000;
/// Host time of frame 0 unless a stream opens elsewhere.
pub(super) const OPENED: u64 = 1_000_000_000;

/// A per-callback change to a stream's stamps (by callback index).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mod {
    /// From this callback on, every stamp (host, backend callback, backend frame) is `ns` later: a
    /// stepped clock, nothing declared.
    Step(i64),
    /// From this callback on, both backend stamps (callback and frame time) are `ns` later while
    /// host time runs on: a backend clock that jumps.
    Backend(i64),
    /// This callback's capture/presentation stamp (backend frame time) alone is `ns` off.
    Frame(i64),
    /// This callback's host stamp alone is `ns` late (a late dispatch).
    Host(i64),
    /// This callback's stamp is Invalid: `zero` all-zero times (`Stamp::INVALID`: a missing stamp),
    /// otherwise its times kept; `disc` the backend's discontinuity declaration.
    Invalid { zero: bool, disc: bool },
    /// This callback's observation is lost before publication (the ordinal advances).
    Lost,
    /// From this callback on, the quality and offset uncertainty are these.
    Quality(Quality, Option<u64>),
}

/// A synthetic stream: frame `f`'s device time is `start + f / rate` scaled by `1 + ppm / 10^6`
/// (floored to the ns); an input callback arrives `wake` after its block's last frame and stamps its
/// first frame's capture as its backend frame time; an output callback arrives `wake` after its
/// first frame's device time and stamps that frame's presentation `delay` later. Backend times are
/// host times (one shared origin) unless a [`Mod`] moves them.
#[derive(Clone, Debug)]
pub(super) struct Gen {
    pub name: &'static str,
    pub generation: u64,
    pub domain: u64,
    pub direction: Direction,
    pub rate: u32,
    pub frames: u32,
    pub start: u64,
    pub wake: u64,
    pub delay: i64,
    pub ppm: i64,
    pub quality: Quality,
    pub unc: Option<u64>,
    pub callbacks: u64,
    pub lane: usize,
    pub mods: Vec<(u64, Mod)>,
    /// An output callback arrives `wake` after its block's LAST frame's device time instead of its
    /// first (a duplex driver's one callback: the capture block just ended, the render block next).
    pub after_block: bool,
}

impl Gen {
    pub(super) fn new(name: &'static str, generation: u64, direction: Direction, rate: u32, frames: u32, callbacks: u64) -> Self {
        Self {
            name,
            generation,
            domain: generation,
            direction,
            rate,
            frames,
            start: OPENED,
            wake: 500_000,
            delay: match direction {
                Direction::Input => 0,
                Direction::Output => 2_000_000,
            },
            ppm: 0,
            quality: Quality::BackendEstimate,
            unc: None,
            callbacks,
            lane: crate::device_clock::OBSERVATIONS,
            mods: Vec::new(),
            after_block: false,
        }
    }
    /// Device time of frame `frame`.
    pub(super) fn device(&self, frame: u64) -> u64 {
        let ns = i128::from(frame) * 1_000_000_000 * (1_000_000 + i128::from(self.ppm)) / (i128::from(self.rate) * 1_000_000);
        self.start + u64::try_from(ns).unwrap()
    }
    fn backend_stepped(&self, k: u64) -> i64 {
        self.mods.iter().filter(|(at, _)| *at <= k).map(|(_, m)| if let Mod::Backend(ns) = m { *ns } else { 0 }).sum()
    }
    fn stepped(&self, k: u64) -> i64 {
        self.mods.iter().filter(|(at, _)| *at <= k).map(|(_, m)| if let Mod::Step(ns) = m { *ns } else { 0 }).sum()
    }
    fn one(&self, k: u64, f: impl Fn(&Mod) -> Option<i64>) -> i64 {
        self.mods.iter().filter(|(at, _)| *at == k).filter_map(|(_, m)| f(m)).sum()
    }
    /// Callback `k`'s delivery host time and stamp, and whether it is lost.
    pub(super) fn callback(&self, k: u64) -> (u64, Stamp, bool) {
        let first = k * u64::from(self.frames);
        let step = self.stepped(k);
        let at = |ns: u64, by: i64| u64::try_from(i128::from(ns) + i128::from(by)).unwrap();
        let (arrival, frame_time) = match self.direction {
            Direction::Input => (self.device(first + u64::from(self.frames)) + self.wake, at(self.device(first), step)),
            Direction::Output => {
                let arrival = self.device(first + if self.after_block { u64::from(self.frames) } else { 0 }) + self.wake;
                (arrival, at(arrival, step + self.delay))
            }
        };
        let callback = at(arrival, step);
        let host = at(callback, self.one(k, |m| if let Mod::Host(ns) = m { Some(*ns) } else { None }));
        let frame_time = at(frame_time, self.one(k, |m| if let Mod::Frame(ns) = m { Some(*ns) } else { None }));
        let (quality, unc) = self
            .mods
            .iter()
            .rfind(|(at, m)| *at <= k && matches!(m, Mod::Quality(..)))
            .map_or((self.quality, self.unc), |(_, m)| if let Mod::Quality(q, u) = m { (*q, *u) } else { (self.quality, self.unc) });
        let mut stamp = Stamp {
            host_callback_ns: host,
            backend_callback_ns: i64::try_from(callback).unwrap() + self.backend_stepped(k),
            backend_frame_ns: i64::try_from(frame_time).unwrap() + self.backend_stepped(k),
            quality,
            offset_uncertainty_ns: unc,
            discontinuity: false,
        };
        let lost = self.mods.iter().any(|(at, m)| *at == k && *m == Mod::Lost);
        if let Some((_, Mod::Invalid { zero, disc })) = self.mods.iter().find(|(at, m)| *at == k && matches!(m, Mod::Invalid { .. })) {
            stamp.quality = Quality::Invalid;
            stamp.discontinuity = *disc;
            stamp.offset_uncertainty_ns = None;
            if *zero {
                (stamp.host_callback_ns, stamp.backend_callback_ns, stamp.backend_frame_ns) = (0, 0, 0);
            }
        }
        (host, stamp, lost)
    }
}

/// A trace being built: its header and timed events.
pub(super) struct Script {
    pub name: &'static str,
    notes: Vec<String>,
    streams: Vec<Gen>,
    daw: Option<String>,
    items: Vec<(u64, u8, String)>,
}

impl Script {
    pub(super) fn new(name: &'static str, note: &str) -> Self {
        Self { name, notes: vec![note.to_string()], streams: Vec::new(), daw: None, items: Vec::new() }
    }
    pub(super) fn note(&mut self, note: &str) {
        self.notes.push(note.to_string());
    }
    /// The DAW's transport renders output stream `output` (every callback of it is followed by a
    /// render of its frames); `input` is the stream a take is recorded from (`none`: no input).
    pub(super) fn daw(&mut self, output: &str, input: &str, heard: bool, session: &str) {
        let heard = if heard { " heard=1" } else { "" };
        let session = if session.is_empty() { String::new() } else { format!(" {session}") };
        self.daw = Some(format!("daw output={output} input={input}{heard}{session}"));
    }
    pub(super) fn at(&mut self, time: u64, class: u8, event: String) {
        self.items.push((time, class, event));
    }
    /// Insert `event` right after the last item at `time` whose text starts with `prefix` (its
    /// class), so it runs before anything later at that time.
    pub(super) fn after(&mut self, time: u64, prefix: &str, event: String) {
        let at = self.items.iter().rposition(|(t, _, e)| *t == time && e.starts_with(prefix)).expect("an item to follow");
        let class = self.items[at].1;
        self.items.insert(at + 1, (time, class, event));
    }
    /// Declare `g`, open it at `open` and deliver its callbacks (a DAW output stream's each followed
    /// by a render of its frames). Returns the delivery times.
    pub(super) fn stream(&mut self, g: Gen, open: u64) -> Vec<u64> {
        let render = self.daw.as_deref().is_some_and(|d| d.starts_with(&format!("daw output={} ", g.name)));
        self.at(open, OPEN, format!("open {}", g.name));
        let mut times = Vec::new();
        for k in 0..g.callbacks {
            let (time, stamp, lost) = g.callback(k);
            let first = k * u64::from(g.frames);
            let event = if lost {
                format!("lost {} first_frame={first} frames={}", g.name, g.frames)
            } else {
                format!(
                    "obs {} first_frame={first} frames={} rate={} host={} bcb={} bfr={} quality={} unc={} disc={}",
                    g.name,
                    g.frames,
                    g.rate,
                    stamp.host_callback_ns,
                    stamp.backend_callback_ns,
                    stamp.backend_frame_ns,
                    quality(stamp.quality),
                    stamp.offset_uncertainty_ns.map_or("none".to_string(), |u| u.to_string()),
                    u8::from(stamp.discontinuity)
                )
            };
            self.at(time, CALLBACK, event);
            if render {
                self.at(time, CALLBACK, format!("daw.render {} now={time} frames={}", g.name, g.frames));
            }
            times.push(time);
        }
        self.streams.push(g);
        times
    }
    /// Worker steps of stream `name` every `period` from `from` through `until`.
    pub(super) fn worker(&mut self, name: &str, from: u64, until: u64, period: u64) {
        let mut t = from;
        while t <= until {
            self.at(t, STEP, format!("step {name} now={t}"));
            t += period;
        }
    }
    /// A read of `name`'s audio snapshot at `now`, then each conversion query on it.
    pub(super) fn read(&mut self, name: &str, now: u64, frames: &[u64], hosts: &[u64]) {
        self.at(now, READ, format!("read {name} now={now}"));
        for f in frames {
            self.at(now, READ, format!("f2h {name} now={now} frame={f}"));
        }
        for h in hosts {
            self.at(now, READ, format!("h2f {name} now={now} host={h}"));
        }
    }
    /// The trace's text.
    pub(super) fn text(&self) -> String {
        let mut items: Vec<(usize, &(u64, u8, String))> = self.items.iter().enumerate().collect();
        items.sort_by_key(|(i, (time, class, _))| (*time, *class, *i));
        let mut out = format!("format {FORMAT}\ncase {}\nsource {SOURCE}\nhost-origin synthetic\n", self.name);
        out.push_str(&format!("profile {PROFILE}\n"));
        out.push_str("preroll none\n");
        for note in &self.notes {
            out.push_str(&format!("note {note}\n"));
        }
        for g in &self.streams {
            out.push_str(&format!(
                "stream {} generation={} domain={} direction={} rate={} lane={}\n",
                g.name,
                g.generation,
                g.domain,
                direction(g.direction),
                g.rate,
                g.lane
            ));
        }
        if let Some(daw) = &self.daw {
            out.push_str(daw);
            out.push('\n');
        }
        out.push_str("events\n");
        for (seq, (_, (_, _, event))) in items.iter().enumerate() {
            out.push_str(&format!("{} {event}\n", seq + 1));
        }
        out.push_str("end\n");
        out
    }
}
