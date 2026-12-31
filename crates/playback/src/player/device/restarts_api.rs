//! A recording kept over its followed master's restarts (#940), on Main: what each Record is given to write its
//! boundaries and events into, and what the host reads of them.
//!
//! **No Player of a musician has this yet** ([`installed`]): without it every call below answers as if no such
//! recording existed, and a recording ends when its master stops.
//!
//! A Record gets its own set of rings before its start is submitted, never later, and one that will not start gives
//! it back ([`Player::give_back_restarts`]). The audio thread returns a set at the end of a fill, so until then another
//! Record has to wait ([`Player::record_waits_for_earlier`]). All that is allocated is allocated here, on Main,
//! and is the same for every Record ([`bytes`]).
use super::*;
use crate::live_controllers::attribute;
use crate::player::restarts::{Boundary, Captured, ClosedBy, Events, Reader, Spot, Staging, What};
use crate::record::pass_writer::{FollowedPass, line_of};
use transit_dsp::event::Message;
use transit_model::parts_file::{self, Line, Start};

/// Why another Record is refused while the audio thread still holds what an earlier one was given.
const WAITS: &str = "an earlier Record is still waiting to start";
/// How often, and how many times, Main looks for the end of a recording no other thread waits for.
const CLOSE_LOOK: std::time::Duration = std::time::Duration::from_millis(2);
const CLOSE_LOOKS: u32 = 100;

/// Main's side.
pub(super) struct Restarts {
    staging: Staging,
    session_rate: u32,
    pass: Option<Kept>,
}

struct Kept {
    reader: Reader,
    events: Events,
    start: Start,
    /// Its MIDI tracks, and the routes live input reaches them through.
    tracks: Vec<TrackId>,
    routes: Vec<crate::live_controllers::Route>,
    /// The first line was given out.
    started: bool,
    /// The output frame at which the last part began.
    began: u64,
}

/// Why a recording takes no more parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordingOver {
    /// Stop, Record again, or another Record.
    Asked,
    /// The master did not start again in time.
    NotContinued,
    /// The master started again after the last part there can be.
    TooManyParts,
    /// The clock is not followed any more.
    SourceWithdrawn,
    /// The audio output failed.
    Fault,
}

/// One event of the recording's MIDI, for one of its tracks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeptEvent {
    pub track: TrackId,
    pub channel: u8,
    pub message: Message,
    /// For a track placed as it sounded, one placed by arrival and one placed as heard: the output frame that
    /// counts, and the part and session sample there; none: a note there was heard in no part, and is in no take.
    pub at: [(i64, Option<(u16, Samples)>); 3],
}

/// What happened since the host last looked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeptNews {
    /// The boundaries, as the file beside the takes has them: a start line, then what was played.
    pub lines: Vec<Line>,
    pub events: Vec<KeptEvent>,
    /// The track of each note played as the output failed: the audio block it was in was not heard.
    pub given_up: Vec<TrackId>,
    /// The output frame from which events may be missing.
    pub lost_from: Option<u64>,
    /// The recording began, over a followed clock or not.
    pub latched: bool,
    pub over: Option<RecordingOver>,
    /// The output frame it was over at.
    pub over_at: Option<u64>,
    /// It is over and everything of it was given out.
    pub closed: bool,
}

/// Whether recordings are kept over their master's restarts.
pub(super) fn installed() -> bool {
    #[cfg(any(test, feature = "test-hooks"))]
    {
        KEPT.with(Cell::get)
    }
    #[cfg(not(any(test, feature = "test-hooks")))]
    {
        false
    }
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static KEPT: Cell<bool> = const { Cell::new(false) };
}

/// Until it drops, the Players this thread makes keep a recording over its master's restarts.
#[cfg(any(test, feature = "test-hooks"))]
#[doc(hidden)]
pub struct KeptForTest(());

#[cfg(any(test, feature = "test-hooks"))]
impl KeptForTest {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        KEPT.with(|kept| kept.set(true));
        KeptForTest(())
    }
}

