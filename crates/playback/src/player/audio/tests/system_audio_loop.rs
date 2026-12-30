//! System Audio that records the output this plan plays to, through the device callback: the
//! device's output comes back as the System Audio pair of the live input, as a loopback capture
//! of that output returns it, and an armed track on that input plays to the device.
//!
//! Each case runs the same session twice. With the pair heard (the capture records another
//! output; the return is still fed, to show the route carries the input and the loop closes) the
//! route's device channels carry it. With the pair not heard (it records this output, or which
//! output it records is not known) every device channel is silence, by every route. Every
//! callback is measured for heap use.
use super::*;
use crate::record::InputRing;
use crate::system_audio::Monitoring;
use std::collections::VecDeque;
use transit_model::{ChannelFormat, Insert, IoMap, Route, SYSTEM_AUDIO_PATH, SendSlot, TrackId, TrackKind};

const BLOCK: usize = 480;
/// The device: two inputs and four outputs. The pair follows the device's inputs.
const INS: usize = 2;
const OUTS: usize = 4;
/// What the computer plays besides the session, on both channels of the pair: about -26 dBFS.
const OTHER: f32 = 0.05;
/// Blocks between an output block and its return, before the live input's own delay.
const DELAY: usize = 2;

/// An armed stereo track recording System Audio, playing to Main.
fn armed() -> (Session, TrackId) {
    let mut s = Session::default();
    s.edit.click = false;
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Sampled"));
    let m = &mut s.track_mut(t).unwrap().mixer;
    (m.record_arm, m.input) = (true, Route::Hardware(SYSTEM_AUDIO_PATH.into()));
    (s, t)
}

/// An aux track from `bus` to `output`.
fn aux(s: &mut Session, bus: transit_model::BusId, output: Route) -> TrackId {
    let a = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    let m = &mut s.track_mut(a).unwrap().mixer;
    (m.input, m.output) = (Route::Bus(bus), output);
    a
}

/// `blocks` stopped callbacks of `session` on the device, its whole output returned as the
/// pair (every left device channel on the pair's left, every right one on its right) beside
/// [`OTHER`]. `monitoring` is what the output made of the pair (`None`: nothing judged it).
/// The device's output, planar by device channel.
fn returned(session: &Session, monitoring: Option<Monitoring>, blocks: usize) -> Vec<Vec<f32>> {
    let mut io = IoMap::for_device("WASAPI", "Speakers", INS as u16, OUTS as u16);
    io.system_audio = Some(INS as u16);
    let (mut control, mut audio, _shared) = fixture_on(48_000, 48_000, Arc::new(Session::default()), 1, OUTS as u16, Some(io));
    let ring = InputRing::new(INS + 2, 48_000);
    ring.set_system_channel(INS);
    if let Some(monitoring) = monitoring {
        ring.set_system_monitoring(monitoring);
    }
    control.request(Arc::new(session.clone()), Some(Arc::clone(&ring))).unwrap();
    control.service(&mut make);
    let mut line: VecDeque<Vec<[f32; 2]>> = (0..DELAY).map(|_| vec![[0.0; 2]; BLOCK]).collect();
    let mut planar: Vec<Vec<f32>> = (0..OUTS).map(|_| Vec::with_capacity(blocks * BLOCK)).collect();
    let mut input = vec![0.0f32; BLOCK * (INS + 2)];
    let mut out = vec![0.0f32; BLOCK * OUTS];
    for k in 0..blocks {
        let back = line.pop_front().unwrap();
        for (frame, back) in input.as_chunks_mut::<{ INS + 2 }>().0.iter_mut().zip(&back) {
            (frame[INS], frame[INS + 1]) = (back[0] + OTHER, back[1] + OTHER);
        }
        ring.push(&input);
        out.fill(f32::NAN);
        let ((), heap) = measure(|| audio.fill(&mut out, OUTS, &mut plan_bridge::callback_scope(), &mut action_lane::callback_scope()).unwrap());
        assert!(heap.is_zero(), "callback {k}: {heap:?}");
        control.service(&mut make);
        let mut back = Vec::with_capacity(BLOCK);
        for frame in out.as_chunks::<OUTS>().0 {
            frame.iter().enumerate().for_each(|(c, v)| planar[c].push(*v));
            back.push([frame[0] + frame[2], frame[1] + frame[3]]);
        }
        line.push_back(back);
    }
    control.retire(audio.plans, audio.actions);
    planar
}

fn peak(channel: &[f32]) -> f32 {
    channel.iter().fold(0.0f32, |m, x| m.max(x.abs()))
}

