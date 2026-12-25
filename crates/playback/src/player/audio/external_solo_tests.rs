//! #818 on the external MIDI path: a track inside a soloed group sends its clip notes, as a track
//! inside a soloed group is heard in the mix; a track outside the group is soloed out; a mute
//! beats the group's solo; an inactive group's solo solos nothing. The members' own solo buttons
//! are never set.
#![allow(clippy::unwrap_used)]

use super::*;
use transit_model::{AutoParam, AutomationLane, AutomationPoint, ChannelFormat, Clip, ClipId, MidiOutChannel, MidiOutPort, TrackId, TrackKind};

/// A group `G` holding the bare MIDI-out track `In`, and `Out` outside it; each track has a note
/// at frame 0 for its own port channel.
fn session() -> (Session, TrackId, TrackId, TrackId) {
    let mut s = Session::default();
    let g = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("G"));
    let mut add = |name: &str, channel: u8, clip: u64| {
        let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, Some(name));
        // Playback does not depend on the sequence crate; the clip's sequence comes from its JSON.
        let seq = serde_json::from_value(serde_json::json!({"notes": [
            {"pitch": 60, "velocity": 100, "release_velocity": 64, "channel": 0, "start": 0, "length": transit_time::TICKS_PER_QUARTER},
        ], "ctrls": []}))
        .unwrap();
        let track = s.track_mut(t).unwrap();
        track.playlist_mut().unwrap().clips.push(Clip::midi(ClipId(clip), "phrase", 0, 4 * 24_000, seq));
        track.midi_output = MidiOutput::External { port: MidiOutPort::default(), channel: MidiOutChannel::Channel(channel), offset_ms: 0.0 };
        t
    };
    let inside = add("In", 0, 1);
    let outside = add("Out", 1, 2);
    s.track_mut(inside).unwrap().folder = Some(g);
    (s, g, inside, outside)
}

/// The tracks whose note-on went out in the first block.
fn sent(s: &Session) -> Vec<u64> {
    let (out, mut rx) = crate::player::midi_out::test_ring(1024);
    let mut external = External::new(out);
    let block = Block {
        playing: true,
        position: 0,
        frames: 64,
        host_ns: Some(1_000_000_000),
        delay_ns: 0,
        ns_per_frame: 1e9 / 48_000.0,
        plan: PlanGeneration::from_raw(1),
    };
    external.block(s, block);
    let mut ons = Vec::new();
    while let Ok(e) = rx.pop() {
        if e.kind == Kind::Message && e.bytes[0] & 0xF0 == 0x90 {
            ons.push(e.track);
        }
    }
    ons.sort_unstable();
    ons
}

#[test]
fn a_track_inside_a_soloed_group_sends_and_one_outside_does_not() {
    let (s, g, inside, outside) = session();
    assert_eq!(sent(&s), [inside.0, outside.0], "nothing soloed: both play");
    let mut soloed = s.clone();
    soloed.track_mut(g).unwrap().mixer.solo = true;
    assert_eq!(sent(&soloed), [inside.0], "G soloed: its member plays, the track outside is soloed out");
    assert!(!soloed.track(inside).unwrap().mixer.solo, "the member's own solo is not set");
    let mut muted = soloed.clone();
    muted.track_mut(inside).unwrap().mixer.mute = true;
    assert!(sent(&muted).is_empty(), "a mute beats the group's solo");
    // An inactive group's solo solos nothing: with nothing else soloed both play, as in the mix,
    // which counts only active tracks' solos.
    let mut inactive = soloed.clone();
    inactive.track_mut(g).unwrap().inactive = true;
    assert_eq!(sent(&inactive), [inside.0, outside.0], "an inactive group's solo solos nothing");
    // With another track soloed as well, the inactive group's member stays soloed out.
    inactive.track_mut(outside).unwrap().mixer.solo = true;
    assert_eq!(sent(&inactive), [outside.0], "an inactive group's solo does not open its member");
    // An inactive soloed track that is not a group: the same.
    let mut gone = s.clone();
    gone.track_mut(g).unwrap().folder = None;
    gone.track_mut(g).unwrap().kind = TrackKind::Audio;
    gone.track_mut(g).unwrap().mixer.solo = true;
    gone.track_mut(g).unwrap().inactive = true;
    assert_eq!(sent(&gone), [inside.0, outside.0], "an inactive soloed track solos nothing");
}

