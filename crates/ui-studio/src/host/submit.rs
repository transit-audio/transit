//! The host's Player submissions, one implementation each (ADR 0062 S2d staging (c)): moved out
//! of the transport, recording and admission paths unchanged, so the legacy paths and the
//! lifecycle's Player port submit through the same code. Each returns the Player's own result;
//! what a caller tracks or reports stays with the caller.

use super::transport::prime_disk;
use transit_playback::CountIn;
use transit_playback::action_lane::Sequence;
use transit_playback::record::Recorder;
use transit_playback::{Player, PlayerError};
use transit_time::{Range, Samples};

/// A Play-family start: the disk-backed clips under the playhead are read before the transport
/// moves (ADR 0035), then Play. Callers: `start_play`.
pub(crate) fn play(
    p: &Player,
    session: &transit_model::Session,
    from: Samples,
    end: Option<Samples>,
    looped: Option<Range>,
) -> Result<Sequence, PlayerError> {
    prime_disk(session, from);
    p.play(from, end, looped)
}

/// A Stop: normal speed is stored before the Stop is sent (half speed must not outlive it).
/// Callers: `stop_play_for`, the `ResetSession` request.
pub(crate) fn stop(p: &Player) -> Result<Sequence, PlayerError> {
    p.set_speed(1.0);
    p.stop()
}

/// A Locate. Callers: `locate_playing`, the `ResetSession` request.
pub(crate) fn locate(p: &Player, at: Samples) -> Result<Sequence, PlayerError> {
    p.locate(at)
}

/// The record start: MIDI only (the latch is the capture pass's own) or with the recorder; `None`
/// when neither applies (the caller finalizes). Callers: `plan_recording`.
pub(crate) fn record(
    p: &Player,
    recorder: Option<&Recorder>,
    midi_only: bool,
    from: Option<Samples>,
    end: Option<Samples>,
    looped: Option<Range>,
    count_in: Option<CountIn>,
) -> Option<Result<Sequence, PlayerError>> {
    if midi_only {
        // MIDI only: the latch is the capture pass's own.
        Some(p.record_midi_with_count_in(from, end, looped, count_in))
    } else {
        recorder.map(|recorder| p.record_with_count_in(recorder, from, end, looped, count_in))
    }
}

/// The record-off. Callers: `finish_recording`, the `ResetSession` request.
pub(crate) fn record_off(p: &Player) -> Result<Sequence, PlayerError> {
    p.set_recording(false)
}

/// All notes off. Callers: the `AllNotesOff` request.
pub(crate) fn release(p: &Player) -> Result<Sequence, PlayerError> {
    p.all_notes_off()
}

/// The loop a running transport follows. Callers: `retarget_loop`.
pub(crate) fn set_loop(p: &Player, looped: Option<Range>) -> Result<Sequence, PlayerError> {
    p.set_loop(looped)
}
