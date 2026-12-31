//! The heard position on the host (ADR 0072 rules 2.12 to 2.14, installment H2). Once per step,
//! right after the B9 pair, the host reads the newest heard record with the tempo map of the plan
//! it names, converts it, and keeps what the heard readers of section 3 show: the drawn playhead
//! ([`StudioApp::heard_position`]), Min:Secs ([`StudioApp::heard_time`]), and the figures of the
//! Audio Devices Output latency line (section 5.1).

use crate::StudioApp;
use transit_playback::OutputProvenance;
use transit_playback::heard::HeardRecord;
use transit_time::{SampleRate, Samples, TempoMap};

/// What the host shows of the newest heard record (rule 2.13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Heard {
    /// Where the playhead is drawn and every command at the playhead acts: the heard tick placed
    /// through the document's current map, rounded to the nearest sample.
    pub(crate) position: Samples,
    /// Min:Secs: the heard position under the record's own map, so it runs at real time and jumps
    /// by a tempo re-anchor's move when the move is heard.
    pub(crate) time: Samples,
    /// The record is approximate (rules 2.3, 2.4, 2.8, 2.16), or the host holds because the book
    /// no longer keeps the record's map (rule 2.13).
    pub(crate) approximate: bool,
    /// The record's play state (rule 2.14).
    pub(crate) playing: bool,
    /// The record's stream generation (rule 2.11): a hold never carries into another one.
    pub(crate) generation: u64,
    /// The render ordinal of the heard sample (rule 2.12 and section 4.2), `None` when it was not
    /// played: a write pass's floor is this position with this ordinal, from one record.
    pub(crate) ordinal: Option<i64>,
}

/// The Output latency line's figures (section 5.1), from the newest record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Latency {
    /// How the open backend's stamps know the output delay (rule 2.15).
    pub(crate) provenance: OutputProvenance,
    /// The newest valid stamp's claimed output delay (`None`: no valid stamp yet).
    pub(crate) output_delay_ns: Option<u64>,
    /// `A` of the newest compensation entry, in session samples (rule 2.16's `M` with delay
    /// compensation off).
    pub(crate) compensation: u64,
    /// The shown position is approximate.
    pub(crate) approximate: bool,
}

/// The heard position as the host last read it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct HeardView {
    pub(crate) shown: Option<Heard>,
    pub(crate) latency: Option<Latency>,
    /// Test seam: the record the host shows with no Player open (a write pass's floor in the
    /// automation tests).
    #[cfg(test)]
    pub(crate) seam: Option<Heard>,
}

/// Rule 2.13: one record converted. With the map of its plan, the heard tick (`samples_f_to_ticks_f`
/// of the position under that map) is placed through the document's map; when the two maps are the
/// same, that is the record's own position. Without the map (the book no longer keeps it) the last
/// position converted in the same stream generation holds, marked approximate; with none to hold
/// (the stream's first records) the record's own position is shown, approximate.
pub(crate) fn convert(record: &HeardRecord, map: Option<&TempoMap>, doc: &TempoMap, rate: SampleRate, last: Option<Heard>) -> Heard {
    let p = record.position;
    let exact = p.sample as f64 + p.fraction as f64 / p.denominator.max(1) as f64;
    let time = exact.round() as Samples;
    let made = |position: Samples, approximate: bool| Heard {
        position,
        time,
        approximate: approximate || record.approximate,
        playing: record.playing,
        generation: record.generation,
        ordinal: record.ordinal,
    };
    match map {
        Some(map) if map == doc => made(time, false),
        Some(map) => made(doc.ticks_f_to_samples_f(map.samples_f_to_ticks_f(exact, rate), rate).round() as Samples, false),
        None => match last.filter(|h| h.generation == record.generation) {
            Some(held) => Heard { approximate: true, playing: record.playing, ..held },
            None => made(time, true),
        },
    }
}

