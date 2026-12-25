//! ADR 0068 installment M3 end to end with the real VST3 host and its multi-output fixture ("Fixture
//! Multi Out" of the fixture's `outputs` build: Main stereo, Snare mono, Hat and Tom stereo,
//! carrying 1, 2, 3 and 4; every extra bus left inactive returns its sound to Main, so Main tells
//! which buses the host activated). The receiving tracks are made by `track.new_from_outputs`, the
//! surface M1 has; renders are offline (`render_range`), each making its instance from the session's
//! spec as a session load does.
//!
//! What it shows: an offline render's instance is prepared with the routed outputs before its first
//! block (Main never carries a routed output's sound, from the first sample, decision 4.5); each
//! output reaches its own track; the source muted keeps its outputs playing (5.1); soloing a
//! receiving track hears it alone and soloing the source hears it with its receivers (5.2); a frozen
//! receiver keeps its bus active (4.1: its sound does not return to Main); a source whose outputs are
//! taken cannot be frozen (5.3). Every receiving track is panned so its first channel reaches Main's
//! left at unity, and the source likewise.
// Its own test binary: it registers plug-in fixtures in the process-wide host registry (`add_search_dir`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use transit_audio_io::AudioBuffer;
use transit_engine::{Engine, EngineError};
use transit_model::{ChannelFormat, Clip, Frozen, Insert, Route, Session, SourceAudio, SourceId, TrackId, TrackKind};
use transit_time::Range;

const LEN: i64 = 4800;
const BLOCK: usize = 512;
/// Past the mix's gate ramps (as the CLAP test of M1 reads).
const FROM: usize = 2048;

fn tmp() -> &'static Path {
    Path::new(env!("CARGO_TARGET_TMPDIR"))
}

/// Installs the fixture's `outputs` build once per binary; the instrument's id.
fn fixture() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        let dir: PathBuf = tmp().join(format!("multi-out-vst3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        transit_vst3_host::set_scan_extra_dirs_only(true);
        transit_test_support::fixtures::install_vst3_named(tmp(), &["--features", "outputs"], "multi-out-vst3-target", &dir, "MultiOut");
        assert_eq!(transit_vst3_host::add_search_dir(&dir), 1);
        transit_vst3_host::scan_paths(&[dir]).into_iter().find(|d| d.name == "Fixture Multi Out").unwrap().id
    })
}

/// The tests of this binary run one at a time (the host's registry and instances are shared).
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Drums (the fixture, a MIDI clip so it has a length; its main output straight to Main), and one
/// receiving track per extra output made by the command, routed to Main. Returns the engine, Drums
/// and the receivers in output order (Snare, Hat, Tom).
fn scene() -> (Engine, TrackId, [TrackId; 3]) {
    let id = fixture();
    let mut s = Session::default();
    let drums = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Drums"));
    let cid = s.new_clip_id();
    {
        let t = s.track_mut(drums).unwrap();
        t.instrument = Some(Insert::new(id));
        t.mixer.pan = vec![-1.0, 1.0];
        t.playlist_mut().unwrap().clips.push(Clip::midi(cid, "beat", 0, LEN, transit_midi::Sequence::default()));
    }
    let mut e = Engine::new(s);
    let p = transit_vst3_host::create(id).unwrap();
    e.set_plugin_outputs(drums, id, "Multi Out", p.outputs());
    let r = e.execute("track.new_from_outputs", &serde_json::json!({"track": drums.0})).unwrap();
    let ids: Vec<TrackId> = r["tracks"].as_array().unwrap().iter().map(|v| TrackId(v.as_u64().unwrap())).collect();
    let rs = [ids[0], ids[1], ids[2]];
    for (k, id) in rs.iter().enumerate() {
        let t = e.session_mut().track_mut(*id).unwrap();
        t.mixer.output = Route::Main;
        t.mixer.pan = if k == 0 { vec![-1.0] } else { vec![-1.0, 1.0] };
    }
    (e, drums, rs)
}

/// `s` with only `keep` routed to Main.
fn only(s: &Session, keep: &[TrackId]) -> Session {
    let mut x = s.clone();
    for t in &mut x.tracks {
        if !keep.contains(&t.id) {
            t.mixer.output = Route::None;
        }
    }
    x
}

/// Main's left channel of an offline render of `s`; every sample of it is `v` (no fade, no warm-up:
/// the instance plays its routed layout from the first block).
fn plays(s: &Session, v: f32) -> bool {
    plays_from(s, v, 0)
}

