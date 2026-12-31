//! ADR 0068 installment M1 end to end with the real CLAP host and its multi-output fixture ("Fixture
//! Multi Out" of the fixture's `ports` build: a stereo main output and extra outputs Snare (mono),
//! Hat and Tom (stereo), each carrying its own constant level, 1, 2, 3 and 4): the host's output
//! description and processing entry, the receiving tracks in a mix bounce, the stem rule of decision
//! 5.5 on all three stem paths (four files and four usable tracks; the source's stem its main output
//! alone; a receiver's stem with nothing of its source's main output, a solo-safe source or a bus it
//! no longer reads; a receiver of a muted source still gets its stem; a receiver's stem equals its
//! playback), Bounce in Place with `mute` leaving the receiving tracks as they were, and its note.
//!
//! Every receiving track is panned so its first channel reaches Main's left at unity (mono hard
//! left, stereo straight), and the source likewise, so a stem's left channel is exactly the levels
//! summed into it. Values are read past the host's fade-in at the start (its main output and its
//! taken outputs ramp in alike over its first blocks).
// Its own test binary: it registers plug-in fixtures in the process-wide host registry (`add_search_dir`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use transit_audio_io::{AudioBuffer, BitDepth, EncodeOptions, FileFormat};
use transit_dsp::OutputTap;
use transit_engine::Engine;
use transit_model::{ChannelFormat, Clip, Insert, Route, Session, TrackId, TrackKind};
use transit_time::Range;

const ID: &str = "clap:org.soundcraft.test.multi-out";
const LEN: i64 = 4800;
/// Read past the fade-in.
const FROM: usize = 2048;

fn tmp() -> &'static Path {
    Path::new(env!("CARGO_TARGET_TMPDIR"))
}

/// Installs the fixture's `ports` build once per binary.
fn fixture() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let dir: PathBuf = tmp().join(format!("multi-out-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        transit_clap_host::set_scan_extra_dirs_only(true);
        transit_test_support::fixtures::install_clap_named(tmp(), &["--locked", "--features", "ports"], "multi-out-clap-target", &dir, "Ports");
        assert!(transit_clap_host::add_search_dir(&dir) > 0);
    });
}

/// The tests of this binary run one at a time (the host's registry and instances are shared).
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn wav() -> EncodeOptions {
    EncodeOptions { format: FileFormat::Wav, bit_depth: BitDepth::Float32, dither: false, bwf: None, bitrate_kbps: None, title: None }
}

fn read(path: &Path) -> Vec<Vec<f32>> {
    transit_audio_io::decode(&std::fs::read(path).unwrap(), Some("wav")).unwrap().1.channels
}

/// The stem of the track at session index `index` in the interchange archive at `path`.
fn archive_stem(path: &Path, index: usize) -> Vec<Vec<f32>> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let mut f = archive.by_name(&format!("audio/track-{index}.wav")).unwrap();
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut f, &mut bytes).unwrap();
    transit_audio_io::decode(&bytes, Some("wav")).unwrap().1.channels
}

/// Every sample of `ch` from [`FROM`] on is `v`.
fn steady(ch: &[f32], v: f32) -> bool {
    ch.len() > FROM && ch[FROM..].iter().all(|x| *x == v)
}

