//! The received unit's state published for readers (clock follow slice 1, checkpoint 1a; the plan's
//! `follow/publish.rs`): a `Copy` snapshot of what the ingress worker's [`Received`] keeps for the
//! followed source, and a single-slot readout to control in the readout's form (the ingress worker
//! is the only writer and never waits; a reader makes a bounded number of attempts and otherwise
//! says that it could not read this frame, which is not the same as nothing being followed). The
//! publication is the library's bounded snapshot: safe Rust, lock-free, no allocation.
//!
//! The snapshot keeps the maintainer's three authority domains apart (2026-12-16): [`Clock`] (the
//! tempo and the phase: ticks since the origin and the newest pulse's time), the master's
//! TRANSPORT as observed, and the [`MasterPosition`] instruction (the origin from a Start or a Song
//! Position). Transit's own arrangement position is not here: this publication never owns it.
//!
//! The tempo transit tracks ([`Clock::tracked_ns`]) is the same period playback uses, read as it
//! changes: no separate display line, rounding or hysteresis (the maintainer, 2026-12-16: "just
//! update the tempo display with our current tracking"); it may move in its last digits. What the
//! surfaces show is [`Clock::shown_ns`]: the same clock over the last second, refreshed four times
//! a second (the maintainer at the rig: "should probably be some smoothing on it"; display only).
//!
//! The follower publishes the same state to the audio callback's slot too
//! (`audio::follow::FollowSnapshot::of`): the display and playback read one publication.
//!
//! [`Received`]: super::received::Received

use super::received::{Base, Observed, Position, Reference, bpm_of_period};
use std::sync::Arc;
use transit_realtime_publish::{Observation, Snapshot, Writer};

/// CLOCK: what the master's pulses say about time (the maintainer's three authority domains,
/// 2026-12-16: clock, transport and arrangement position are kept apart).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Clock {
    /// The period consumers use (nanoseconds per tick): the estimate, else the held period.
    pub period_ns: Option<f64>,
    /// `period_ns` is the current estimate.
    pub estimated: bool,
    /// The tracked period: the estimate, else this opening's last estimate (never the provisional
    /// period): `period_ns` once the unit has measured, and what the tempo field shows.
    pub tracked_ns: Option<f64>,
    /// The shown period (`follow::shown`): the last second's Clocks, refreshed at most four times a
    /// second; the unit's estimate while the window is short. Display only.
    pub shown_ns: Option<f64>,
    /// Running Clocks counted since the master position's origin (known omissions included), while
    /// the master runs: the phase, with [`Clock::newest_ns`].
    pub ticks: Option<u64>,
    /// The newest Clock's stamp of this opening (host nanoseconds).
    pub newest_ns: Option<u64>,
    /// Clocks received from this opening.
    pub received: u64,
    /// Gaps in the sync lane's Clock ordinals (lost Clocks; counted only, slice 1).
    pub gaps: u64,
}

/// MASTER POSITION: the position instruction the master gave (the origin a Start or a Song
/// Position established), as transit counted it. Never transit's own arrangement position, which
/// this publication does not own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MasterPosition {
    /// The origin the running count is from (none while the master is not running).
    pub origin: Option<Position>,
    /// The `seq` of the Start that established `origin` (none: no Start did).
    pub start_seq: Option<u64>,
    /// The `seq` of the Continue that established `origin` (none: no Continue did).
    pub continue_seq: Option<u64>,
    /// The running anchor's identity while a usable one exists.
    pub anchor: Option<u64>,
}

impl MasterPosition {
    /// The tick of the newest running Clock (`origin` plus `ticks - 1`), when the master runs.
    #[must_use]
    pub fn newest_tick(&self, clock: &Clock) -> Option<u64> {
        let origin = self.origin?;
        Some(Reference { origin, clocks: clock.ticks? }.newest())
    }
}

/// The followed source's state as the worker published it: the three domains kept apart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FollowState {
    /// Control's source generation this state belongs to.
    pub generation: u64,
    /// The ingress input (port opening) followed.
    pub input: u64,
    pub clock: Clock,
    /// TRANSPORT: what the master's transport says, as observed.
    pub transport: Observed,
    pub master_position: MasterPosition,
}

