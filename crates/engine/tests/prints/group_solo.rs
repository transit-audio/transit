//! A group header's Solo plays every member of the group and silences the rest of the session
//! (#818). The group is made by the commands the track list's Group Tracks runs (`track.new` of a
//! folder, `track.move_to_folder`), soloed by the command its header's S runs (`mix.solo` on the
//! folder alone), and rendered: what is heard is compared bit for bit with the same session
//! unsoloed and the track outside the group muted by hand. At rest both gates are exactly 0 or 1,
//! so the two renders must be equal. Each source plays DC at its own level, so a lost member or a
//! leaked outsider shows in the sum. The stem paths solo one track at a time, so a member's stem
//! still carries that member alone through the group's processing.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::json;
use std::path::PathBuf;
use transit_audio_io::{AudioBuffer, FileFormat};
use transit_engine::Engine;
use transit_model::{ChannelFormat, Clip, Route, Session, TrackId, TrackKind};
use transit_time::Range;

const LEN: usize = 4800;

/// A stereo audio track playing `level` on both channels for `LEN` samples into the main mix.
fn dc(s: &mut Session, name: &str, level: f32) -> TrackId {
    let src =
        transit_engine::io::add_source(s, name, AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; LEN]; 2] }, None, FileFormat::Wav);
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some(name));
    let clip = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, name, src, 0, 0, LEN as i64));
    t
}

/// Two members `Alpha` (0.5) and `Beta` (0.125) grouped by the commands into `Group 1`, and
/// `Outside` (0.25): the engine, and the three tracks' ids and the group's.
fn grouped() -> (Engine, [TrackId; 4]) {
    let mut s = Session::default();
    let a = dc(&mut s, "Alpha", 0.5);
    let b = dc(&mut s, "Beta", 0.125);
    let x = dc(&mut s, "Outside", 0.25);
    let mut e = Engine::new(s);
    let r = e.execute("track.new", &json!({"kind": "folder", "name": "Group 1"})).unwrap();
    let g = TrackId(r["tracks"][0].as_u64().unwrap());
    e.execute("track.move_to_folder", &json!({"tracks": [a.0, b.0], "folder": g.0})).unwrap();
    let bus = e.session().track(g).unwrap().mixer.input.clone();
    assert!(matches!(bus, Route::Bus(_)), "the group reads its own bus: {bus:?}");
    for m in [a, b] {
        assert_eq!(e.session().track(m).unwrap().mixer.output, bus, "a member outputs to the group's bus");
    }
    (e, [a, b, x, g])
}

fn bounce(s: &Session) -> Vec<Vec<f32>> {
    transit_mix::render_range(s, Range::new(0, LEN as i64), 512)
}

fn same(what: &str, got: &[Vec<f32>], want: &[Vec<f32>]) {
    assert_eq!(got.len(), want.len(), "{what}: channels");
    for (c, (g, w)) in got.iter().zip(want).enumerate() {
        if let Some(n) = g.iter().zip(w).position(|(p, q)| p.to_bits() != q.to_bits()) {
            panic!("{what}: channel {c} sample {n}: got {}, want {} (sample 2000: got {}, want {})", g[n], w[n], g[2000], w[2000]);
        }
    }
}

#[test]
fn a_group_headers_solo_plays_every_member_and_silences_the_rest() {
    let (mut e, [a, b, x, g]) = grouped();
    let before = bounce(e.session());
    let mut want = e.session().clone();
    want.track_mut(x).unwrap().mixer.mute = true;
    let want = bounce(&want);
    // Both members reach the main mix through the group: 0.5 + 0.125 at unity.
    assert!((want[0][2000] - 0.625).abs() < 1e-3, "the members play through the group: {}", want[0][2000]);
    e.execute("mix.solo", &json!({"tracks": [g.0], "value": true})).unwrap();
    let s = e.session();
    assert!(s.track(g).unwrap().mixer.solo, "the header's own solo is set");
    assert!(!s.track(a).unwrap().mixer.solo && !s.track(b).unwrap().mixer.solo, "the members' own solos are not rewritten");
    same("the group soloed from its header", &bounce(s), &want);
    // Released: every track's own solo is as it was, and the session plays as before.
    e.execute("mix.solo", &json!({"tracks": [g.0], "value": false})).unwrap();
    assert!(e.session().tracks.iter().all(|t| !t.mixer.solo), "no solo left behind");
    same("the group released", &bounce(e.session()), &before);
}

