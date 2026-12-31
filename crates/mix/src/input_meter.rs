//! The armed track's input meter (#730): a record-armed audio track's meter shows its input level
//! whenever the track is not playing its own material, whether or not the track is monitored.
//! Display only: what the strip renders and routes is unchanged; only the meter's reading is.
//!
//! An armed track whose input is withheld from the mix ([`crate::withheld_input`]: recorded, never
//! played) meters that input at the same moments whether or not it would be monitored: its strip
//! holds silence where the input would be, and the meter shows the level the take gets.

use super::*;
use crate::strip::{LiveInput, hears_input, input_channel};

/// Whether `t`'s meter reads its live input instead of its strip this block. The moments are the
/// ones at which the mix monitors an armed audio track while Monitor Armed Tracks is on: live input
/// present, the track record-armed, and the transport stopped or recording ([`hears_input`]). A
/// track that already hears its input (the option on, or Input Monitoring) keeps its usual reading,
/// so only an armed track left unmonitored by the option changes. While playing without recording
/// the track plays its own material and its meter shows that, as before. A frozen track is left
/// out: the plan's session gives it kind Audio (its render, `Session::with_frozen_audio`) and keeps
/// its record arm, but it plays its render, never an input. An inactive track is never metered.
pub(crate) fn meters_input(t: &Track, live: &LiveInput<'_>) -> bool {
    t.kind == TrackKind::Audio
        && t.mixer.record_arm
        && !live.input.is_empty()
        && (live.monitor_only || live.recording)
        && !hears_input(t, live)
        && t.freeze.is_none()
}

/// Whether `t`'s meter reads an input withheld from the mix this block: the moments of
/// [`meters_input`] (armed, live input present, stopped or recording, not frozen) on a track that
/// would hear its input, when a channel its strip `st` reads is withheld.
fn meters_withheld(t: &Track, st: &Strip, live: &LiveInput<'_>) -> bool {
    t.kind == TrackKind::Audio
        && t.mixer.record_arm
        && !live.input.is_empty()
        && (live.monitor_only || live.recording)
        && t.freeze.is_none()
        && crate::withheld_input::reads_withheld(t, st, live)
}

/// Audio thread: measures `st`'s meter for the block. For an armed, unmonitored track
/// ([`meters_input`]) the reading is the live input as the track would receive it (the channels
/// its input route reads, before trim, inserts and fader: the level the take records); otherwise
/// the strip's own buffer, as always. A channel withheld from the mix is read from the withheld
/// samples, for an armed track that would hear it too. A channel with no input to read (an
/// unresolved route, a missing channel) reads as the block's length of silence, so the RMS falls.
/// Allocation-, lock- and wait-free: slices of buffers the callback already holds.
pub(crate) fn measure_strip(t: &Track, st: &mut Strip, live: &LiveInput<'_>, frames: usize, host_frame: u64) {
    if meters_input(t, live) || meters_withheld(t, st, live) {
        let n_in = live.input.len().max(1);
        let route = st.input_route.as_deref();
        let chans = (0..st.buf.len()).map(|k| {
            let channel = input_channel(t, route, k, n_in);
            let src = match channel.and_then(|c| live.withheld.metered(c)) {
                Some(withheld) => withheld,
                None => channel.and_then(|c| live.input.get(c)).map_or(&[][..], Vec::as_slice),
            };
            let src = src.get(live.input_offset..).unwrap_or(&[]);
            src.get(..frames.min(src.len())).unwrap_or(&[])
        });
        st.meter.measure_slices(chans, frames, st.gr, host_frame);
    } else {
        st.meter.measure(&st.buf, frames, st.gr, host_frame);
    }
}
