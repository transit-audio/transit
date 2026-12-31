//! A live input that may carry the output this plan plays, through the device callback: the
//! output comes back on the input's own channels, as a sound server returns it to an input it
//! connected to that output's monitor. Every callback is measured for heap use.
use super::*;
use crate::input_source::InputSource;
use crate::record::InputRing;
use transit_model::{ChannelFormat, Insert, Route, Session, TrackKind};

const BLOCK: usize = 480;
const OUTS: usize = 4;
/// What the input carries besides the return.
const OTHER: f32 = 0.05;

/// `blocks` callbacks of `session` on a stereo input of `source` whose return is the whole
/// output, `on` once the user turned it on. The device's output, planar.
fn returned(session: &Session, source: InputSource, on: bool, blocks: usize) -> Vec<Vec<f32>> {
    let io = transit_model::IoMap::for_device("ALSA", "default", 2, OUTS as u16);
    let (mut control, mut audio, _shared) = fixture_on(48_000, 48_000, Arc::new(Session::default()), 1, OUTS as u16, Some(io));
    let ring = InputRing::new(2, 48_000);
    ring.set_source(source);
    ring.connect_input(None);
    if on {
        let now = ring.input_monitoring().unwrap();
        assert!(ring.choose_input_monitoring(now.connection, true));
    }
    control.request(Arc::new(session.clone()), Some(Arc::clone(&ring))).unwrap();
    control.service(&mut make);
    let mut planar: Vec<Vec<f32>> = (0..OUTS).map(|_| Vec::with_capacity(blocks * BLOCK)).collect();
    let mut input = vec![OTHER; BLOCK * 2];
    let mut out = vec![0.0f32; BLOCK * OUTS];
    for k in 0..blocks {
        ring.push(&input);
        out.fill(f32::NAN);
        let ((), heap) = measure(|| audio.fill(&mut out, OUTS, &mut plan_bridge::callback_scope(), &mut action_lane::callback_scope()).unwrap());
        assert!(heap.is_zero(), "callback {k}: {heap:?}");
        control.service(&mut make);
        for (back, frame) in input.as_chunks_mut::<2>().0.iter_mut().zip(out.as_chunks::<OUTS>().0) {
            frame.iter().enumerate().for_each(|(c, v)| planar[c].push(*v));
            *back = [frame[0] + frame[2] + OTHER, frame[1] + frame[3] + OTHER];
        }
    }
    control.retire(audio.plans, audio.actions);
    planar
}

fn peak(channels: &[Vec<f32>]) -> f32 {
    channels.iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()))
}

/// An armed stereo track on `input`, its fader at +6 dB.
fn armed(input: Route) -> (Session, transit_model::TrackId) {
    let mut s = Session::default();
    s.edit.click = false;
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Take"));
    let m = &mut s.track_mut(t).unwrap().mixer;
    (m.record_arm, m.input, m.volume_db) = (true, input, 6.0);
    (s, t)
}

fn never_played(session: &Session, what: &str) {
    let heard = returned(session, InputSource::Managed, true, 200);
    assert!(peak(&heard) >= 1.0, "{what}: turned on, the returned output adds up to full scale ({})", peak(&heard));
    for source in [InputSource::Managed, InputSource::MonitorOf("Speakers".into())] {
        let out = returned(session, source.clone(), false, 200);
        assert!(out.iter().flatten().all(|v| *v == 0.0), "{what}, {source:?}: every device channel is silence ({})", peak(&out));
    }
}

#[test]
fn an_input_that_returns_the_output_never_plays_it_back_until_it_is_turned_on() {
    for route in [Route::None, Route::Hardware("In 1-2".into())] {
        let (mut s, t) = armed(route.clone());
        never_played(&s, &format!("armed, {route:?}"));
        let m = &mut s.track_mut(t).unwrap().mixer;
        (m.record_arm, m.input_monitor) = (false, true);
        never_played(&s, &format!("input monitoring, {route:?}"));
    }
}

/// A hardware insert's return reads the input too: with the send going out beside it the pair is
/// the loop, on a track that listens to nothing.
#[test]
fn a_hardware_insert_returns_silence_from_an_input_that_is_not_heard() {
    let mut s = Session::default();
    s.edit.click = false;
    let t = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    let m = &mut s.track_mut(t).unwrap().mixer;
    (m.volume_db, m.inserts[0]) = (6.0, Some(Insert::hardware("Out 3-4", "In 1-2")));
    never_played(&s, "a hardware insert's return");
}
