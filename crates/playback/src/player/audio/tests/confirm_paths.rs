//! Confirmation across every path at the Player (#614 design j.3 and b.6): the judges'
//! counterexamples to one representative path, as named tests. Today's writer follows one path
//! (the output edge, the first reader of a bus, Main only), so each test here is committed red
//! until the commit of the design's plan (section k) that builds what it needs, in the branch's
//! stated form: `#[should_panic]` whose `expected` is the exact assertion message of the design's
//! reason, prefixed "RED UNTIL"; any other failure does not match and fails the test. The commit
//! that makes a test pass removes its attribute.
//!
//! Rig: a 48 kHz session at a 44.1 kHz device, 128-frame callbacks, playing from 96,000; the
//! writing track writes Volume (a step published at the third callback); the converted Locate to
//! 5,000 at the ninth callback discards output `[1098, 1115)`; sixteen callbacks in all.
use super::*;
use transit_mix::{StampKind, WriteStamp};
use transit_model::{AutoParam, AutomationMode, ChannelFormat, Insert, Route, SendSlot, TrackId, TrackKind};

/// Plays the rig with the session `build` makes (it returns the writing track), compensation as
/// `build` sets it: every report and the omissions by reason.
fn play(build: impl Fn(&mut Session) -> TrackId) -> (Vec<WriteStamp>, transit_mix::WriteOmissions) {
    let mut session = Session::default();
    session.edit.click = false;
    let t = build(&mut session);
    {
        let m = &mut session.track_mut(t).unwrap().mixer;
        m.automation_mode = AutomationMode::Touch;
        m.writing = vec![AutoParam::Volume];
    }
    session.write_serial = 1;
    let (mut control, mut audio, _shared) = fixture_rates(44_100, 48_000, Arc::new(session.clone()), 1);
    let mut buffer = vec![0.0f32; 128];
    fill(&mut audio, &mut buffer);
    control.service(&mut make);
    control.send_action(Command::Play { from: 96_000, end: None, looped: None }, true).unwrap();
    let mut stamps = Vec::new();
    let mut buffer = vec![0.0f32; 256];
    for k in 0..16 {
        if k == 2 {
            session.write_serial = 2;
            control.request(Arc::new(session.clone()), None).unwrap();
            control.service(&mut make);
        }
        if k == 8 {
            control.send_action(Command::Locate(5_000), true).unwrap();
        }
        fill(&mut audio, &mut buffer);
        control.service(&mut make);
        control.sessions.bridge.take_write_stamps(&mut stamps);
    }
    let omissions = control.sessions.bridge.write_stamps_omissions();
    control.retire(audio.plans, audio.actions);
    (stamps, omissions)
}

/// The heard cuts of a stream: kind, source ordinal, position.
fn cuts(v: &[WriteStamp]) -> Vec<(StampKind, i64, i64)> {
    v.iter().filter(|x| !x.unheard && matches!(x.kind, StampKind::End | StampKind::Start)).map(|x| (x.kind, x.ordinal.get(), x.at)).collect()
}