impl StudioApp {
    /// Rule 2.12's host read, once per step right after the B9 pair: the newest heard record,
    /// converted (rule 2.13), and the Output latency line's figures. Without an open output there
    /// is no record and nothing is kept.
    pub(crate) fn refresh_heard(&mut self) {
        let Some((reading, provenance)) = self.player.as_ref().and_then(|p| p.heard_reading().map(|r| (r, p.output_provenance))) else {
            #[cfg(test)]
            if let Some(h) = self.heard.seam {
                self.heard.shown = Some(h);
                self.publish_heard();
                return;
            }
            self.heard = HeardView::default();
            self.publish_heard();
            return;
        };
        let s = self.engine.session();
        let shown = convert(&reading.record, reading.map.as_deref(), &s.tempo, s.sample_rate, self.heard.shown);
        let shown = self.followed_heard(shown);
        let latency = Latency {
            provenance,
            output_delay_ns: reading.record.output_delay_ns,
            compensation: reading.compensation,
            approximate: shown.approximate,
        };
        self.heard.shown = Some(shown);
        self.heard.latency = Some(latency);
        self.publish_heard();
    }

    /// Clock follow: the heard record walks the unit-rate timeline, which while
    /// following runs at the session's tempo, not the master's; transit's musical position is the
    /// published followed playhead ([`transit_playback::Player::position`], where the recording
    /// clip's edge and the placed notes are). While following, the playhead, the readouts and the
    /// commands at the playhead read that position (without the output delay, as before the heard
    /// position), with no render ordinal to pair it with.
    fn followed_heard(&self, shown: Heard) -> Heard {
        match self.player.as_ref().filter(|_| self.following_clock()) {
            Some(p) => {
                let at = p.position();
                Heard { position: at, time: at, ordinal: None, ..shown }
            }
            None => shown,
        }
    }

    /// Publish the heard position beside the B9 pair (rule 2.12), for the engine's commands at
    /// the playhead and every heard reader here: `None` unless both say playing (rule 2.14).
    pub(crate) fn publish_heard(&mut self) {
        self.engine.transport.heard = self.heard_shown();
    }

    /// The heard position while the published pair and the record both say playing (rule 2.14),
    /// else `None`: what the host publishes as `engine.transport.heard`.
    pub(crate) fn heard_shown(&self) -> Option<Samples> {
        self.heard_now().map(|h| h.position)
    }

    /// The record that says so. None either while the Player still plays the session before a reset: what
    /// is heard then is nowhere in this one (#846).
    fn heard_now(&self) -> Option<Heard> {
        let of_this_session = self.admission.reset_position.is_none();
        self.heard.shown.filter(|h| of_this_session && self.engine.transport.playing && h.playing)
    }

    /// The drawn playhead (ADR 0072 section 3): while playing, the heard position, or the
    /// published render position in the one step a start straddles and without a Player (rule
    /// 2.14); while stopped, the cursor, as [`StudioApp::position`].
    pub fn heard_position(&self) -> Samples {
        if self.engine.transport.playing { self.engine.transport.playhead() } else { self.cursor() }
    }

    /// A write pass's floor (ADR 0072 section 4.2): the heard position where the pass begins and the
    /// render ordinal of its heard sample, both from the one record shown (so they name the same
    /// sample), floored at the session start. Without a heard position (stopped, the step a start
    /// straddles, no Player) the drawn playhead with no ordinal: the pass then floors at the first
    /// sample rendered since Play (ordinal 0), as before the heard position.
    pub(crate) fn pass_floor(&self) -> (Samples, Option<i64>) {
        match self.heard_now() {
            Some(h) => (h.position.max(0), h.ordinal),
            None => (self.heard_position().max(0), None),
        }
    }

    /// Min:Secs (rule 2.13): the heard position under the record's own map while the heard
    /// position is shown, else what [`StudioApp::heard_position`] shows.
    pub fn heard_time(&self) -> Samples {
        match self.heard.shown {
            Some(h) if self.engine.transport.heard.is_some() => h.time,
            _ => self.heard_position(),
        }
    }
}