/// Drums (the fixture, a MIDI clip so it has a length; its main output panned straight to Main), and
/// one receiving track per extra output made by the command, routed to Main. Returns the engine,
/// Drums and the receivers in output order.
fn scene() -> (Engine, TrackId, [TrackId; 3]) {
    fixture();
    let mut s = Session::default();
    let drums = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Drums"));
    let cid = s.new_clip_id();
    {
        let t = s.track_mut(drums).unwrap();
        t.instrument = Some(Insert::new(ID));
        t.mixer.pan = vec![-1.0, 1.0];
        t.playlist_mut().unwrap().clips.push(Clip::midi(cid, "beat", 0, LEN, transit_midi::Sequence::default()));
    }
    let mut e = Engine::new(s);
    let mut p = transit_clap_host::create(ID).unwrap();
    p.prepare(48_000.0, 512, 2);
    e.set_plugin_outputs(drums, ID, "Multi Out", p.outputs());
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

/// The host: the outputs it declares (decision 1.1) and the taken ones written in the same call as
/// the main output, an undeclared one silent (decision 2.3), at every block size.
#[test]
fn the_clap_host_declares_and_writes_its_extra_outputs() {
    let _g = serial();
    fixture();
    // `create` prepares the instance (48 kHz, 1024, stereo); prepared again here as the mix does.
    let mut p = transit_clap_host::create(ID).unwrap();
    p.prepare(48_000.0, 1024, 2);
    let outs = p.outputs();
    let shape: Vec<(u32, Option<u32>, &str, u16)> = outs.iter().map(|o| (o.index, o.id, o.name.as_str(), o.channels)).collect();
    assert_eq!(shape, vec![(1, Some(2), "Snare", 1), (2, Some(3), "Hat", 2), (3, Some(4), "Tom", 2)]);
    for block in [1usize, 32, 97, 512, 1024] {
        let mut io = vec![vec![0.0; block]; 2];
        let mut taps = vec![
            OutputTap { index: 1, buf: vec![vec![0.5; block]] },
            OutputTap { index: 3, buf: vec![vec![0.5; block]; 2] },
            OutputTap { index: 9, buf: vec![vec![0.5; block]; 2] },
        ];
        for _ in 0..8 {
            p.process_outputs(&mut io, &mut taps, block);
        }
        assert!(taps[0].buf[0].iter().all(|x| *x == 2.0), "block {block}: Snare");
        assert!(taps[1].buf.iter().flatten().all(|x| *x == 4.0), "block {block}: Tom");
        assert!(taps[2].buf.iter().flatten().all(|x| *x == 0.0), "block {block}: an undeclared output is silent");
    }
}

/// Decision 5.5 on `file.bounce_stems`: four stems; the source's is its main output alone, each
/// receiver's its own output alone.
#[test]
fn bounce_stems_gives_the_source_and_each_receiver_alone() {
    let _g = serial();
    let (e, _, _) = scene();
    let dir = transit_test_support::TestDir::created("multi-out-stems");
    let files = transit_engine::io::bounce_stems(&e, &dir.to_string_lossy(), Range::new(0, LEN), &wav()).unwrap();
    assert_eq!(files.len(), 4, "{files:?}");
    let level = |name: &str| read(Path::new(files.iter().find(|f| f.contains(&format!(" - {name}."))).unwrap()));
    assert!(steady(&level("Drums")[0], 1.0), "the source's stem is its main output alone");
    assert!(steady(&level("Drums Snare")[0], 2.0));
    assert!(steady(&level("Drums Hat")[0], 3.0));
    assert!(steady(&level("Drums Tom")[0], 4.0));
}

/// Decision 5.5 on the interchange export: four stems with audio, the source's its main output
/// alone and each receiver's its own output alone. The stem's track renders at its default pan
/// (the archive carries the pan), so the stereo stems are compared by ratio; the mono Snare,
/// straight to Main, renders hard left at unity.
#[test]
fn the_interchange_export_gives_the_source_and_each_receiver_alone() {
    let _g = serial();
    let (e, drums, rs) = scene();
    let dir = transit_test_support::TestDir::created("multi-out-interchange");
    let report = transit_engine::io::export_dawproject(&e, &dir.join("x.dawproject").to_string_lossy()).unwrap();
    assert_eq!(report.stems, 4);
    let left = |t: TrackId| {
        let stem = archive_stem(&report.path, e.session().track_index(t).unwrap());
        let v = stem[0][FROM];
        assert!(steady(&stem[0], v), "steady");
        v
    };
    assert_eq!(left(rs[0]), 2.0, "the Snare, alone, hard left");
    let (main, hat, tom) = (left(drums), left(rs[1]), left(rs[2]));
    assert!(hat > 0.0, "a receiver's own stem plays (it is muted only in its source's)");
    assert!((tom / hat - 4.0 / 3.0).abs() < 1e-6, "the Tom alone: {tom} against {hat}");
    assert!((main / hat - 1.0 / 3.0).abs() < 1e-6, "the source's main output alone: {main} against {hat}");
}

/// Decision 5.5 (b) on every path: a solo-safe source, and a bus the source and a receiver both
/// feed, leave nothing of the source's main output in the receiver's stem.
#[test]
fn a_solo_safe_source_is_in_no_receiver_stem_on_any_path() {
    let _g = serial();
    let (mut e, drums, rs) = scene();
    let b = e.session_mut().add_bus("Drum Bus", ChannelFormat::Stereo);
    let aux = e.session_mut().add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Drum Bus"));
    {
        let s = e.session_mut();
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(b);
        s.track_mut(aux).unwrap().mixer.output = Route::Main;
        s.track_mut(drums).unwrap().mixer.solo_safe = true;
        s.track_mut(drums).unwrap().mixer.output = Route::Bus(b);
        s.track_mut(rs[0]).unwrap().mixer.output = Route::Bus(b);
    }
    let dir = transit_test_support::TestDir::created("multi-out-safe");
    let files = transit_engine::io::bounce_stems(&e, &dir.to_string_lossy(), Range::new(0, LEN), &wav()).unwrap();
    let snare = read(Path::new(files.iter().find(|f| f.contains(" - Drums Snare.")).unwrap()));
    assert!(steady(&snare[0], 2.0), "file.bounce_stems: the Snare alone");
    let cons = transit_engine::io::bounce_consolidated(Arc::new(e.session().clone()), &dir.join("cons"), &wav(), false).unwrap();
    let snare = read(cons.files.iter().find(|f| f.to_string_lossy().contains(" - Drums Snare.")).unwrap());
    assert!(steady(&snare[0], 2.0), "consolidated: the Snare alone");
    let report = transit_engine::io::export_dawproject(&e, &dir.join("x.dawproject").to_string_lossy()).unwrap();
    assert_eq!(report.stems, 4, "the interchange export holds the source and its three receivers");
    let mut archive = zip::ZipArchive::new(std::fs::File::open(&report.path).unwrap()).unwrap();
    let xml = {
        let mut f = archive.by_name("project.xml").unwrap();
        let mut s = String::new();
        std::io::Read::read_to_string(&mut f, &mut s).unwrap();
        s
    };
    for name in ["Drums Snare", "Drums Hat", "Drums Tom"] {
        assert!(xml.contains(&format!("name=\"{name}\"")), "{name} in {xml}");
        assert!(xml.contains(&format!("{name} (rendered)")), "{name}'s stem is its one clip");
    }
}

/// Decision 5.5 on the consolidated export: a receiver's stem equals its samples in playback; a
/// receiver of a muted source still gets its stem; the source's stem is its main output alone.
#[test]
fn consolidated_receiver_stems_equal_playback_and_survive_a_muted_source() {
    let _g = serial();
    let (mut e, drums, rs) = scene();
    let dir = transit_test_support::TestDir::created("multi-out-cons");
    let cons = transit_engine::io::bounce_consolidated(Arc::new(e.session().clone()), &dir.join("a"), &wav(), false).unwrap();
    assert_eq!(cons.files.len(), 4);
    let stem = |files: &[PathBuf], name: &str| read(files.iter().find(|f| f.to_string_lossy().contains(&format!(" - {name}."))).unwrap());
    assert!(steady(&stem(&cons.files, "Drums")[0], 1.0));
    // Playback of Snare alone (soloed): the stem's samples.
    let mut solo = e.session().clone();
    solo.track_mut(rs[0]).unwrap().mixer.solo = true;
    let range = transit_engine::io::consolidated_range(e.session());
    let live = transit_mix::render_range(&solo, range, 512);
    let printed = stem(&cons.files, "Drums Snare");
    assert_eq!(printed[0][FROM..], live[0][FROM..printed[0].len()], "the stem equals playback");
    e.session_mut().track_mut(drums).unwrap().mixer.mute = true;
    let muted = transit_engine::io::bounce_consolidated(Arc::new(e.session().clone()), &dir.join("b"), &wav(), false).unwrap();
    assert!(steady(&stem(&muted.files, "Drums Snare")[0], 2.0), "a receiver of a muted source keeps its stem");
}

/// A source's stem holds its main output alone, so the tracks that take its other outputs are no way to the
/// main mix for it: its stem is silent when an aux it plays through is muted, and that is said (#942). The
/// receivers' stems sound and are not named.
#[test]
fn a_source_behind_a_muted_aux_is_named_whatever_its_receivers_play() {
    let _g = serial();
    let (mut e, drums, _) = scene();
    let b = e.session_mut().add_bus("Drum Bus", ChannelFormat::Stereo);
    let aux = e.session_mut().add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Drum Bus"));
    let m = &mut e.session_mut().track_mut(aux).unwrap().mixer;
    (m.input, m.output, m.mute) = (Route::Bus(b), Route::Main, true);
    e.session_mut().track_mut(drums).unwrap().mixer.output = Route::Bus(b);
    let dir = transit_test_support::TestDir::created("multi-out-silent");
    let args = serde_json::json!({"dir": dir.to_string_lossy(), "format": "wav", "bit_depth": "32f", "start": 0, "end": LEN});
    let reply = e.execute("file.bounce_stems", &args).unwrap();
    assert_eq!(reply["silent_stems"], serde_json::json!(["Drums: the aux \"Drum Bus\" is muted"]));
    let stem = |name: &str| {
        let f = reply["files"].as_array().unwrap().iter().map(|f| f.as_str().unwrap()).find(|f| f.contains(&format!(" - {name}."))).unwrap();
        read(Path::new(f))
    };
    assert!(stem("Drums").iter().flatten().all(|v| *v == 0.0), "the source's stem is silent");
    assert!(steady(&stem("Drums Snare")[0], 2.0), "a receiver's stem sounds");
}

/// The effective input on the stem paths (decision 1.7): an aux that read bus B and was made a
/// receiver stores no bus; X, which plays a constant 0.5 into B (read by nothing now), neither
/// contains R nor solos it in its stem on any of the three paths: X's stem is silent (R implied by X
/// would add the Hat's 3.0, or X's 0.5 through a stale bus), and R's stem is the Hat alone.
///
/// "R's stem holds nothing of B" cannot fail on a stem path by construction (R's stem solos R alone,
/// so X is soloed out and B carries nothing whatever R reads); the bus drop itself is pinned by the
/// `mixer.input` assertion here and by the mix's `a_receiver_does_not_answer_to_the_bus_it_no_longer_reads`.
#[test]
fn a_receiver_made_from_a_bus_reader_is_not_on_that_bus_path() {
    let _g = serial();
    let (mut e, drums, _) = scene();
    let b = e.session_mut().add_bus("B", ChannelFormat::Stereo);
    let r = e.session_mut().add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("R"));
    e.session_mut().track_mut(r).unwrap().mixer.input = Route::Bus(b);
    e.session_mut().track_mut(r).unwrap().mixer.output = Route::Main;
    // Free the Hat for R, then point R at it: its bus is dropped (decision 1.3).
    let hat = e.session().tracks.iter().find(|t| t.name == "Drums Hat").unwrap().id;
    e.execute("track.input", &serde_json::json!({"track": hat.0, "from": null})).unwrap();
    e.execute("track.input", &serde_json::json!({"track": r.0, "from": {"track": drums.0, "output": 3}})).unwrap();
    assert_eq!(e.session().track(r).unwrap().mixer.input, Route::None);
    let x = {
        let s = e.session_mut();
        let src = transit_engine::io::add_source(
            s,
            "X",
            AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; LEN as usize]; 2] },
            None,
            FileFormat::Wav,
        );
        let x = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("X"));
        let clip = s.new_clip_id();
        let t = s.track_mut(x).unwrap();
        t.playlist_mut().unwrap().clips.push(Clip::audio(clip, "X", src, 0, 0, LEN));
        t.mixer.output = Route::Bus(b);
        t.mixer.pan = vec![-1.0, 1.0];
        x
    };
    let dir = transit_test_support::TestDir::created("multi-out-dormant");
    let files = transit_engine::io::bounce_stems(&e, &dir.to_string_lossy(), Range::new(0, LEN), &wav()).unwrap();
    let rstem = read(Path::new(files.iter().find(|f| f.contains(" - R.")).unwrap()));
    assert!(steady(&rstem[0], 3.0), "file.bounce_stems: R's stem is the Hat alone");
    let xstem = read(Path::new(files.iter().find(|f| f.contains(" - X.")).unwrap()));
    assert!(steady(&xstem[0], 0.0), "file.bounce_stems: X's stem holds no part of R");
    let cons = transit_engine::io::bounce_consolidated(Arc::new(e.session().clone()), &dir.join("cons"), &wav(), false).unwrap();
    let stem = |name: &str| read(cons.files.iter().find(|f| f.to_string_lossy().contains(&format!(" - {name}."))).unwrap());
    assert!(steady(&stem("R")[0], 3.0), "consolidated: R's stem is the Hat alone");
    assert!(steady(&stem("X")[0], 0.0), "consolidated: X's stem holds no part of R");
    let report = transit_engine::io::export_dawproject(&e, &dir.join("x.dawproject").to_string_lossy()).unwrap();
    let xstem = archive_stem(&report.path, e.session().track_index(x).unwrap());
    assert!(steady(&xstem[0], 0.0), "interchange export: X's stem holds no part of R");
}