/// [`plays`] from sample `from` on (past the mix's mute and solo gate ramps).
fn plays_from(s: &Session, v: f32, from: usize) -> bool {
    let out = transit_mix::render_range(s, Range::new(0, LEN), BLOCK);
    let ok = out[0].len() > from && out[0][from..].iter().all(|x| *x == v);
    if !ok {
        eprintln!("expected {v}, got {:?} ... {:?}", &out[0][..4], &out[0][out[0].len() - 4..]);
    }
    ok
}

/// Decision 4.5 and 2.3: the render's instance is prepared with the three routed outputs, so Main
/// carries none of their sound from the first sample; each output reaches its own track.
#[test]
fn each_vst3_output_reaches_its_own_track_and_none_returns_to_main() {
    let _g = serial();
    let (e, drums, rs) = scene();
    let s = e.session();
    assert!(plays(&only(s, &[drums]), 1.0), "Main of the instrument alone: every extra bus active");
    for (k, r) in rs.iter().enumerate() {
        assert!(plays(&only(s, &[*r]), [2.0, 3.0, 4.0][k]), "output {} on its own track", k + 2);
    }
    // Decision 4.5: the saved session holds the routes, not the activation; loaded, its instance
    // is prepared with them before the first block.
    let loaded = Session::from_json(&s.to_json().unwrap()).unwrap();
    assert!(plays(&only(&loaded, &[drums]), 1.0), "a saved and loaded session: every routed bus active from the first block");
    let mut cleared = s.clone();
    cleared.track_mut(rs[0]).unwrap().audio_from = None;
    assert!(plays(&only(&cleared, &[drums]), 3.0), "an output no track takes is inactive: Snare back on Main");
}

/// Decision 5.1: muting the source (its button) leaves every receiving track playing.
#[test]
fn the_source_muted_keeps_its_vst3_outputs_playing() {
    let _g = serial();
    let (mut e, drums, rs) = scene();
    e.session_mut().track_mut(drums).unwrap().mixer.mute = true;
    let s = e.session();
    assert!(plays_from(s, 2.0 + 3.0 + 4.0, FROM), "the receivers without the source's main output");
    assert!(plays(&only(s, &[rs[0]]), 2.0), "the Snare as it was");
}

/// Decision 5.2: a receiving track soloed is heard alone; the source soloed is heard with its
/// receiving tracks.
#[test]
fn solo_of_a_receiver_is_alone_and_solo_of_the_source_includes_its_receivers() {
    let _g = serial();
    let (mut e, drums, rs) = scene();
    e.session_mut().track_mut(rs[1]).unwrap().mixer.solo = true;
    assert!(plays_from(e.session(), 3.0, FROM), "the Hat alone");
    e.session_mut().track_mut(rs[1]).unwrap().mixer.solo = false;
    e.session_mut().track_mut(drums).unwrap().mixer.solo = true;
    assert!(plays_from(e.session(), 1.0 + 2.0 + 3.0 + 4.0, FROM), "the source with every receiving track");
}

/// Decision 4.1: a frozen receiving track (a hand-edited file; freezing one is M5) keeps its bus
/// active, so its sound does not return to the source's main output beside the frozen copy.
#[test]
fn a_frozen_receiver_keeps_its_bus_active() {
    let _g = serial();
    let (mut e, drums, rs) = scene();
    // Its render: silence (what it holds does not matter here, only that the freeze plays).
    let render = SourceId(4242);
    e.session_mut().pool.insert(render, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; LEN as usize]] })));
    e.session_mut().track_mut(rs[0]).unwrap().freeze = Some(Frozen { source: render, start: 0, length: LEN, hash: 0, revision: 0, latency: 0 });
    let s = e.session();
    assert!(s.frozen_audio(s.track(rs[0]).unwrap()).is_some(), "the freeze plays its render");
    assert!(plays(&only(s, &[drums]), 1.0), "the Snare's bus stays active: nothing added to Main");
}

/// Decision 5.3: a source whose outputs are taken cannot be frozen.
#[test]
fn a_vst3_source_whose_outputs_are_taken_cannot_be_frozen() {
    let _g = serial();
    let (mut e, drums, _) = scene();
    let before = e.session().to_json().unwrap();
    match e.execute("track.freeze", &serde_json::json!({"tracks": [drums.0]})) {
        Err(EngineError::BadParams(_, m)) => assert_eq!(m, "Drums can't be frozen while 3 tracks take its outputs: clear their inputs first"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(e.session().to_json().unwrap(), before);
}
