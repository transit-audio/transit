//! A Stop applied while the transport is already stopped resets the mix like any other Stop: a
//! track silenced by a failed plug-in sounds again from the next callback, without playback
//! having begun, and is silenced again when the plug-in fails again.
use super::fakes::FAILSWITCH;
use super::*;

/// The peak of the left channel over `callbacks` callbacks of 480 frames.
fn peak(control: &mut Control<Command, ActionResult>, audio: &mut Audio, callbacks: usize) -> f32 {
    let mut peak = 0.0f32;
    for _ in 0..callbacks {
        let mut out = vec![0.0f32; 480 * 2];
        fill(audio, &mut out);
        control.service(&mut make);
        peak = out.as_chunks::<2>().0.iter().fold(peak, |m, f| if f[0].abs() > m || f[0].is_nan() { f[0].abs() } else { m });
    }
    peak
}

#[test]
fn a_stop_while_stopped_reopens_a_track_silenced_by_a_failed_plugin() {
    let mut session = Session::default();
    session.edit.click = false;
    let track = session.add_track(transit_model::TrackKind::Audio, transit_model::ChannelFormat::Stereo, None);
    // A steady tone that sounds while the transport is stopped, through the insert that fails.
    session.track_mut(track).unwrap().mixer.inserts.push(Some(transit_model::Insert::new("signal_generator")));
    session.track_mut(track).unwrap().mixer.inserts.push(Some(transit_model::Insert::new("clap:test.failswitch")));
    let (mut control, mut audio, shared) = fixture_session(48_000, Arc::new(session));
    FAILSWITCH.store(false, Ordering::Relaxed);
    fill(&mut audio, &mut [0.0; 8]);
    control.service(&mut make);
    let sounding = peak(&mut control, &mut audio, 20);
    assert!(sounding > 0.01, "the tone sounds while stopped: {sounding}");
    for round in 0..2 {
        FAILSWITCH.store(true, Ordering::Relaxed);
        let _ = peak(&mut control, &mut audio, 2);
        FAILSWITCH.store(false, Ordering::Relaxed);
        // The converter still holds a few frames from before the failure; then nothing.
        let _ = peak(&mut control, &mut audio, 4);
        assert_eq!(peak(&mut control, &mut audio, 20), 0.0, "round {round}: silenced, and it stays so while stopped");
        assert!(!shared.playing.load(Ordering::Relaxed));
        let position = shared.position.load(Ordering::Relaxed);
        control.stop().unwrap();
        let _ = peak(&mut control, &mut audio, 4);
        let back = peak(&mut control, &mut audio, 20);
        assert!((back - sounding).abs() < sounding * 0.05, "round {round}: the tone is back after the Stop: {back} against {sounding}");
        assert!(!shared.playing.load(Ordering::Relaxed), "round {round}: still stopped");
        assert_eq!(shared.position.load(Ordering::Relaxed), position, "round {round}: the position did not move");
    }
    control.retire(audio.plans, audio.actions);
}