/// Decision 5.5: Bounce in Place with `mute` prints the source and leaves its receiving tracks
/// playing exactly as before; a mix bounce holds the receiving tracks.
#[test]
fn bounce_in_place_with_mute_leaves_the_receivers_as_they_were() {
    let _g = serial();
    let (mut e, drums, rs) = scene();
    let only = |s: &Session, keep: TrackId| {
        let mut x = s.clone();
        for t in &mut x.tracks {
            if t.id != keep {
                t.mixer.output = Route::None;
            }
        }
        x
    };
    let before = transit_mix::render_range(&only(e.session(), rs[1]), Range::new(0, LEN), 512);
    let mix = transit_mix::render_range(e.session(), Range::new(0, LEN), 512);
    assert!(mix[0][FROM..].iter().all(|x| *x == 1.0 + 2.0 + 3.0 + 4.0), "the mix holds every receiving track");
    e.execute("track.bounce", &serde_json::json!({"tracks": [drums.0], "source": "mute"})).unwrap();
    assert!(e.session().track(drums).unwrap().mixer.mute);
    let after = transit_mix::render_range(&only(e.session(), rs[1]), Range::new(0, LEN), 512);
    assert_eq!(after, before);
}

/// Decision 5.5: Bounce in Place of a source whose outputs are taken prints its main output only and
/// says so in the reply's notice (the status line), on the track and the clip form; a source whose
/// outputs no track takes gets no such notice.
#[test]
fn bounce_in_place_of_a_source_notes_the_outputs_it_did_not_print() {
    let _g = serial();
    let (mut e, drums, rs) = scene();
    let note = "Bounce in Place printed the main output; Drums also feeds 3 tracks";
    let r = e.execute("track.bounce", &serde_json::json!({"tracks": [drums.0], "source": "leave"})).unwrap();
    assert_eq!(r["notice"], note, "track.bounce");
    let cid = e.session().track(drums).unwrap().clips()[0].id;
    let r = e.execute("clip.bounce", &serde_json::json!({"clips": [cid.0], "source": "mute"})).unwrap();
    assert_eq!(r["notice"], note, "clip.bounce");
    for t in rs {
        e.execute("track.input", &serde_json::json!({"track": t.0, "from": null})).unwrap();
    }
    let r = e.execute("track.bounce", &serde_json::json!({"tracks": [drums.0], "source": "leave"})).unwrap();
    assert!(r.get("notice").is_none(), "no output taken: {r}");
}