#[cfg(any(test, feature = "test-hooks"))]
impl Drop for KeptForTest {
    fn drop(&mut self) {
        KEPT.with(|kept| kept.set(false));
    }
}

impl Restarts {
    pub(super) fn new(staging: Staging, session_rate: u32) -> Self {
        Restarts { staging, session_rate, pass: None }
    }

    /// The set of a pass that did not start goes back when the fill in progress is over.
    fn give_back(&mut self) {
        if let Some(pass) = self.pass.take_if(|pass| !pass.reader.latched()) {
            pass.reader.withdraw();
        }
    }
}

impl Player {
    fn restarts<T>(&self, of: impl FnOnce(&mut Restarts) -> T) -> Option<T> {
        self.restarts.try_borrow_mut().ok()?.as_mut().map(of)
    }

    /// Before a record start is prepared: an earlier one that did not start is given back, and whether the audio
    /// thread has let go of it.
    pub(super) fn restarts_ready(&self) -> Result<(), String> {
        let ready = self.restarts(|restarts| {
            restarts.give_back();
            restarts.staging.ready()
        });
        if ready == Some(false) { Err(WAITS.into()) } else { Ok(()) }
    }

    /// A Record now has to wait for the end of an audio block: the audio thread still holds what an earlier one,
    /// which did not start, was given.
    pub fn record_waits_for_earlier(&self) -> bool {
        self.restarts_ready().is_err()
    }

    /// Before the start of `ticket` is submitted: its pass has something to write into. The side of the thread that
    /// writes the take is returned. `input`: the open input's history, for a pass that records audio.
    pub(super) fn stage_restarts(
        &self,
        ticket: record::start::Ticket,
        input: Option<Arc<record::history::InputHistory>>,
        pass: Option<transit_model::PassId>,
    ) -> Result<Option<FollowedPass>, String> {
        let output_rate = self.device_rate;
        let rate = input.as_ref().map_or(output_rate, |input| input.rate());
        let staged = self.restarts(|restarts| {
            let session_rate = restarts.session_rate;
            let ([writer, reader], events) = restarts.staging.stage(ticket.sequence(), input).map_err(|_| WAITS.to_string())?;
            let start = Start { version: parts_file::VERSION, pass, rate, output_rate, session_rate };
            restarts.pass = Some(Kept { reader, events, start, tracks: Vec::new(), routes: Vec::new(), started: false, began: 0 });
            Ok(FollowedPass { reader: writer, pass, output_rate, session_rate, edges: None })
        });
        staged.transpose()
    }

    /// The record start in progress will not be submitted, or is canceled before it began.
    pub(super) fn give_back_restarts(&self) {
        self.restarts(Restarts::give_back);
    }

    /// Whether recordings are kept over their master's restarts here. None in a musician's transit is yet.
    pub fn keeps_recordings_over_restarts(&self) -> bool {
        self.restarts(|_| ()).is_some()
    }

    /// The recording goes on over a followed clock, whether its master plays or stands.
    pub fn recording_kept(&self) -> bool {
        self.restarts(|restarts| restarts.pass.as_ref().is_some_and(|pass| pass.reader.engaged())).unwrap_or(false)
    }

    /// What happened to the recording since the last call; none: no Record was prepared since the last one was
    /// finished, or none is kept over restarts. Called once before its MIDI pass is finished, it goes on giving
    /// that pass's events after it.
    pub fn poll_kept_recording(&self) -> Option<KeptNews> {
        let midi = self.midi_pass.try_borrow().ok()?.as_ref().map(|pass| (pass.tracks.clone(), self.pass_routes(pass)));
        self.restarts(|restarts| {
            let pass = restarts.pass.as_mut()?;
            if let Some(midi) = midi {
                (pass.tracks, pass.routes) = midi;
            }
            Some(pass.news())
        })?
    }