/// A member's own solo set before the group's survives the group's press and release.
#[test]
fn a_members_own_solo_survives_the_groups_press_and_release() {
    let (mut e, [a, b, x, g]) = grouped();
    e.execute("mix.solo", &json!({"tracks": [a.0], "value": true})).unwrap();
    let only_a = bounce(e.session());
    e.execute("mix.solo", &json!({"tracks": [g.0], "value": true})).unwrap();
    let mut want = e.session().clone();
    for t in &mut want.tracks {
        t.mixer.solo = false;
    }
    want.track_mut(x).unwrap().mixer.mute = true;
    same("Alpha and the group soloed", &bounce(e.session()), &bounce(&want));
    e.execute("mix.solo", &json!({"tracks": [g.0], "value": false})).unwrap();
    let s = e.session();
    assert!(s.track(a).unwrap().mixer.solo && !s.track(b).unwrap().mixer.solo, "Alpha's own solo stands, Beta's stays off");
    same("the group released, Alpha still soloed", &bounce(s), &only_a);
}

fn scratch(name: &str) -> transit_test_support::TestDir {
    transit_test_support::TestDir::created(name)
}

fn left_at(path: &std::path::Path, n: usize) -> f32 {
    let (_, audio) = transit_audio_io::decode(&std::fs::read(path).unwrap(), Some("wav")).unwrap();
    audio.channels[0][n]
}

/// The written stems by track name, from a reply's `files`.
fn by_name(result: &serde_json::Value, name: &str) -> PathBuf {
    let files: Vec<PathBuf> = result["files"].as_array().unwrap().iter().map(|v| PathBuf::from(v.as_str().unwrap())).collect();
    files.iter().find(|p| p.file_name().unwrap().to_string_lossy().contains(name)).cloned().unwrap_or_else(|| panic!("a stem for {name}: {files:?}"))
}

/// The group soloed in the session, a -6 dB gain on the group: each member's stem carries that
/// member alone through the group's gain, on all three stem paths. A stem path that soloed the
/// group with the member would put the other member in it (0.625 instead of 0.5).
#[test]
fn a_members_stem_carries_that_member_alone_through_its_group_on_every_stem_path() {
    let (mut e, [a, b, _, g]) = grouped();
    let mut gain = transit_model::Insert::new("gain");
    gain.params.insert("gain".into(), -6.0);
    e.session_mut().track_mut(g).unwrap().mixer.inserts[0] = Some(gain);
    e.execute("mix.solo", &json!({"tracks": [g.0], "value": true})).unwrap();
    let k = transit_dsp::db_to_gain(-6.0);
    let check = |what: &str, alpha: f32, beta: f32| {
        assert!((alpha - 0.5 * k).abs() < 1e-4, "{what}: Alpha's stem is {alpha}, want {} (Alpha alone through the group)", 0.5 * k);
        assert!((beta - 0.125 * k).abs() < 1e-4, "{what}: Beta's stem is {beta}, want {} (Beta alone through the group)", 0.125 * k);
    };
    let dir = scratch("group-solo-stems");
    let args = json!({"dir": dir.to_string_lossy(), "format": "wav", "bit_depth": "32f", "start": 0, "end": LEN});
    let r = e.execute("file.bounce_stems", &args).unwrap();
    check("file.bounce_stems", left_at(&by_name(&r, "Alpha"), 2000), left_at(&by_name(&r, "Beta"), 2000));
    let dir = scratch("group-solo-consolidated");
    let args = json!({"dir": dir.to_string_lossy(), "format": "wav", "bit_depth": "32f", "dither": false});
    let r = e.execute("file.bounce_consolidated", &args).unwrap();
    check("file.bounce_consolidated", left_at(&by_name(&r, "Alpha"), 2000), left_at(&by_name(&r, "Beta"), 2000));
    // The archive names a stem by its track's place in the session.
    let dir = scratch("group-solo-dawproject");
    let path = dir.join("group.dawproject");
    e.execute("file.export_dawproject", &json!({"path": path.to_string_lossy()})).unwrap();
    let s = e.session();
    let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let mut stem = |t: TrackId| {
        use std::io::Read as _;
        let i = s.track_index(t).unwrap();
        let mut bytes = Vec::new();
        archive.by_name(&format!("audio/track-{i}.wav")).unwrap().read_to_end(&mut bytes).unwrap();
        transit_audio_io::decode(&bytes, Some("wav")).unwrap().1.channels[0][2000]
    };
    let (alpha, beta) = (stem(a), stem(b));
    check("file.export_dawproject", alpha, beta);
}