impl FollowState {
    /// A newly opened source: nothing received yet.
    #[must_use]
    pub fn opened(generation: u64, input: u64) -> Self {
        Self { generation, input, clock: Clock::default(), transport: Observed::Stopped, master_position: MasterPosition::default() }
    }

    /// The tracked tempo in beats per minute (what the tempo field shows), once the unit measured.
    #[must_use]
    pub fn tracked_bpm(&self) -> Option<f64> {
        self.clock.tracked_ns.map(bpm_of_period)
    }

    /// The shown tempo in beats per minute (the tempo field, EXT's Tempo row, `midi.sync`'s
    /// `clock.bpm`): the shown period, else the tracked one.
    #[must_use]
    pub fn shown_bpm(&self) -> Option<f64> {
        self.clock.shown_ns.or(self.clock.tracked_ns).map(bpm_of_period)
    }
}

const WORDS: usize = 14;
/// The single attempts one read makes before it gives up for this frame. The reader is control,
/// once a frame, and a read given up costs only a frame with the last state still shown, so the
/// budget is small: one attempt for a publication under way to end, and the rest for the few
/// publications one worker pass can make (the readout emptied for a withdrawn follower, then a
/// follower's state). A writer stopped in the middle of a publication outlasts any budget.
const TRIES: usize = 4;

fn observed_bits(o: Observed) -> u64 {
    match o {
        Observed::Stopped => 0,
        Observed::StartPending => 1,
        Observed::ContinuePending => 2,
        Observed::Running => 3,
    }
}

fn encode(s: &FollowState) -> [u64; WORDS] {
    let (c, m) = (&s.clock, &s.master_position);
    let origin = m.origin.unwrap_or(Position { base: Base::Source, tick: 0, marked: false });
    let flags = observed_bits(s.transport)
        | u64::from(m.anchor.is_some()) << 2
        | u64::from(m.origin.is_some()) << 3
        | u64::from(origin.base == Base::Transit) << 4
        | u64::from(origin.marked) << 5
        | u64::from(m.start_seq.is_some()) << 6
        | u64::from(c.newest_ns.is_some()) << 7
        | u64::from(c.period_ns.is_some()) << 8
        | u64::from(c.estimated) << 9
        | u64::from(c.tracked_ns.is_some()) << 10
        | u64::from(c.ticks.is_some()) << 11
        | u64::from(m.continue_seq.is_some()) << 12
        | u64::from(c.shown_ns.is_some()) << 13;
    [
        flags,
        s.generation,
        s.input,
        m.anchor.unwrap_or(0),
        origin.tick,
        c.ticks.unwrap_or(0),
        m.start_seq.unwrap_or(0),
        c.newest_ns.unwrap_or(0),
        c.period_ns.unwrap_or(0.0).to_bits(),
        c.tracked_ns.unwrap_or(0.0).to_bits(),
        c.received,
        c.gaps,
        m.continue_seq.unwrap_or(0),
        c.shown_ns.unwrap_or(0.0).to_bits(),
    ]
}

fn decode(w: &[u64; WORDS]) -> FollowState {
    let flags = w[0];
    let bit = |n: u32| flags >> n & 1 == 1;
    let transport = match flags & 3 {
        1 => Observed::StartPending,
        2 => Observed::ContinuePending,
        3 => Observed::Running,
        _ => Observed::Stopped,
    };
    let origin = Position { base: if bit(4) { Base::Transit } else { Base::Source }, tick: w[4], marked: bit(5) };
    FollowState {
        generation: w[1],
        input: w[2],
        clock: Clock {
            period_ns: bit(8).then(|| f64::from_bits(w[8])),
            estimated: bit(9),
            tracked_ns: bit(10).then(|| f64::from_bits(w[9])),
            shown_ns: bit(13).then(|| f64::from_bits(w[13])),
            ticks: bit(11).then_some(w[5]),
            newest_ns: bit(7).then_some(w[7]),
            received: w[10],
            gaps: w[11],
        },
        transport,
        master_position: MasterPosition {
            origin: bit(3).then_some(origin),
            start_seq: bit(6).then_some(w[6]),
            continue_seq: bit(12).then_some(w[12]),
            anchor: bit(2).then_some(w[3]),
        },
    }
}