/// A bus and an aux reading it with a `latency`-sample insert (none at 0), its output to Main.
fn latent_aux(s: &mut Session, latency: usize) -> transit_model::BusId {
    let bus = s.add_bus("b", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    let m = &mut s.track_mut(aux).unwrap().mixer;
    m.input = Route::Bus(bus);
    m.output = Route::Main;
    if latency > 0 {
        m.inserts.push(Some(Insert::new(format!("clap:test.lat.{latency}"))));
    }
    bus
}

/// A post-fader send at 0 dB into `bus`.
fn send(bus: transit_model::BusId) -> Option<SendSlot> {
    let mut x = SendSlot::new(Route::Bus(bus));
    x.level_db = 0.0;
    Some(x)
}

/// The writing track reaches Main twice with delay compensation off: through its output (0) and
/// through a post-fader send into an aux holding `latency`.
fn two_paths(latency: usize) -> impl Fn(&mut Session) -> TrackId {
    move |s: &mut Session| {
        s.edit.delay_compensation = false;
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let bus = latent_aux(s, latency);
        s.track_mut(t).unwrap().mixer.sends = vec![send(bus)];
        t
    }
}

/// b.6, the {0, 960} row (design (k) item 1's alternate-path survival example): the Locate
/// discards output `[1098, 1115)` on the zero path, but applications 1,098 to 1,114 are heard 960
/// samples later through the aux, so no discard cut is published: only the material jump (End
/// 1,114, heard at 2,074; Start 1,115 at 5,000). Today the one path is the output edge, so 1,098
/// to 1,114 are taken as discarded and the ride is cut at 1,097.
#[test]
#[should_panic(expected = "RED UNTIL design k commit 6 (fan-out): applications 1,098 to 1,114 survive through the 960 path")]
fn an_alternate_path_carries_the_applications_a_locate_discarded_on_the_zero_path() {
    let (v, omitted) = play(two_paths(960));
    assert_eq!(omitted, transit_mix::WriteOmissions::default(), "a proven discard is no omission");
    assert_eq!(
        cuts(&v),
        vec![(StampKind::End, 1_114, 97_114), (StampKind::Start, 1_115, 5_000)],
        "RED UNTIL design k commit 6 (fan-out): applications 1,098 to 1,114 survive through the 960 path: {v:?}"
    );
}

/// b.6, the {0, 5} row: the union of the two paths' losses is 1,098 to 1,109 (the 5-sample path
/// presents 1,110 to 1,114 at 1,115 to 1,119): End 1,097 and Start 1,110, then the material jump.
/// Today the ride is cut at 1,097 and starts again only at the jump.
#[test]
#[should_panic(expected = "RED UNTIL design k commit 6 (fan-out): the hole is 1,098 to 1,109")]
fn two_close_paths_leave_the_hole_1098_to_1109() {
    let (v, omitted) = play(two_paths(5));
    assert_eq!(omitted, transit_mix::WriteOmissions::default(), "a proven discard is no omission");
    assert_eq!(
        cuts(&v),
        vec![(StampKind::End, 1_097, 97_097), (StampKind::Start, 1_110, 97_110), (StampKind::End, 1_114, 97_114), (StampKind::Start, 1_115, 5_000)],
        "RED UNTIL design k commit 6 (fan-out): the hole is 1,098 to 1,109: {v:?}"
    );
}

/// A track heard on Main only through a post-fader send (its output goes nowhere) is written like
/// one routed to Main: nothing is omitted. Today the output edge is the one path and it is
/// unrouted, so the whole ride is omitted.
#[test]
#[should_panic(expected = "RED UNTIL design k commit 7 (sends): a ride heard through a post-fader send is written")]
fn a_track_heard_only_through_a_post_fader_send_is_written() {
    let (v, omitted) = play(|s: &mut Session| {
        s.edit.delay_compensation = true;
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let bus = latent_aux(s, 0);
        let m = &mut s.track_mut(t).unwrap().mixer;
        m.output = Route::None;
        m.sends = vec![send(bus)];
        t
    });
    let written = v.iter().any(|x| !x.unheard && x.kind == StampKind::Applied);
    // Red only for the design's reason (the output edge, the one path today, is unrouted):
    // every omission is counted unrouted, nothing unsettled or unconfirmed. Any other cause fails
    // this assertion, not the expected one.
    assert!(
        written || (omitted.unrouted > 0 && omitted.unsettled == 0 && omitted.unconfirmed == 0),
        "red for another reason than the single unrouted path: {omitted:?} {v:?}"
    );
    assert!(written, "RED UNTIL design k commit 7 (sends): a ride heard through a post-fader send is written: {v:?}");
    assert_eq!(omitted, transit_mix::WriteOmissions::default(), "nothing omitted");
}

/// A bus read by two auxes, the first in track order with no output, the second to Main: the
/// writer's output into the bus is heard through the second reader and written. Today the first
/// reader is the one path, unrouted, so the ride is omitted.
#[test]
#[should_panic(expected = "RED UNTIL design k commit 6 (fan-out): a ride heard through a later reader of its bus is written")]
fn a_ride_heard_through_the_second_reader_of_a_bus_is_written() {
    let (v, omitted) = play(|s: &mut Session| {
        s.edit.delay_compensation = true;
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let bus = s.add_bus("b", ChannelFormat::Stereo);
        for output in [Route::None, Route::Main] {
            let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
            let m = &mut s.track_mut(aux).unwrap().mixer;
            m.input = Route::Bus(bus);
            m.output = output;
        }
        s.track_mut(t).unwrap().mixer.output = Route::Bus(bus);
        t
    });
    let written = v.iter().any(|x| !x.unheard && x.kind == StampKind::Applied);
    // Red only for the design's reason (the bus's first reader, the one path today, has no output):
    // every omission is counted unrouted, nothing unsettled or unconfirmed. Any other cause fails
    // this assertion, not the expected one.
    assert!(
        written || (omitted.unrouted > 0 && omitted.unsettled == 0 && omitted.unconfirmed == 0),
        "red for another reason than the single unrouted path: {omitted:?} {v:?}"
    );
    assert!(written, "RED UNTIL design k commit 6 (fan-out): a ride heard through a later reader of its bus is written: {v:?}");
    assert_eq!(omitted, transit_mix::WriteOmissions::default(), "nothing omitted");
}

/// Control for the rig: with one path to Main (no send) the same Locate cuts at 1,097 and 1,115
/// and omits nothing, as the existing single-path tests pin; the two-path tests differ from it
/// only by the second path.
#[test]
fn one_path_to_main_cuts_at_the_discard() {
    let (v, omitted) = play(|s: &mut Session| {
        s.edit.delay_compensation = false;
        s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None)
    });
    assert_eq!(omitted, transit_mix::WriteOmissions::default());
    assert_eq!(cuts(&v), vec![(StampKind::End, 1_097, 97_097), (StampKind::Start, 1_115, 5_000)], "{v:?}");
}