/// Solo-safe on a group's header protects its hardware members from another track's Solo, at any depth
/// while the group is active, and no Mute gives way (the maintainer's ruling of 2026-12-22).
#[test]
fn a_solo_safe_group_protects_its_hardware_member_from_solo_and_not_from_a_mute() {
    let (mut s, g, inside, outside) = session();
    let outer = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Outer"));
    s.track_mut(g).unwrap().folder = Some(outer);
    s.track_mut(outside).unwrap().mixer.solo = true;
    assert_eq!(sent(&s), [outside.0], "soloed out");
    for header in [g, outer] {
        let mut x = s.clone();
        x.track_mut(header).unwrap().mixer.solo_safe = true;
        assert_eq!(sent(&x), [inside.0, outside.0], "the group solo-safe");
        for muted in [inside, g, outer] {
            let mut y = x.clone();
            y.track_mut(muted).unwrap().mixer.mute = true;
            assert_eq!(sent(&y), [outside.0], "a Mute keeps precedence");
        }
        x.track_mut(header).unwrap().inactive = true;
        assert_eq!(sent(&x), [outside.0], "an inactive group protects nothing");
    }
}

/// A mute beats solo on the external MIDI path as in the mix: the member's own mute, a muted group
/// around it at any depth, and its VCA's mute each silence its hardware notes, whether or not the
/// group is soloed. A muted group does not reach a track outside it.
#[test]
fn a_member_mute_a_group_mute_at_any_depth_and_a_vca_mute_silence_the_hardware_member() {
    let (mut s, g, inside, outside) = session();
    // An outer group around G: the member sits two folders down.
    let outer = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Outer"));
    s.track_mut(g).unwrap().folder = Some(outer);
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("VCA"));
    s.track_mut(inside).unwrap().mixer.vca = Some(vca.0);
    type Edit = fn(&mut Session, [TrackId; 4]);
    let mutes: [(&str, Edit); 3] = [
        ("G muted", |s, [g, ..]| s.track_mut(g).unwrap().mixer.mute = true),
        ("the outer group muted", |s, [_, outer, ..]| s.track_mut(outer).unwrap().mixer.mute = true),
        ("its VCA muted", |s, [.., vca, _]| s.track_mut(vca).unwrap().mixer.mute = true),
    ];
    for (what, mute) in mutes {
        for solo in [false, true] {
            let mut x = s.clone();
            mute(&mut x, [g, outer, vca, inside]);
            x.track_mut(g).unwrap().mixer.solo = solo;
            let want: &[u64] = if solo { &[] } else { &[outside.0] };
            assert_eq!(sent(&x), want, "{what}, G soloed: {solo}");
        }
    }
}

/// A VCA's Solo plays its assigned tracks on the external MIDI path too, without writing their own
/// solos; a mute still beats it; an inactive VCA's solo solos nothing; a group on a soloed VCA plays
/// its members.
#[test]
fn a_track_on_a_soloed_vca_sends_and_one_off_it_does_not() {
    let (mut s, g, inside, outside) = session();
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("VCA"));
    s.track_mut(outside).unwrap().mixer.vca = Some(vca.0);
    s.track_mut(vca).unwrap().mixer.solo = true;
    assert_eq!(sent(&s), [outside.0], "the VCA's track plays, the other is soloed out");
    assert!(!s.track(outside).unwrap().mixer.solo, "its own solo is not set");
    let mut muted = s.clone();
    muted.track_mut(outside).unwrap().mixer.mute = true;
    assert!(sent(&muted).is_empty(), "its own mute beats the VCA's solo");
    let mut off = s.clone();
    off.track_mut(vca).unwrap().inactive = true;
    assert_eq!(sent(&off), [inside.0, outside.0], "an inactive VCA's solo solos nothing");
    let mut on_group = s.clone();
    on_group.track_mut(outside).unwrap().mixer.vca = None;
    on_group.track_mut(g).unwrap().mixer.vca = Some(vca.0);
    assert_eq!(sent(&on_group), [inside.0], "a group on the soloed VCA plays its member");
}