/// What one read of the followed source's published state gave. "Nothing is followed" and "not
/// readable just now" are different answers and stay apart up to the surfaces: the first empties
/// what they show, the second leaves it as it was until a later read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FollowRead {
    /// The state the worker published last.
    State(FollowState),
    /// No source is followed.
    NothingFollowed,
    /// Nothing could be read this time: every attempt met a publication, or the side that holds
    /// the readout was busy. It says nothing about what is followed.
    NotReadableNow,
}

impl FollowRead {
    /// Tests: the state, when one was read.
    #[cfg(test)]
    pub(crate) fn state(self) -> Option<FollowState> {
        match self {
            Self::State(state) => Some(state),
            Self::NothingFollowed | Self::NotReadableNow => None,
        }
    }
}

/// The single-slot readout of the followed source's state: one writer ([`ReadoutWriter`], the
/// ingress worker's) and control's reads. The library's bounded publication: a whole state, no
/// source, or a publication that overlaps the attempt. The audio callback has no handle to it.
pub struct Readout {
    published: Arc<Snapshot<WORDS>>,
}

impl Default for Readout {
    fn default() -> Self {
        let published = const {
            match Snapshot::new() {
                Some(empty) => empty,
                None => panic!("the readout's words are within the library's limit"),
            }
        };
        Self { published: Arc::new(published) }
    }
}

/// The one writer of a [`Readout`]. The ingress worker owns it from its start to its end: every
/// follower it is handed publishes through it, and the worker empties the readout when none
/// follows. Dropping it gives the right back and leaves what was published last.
pub struct ReadoutWriter {
    published: Writer<WORDS, Arc<Snapshot<WORDS>>>,
}

impl ReadoutWriter {
    /// Publishes `state`. Wait-free and allocation-free.
    pub fn publish(&mut self, state: &FollowState) {
        // Refused only after 2^63 - 1 publications, and then what was published last stays.
        let _ = self.published.publish(&encode(state));
    }

    /// Empties the readout (no source is followed).
    pub fn clear(&mut self) {
        let _ = self.published.publish_empty();
    }
}

impl Readout {
    /// The right to publish to this readout, which one holder has at a time: `None` while another
    /// one has it.
    #[must_use]
    pub fn writer(&self) -> Option<ReadoutWriter> {
        Some(ReadoutWriter { published: Snapshot::writer(Arc::clone(&self.published))? })
    }

    /// The latest state, that nothing is followed, or that neither could be read because a
    /// publication kept overlapping the read (then the next frame reads it). It pauses after an
    /// attempt that met a publication under way, and tries again at once after one overtaken by a
    /// whole publication: there is nothing to wait for then.
    #[must_use]
    pub fn read(&self) -> FollowRead {
        Self::read_over(|| self.published.observe(), std::hint::spin_loop)
    }

    /// The bounded loop of [`Self::read`], over any single attempt and pause.
    #[inline]
    fn read_over(mut attempt: impl FnMut() -> Observation<WORDS>, mut pause: impl FnMut()) -> FollowRead {
        for _ in 0..TRIES {
            match attempt() {
                Observation::Value(words, _) => return FollowRead::State(decode(&words)),
                Observation::Empty(_) => return FollowRead::NothingFollowed,
                Observation::Busy => pause(),
                Observation::Changed => {}
            }
        }
        FollowRead::NotReadableNow
    }
}