/// A VCA Master's Solo, pressed by the command its S runs, plays its assigned track and writes no
/// other track's solo (the VCA ruling under #818): Alpha through its group; Beta and Outside out.
#[test]
fn a_vcas_solo_plays_its_track_and_writes_only_the_vcas_own_solo() {
    let (mut e, [a, b, x, _]) = grouped();
    let r = e.execute("track.new", &json!({"kind": "vca", "name": "VCA 1"})).unwrap();
    let v = TrackId(r["tracks"][0].as_u64().unwrap());
    e.execute("track.vca", &json!({"tracks": [a.0], "vca": v.0})).unwrap();
    let mut want = e.session().clone();
    want.track_mut(b).unwrap().mixer.mute = true;
    want.track_mut(x).unwrap().mixer.mute = true;
    let want = bounce(&want);
    assert!((want[0][2000] - 0.5).abs() < 1e-3, "Alpha alone through the group: {}", want[0][2000]);
    e.execute("mix.solo", &json!({"tracks": [v.0], "value": true})).unwrap();
    let soloed: Vec<TrackId> = e.session().tracks.iter().filter(|t| t.mixer.solo).map(|t| t.id).collect();
    assert_eq!(soloed, [v], "only the VCA's own solo is set");
    same("the VCA soloed", &bounce(e.session()), &want);
}

/// The stored-state guarantee is about folder membership and VCA assignment only: the existing
/// exclusive Solo (it clears every other track's solo) and an explicitly linked mix group sharing
/// Solo (it writes each linked track's solo) keep their own behavior on a group header.
#[test]
fn exclusive_solo_and_a_linked_mix_group_keep_their_own_behavior_on_a_group_header() {
    let (mut e, [a, b, x, g]) = grouped();
    e.execute("mix.solo", &json!({"tracks": [a.0], "value": true})).unwrap();
    e.execute("mix.solo", &json!({"tracks": [g.0], "value": true, "exclusive": true})).unwrap();
    let soloed = |e: &Engine| -> Vec<TrackId> { e.session().tracks.iter().filter(|t| t.mixer.solo).map(|t| t.id).collect() };
    assert_eq!(soloed(&e), [g], "exclusive Solo cleared Alpha's own solo");
    let mut want = e.session().clone();
    for t in &mut want.tracks {
        t.mixer.solo = false;
    }
    want.track_mut(x).unwrap().mixer.mute = true;
    same("the group soloed exclusively", &bounce(e.session()), &bounce(&want));
    e.execute("mix.solo", &json!({"tracks": [g.0], "value": false})).unwrap();
    let id = transit_model::GroupId(e.session_mut().alloc());
    e.session_mut().groups.push(transit_model::Group {
        id,
        name: "Link".into(),
        letter: 'a',
        members: vec![g, x],
        edit: false,
        mix: true,
        active: true,
        color: [0, 0, 0],
        attributes: vec!["solo".into()],
    });
    e.execute("mix.solo", &json!({"tracks": [g.0], "value": true})).unwrap();
    let mut want = soloed(&e);
    want.sort_by_key(|t| e.session().track_index(*t));
    let mut linked = vec![g, x];
    linked.sort_by_key(|t| e.session().track_index(*t));
    assert_eq!(want, linked, "the linked mix group wrote Outside's solo; the members' stay unwritten");
    assert!(!e.session().track(a).unwrap().mixer.solo && !e.session().track(b).unwrap().mixer.solo);
}
