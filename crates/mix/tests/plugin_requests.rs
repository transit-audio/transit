//! Gate G7 (ADR 0012, audit F08) in the mixer: a hosted CLAP effect that sleeps through silence
//! is processed again when it asks (`request_process`), with no audio and no editor, and the
//! latency it reports after a restart reaches delay compensation.
//!
//! Uses transit-clap-host's fixture built with its `requests` feature (from
//! `crates/clap-host/tests/fixture`); the requests plug-in reports its lifecycle log as its
//! "state" (see that crate's `tests/requests.rs`).
// Its own test binary: it registers plug-in fixtures in the process-wide host registry (`add_search_dir`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use transit_dsp::PluginStateReader;
use transit_mix::{
    Adoption, DeviceGeneration, MixEngine, NewInstance, PlanCompiler, PlanGeneration, PlanLimits, RenderTarget, SlotGen, realtime_instance_specs,
};
use transit_model::{ChannelFormat, Insert, Route, Session, TrackKind};

const REQUESTS: &str = "clap:org.soundcraft.test.requests";
const BLOCK: usize = 512;

/// Builds the CLAP fixture's requests plug-in once and adds its folder to the CLAP search path.
fn fixture() {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../clap-host/tests/fixture/Cargo.toml");
        let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("clap-requests-fixture-target");
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let st = Command::new(cargo)
            .args(["build", "--quiet", "--manifest-path"])
            .arg(&manifest)
            .args(["--features", "requests"])
            .arg("--target-dir")
            .arg(&target)
            .env_remove("RUSTFLAGS")
            .status()
            .expect("run cargo");
        assert!(st.success(), "building the CLAP fixture failed");
        let lib = if cfg!(target_os = "macos") {
            "libclap_fixture.dylib"
        } else if cfg!(windows) {
            "clap_fixture.dll"
        } else {
            "libclap_fixture.so"
        };
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("mix-clap-requests-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        if cfg!(target_os = "macos") {
            let exe = dir.join("Requests.clap/Contents/MacOS");
            std::fs::create_dir_all(&exe).unwrap();
            std::fs::copy(target.join("debug").join(lib), exe.join("Requests")).unwrap();
        } else {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::copy(target.join("debug").join(lib), dir.join("Requests.clap")).unwrap();
        }
        assert_eq!(transit_clap_host::add_search_dir(&dir), 1);
        dir
    });
}

/// One silent audio track (no clips) with the requests plug-in as its first insert.
fn session() -> Session {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("FX"));
    let tr = s.track_mut(t).unwrap();
    tr.mixer.inserts[0] = Some(Insert::new(REQUESTS));
    tr.mixer.output = Route::Main;
    s
}

/// A plan engine holding a requests instance made and prepared here, then given
/// `command` (a fixture `CMD:`; none when empty), with that instance's state reader.
fn engine(s: &Session, command: &[u8]) -> (MixEngine, Box<dyn PluginStateReader>) {
    fixture();
    let spec = realtime_instance_specs(s).into_iter().find(|x| x.id == REQUESTS).unwrap();
    let mut p = transit_clap_host::create(REQUESTS).unwrap();
    p.prepare(48_000.0, BLOCK, spec.ch);
    if !command.is_empty() {
        assert!(p.load_state(command));
    }
    let reader = p.state_reader().unwrap();
    let target = RenderTarget { device: DeviceGeneration(1), sample_rate: 48_000, max_block: BLOCK as u32, out_channels: 0, in_channels: 0 };
    let mut compiler = PlanCompiler::new(target, PlanLimits::default());
    let mut instance = Some(p);
    let mut make = |_: &transit_mix::InstanceSpec, _: SlotGen| instance.take().map(|plugin| NewInstance { plugin, refused_state: false });
    let mut plan = compiler.compile(Arc::new(s.clone()), compiler.active(), PlanGeneration::from_raw(1), &mut make).unwrap();
    let mut eng = MixEngine::realtime(target);
    assert_eq!(eng.adopt_plan(&mut plan), Adoption::Adopted);
    compiler.reclaim(plan);
    (eng, reader)
}

/// The fixture's report as `key=value` fields and its log of `(call, thread token)`.
fn report(reader: &mut Box<dyn PluginStateReader>) -> (u64, Vec<String>) {
    let text = String::from_utf8(reader.save_state().unwrap()).unwrap();
    let field = |k: &str| text.split(';').find_map(|kv| kv.strip_prefix(k)).unwrap_or_default().to_string();
    let log = field("log=").split(',').filter(|e| !e.is_empty()).map(|e| e.rsplit_once('@').unwrap().0.to_string()).collect();
    (field("processes=").parse().unwrap(), log)
}