/// Ruling under #818: a muted VCA assigned to a group also silences the group's hardware members
/// (the member itself is on no VCA), soloed or not, so a VCA that is both soloed and muted cannot
/// open hardware through the very folder it silences. A track outside the group is not reached.
#[test]
fn a_muted_vca_on_a_group_silences_the_groups_hardware_members() {
    let (mut s, g, inside, outside) = session();
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("VCA"));
    s.track_mut(g).unwrap().mixer.vca = Some(vca.0);
    s.track_mut(vca).unwrap().mixer.mute = true;
    assert_eq!(sent(&s), [outside.0], "the group's VCA muted: its member is silent, the track outside plays");
    s.track_mut(vca).unwrap().mixer.solo = true;
    assert!(sent(&s).is_empty(), "the VCA soloed and muted: its group's member stays silent, the outside track is soloed out");
    s.track_mut(vca).unwrap().inactive = true;
    s.track_mut(vca).unwrap().mixer.solo = false;
    assert_eq!(sent(&s), [inside.0, outside.0], "an inactive VCA controls nothing: its stored mute does not apply (ruling of 2026-12-14)");
}

/// Deactivating a group releases its membership mute, consistent with a VCA (the maintainer's rulings of
/// 2026-12-22 and 2026-12-14): the stored mute of either silences no hardware member while it is
/// inactive, nor does an active muted VCA through the inactive group on it; an active muted group
/// around the inactive one still does. Reactivated, the group silences its member as before.
#[test]
fn an_inactive_muted_group_and_an_inactive_muted_vca_silence_no_hardware_member() {
    let (s, g, inside, outside) = session();
    let mut x = s.clone();
    x.track_mut(g).unwrap().mixer.mute = true;
    x.track_mut(g).unwrap().inactive = true;
    assert_eq!(sent(&x), [inside.0, outside.0], "an inactive muted group");
    x.track_mut(g).unwrap().inactive = false;
    assert_eq!(sent(&x), [outside.0], "the group active again");
    let mut outer = s.clone();
    let o = outer.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Outer"));
    outer.track_mut(o).unwrap().mixer.mute = true;
    let g_in_outer = outer.track_mut(g).unwrap();
    g_in_outer.folder = Some(o);
    g_in_outer.inactive = true;
    assert_eq!(sent(&outer), [outside.0], "an active muted group around an inactive one");
    let mut on_vca = s.clone();
    let w = on_vca.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("W"));
    on_vca.track_mut(w).unwrap().mixer.mute = true;
    let g_on_w = on_vca.track_mut(g).unwrap();
    g_on_w.mixer.vca = Some(w.0);
    g_on_w.inactive = true;
    assert_eq!(sent(&on_vca), [inside.0, outside.0], "an inactive group on an active muted VCA");
    let mut y = s.clone();
    let vca = y.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("VCA"));
    y.track_mut(inside).unwrap().mixer.vca = Some(vca.0);
    y.track_mut(vca).unwrap().mixer.mute = true;
    y.track_mut(vca).unwrap().inactive = true;
    assert_eq!(sent(&y), [inside.0, outside.0], "an inactive muted VCA controls nothing");
}