#[cfg(all(test, feature = "publish-test-hooks"))]
#[path = "publish_stop_tests.rs"]
mod stop_tests;

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const TICK_120: f64 = 60e9 / (24.0 * 120.0);

    #[test]
    fn a_state_reads_back_as_published_and_a_cleared_readout_reads_nothing() {
        let readout = Readout::default();
        let mut writer = readout.writer().unwrap();
        assert_eq!(readout.read(), FollowRead::NothingFollowed, "nothing before the first publication");
        let mut state = FollowState::opened(7, 3);
        state.transport = Observed::Running;
        state.clock = Clock {
            period_ns: Some(TICK_120),
            estimated: true,
            tracked_ns: Some(TICK_120),
            shown_ns: Some(TICK_120 * 1.001),
            ticks: Some(5),
            newest_ns: Some(123_456_789),
            received: 500,
            gaps: 1,
        };
        state.master_position = MasterPosition {
            origin: Some(Position { base: Base::Transit, tick: 96, marked: true }),
            start_seq: Some(41),
            continue_seq: None,
            anchor: Some(2),
        };
        writer.publish(&state);
        assert_eq!(readout.read(), FollowRead::State(state));
        assert_eq!(state.master_position.newest_tick(&state.clock), Some(100), "origin 96 plus the fifth Clock");
        writer.clear();
        assert_eq!(readout.read(), FollowRead::NothingFollowed);
    }

    /// A read over scripted single attempts: the answers given, then the same last one again. It
    /// returns the read's answer with the attempts made and the pauses taken.
    fn read_of(script: &[Observation<WORDS>]) -> (FollowRead, usize, usize) {
        let (mut attempts, mut pauses) = (0, 0);
        let answer = Readout::read_over(
            || {
                let answer = script.get(attempts).or(script.last()).copied().unwrap();
                attempts += 1;
                answer
            },
            || pauses += 1,
        );
        (answer, attempts, pauses)
    }

    /// A read that only ever meets a publication says so. It does not say that nothing is
    /// followed. Under way: a pause after every attempt. Overtaken: no pause at all.
    #[test]
    fn a_read_that_meets_only_publications_is_not_readable_and_is_not_nothing_followed() {
        assert_eq!(read_of(&[Observation::Busy]), (FollowRead::NotReadableNow, TRIES, TRIES));
        assert_eq!(read_of(&[Observation::Changed]), (FollowRead::NotReadableNow, TRIES, 0));
    }

    /// The first whole answer ends the read, after attempts that met a publication: a state, or
    /// that nothing is followed. Neither becomes the other, and neither is "not readable".
    #[test]
    fn a_read_ends_at_the_first_whole_answer_a_state_or_nothing_followed() {
        let state = FollowState::opened(7, 3);
        let (value, empty) = (Observation::Value(encode(&state), 2), Observation::Empty(2));
        assert_eq!(read_of(&[value]), (FollowRead::State(state), 1, 0));
        assert_eq!(read_of(&[empty]), (FollowRead::NothingFollowed, 1, 0));
        assert_eq!(read_of(&[Observation::Busy, value]), (FollowRead::State(state), 2, 1), "one pause, then the state");
        assert_eq!(read_of(&[Observation::Busy, empty]), (FollowRead::NothingFollowed, 2, 1));
        assert_eq!(read_of(&[Observation::Changed, value]), (FollowRead::State(state), 2, 0), "overtaken: no pause");
        assert_eq!(read_of(&[Observation::Changed, Observation::Busy, empty]), (FollowRead::NothingFollowed, 3, 1));
    }

    /// A read makes four attempts and no more: the fourth still answers, with a state or with
    /// nothing followed, and a read whose first four attempts met publications is given up
    /// whatever a fifth would have found.
    #[test]
    fn a_read_answers_at_its_fourth_attempt_and_makes_no_fifth() {
        use Observation::{Busy, Changed};
        let state = FollowState::opened(7, 3);
        let (value, empty) = (Observation::Value(encode(&state), 2), Observation::Empty(2));
        assert_eq!(read_of(&[Changed, Changed, Changed, value]), (FollowRead::State(state), 4, 0));
        assert_eq!(read_of(&[Busy, Busy, Busy, empty]), (FollowRead::NothingFollowed, 4, 3));
        assert_eq!(read_of(&[Changed, Changed, Changed, Changed, value]), (FollowRead::NotReadableNow, 4, 0));
        assert_eq!(read_of(&[Busy, Busy, Busy, Busy, empty]), (FollowRead::NotReadableNow, 4, 4));
    }

    /// One holder has the right to publish at a time, and gives it back when it is dropped. What
    /// was published last stays readable then.
    #[test]
    fn a_readout_has_one_writer_at_a_time_and_keeps_what_the_last_one_published() {
        let readout = Readout::default();
        let mut writer = readout.writer().unwrap();
        assert!(readout.writer().is_none(), "a second writer while the first is held");
        let state = FollowState::opened(7, 3);
        writer.publish(&state);
        drop(writer);
        assert_eq!(readout.read(), FollowRead::State(state), "the state outlives its writer");
        let mut next = readout.writer().expect("the right came back with the drop");
        next.clear();
        assert_eq!(readout.read(), FollowRead::NothingFollowed);
    }
}
