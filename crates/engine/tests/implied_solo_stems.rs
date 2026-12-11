//! Implied solo follows the whole downstream path (#658) on the engine's paths: a stem renders its
//! track through every aux in series (all three stem paths), leaves out another source on a shared
//! bus, and a group's solo command makes each member's path heard.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use transit_audio_io::{AudioBuffer, FileFormat};
use transit_engine::Engine;
use transit_model::{ChannelFormat, Clip, Group, GroupId, Route, Session, TrackId, TrackKind};
use transit_time::Range;

fn scratch(name: &str) -> transit_test_support::TestDir {
    transit_test_support::TestDir::created(name)
}

/// A stereo audio track playing `level` on both channels for 4800 samples, its output on `out`.
fn dc(s: &mut Session, name: &str, level: f32, out: Route) -> TrackId {
    let src =
        transit_engine::io::add_source(s, name, AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 4800]; 2] }, None, FileFormat::Wav);
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some(name));
    let clip = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(clip, name, src, 0, 0, 4800));
    tr.mixer.output = out;
    t
}

/// `Source → Bus 1 → Aux 1 → Bus 2 → Aux 2 (a -6 dB gain insert) → main`, and `Other` (0.25)
/// straight into Bus 2: the source's stem is 0.5 at -6 dB, the other's 0.25 at -6 dB, neither
/// with the other in it.
fn chain() -> (Session, TrackId, TrackId) {
    let mut s = Session::default();
    let bus1 = s.add_bus("Bus 1", ChannelFormat::Stereo);
    let bus2 = s.add_bus("Bus 2", ChannelFormat::Stereo);
    let source = dc(&mut s, "Source", 0.5, Route::Bus(bus1));
    let other = dc(&mut s, "Other", 0.25, Route::Bus(bus2));
    let aux1 = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Aux 1"));
    let aux2 = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Aux 2"));
    s.track_mut(aux1).unwrap().mixer.input = Route::Bus(bus1);
    s.track_mut(aux1).unwrap().mixer.output = Route::Bus(bus2);
    s.track_mut(aux2).unwrap().mixer.input = Route::Bus(bus2);
    let mut gain = transit_model::Insert::new("gain");
    gain.params.insert("gain".into(), -6.0);
    s.track_mut(aux2).unwrap().mixer.inserts[0] = Some(gain);
    (s, source, other)
}

fn left_at(path: &Path, n: usize) -> f32 {
    let (_, audio) = transit_audio_io::decode(&std::fs::read(path).unwrap(), Some("wav")).unwrap();
    audio.channels[0][n]
}

fn check_stems(what: &str, stems: &[PathBuf]) {
    assert_eq!(stems.len(), 2, "{what}: {stems:?}");
    let g = transit_dsp::db_to_gain(-6.0);
    for (path, level) in stems.iter().zip([0.5f32, 0.25]) {
        let got = left_at(path, 2000);
        assert!((got - level * g).abs() < 1e-4, "{what}: {} is {got}, want {} (the chain, nothing else)", path.display(), level * g);
    }
}

fn files(result: &serde_json::Value) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = result["files"].as_array().unwrap().iter().map(|v| PathBuf::from(v.as_str().unwrap())).collect();
    // Source first: the paths name the tracks.
    v.sort_by_key(|p| !p.file_name().unwrap().to_string_lossy().contains("Source"));
    v
}

/// `file.bounce_stems` solos only the stem's track: before #658 its stem lost the second aux.
#[test]
fn exported_stems_carry_their_track_through_two_auxes_and_nothing_else() {
    let dir = scratch("implied-solo-stems");
    let (s, _, _) = chain();
    let mut e = Engine::new(s);
    let args = serde_json::json!({"dir": dir.to_string_lossy(), "format": "wav", "bit_depth": "32f", "start": 0, "end": 4800});
    let result = e.execute("file.bounce_stems", &args).unwrap();
    check_stems("file.bounce_stems", &files(&result));
}

/// The consolidated export solos each track with `downstream_tracks`, now the route graph's walk.
#[test]
fn consolidated_stems_still_isolate_a_track_on_a_shared_bus() {
    let dir = scratch("implied-solo-consolidated");
    let (s, _, _) = chain();
    let mut e = Engine::new(s);
    let args = serde_json::json!({"dir": dir.to_string_lossy(), "format": "wav", "bit_depth": "32f", "dither": false});
    let result = e.execute("file.bounce_consolidated", &args).unwrap();
    check_stems("file.bounce_consolidated", &files(&result));
}

/// A group linking solo: the command solos every member, and each member's whole path is heard
/// (Other goes straight to the main mix here, so only Source's two hops reach Aux 2).
#[test]
fn a_group_solo_hears_each_member_through_its_own_chain() {
    let (mut s, source, other) = chain();
    s.track_mut(other).unwrap().mixer.output = Route::Main;
    let x = dc(&mut s, "X", 0.125, Route::Main);
    let id = GroupId(s.alloc());
    s.groups.push(Group {
        id,
        name: "Pair".into(),
        letter: 'a',
        members: vec![source, other],
        edit: false,
        mix: true,
        active: true,
        color: [0, 0, 0],
        attributes: vec!["solo".into()],
    });
    let mut want = s.clone();
    want.track_mut(x).unwrap().mixer.mute = true;
    let mut e = Engine::new(s);
    e.execute("mix.solo", &serde_json::json!({"track": "Source", "value": true})).unwrap();
    assert!(e.session().track(other).unwrap().mixer.solo, "the group carries the solo to Other");
    let r = Range::new(0, 4800);
    let got = transit_mix::render_range(e.session(), r, 512);
    let want = transit_mix::render_range(&want, r, 512);
    assert!(want[0][2000] > 0.3, "both members play: {}", want[0][2000]);
    for (c, (g, w)) in got.iter().zip(&want).enumerate() {
        assert!(g.iter().zip(w).all(|(a, b)| a.to_bits() == b.to_bits()), "channel {c}: sample 2000 got {}, want {}", g[2000], w[2000]);
    }
}