/// A mute edit while an external note and the sustain pedal are held: no new note-on goes out after
/// the mute, the held note still ends at its own end (one note-off), and the pedal still lifts (a
/// release passes a mute), so nothing is left stuck on the hardware.
#[test]
fn a_group_mute_during_a_held_note_sends_no_new_notes_and_leaves_nothing_stuck() {
    use transit_midi::{CtrlEvent, CtrlKind, Note, Sequence};
    let q = transit_time::TICKS_PER_QUARTER;
    let (mut s, g, inside, _) = session();
    let note = |pitch: u8, start: i64, length: i64| Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length };
    let pedal = |tick: i64, value: i32| CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(64), value };
    let seq = Sequence { notes: vec![note(60, 0, 2 * q), note(62, q, q / 2)].into(), ctrls: vec![pedal(0, 127), pedal(3 * q / 2, 0)] };
    s.track_mut(inside).unwrap().playlist_mut().unwrap().clips[0] = Clip::midi(ClipId(1), "phrase", 0, 4 * 24_000, seq);
    let mut muted = s.clone();
    muted.track_mut(g).unwrap().mixer.mute = true;
    let (out, mut rx) = crate::player::midi_out::test_ring(4096);
    let mut external = External::new(out);
    let mut got: Vec<(u64, [u8; 3])> = Vec::new();
    let mut pos = 0i64;
    while pos < 4 * 24_000 {
        // The mute is adopted as a new plan at sample 12288, while note 60 and the pedal are held.
        let (sess, plan) = if pos < 12_288 { (&s, 1) } else { (&muted, 2) };
        let block = Block {
            playing: true,
            position: pos,
            frames: 512,
            host_ns: Some(1_000_000_000 + pos as u64 * 1_000),
            delay_ns: 0,
            ns_per_frame: 1_000.0,
            plan: PlanGeneration::from_raw(plan),
        };
        external.block(sess, block);
        while let Ok(e) = rx.pop() {
            if e.kind == Kind::Message && e.track == inside.0 {
                got.push(((e.at_ns - 1_000_000_000) / 1_000, e.bytes));
            }
        }
        pos += 512;
    }
    let ons: Vec<u8> = got.iter().filter(|(_, b)| b[0] & 0xF0 == 0x90 && b[2] > 0).map(|(_, b)| b[1]).collect();
    assert_eq!(ons, [60], "only the note started before the mute: {got:?}");
    let offs: Vec<(u64, u8)> = got.iter().filter(|(_, b)| b[0] & 0xF0 == 0x80).map(|(t, b)| (*t, b[1])).collect();
    assert_eq!(offs, [(48_000, 60)], "note 60 ends once, at its own end: {got:?}");
    let pedals: Vec<(u64, u8)> = got.iter().filter(|(_, b)| b[0] & 0xF0 == 0xB0 && b[1] == 64).map(|(t, b)| (*t, b[2])).collect();
    assert_eq!(pedals, [(0, 127), (36_000, 0)], "the pedal goes down before the mute and still lifts after it: {got:?}");
}

/// Gives `t` a Mute lane of `points`.
fn ride(s: &mut Session, t: TrackId, points: &[(i64, f32)]) {
    let mut lane = AutomationLane::new(AutoParam::Mute);
    lane.points = points.iter().map(|&(at, value)| AutomationPoint { at, value }).collect();
    s.track_mut(t).unwrap().automation.push(lane);
}

/// What the hardware track `t` sends, as (sample, bytes), over four beats in 512-sample blocks of the
/// session `at` gives for each position, each session a plan of its own.
fn sent_over<'a>(t: TrackId, at: impl Fn(i64) -> (&'a Session, u64)) -> Vec<(u64, [u8; 3])> {
    let (out, mut rx) = crate::player::midi_out::test_ring(4096);
    let mut external = External::new(out);
    let mut got = Vec::new();
    for k in 0..188i64 {
        let (sess, plan) = at(k * 512);
        let block = Block {
            playing: true,
            position: k * 512,
            frames: 512,
            host_ns: Some(1_000_000_000 + k as u64 * 512_000),
            delay_ns: 0,
            ns_per_frame: 1_000.0,
            plan: PlanGeneration::from_raw(plan),
        };
        external.block(sess, block);
        while let Ok(e) = rx.pop() {
            if e.kind == Kind::Message && e.track == t.0 {
                got.push(((e.at_ns - 1_000_000_000) / 1_000, e.bytes));
            }
        }
    }
    got
}

/// [`session`] with a phrase on the member: note 60 for two beats, note 62 on beat 1, note 64 on beat
/// 3, and a pedal from the start to beat 1.5; the group in an outer group, and a VCA.
fn phrase() -> (Session, [TrackId; 4]) {
    use transit_midi::{CtrlEvent, CtrlKind, Note, Sequence};
    let q = transit_time::TICKS_PER_QUARTER;
    let (mut s, g, inside, _) = session();
    let note = |pitch: u8, start: i64, length: i64| Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length };
    let pedal = |tick: i64, value: i32| CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(64), value };
    let seq = Sequence {
        notes: vec![note(60, 0, 2 * q), note(62, q, q / 2), note(64, 3 * q, q / 2)].into(),
        ctrls: vec![pedal(0, 127), pedal(3 * q / 2, 0)],
    };
    s.track_mut(inside).unwrap().playlist_mut().unwrap().clips[0] = Clip::midi(ClipId(1), "phrase", 0, 4 * 24_000, seq);
    let outer = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Outer"));
    s.track_mut(g).unwrap().folder = Some(outer);
    let v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("V"));
    (s, [g, outer, inside, v])
}

fn note_ons(sent: &[(u64, [u8; 3])]) -> Vec<(u64, u8)> {
    sent.iter().filter(|(_, b)| b[0] & 0xF0 == 0x90 && b[2] > 0).map(|(t, b)| (*t, b[1])).collect()
}

