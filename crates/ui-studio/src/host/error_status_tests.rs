//! The processing-error status line (#284, ADR 0059 Decision 2): an instrument gets its own
//! message, since it stays silent until Stop; an effect insert keeps the message whose output
//! returns when the error ends. And the line for a plug-in taken out for invalid audio, which
//! silences its track until playback is stopped.

use super::plugin_error_status;
use transit_model::{ChannelFormat, Insert, Session, TrackKind};

#[test]
fn an_instruments_processing_error_says_it_stays_silent_until_stop() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let track = s.track_mut(t).unwrap();
    track.name = "Keys".into();
    track.instrument = Some(Insert::new("clap:test.synth"));
    track.mixer.inserts[0] = Some(Insert::new("clap:test.fx"));
    assert_eq!(
        plugin_error_status(&s, t, transit_mix::INSTRUMENT_SLOT).as_deref(),
        Some("clap:test.synth on Keys reported a processing error. It stays silent until you press Stop.")
    );
    assert_eq!(
        plugin_error_status(&s, t, 0).as_deref(),
        Some("clap:test.fx on Keys reported a processing error, so its output is silent while the error lasts.")
    );
}

/// A plug-in taken out for invalid audio silences its track: the line says so, names the plug-in
/// and the track, and says how to get the track back. It does not say the plug-in is bypassed.
#[test]
fn a_plugin_taken_out_says_the_track_is_silenced_until_playback_is_stopped() {
    use super::failed_plugin_status;
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let track = s.track_mut(t).unwrap();
    track.name = "Keys".into();
    track.instrument = Some(Insert::new("clap:test.synth"));
    track.mixer.inserts[1] = Some(Insert::new("clap:test.fx"));
    assert_eq!(
        failed_plugin_status(&s, t, 1, false).as_deref(),
        Some("clap:test.fx on Keys put out invalid audio, so Keys is silenced until playback is stopped.")
    );
    assert_eq!(
        failed_plugin_status(&s, t, transit_mix::INSTRUMENT_SLOT, false).as_deref(),
        Some("clap:test.synth on Keys put out invalid audio, so Keys is silenced until playback is stopped.")
    );
    // Handed audio that was already out of range, the plug-in is not named as the cause.
    assert_eq!(
        failed_plugin_status(&s, t, 1, true).as_deref(),
        Some("clap:test.fx on Keys was fed invalid or far too loud audio, so Keys is silenced until playback is stopped.")
    );
    assert_eq!(failed_plugin_status(&s, t, 0, false), None, "an empty slot names nothing");
}
