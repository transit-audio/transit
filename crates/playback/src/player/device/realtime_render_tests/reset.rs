//! A real-time render starts from a reset mix, as an offline export does: a track a plug-in
//! silenced earlier, while the transport was stopped, is in the files.
use super::silenced::{feed, gain6, render_with, rig_of};
use super::*;

/// A monitored track whose insert overflowed while the transport was stopped is silent, and
/// stays silent through Play. A real-time render starts from a reset mix instead: the track is
/// in the file, and the report names nothing.
#[test]
fn a_track_silenced_while_stopped_is_in_the_render() {
    let rig = rig_of(|s| {
        let id = s.tracks[0].id;
        let t = s.track_mut(id).unwrap();
        t.playlist_mut().unwrap().clips.clear();
        t.mixer.input_monitor = true;
        t.mixer.inserts[0] = Some(gain6());
        // The External Instrument reads the same input: muted, so only the monitored track is heard.
        s.tracks[1].mixer.mute = true;
    });
    let works = feed(&rig, 40, 0.1);
    assert!(works > 0.05, "monitored: {works}");
    let _ = feed(&rig, 1, f32::MAX);
    assert_eq!(feed(&rig, 40, 0.1), 0.0, "silenced while stopped");
    let (sink, mix, _) = file_sink(&rig, LEN);
    let done = render_with(&rig, 0.1, Box::new(sink));
    assert!(matches!(done.result, Some(Ok(_))) && done.silenced.is_empty(), "{done:?}");
    let mix = read(&mix);
    let quiet = mix[0].iter().filter(|x| x.abs() < 0.05).count();
    assert_eq!(quiet, 0, "the monitored track is in the whole file: {quiet} of {} samples are not", mix[0].len());
}

/// Only the render's own Play resets the mix. On a device that can render in real time, an
/// ordinary Play and a Locate leave a track silenced while stopped silent; the Stop restores it.
#[test]
fn an_ordinary_play_leaves_a_silenced_track_silent_on_a_device_that_can_render() {
    let rig = rig_of(|s| {
        let id = s.tracks[0].id;
        let t = s.track_mut(id).unwrap();
        t.playlist_mut().unwrap().clips.clear();
        t.mixer.input_monitor = true;
        t.mixer.inserts[0] = Some(gain6());
        s.tracks[1].mixer.mute = true;
    });
    assert!(feed(&rig, 40, 0.1) > 0.05, "monitored");
    let _ = feed(&rig, 1, f32::MAX);
    assert_eq!(feed(&rig, 40, 0.1), 0.0, "silenced while stopped");
    rig.player.play(0, None, None).unwrap();
    assert_eq!(feed(&rig, 60, 0.1), 0.0, "Play does not restore it");
    rig.player.locate(48_000).unwrap();
    assert_eq!(feed(&rig, 60, 0.1), 0.0, "nor does a Locate");
    rig.player.stop().unwrap();
    assert!(feed(&rig, 60, 0.1) > 0.05, "the Stop does");
}