/// A Mute lane on a group, a VCA or the hardware track itself does to it exactly what the button there does when
/// it is pressed and released at the same samples: the same messages at the same times. No note starts
/// while it is muted, the note that sounds ends at its own end, the pedal lifts, nothing is left stuck,
/// and the next note after it opens is sent.
#[test]
fn a_mute_lane_sends_the_hardware_track_what_the_button_does() {
    let (s, [g, outer, inside, v]) = phrase();
    // Block edges, so that a press can land on the same sample: 24 and 118 blocks.
    let (from, to) = (12_288i64, 60_416i64);
    let on_vca = |t: TrackId| {
        let mut x = s.clone();
        x.track_mut(t).unwrap().mixer.vca = Some(v.0);
        x
    };
    for (what, s, on) in [
        ("its group", s.clone(), g),
        ("the group around its group", s.clone(), outer),
        ("a VCA on its group", on_vca(g), v),
        ("its VCA", on_vca(inside), v),
        ("the track itself", s.clone(), inside),
    ] {
        let mut pressed = s.clone();
        pressed.track_mut(on).unwrap().mixer.mute = true;
        let button = sent_over(inside, |pos| {
            if pos < from {
                (&s, 1)
            } else if pos < to {
                (&pressed, 2)
            } else {
                (&s, 3)
            }
        });
        let mut automated = s.clone();
        ride(&mut automated, on, &[(0, 0.0), (from, 1.0), (to, 0.0)]);
        let lane = sent_over(inside, |_| (&automated, 1));
        assert_eq!(note_ons(&button), [(0, 60), (72_000, 64)], "{what}, the button");
        assert_eq!(lane, button, "{what}: the lane against the button");
    }
}

/// A Mute lane that starts and stops applying under a sounding note, in a new plan each time (its group
/// or VCA activated and deactivated, automation switched on and Off, its Mute let go and held in Touch,
/// the lane made and deleted): nothing is sent at the change; the note's off goes out once, at its own
/// end, and the pedal's lift once, as when the button is pressed and released there; the note that begins
/// while the lane applies is not sent, and neither is an off for it.
#[test]
fn a_mute_lane_that_starts_and_stops_applying_leaves_a_sounding_hardware_note_its_one_off() {
    use transit_model::AutomationMode;
    let (s, [g, _, inside, v]) = phrase();
    let mut s = s;
    s.track_mut(g).unwrap().mixer.vca = Some(v.0);
    type Edit = fn(&mut Track);
    let ways: [(&str, Edit); 4] = [
        ("inactive", |t| t.inactive = true),
        ("automation Off", |t| t.mixer.automation_mode = AutomationMode::Off),
        ("held in Touch", |t| {
            t.mixer.automation_mode = AutomationMode::Touch;
            t.mixer.touched.push(AutoParam::Mute);
        }),
        ("the lane deleted", |t| t.automation.clear()),
    ];
    // Block edges: 24 and 72 blocks, while note 60 sounds (0 to 48,000).
    let over = |open: &Session, muted: &Session| {
        sent_over(inside, |pos| {
            if pos < 12_288 {
                (open, 1)
            } else if pos < 36_864 {
                (muted, 2)
            } else {
                (open, 3)
            }
        })
    };
    let mut pressed = s.clone();
    pressed.track_mut(g).unwrap().mixer.mute = true;
    let button = over(&s, &pressed);
    let of = |status: u8, sent: &[(u64, [u8; 3])]| sent.iter().filter(|(_, b)| b[0] & 0xF0 == status).map(|(t, b)| (*t, b[1])).collect::<Vec<_>>();
    assert_eq!(of(0x90, &button), [(0, 60), (72_000, 64)], "the button's note-ons");
    assert_eq!(of(0x80, &button), [(48_000, 60), (84_000, 64)], "one off for each, at its own end");
    assert_eq!(of(0xB0, &button), [(0, 64), (36_000, 64)], "the pedal goes down and lifts once");
    for on in [g, v, inside] {
        let mut muted = s.clone();
        ride(&mut muted, on, &[(0, 1.0)]);
        for (way, set) in ways.iter().filter(|(way, _)| on != inside || *way != "inactive") {
            let mut open = muted.clone();
            set(open.track_mut(on).unwrap());
            assert_eq!(over(&open, &muted), button, "{on:?}, {way}");
        }
    }
}