/// Every state in which the pair is not heard: each reason, and a ring nothing judged.
const NOT_HEARD: [Option<Monitoring>; 6] = [
    Some(Monitoring::OwnOutput),
    Some(Monitoring::Unknown),
    Some(Monitoring::AsioSession),
    Some(Monitoring::NoOutput),
    Some(Monitoring::NotChecked),
    None,
];

/// Every not-heard state leaves every device channel of `session` exactly silent; heard, the
/// device channels `carrying` carry the pair.
fn never_played(session: &Session, carrying: &[usize], what: &str) {
    let heard = returned(session, Some(Monitoring::Heard), 60);
    for c in carrying {
        assert!(peak(&heard[*c]) > OTHER / 2.0, "{what}: heard, device channel {c} carries the input ({})", peak(&heard[*c]));
    }
    for state in NOT_HEARD {
        let out = returned(session, state, 60);
        for (c, channel) in out.iter().enumerate() {
            assert!(channel.iter().all(|v| *v == 0.0), "{what}, {state:?}: device channel {c} is silence ({})", peak(channel));
        }
    }
}

/// The direct loop: the armed track plays the pair to Main, Main is what the pair records. Heard
/// at a fader above unity it reaches full scale and stays there; not heard, the output is
/// silence however long it runs and wherever the fader sits.
#[test]
fn an_armed_track_on_system_audio_of_its_own_output_never_plays_it_back() {
    for fader_db in [0.0f32, 6.0, 12.0] {
        let (mut s, t) = armed();
        s.track_mut(t).unwrap().mixer.volume_db = fader_db;
        let heard = returned(&s, Some(Monitoring::Heard), 400);
        let last = peak(&heard[0][heard[0].len() - 4 * BLOCK..]);
        assert!(last >= 1.0, "fader {fader_db:+} dB, heard: the returned output adds up to full scale (last {last})");
        for state in NOT_HEARD {
            let out = returned(&s, state, 400);
            assert!(out.iter().flatten().all(|v| *v == 0.0), "fader {fader_db:+} dB, {state:?}: the output is silence");
        }
    }
}

/// Input monitoring on the track changes nothing: the pair is withheld from the input itself.
#[test]
fn input_monitoring_does_not_play_it_either() {
    let (mut s, t) = armed();
    s.track_mut(t).unwrap().mixer.input_monitor = true;
    never_played(&s, &[0, 1], "armed and input monitoring");
    s.track_mut(t).unwrap().mixer.record_arm = false;
    never_played(&s, &[0, 1], "input monitoring alone");
}

#[test]
fn a_send_does_not_carry_it() {
    let (mut s, t) = armed();
    let bus = s.add_bus("Bus 1-2", ChannelFormat::Stereo);
    aux(&mut s, bus, Route::Main);
    let m = &mut s.track_mut(t).unwrap().mixer;
    // The track's own output goes nowhere: only its send, taken before the fader, plays.
    m.output = Route::None;
    m.sends[0] = Some(SendSlot { level_db: 0.0, pre_fader: true, ..SendSlot::new(Route::Bus(bus)) });
    never_played(&s, &[0, 1], "a pre-fader send to a bus");
}

#[test]
fn a_bus_does_not_carry_it() {
    let (mut s, t) = armed();
    let bus = s.add_bus("Bus 1-2", ChannelFormat::Stereo);
    aux(&mut s, bus, Route::Main);
    s.track_mut(t).unwrap().mixer.output = Route::Bus(bus);
    never_played(&s, &[0, 1], "an output to a bus");
}

#[test]
fn a_chain_of_two_aux_tracks_does_not_carry_it() {
    let (mut s, t) = armed();
    let (first, second) = (s.add_bus("Bus 1-2", ChannelFormat::Stereo), s.add_bus("Bus 3-4", ChannelFormat::Stereo));
    aux(&mut s, first, Route::Bus(second));
    aux(&mut s, second, Route::Main);
    s.track_mut(t).unwrap().mixer.output = Route::Bus(first);
    never_played(&s, &[0, 1], "two aux tracks in a row");
}

#[test]
fn the_master_fader_does_not_carry_it() {
    let (mut s, _) = armed();
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(master).unwrap().mixer.volume_db = 6.0;
    never_played(&s, &[0, 1], "through the master fader");
}

/// Another output path of the same device is the same endpoint: the pair records it too.
#[test]
fn another_output_path_of_the_device_does_not_carry_it() {
    let (mut s, t) = armed();
    s.track_mut(t).unwrap().mixer.output = Route::Hardware("Out 3-4".into());
    never_played(&s, &[2, 3], "an output to Out 3-4");
    // Nor a send straight to that path.
    let m = &mut s.track_mut(t).unwrap().mixer;
    m.output = Route::None;
    m.sends[0] = Some(SendSlot { level_db: 0.0, pre_fader: true, ..SendSlot::new(Route::Hardware("Out 3-4".into())) });
    never_played(&s, &[2, 3], "a send to Out 3-4");
}