#[test]
fn a_sleeping_clap_effect_that_requests_process_is_woken_by_the_mixer() {
    let s = session();
    // No request yet: the test makes it below, from the plug-in's IO thread, at a block it chooses.
    let (mut eng, mut reader) = engine(&s, b"");
    let mut out = vec![vec![0.0f32; BLOCK]; 2];
    let mut pos = 0;
    let mut render = |eng: &mut MixEngine, n: usize| {
        for _ in 0..n {
            eng.render_active(pos, BLOCK, &mut out);
            pos += BLOCK as i64;
        }
    };
    render(&mut eng, 1);
    assert_eq!(report(&mut reader).0, 1, "the first block processes it; then it sleeps");
    render(&mut eng, 50);
    assert_eq!(report(&mut reader).0, 1, "silent input, no editor: it stays asleep");
    // `process-now` asks from another thread and joins it before the load returns.
    assert!(reader.load_state(b"CMD:process-now").is_some(), "the fixture takes the command");
    render(&mut eng, 1);
    assert_eq!(report(&mut reader).0, 2, "the block after the request processes it");
    render(&mut eng, 50);
    let (processes, log) = report(&mut reader);
    assert_eq!(processes, 2, "answered once; asleep again");
    let calls: Vec<&str> = log.iter().map(String::as_str).filter(|c| *c == "process" || c.starts_with("cmd ")).collect();
    assert_eq!(calls, ["process", "cmd process-now", "process"], "{log:?}");
}

#[test]
fn the_latency_after_a_clap_restart_reaches_delay_compensation() {
    let s = session();
    // Asked before it ever processed; after the restart it reports 64 samples.
    let (mut eng, mut reader) = engine(&s, b"CMD:restart-now:64");
    let mut out = vec![vec![0.0f32; BLOCK]; 2];
    eng.render_active(0, BLOCK, &mut out);
    assert_eq!(eng.latency, 5, "the fixture starts at 5 samples");
    let mut pos = BLOCK as i64;
    for _ in 0..10 {
        transit_clap_host::service_requests();
        eng.render_active(pos, BLOCK, &mut out);
        pos += BLOCK as i64;
        if eng.latency == 64 {
            break;
        }
    }
    assert_eq!(eng.latency, 64, "the restarted plug-in's latency is compensated");
    let (_, log) = report(&mut reader);
    let tail: Vec<&str> = log.iter().map(String::as_str).skip_while(|c| *c != "stop_processing").collect();
    assert_eq!(&tail[..4], ["stop_processing", "deactivate", "activate", "latency.changed"], "{log:?}");
}

/// Review R1: the block the effect is parked for a restart is not its dry input (+12 dB here,
/// and early by its latency): the mixer gets silence faded from the effect's last output, and
/// delay compensation keeps the latency the slot reports until the restart is done.
#[test]
fn a_parked_clap_effect_is_silent_not_dry_and_keeps_its_compensation() {
    let mut s = session();
    let t = s.tracks[0].id;
    let src = transit_model::SourceId(77);
    let dc = transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 96_000]; 2] };
    s.pool.insert(src, std::sync::Arc::new(transit_model::SourceAudio::new(dc)));
    let clip = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(transit_model::Clip::audio(clip, "dc", src, 0, 0, 96_000));
    tr.mixer.inserts[0].as_mut().unwrap().params.insert("7".into(), 0.25);
    // At its 9th block (on the audio thread) the plug-in asks for a restart, keeping 5 samples.
    let (mut eng, _reader) = engine(&s, b"CMD:restart-at:9:5");
    let mut out = vec![vec![0.0f32; BLOCK]; 2];
    let mut pos = 0i64;
    let mut block = |eng: &mut MixEngine| {
        eng.render_active(pos, BLOCK, &mut out);
        pos += BLOCK as i64;
        out[0].clone()
    };
    let mut wet = Vec::new();
    for _ in 0..9 {
        wet = block(&mut eng);
    }
    let level = wet[BLOCK - 1];
    assert!(level > 0.0 && wet.iter().all(|x| (x - level).abs() < 1e-6), "steady wet level {level}");
    assert_eq!(eng.latency, 5);
    assert_eq!(transit_clap_host::service_requests().restarts_waiting, 1, "parks on the next block");
    let parked = block(&mut eng);
    let fade = 96; // 2 ms at 48 kHz
    for (i, &x) in parked.iter().enumerate() {
        let want = if i < fade { level * (1.0 - i as f32 / fade as f32) } else { 0.0 };
        assert!((x - want).abs() < 1e-5, "sample {i}: {x}, want {want} (wet {level}; the dry input is 4x that)");
    }
    assert_eq!(eng.latency, 5, "compensation unchanged while parked");
    assert_eq!(transit_clap_host::service_requests().restarted, 1);
    let back = block(&mut eng);
    assert!(back[0].abs() < 1e-6 && (back[BLOCK - 1] - level).abs() < 1e-5, "fades back in to the wet level");
    assert!(back.iter().all(|&x| x <= level + 1e-6), "no level jump");
    assert_eq!(eng.latency, 5);
}