/// The lane is read at each event's own sample: a note on the sample it mutes is withheld, one on the
/// sample before is sent, and one on the sample it opens is sent, inside a block.
#[test]
fn a_mute_lane_cuts_hardware_notes_at_the_sample() {
    let (s, [g, _, inside, _]) = phrase();
    let ons = |points: &[(i64, f32)]| {
        let mut x = s.clone();
        ride(&mut x, g, points);
        note_ons(&sent_over(inside, |_| (&x, 1))).iter().map(|(_, n)| *n).collect::<Vec<_>>()
    };
    assert_eq!(ons(&[(0, 0.0), (24_000, 1.0), (24_100, 0.0)]), [60, 64], "muted on note 62's sample");
    assert_eq!(ons(&[(0, 0.0), (24_001, 1.0), (24_100, 0.0)]), [60, 62, 64], "muted one sample after it");
    assert_eq!(ons(&[(0, 0.0), (20_000, 1.0), (24_000, 0.0)]), [60, 62, 64], "open on its sample");
    let mut x = s.clone();
    ride(&mut x, g, &[(0, 1.0)]);
    x.track_mut(g).unwrap().inactive = true;
    assert_eq!(note_ons(&sent_over(inside, |_| (&x, 1))).len(), 3, "an inactive group passes no lane on");
    x.track_mut(g).unwrap().inactive = false;
    x.track_mut(g).unwrap().mixer.automation_mode = transit_model::AutomationMode::Off;
    assert_eq!(note_ons(&sent_over(inside, |_| (&x, 1))).len(), 3, "automation Off");
}

/// The clip side of a silenced track's controllers: a clip bends the pitch and raises the mod wheel,
/// the track is muted, and the clip's returns to rest are held back with every other non-release, so
/// the device stays bent. Live input passes them (`midi_out`'s `returns_to_rest`).
#[test]
#[ignore = "known gap: a muted track's clips hold back pitch bend at center and mod wheel at 0"]
fn a_muted_tracks_clip_returns_its_pitch_bend_and_mod_wheel_to_rest() {
    use transit_midi::{CtrlEvent, CtrlKind, Sequence};
    let q = transit_time::TICKS_PER_QUARTER;
    let (mut s, _, inside, _) = session();
    let ctrl = |tick: i64, kind: CtrlKind, value: i32| CtrlEvent { tick, channel: 0, kind, value };
    let (bend, wheel) = (CtrlKind::PitchBend, CtrlKind::Cc(1));
    let ctrls = vec![ctrl(0, bend, 4_096), ctrl(0, wheel, 90), ctrl(3 * q / 2, bend, 0), ctrl(3 * q / 2, wheel, 0)];
    let seq = Sequence { notes: Vec::<transit_midi::Note>::new().into(), ctrls };
    s.track_mut(inside).unwrap().playlist_mut().unwrap().clips[0] = Clip::midi(ClipId(1), "phrase", 0, 4 * 24_000, seq);
    let mut muted = s.clone();
    muted.track_mut(inside).unwrap().mixer.mute = true;
    let (out, mut rx) = crate::player::midi_out::test_ring(4096);
    let mut external = External::new(out);
    let mut got: Vec<[u8; 3]> = Vec::new();
    for k in 0..188i64 {
        // The mute is adopted as a new plan at sample 12,288, between the bend and its return.
        let (sess, plan) = if k < 24 { (&s, 1) } else { (&muted, 2) };
        let block = Block {
            playing: true,
            position: k * 512,
            frames: 512,
            host_ns: Some(1_000_000_000 + k as u64 * 512_000),
            delay_ns: 0,
            ns_per_frame: 1_000.0,
            plan: PlanGeneration::from_raw(plan),
        };
        external.block(sess, block);
        while let Ok(e) = rx.pop() {
            if e.kind == Kind::Message && e.track == inside.0 {
                got.push(e.bytes);
            }
        }
    }
    let of = |status: u8| got.iter().filter(|b| b[0] & 0xF0 == status).copied().collect::<Vec<_>>();
    assert_eq!(of(0xE0), [[0xE0, 0, 96], [0xE0, 0, 64]], "the bend returns to center");
    assert_eq!(of(0xB0), [[0xB0, 1, 90], [0xB0, 1, 0]], "the wheel returns to 0");
}