/// A hardware insert on the armed track sends the strip's signal to an output path of the device.
#[test]
fn a_hardware_insert_send_does_not_carry_it() {
    let (mut s, t) = armed();
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::hardware("Out 3-4", "In 1-2"));
    never_played(&s, &[2, 3], "a hardware insert sending on Out 3-4");
}

/// The control: an ordinary hardware input beside the pair is monitored as ever, whatever the
/// pair's state, and the pair's samples are not in it.
#[test]
fn an_ordinary_input_of_the_same_device_is_still_monitored() {
    let mut s = Session::default();
    s.edit.click = false;
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Mic"));
    let m = &mut s.track_mut(t).unwrap().mixer;
    (m.record_arm, m.input) = (true, Route::Hardware("In 1-2".into()));
    let mut outputs = Vec::new();
    for state in std::iter::once(Some(Monitoring::Heard)).chain(NOT_HEARD) {
        let mut io = IoMap::for_device("WASAPI", "Speakers", INS as u16, OUTS as u16);
        io.system_audio = Some(INS as u16);
        let (mut control, mut audio, _shared) = fixture_on(48_000, 48_000, Arc::new(Session::default()), 1, OUTS as u16, Some(io));
        let ring = InputRing::new(INS + 2, 48_000);
        ring.set_system_channel(INS);
        if let Some(state) = state {
            ring.set_system_monitoring(state);
        }
        control.request(Arc::new(s.clone()), Some(Arc::clone(&ring))).unwrap();
        control.service(&mut make);
        // The microphone on the device's own inputs, something else on the pair.
        let input: Vec<f32> = (0..BLOCK).flat_map(|_| [0.25, -0.125, 0.5, 0.5]).collect();
        let mut all = Vec::new();
        for _ in 0..40 {
            ring.push(&input);
            let mut out = vec![f32::NAN; BLOCK * OUTS];
            audio.fill(&mut out, OUTS, &mut plan_bridge::callback_scope(), &mut action_lane::callback_scope()).unwrap();
            control.service(&mut make);
            all.extend(out);
        }
        control.retire(audio.plans, audio.actions);
        let last = &all[all.len() - OUTS..];
        assert_eq!(last, [0.25, -0.125, 0.0, 0.0], "{state:?}: the microphone is heard on Main, alone");
        outputs.push(all);
    }
    assert!(outputs.windows(2).all(|pair| pair[0] == pair[1]), "the pair's state changes nothing for another input");
}

/// The state is read every block: a pair that was heard stops within the block after the output
/// says it records this output, and nothing of it is played after that.
#[test]
fn a_pair_that_becomes_this_output_stops_at_the_next_block() {
    let (s, _) = armed();
    let mut io = IoMap::for_device("WASAPI", "Speakers", INS as u16, OUTS as u16);
    io.system_audio = Some(INS as u16);
    let (mut control, mut audio, _shared) = fixture_on(48_000, 48_000, Arc::new(Session::default()), 1, OUTS as u16, Some(io));
    let ring = InputRing::new(INS + 2, 48_000);
    ring.set_system_channel(INS);
    ring.set_system_monitoring(Monitoring::Heard);
    control.request(Arc::new(s), Some(Arc::clone(&ring))).unwrap();
    control.service(&mut make);
    let input: Vec<f32> = (0..BLOCK).flat_map(|_| [0.0, 0.0, 0.5, 0.5]).collect();
    let block = |audio: &mut Audio, control: &mut Control<Command, ActionResult>| {
        ring.push(&input);
        let mut out = vec![f32::NAN; BLOCK * OUTS];
        let ((), heap) = measure(|| audio.fill(&mut out, OUTS, &mut plan_bridge::callback_scope(), &mut action_lane::callback_scope()).unwrap());
        assert!(heap.is_zero(), "{heap:?}");
        control.service(&mut make);
        peak(&out)
    };
    let heard = (0..40).fold(0.0f32, |m, _| m.max(block(&mut audio, &mut control)));
    assert!(heard > 0.4, "heard while it records another output: {heard}");
    ring.set_system_monitoring(Monitoring::OwnOutput);
    // The output converter holds rendered frames of the blocks before the change; after them, silence.
    let tail: Vec<f32> = (0..8).map(|_| block(&mut audio, &mut control)).collect();
    assert!(tail[4..].iter().all(|p| *p == 0.0), "silence once the blocks rendered before the change have played: {tail:?}");
    control.retire(audio.plans, audio.actions);
}