    /// After Stop, of a recording with no audio: waits for the audio thread to say that it is over, a fifth of a second at
    /// most. An output that has ceased says nothing any more; what it published by then stands.
    pub fn await_kept_recording_over(&self) {
        for _ in 0..CLOSE_LOOKS {
            if !self.recording_kept() || self.fault.failed.load(Ordering::Acquire) {
                return;
            }
            // Without a device nothing plays the blocks this waits for but this thread.
            #[cfg(feature = "test-hooks")]
            if self.test_output.try_borrow().is_ok_and(|output| output.is_some()) {
                let _ = self.step_device_free_output(512);
                continue;
            }
            std::thread::park_timeout(CLOSE_LOOK);
        }
    }

    /// The recording was finished: nothing more of it is read.
    pub fn end_kept_recording(&self) {
        self.restarts(|restarts| {
            restarts.give_back();
            restarts.pass = None;
        });
    }
}

impl Kept {
    fn news(&mut self) -> KeptNews {
        let (tracks, routes) = (&self.tracks, &self.routes);
        let mut news = KeptNews::default();
        let mut records: Vec<Boundary> = Vec::new();
        // The events first: every boundary they speak of is published by then.
        let mut captured: Vec<Captured> = Vec::new();
        news.lost_from = self.events.read(|event| captured.push(event));
        let known = self.reader.read(|record| records.push(record));
        (news.latched, news.closed) = (known.latched, known.closed);
        if !self.started && !records.is_empty() {
            self.started = true;
            news.lines.push(Line::Start(self.start));
        }
        let mut begins: Vec<(u16, u64)> = Vec::new();
        for record in records {
            match record.what {
                What::Begin { .. } => begins.push((record.part, record.output_frame)),
                What::Close { why } => (news.over, news.over_at) = (Some(over(why)), Some(record.output_frame)),
                What::End { .. } => {}
            }
            news.lines.push(line_of(record));
        }
        for captured in captured {
            match captured {
                Captured::Event(e) => {
                    if !tracks.contains(&e.event.track) {
                        continue;
                    }
                    let sounded = i64::try_from(e.event.frame).unwrap_or(i64::MAX);
                    let arrived = sounded.saturating_sub(i64::from(e.event.lead));
                    let instants = [sounded, arrived, arrived.saturating_sub(i64::from(e.delay))];
                    let at = std::array::from_fn(|k| (instants[k], placed(e.spots[k])));
                    news.events.push(KeptEvent { track: e.event.track, channel: e.event.channel, message: e.event.message, at });
                }
                Captured::GivenUp(track) => news.given_up.push(track),
                Captured::State { part, entry, .. } => {
                    let began = begins.iter().find(|(of, _)| *of == part).map_or(self.began, |(_, frame)| *frame);
                    // While the master stood: before the part it is written for, and in none.
                    let at = [(i64::try_from(began).unwrap_or(i64::MAX).saturating_sub(1), None); 3];
                    let of = attribute(&[entry], routes).into_iter().filter(|entry| tracks.contains(&entry.track));
                    news.events.extend(of.map(|e| KeptEvent { track: e.track, channel: e.channel, message: e.message, at }));
                }
            }
        }
        if let Some((_, frame)) = begins.last() {
            self.began = *frame;
        }
        news
    }
}

fn placed(spot: Spot) -> Option<(u16, Samples)> {
    match spot {
        Spot::Part { part, position } | Spot::Pickup { part, position } => Some((part, position)),
        Spot::Nowhere => None,
    }
}

fn over(why: ClosedBy) -> RecordingOver {
    match why {
        ClosedBy::Stop | ClosedBy::RecordOff | ClosedBy::AnotherRecord => RecordingOver::Asked,
        ClosedBy::NotContinued => RecordingOver::NotContinued,
        ClosedBy::TooManyParts => RecordingOver::TooManyParts,
        ClosedBy::SourceWithdrawn => RecordingOver::SourceWithdrawn,
        ClosedBy::Fault => RecordingOver::Fault,
    }
}

/// What one Record allocates for its rings, whatever is recorded and for however long.
#[cfg(test)]
const fn bytes() -> usize {
    crate::player::restarts::RECORDS * 2 * size_of::<Boundary>() + crate::midi_capture::CAPACITY * size_of::<Captured>()
}

#[cfg(test)]
#[path = "restarts_api_tests.rs"]
mod tests;