/// The maintainer's VCA ruling of 2026-12-14 on hardware members (ADR 0058 decision 6, amended
/// 2026-12-14). A VCA's Mute beats every Solo for each member it controls, nested or overlapping:
/// `In` is on `V1` and inside `G`, which sits in `Outer`, which is on `V2`. An inactive VCA controls
/// nothing: its stored Mute silences no member, its own or its folder's, and reactivating it restores
/// its control.
#[test]
fn a_vcas_mute_beats_solo_for_nested_and_overlapping_hardware_members_and_an_inactive_vca_controls_nothing() {
    let (mut s, g, inside, outside) = session();
    let outer = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Outer"));
    s.track_mut(g).unwrap().folder = Some(outer);
    let v1 = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("V1"));
    let v2 = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("V2"));
    s.track_mut(inside).unwrap().mixer.vca = Some(v1.0);
    s.track_mut(outer).unwrap().mixer.vca = Some(v2.0);
    let set = |s: &Session, solo: &[TrackId], mute: &[TrackId], off: &[TrackId]| {
        let mut x = s.clone();
        for t in solo {
            x.track_mut(*t).unwrap().mixer.solo = true;
        }
        for t in mute {
            x.track_mut(*t).unwrap().mixer.mute = true;
        }
        for t in off {
            x.track_mut(*t).unwrap().inactive = true;
        }
        x
    };
    assert!(sent(&set(&s, &[v1], &[v2], &[])).is_empty(), "V1 soloed, the outer folder's V2 muted");
    assert!(sent(&set(&s, &[v2], &[v1], &[])).is_empty(), "V2 soloed, its own V1 muted");
    assert!(sent(&set(&s, &[v2], &[v2], &[])).is_empty(), "V2 soloed and muted");
    assert!(sent(&set(&s, &[inside], &[v2], &[])).is_empty(), "its own Solo, V2 muted");
    assert_eq!(sent(&set(&s, &[v1], &[], &[])), [inside.0], "V1 soloed alone");
    assert_eq!(sent(&set(&s, &[v2], &[], &[])), [inside.0], "V2 soloed alone");
    // Inactive: each VCA's stored Mute (and Solo) stops applying; the member's own state stands.
    let both = [inside.0, outside.0];
    assert_eq!(sent(&set(&s, &[], &[v1], &[v1])), both, "its own VCA inactive and muted");
    assert_eq!(sent(&set(&s, &[], &[v2], &[v2])), both, "the outer folder's VCA inactive and muted");
    assert_eq!(sent(&set(&s, &[v2], &[v2], &[v2])), both, "V2 inactive, soloed and muted");
    assert_eq!(sent(&set(&s, &[], &[v1, inside], &[v1])), [outside.0], "V1 inactive: the member's own Mute still applies");
    // Reactivated: control is back exactly as stored.
    let mut back = set(&s, &[], &[v1], &[v1]);
    back.track_mut(v1).unwrap().inactive = false;
    assert_eq!(sent(&back), [outside.0], "V1 active again and muted");
}

/// Confirmation-round regressions (#818): an outer group's muted VCA silences a hardware member two
/// folders down; a group on an unmuted VCA whose own VCA is muted still sends, because VCA
/// assignments resolve one level, for mute as for level and solo.
#[test]
fn an_outer_groups_muted_vca_reaches_down_and_a_vcas_vca_does_not() {
    let (mut s, g, _, outside) = session();
    let outer = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Outer"));
    s.track_mut(g).unwrap().folder = Some(outer);
    let inner_vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("Inner VCA"));
    let outer_vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("Outer VCA"));
    let mut deep = s.clone();
    deep.track_mut(outer).unwrap().mixer.vca = Some(outer_vca.0);
    deep.track_mut(outer_vca).unwrap().mixer.mute = true;
    assert_eq!(sent(&deep), [outside.0], "only the outer group is on the muted VCA: the member two folders down is silent");
    let mut chained = s.clone();
    chained.track_mut(g).unwrap().mixer.vca = Some(inner_vca.0);
    chained.track_mut(inner_vca).unwrap().mixer.vca = Some(outer_vca.0);
    chained.track_mut(outer_vca).unwrap().mixer.mute = true;
    let (_, _, inside, _) = session();
    assert_eq!(sent(&chained), [inside.0, outside.0], "G's own VCA is unmuted; its VCA's VCA is not followed");
}
