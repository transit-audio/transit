//! ADR 0018, amendment 2026-12-09, test H.2 (installment G.1, crates part): an offline instance's
//! main-thread request is serviced by the offline servicing entry, before the next block, on its
//! main thread, with no park handshake and no faded silence; the host thread's ticks never service
//! it; and the same service sent as an ordinary job (inside the host-call scope) restarts nothing.
//!
//! Real fixture plug-ins of both formats (the repo's own test plug-ins), a real host thread with
//! the formats' hooks, and this test's thread as the render's thread. Waits are handshakes: the
//! loop-step recorder says when ticks ran, and every job is polled to its end.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use transit_dsp::{JobPoll, OfflineServiced, Plugin, PluginStateReader, StateJob};
use transit_plugin_host::{Config, Hooks, Host, OfflineInstance, RenderId, Status};

const REQUESTS: &str = "clap:org.soundcraft.test.requests";
const BLOCK: usize = 64;
const BLOCKS: usize = 8;
/// Bounds every handshake wait: a stall bound, never a measurement.
const STALL: Duration = Duration::from_secs(30);

/// Builds a fixture crate of a host crate (a cdylib outside the workspace) with `features`.
fn build(host_crate: &str, target_dir: &str, features: &[&str]) -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../{host_crate}/tests/fixture/Cargo.toml"));
    let tmp = PathBuf::from(option_env!("CARGO_TARGET_TMPDIR").unwrap_or(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp")));
    let target = tmp.join(target_dir);
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let st = Command::new(cargo)
        .args(["build", "--quiet", "--manifest-path"])
        .arg(&manifest)
        .args(features)
        .arg("--target-dir")
        .arg(&target)
        .env_remove("RUSTFLAGS")
        .status()
        .expect("run cargo");
    assert!(st.success(), "building the {host_crate} fixture failed");
    target.join("debug")
}

fn install_dir(name: &str) -> PathBuf {
    let tmp = PathBuf::from(option_env!("CARGO_TARGET_TMPDIR").unwrap_or(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp")));
    let dir = tmp.join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// The CLAP fixture's requests plug-in, installed once for this test binary.
fn clap_requests() {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        transit_clap_host::set_scan_extra_dirs_only(true);
        let built = build("clap-host", "clap-requests-fixture-target", &["--features", "requests"]);
        let lib = if cfg!(target_os = "macos") {
            "libclap_fixture.dylib"
        } else if cfg!(windows) {
            "clap_fixture.dll"
        } else {
            "libclap_fixture.so"
        };
        let dir = install_dir("plugin-host-offline-clap");
        if cfg!(target_os = "macos") {
            let exe = dir.join("vendor/Requests.clap/Contents/MacOS");
            std::fs::create_dir_all(&exe).unwrap();
            std::fs::copy(built.join(lib), exe.join("Requests")).unwrap();
        } else {
            std::fs::create_dir_all(dir.join("vendor")).unwrap();
            std::fs::copy(built.join(lib), dir.join("vendor/Requests.clap")).unwrap();
        }
        assert_eq!(transit_clap_host::add_search_dir(&dir), 1);
    });
}

/// The VST3 fixture's synth, installed once for this test binary; its id.
fn vst3_synth() -> String {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        transit_vst3_host::set_scan_extra_dirs_only(true);
        let built = build("vst3-host", "vst3-fixture-target", &[]);
        let (lib, folder, exe) = if cfg!(target_os = "macos") {
            ("libvst3_fixture.dylib", "MacOS", "Fixture")
        } else if cfg!(windows) {
            ("vst3_fixture.dll", "x86_64-win", "Fixture.vst3")
        } else {
            ("libvst3_fixture.so", if cfg!(target_arch = "aarch64") { "aarch64-linux" } else { "x86_64-linux" }, "Fixture.so")
        };
        let dir = install_dir("plugin-host-offline-vst3");
        let bin = dir.join("vendor/Fixture.vst3/Contents").join(folder);
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::copy(built.join(lib), bin.join(exe)).unwrap();
        assert_eq!(transit_vst3_host::add_search_dir(&dir), 3);
        transit_vst3_host::scan_paths(&[dir]).into_iter().find(|d| d.name == "Fixture Synth").unwrap().id
    })
    .clone()
}

/// A host thread with the formats' hooks (their ticks service live instances), a fast tick, and
/// the recorder of its loop's steps. Without the shutdown hook: the VST3 host's shutdown makes
/// every later module load in this process fail, and the tests here shut hosts down one by one.
fn host() -> (Host, Arc<Mutex<Vec<&'static str>>>) {
    let hooks = Hooks { shutdown: None, ..Hooks::formats() };
    let host = Host::new(Config { inline: false, hooks, tick: Duration::from_millis(1), ..Config::default() });
    let thread = host.submit(|_| std::thread::current().id()).wait(STALL).unwrap();
    let steps = transit_plugin_host::record_loop_steps(thread);
    (host, steps)
}

/// Waits until the host thread's loop has run `n` more ticks.
// timing: stall-bound the host thread's own loop is the subject (its ticks); STALL (30 s) is a stall guard, never a measurement
fn ticks(steps: &Mutex<Vec<&'static str>>, n: usize) {
    let count = |s: &Mutex<Vec<&'static str>>| s.lock().unwrap().iter().filter(|x| **x == "tick").count();
    let want = count(steps) + n;
    let deadline = Instant::now() + STALL;
    while count(steps) < want {
        assert!(Instant::now() < deadline, "the host thread ran no tick");
        std::thread::yield_now();
    }
}

// timing: stall-bound a state job on the real host thread under test; STALL (30 s) guard
fn finish<T>(mut job: StateJob<T>) -> T {
    let deadline = Instant::now() + STALL;
    loop {
        match job.poll() {
            JobPoll::Ready(v) => return v,
            JobPoll::Failed(e) => panic!("the state job failed: {e}"),
            JobPoll::Waiting if Instant::now() < deadline => std::thread::yield_now(),
            JobPoll::Waiting => panic!("the state job did not finish"),
        }
    }
}

/// One offline service, polled to its end, as a render polls it between slices.
// timing: stall-bound an offline servicing entry on the real host thread under test; STALL (30 s) guard
fn serviced(host: &Host, render: RenderId, inst: &OfflineInstance) -> Vec<OfflineServiced> {
    let mut s = host.service_offline(render, std::slice::from_ref(inst));
    let deadline = Instant::now() + STALL;
    loop {
        match s.poll() {
            Status::Ready(v) => return v,
            Status::Waiting { .. } if Instant::now() < deadline => std::thread::yield_now(),
            other => panic!("the offline service did not finish: {other:?}"),
        }
    }
}

/// The requests fixture's report (its "state"): the log of calls with the thread token of each,
/// and the token of the thread that read it (`me=`).
struct Report {
    latency: u32,
    me: u64,
    log: Vec<(String, u64)>,
}

impl Report {
    fn read(reader: &mut Box<dyn PluginStateReader>) -> Report {
        let text = String::from_utf8(finish(reader.begin_save()).expect("the requests fixture reports its log")).unwrap();
        let field = |k: &str| text.split(';').find_map(|kv| kv.strip_prefix(k)).unwrap_or_default().to_string();
        let log = field("log=")
            .split(',')
            .filter(|e| !e.is_empty())
            .map(|e| {
                let (what, token) = e.rsplit_once('@').unwrap();
                (what.to_string(), token.parse().unwrap())
            })
            .collect();
        Report { latency: field("latency=").parse().unwrap(), me: field("me=").parse().unwrap(), log }
    }
}

/// A CLAP requests instance made, restored with `command` (if any) and prepared on the host
/// thread, gain 1.5, adopted offline.
fn clap_offline(host: &Host, command: Option<&'static [u8]>) -> (Box<dyn Plugin>, OfflineInstance) {
    clap_requests();
    host.submit(move |ctx| {
        let mut p = transit_clap_host::create(REQUESTS).expect("requests fixture");
        p.prepare(48_000.0, BLOCK, 2);
        if let Some(c) = command {
            assert!(p.load_state(c));
        }
        assert!(p.set_param("7", 1.5));
        let (p, inst) = ctx.adopt_offline(p);
        (p, inst.expect("a host thread adopts offline"))
    })
    .wait(STALL)
    .expect("made on the host thread")
}

/// One render block of audible input (0.5) on this thread; its output.
fn clap_block(p: &mut Box<dyn Plugin>) -> Vec<f32> {
    let mut io = vec![vec![0.5f32; BLOCK]; 2];
    p.set_input_silent(false);
    p.process(&mut io, BLOCK);
    io.swap_remove(0)
}

/// H.2, CLAP: the plug-in asks for a restart on the render's thread inside its third block (a
/// latency change to 64). Between that slice and the next the render finds the request, the host
/// thread's ticks leave it alone, and the offline servicing entry restarts the plug-in on its main
/// thread: `stop_processing`, `deactivate` and `activate` there, no park. A parameter change queued
/// at that boundary reaches the next block. Every output sample equals a render without the
/// request: no faded-silence block.
// timing: host-timeout every wait gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn a_clap_restart_asked_mid_render_is_serviced_before_the_next_block_with_no_silence() {
    let (host, steps) = host();
    let render = RenderId::new();
    let (mut p, inst) = clap_offline(&host, Some(b"CMD:restart-at:3:64"));
    let (mut plain, _plain_inst) = clap_offline(&host, None);
    let mut reader = p.state_reader().expect("the requests fixture reports through clap.state");
    let base = Report::read(&mut reader).log.len();
    assert_eq!(p.latency(), 5);
    let (mut out, mut want) = (Vec::new(), Vec::new());
    let mut serviced_at = None;
    for block in 0..BLOCKS {
        if p.main_thread_requests_pending() {
            assert_eq!(block, 3, "the request is found at the boundary after the block that asked");
            // The host thread ticks meanwhile (it services live instances), and leaves this one.
            ticks(&steps, 3);
            assert_eq!(p.latency(), 5, "no tick restarted the offline instance");
            assert_eq!(base_calls(&reader_log(&mut reader, base), "deactivate"), 0, "no tick deactivated it");
            assert!(p.set_param("7", 2.0), "a change queued at the boundary");
            assert!(plain.set_param("7", 2.0));
            assert_eq!(serviced(&host, render, &inst), vec![OfflineServiced::Done]);
            assert!(!p.main_thread_requests_pending());
            assert_eq!(p.latency(), 64, "the restart reported the new latency before the next block");
            serviced_at = Some(block);
        } else if block == 3 {
            assert!(plain.set_param("7", 2.0));
        }
        out.extend(clap_block(&mut p));
        want.extend(clap_block(&mut plain));
    }
    assert_eq!(serviced_at, Some(3));
    assert_eq!(out, want, "the render equals one without the request: no faded silence, nothing lost at the boundary");
    assert!(out[3 * BLOCK..].iter().all(|&x| (x - 1.0).abs() < 1e-6), "the boundary's change applies from the next block");
    let r = Report::read(&mut reader);
    let since: Vec<(String, u64)> = r.log[base..].to_vec();
    let calls = |what: &str| since.iter().filter(|(w, _)| w == what).map(|(_, t)| *t).collect::<Vec<_>>();
    let main = r.me;
    let render_thread = calls("process")[0];
    assert_ne!(render_thread, main, "the render processes on its own thread");
    assert_eq!(calls("request_restart"), vec![render_thread], "asked inside a block");
    assert_eq!(calls("stop_processing"), vec![main], "the main thread acts as the audio thread: no park");
    assert_eq!(calls("deactivate"), vec![main]);
    assert_eq!(calls("activate"), vec![main]);
    assert_eq!(r.latency, 64);
    drop((reader, p, plain));
    assert!(host.shutdown(STALL));
}

/// The log entries after the first `base`.
fn reader_log(reader: &mut Box<dyn PluginStateReader>, base: usize) -> Vec<(String, u64)> {
    Report::read(reader).log.split_off(base)
}

/// How many `what` calls a log slice holds.
fn base_calls(log: &[(String, u64)], what: &str) -> usize {
    log.iter().filter(|(w, _)| w == what).count()
}

/// H.2's negative control, kept as a test: the same offline service sent as an ordinary job runs
/// inside the host-call scope, so the format defers it: the restart never happens, and the result
/// is Failed with the request still pending.
// timing: host-timeout every wait gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn the_offline_service_sent_as_an_ordinary_job_restarts_nothing() {
    let (host, _steps) = host();
    let (mut p, inst) = clap_offline(&host, Some(b"CMD:restart-at:1:64"));
    let mut reader = p.state_reader().unwrap();
    let base = Report::read(&mut reader).log.len();
    let _ = clap_block(&mut p);
    assert!(p.main_thread_requests_pending());
    let result = host.service_offline_as_job(&inst).wait(STALL).expect("the job ran");
    assert_eq!(result, vec![OfflineServiced::Failed], "deferred inside the host-call scope");
    assert!(p.main_thread_requests_pending(), "the request is still pending");
    assert_eq!(p.latency(), 5);
    let log = reader_log(&mut reader, base);
    assert_eq!(base_calls(&log, "deactivate"), 0, "no restart: {log:?}");
    // The entry, which runs outside the scope, does it.
    assert_eq!(serviced(&host, RenderId::new(), &inst), vec![OfflineServiced::Done]);
    assert_eq!(p.latency(), 64);
    drop((reader, p));
    assert!(host.shutdown(STALL));
}

/// ADR 0018 E.3, first bullet: the host thread's ticks never service an offline instance. A CLAP
/// instance that is not processing asks for a restart and a callback (a live tick would answer
/// both at once, under its lock); several ticks later neither ran, and the offline servicing entry
/// runs both on the main thread.
// timing: host-timeout every wait gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn the_ticks_never_service_an_offline_clap_instance() {
    let (host, steps) = host();
    let (mut p, inst) = clap_offline(&host, None);
    let mut reader = p.state_reader().unwrap();
    let base = Report::read(&mut reader).log.len();
    // From the plug-in's own (IO) thread, inside a load the host thread runs.
    assert!(finish(reader.begin_load(b"CMD:restart-now:32".to_vec())).is_some(), "the fixture takes its commands as states");
    assert!(finish(reader.begin_load(b"CMD:callback-now".to_vec())).is_some());
    assert!(p.main_thread_requests_pending());
    ticks(&steps, 3);
    let log = reader_log(&mut reader, base);
    assert_eq!((base_calls(&log, "deactivate"), base_calls(&log, "on_main_thread")), (0, 0), "no tick serviced it: {log:?}");
    assert_eq!(p.latency(), 5);
    assert_eq!(serviced(&host, RenderId::new(), &inst), vec![OfflineServiced::Done]);
    assert_eq!(p.latency(), 32);
    let r = Report::read(&mut reader);
    let log: Vec<(String, u64)> = r.log[base..].to_vec();
    let on = |what: &str| log.iter().filter(|(w, _)| w == what).map(|(_, t)| *t).collect::<Vec<_>>();
    assert_eq!(on("on_main_thread"), vec![r.me], "the callback ran on the main thread");
    assert_eq!(on("deactivate"), vec![r.me]);
    assert_eq!(on("activate"), vec![r.me]);
    drop((reader, p));
    assert!(host.shutdown(STALL));
}

/// H.8 with a real plug-in (ADR 0018 E.6): an offline CLAP instance's native plug-in is destroyed
/// by the job that destroys the instance (the call the stuck watchdog names "being destroyed"), not
/// later by the release of its handles: the render's `OfflineInstance` still lives here, so its
/// handles are not released yet, and the instance must be gone already.
// timing: host-timeout every wait gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn an_offline_clap_instance_is_destroyed_by_its_destroy_job_not_its_release() {
    let (host, _steps) = host();
    let (p, inst) = clap_offline(&host, None);
    // This host's thread only: the other tests' hosts destroy fixtures concurrently.
    let main = host.submit(|_| std::thread::current().id()).wait(STALL).unwrap();
    let here = || transit_clap_host::destroyed_on().into_iter().filter(|(id, t)| *id == REQUESTS && *t == main).count();
    assert_eq!(here(), 0);
    drop(p);
    // A job behind the destruction: once it ran, the destroy job ran (the release has not been sent).
    host.submit(|_| ()).wait(STALL).unwrap();
    assert_eq!(here(), 1, "destroyed on its main thread by the destroy job, while its handles still live");
    // The service of a destroyed instance fails; it does not revive it.
    assert_eq!(serviced(&host, RenderId::new(), &inst), vec![OfflineServiced::Failed]);
    drop(inst);
    host.submit(|_| ()).wait(STALL).unwrap();
    assert_eq!(here(), 1, "destroyed once");
    assert!(host.shutdown(STALL));
}

/// A VST3 synth made and prepared on the host thread, adopted offline.
fn vst3_offline(host: &Host) -> (Box<dyn Plugin>, OfflineInstance) {
    let id = vst3_synth();
    host.submit(move |ctx| {
        let mut p = transit_vst3_host::create(&id).expect("the fixture synth");
        p.prepare(48_000.0, BLOCK, 2);
        let (p, inst) = ctx.adopt_offline(p);
        (p, inst.expect("a host thread adopts offline"))
    })
    .wait(STALL)
    .expect("made on the host thread")
}

/// One render block with a volume controller at frame 10 (the synth's level follows it).
fn vst3_block(p: &mut Box<dyn Plugin>) -> Vec<f32> {
    let mut io = vec![vec![0.0f32; BLOCK]; 2];
    p.midi(10, [0xB0, 7, 64]);
    p.process(&mut io, BLOCK);
    io.swap_remove(0)
}

/// The same for an offline VST3 instance: destroyed by its destroy job, its service Failed after.
// timing: host-timeout every wait gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn an_offline_vst3_instance_is_destroyed_by_its_destroy_job_not_its_release() {
    let (host, _steps) = host();
    let (p, inst) = vst3_offline(&host);
    let id = p.info().id;
    let main = host.submit(|_| std::thread::current().id()).wait(STALL).unwrap();
    let here = || transit_vst3_host::destroyed_on().into_iter().filter(|(i, t)| *i == id && *t == main).count();
    assert_eq!(here(), 0);
    drop(p);
    host.submit(|_| ()).wait(STALL).unwrap();
    assert_eq!(here(), 1, "destroyed on its main thread by the destroy job, while its handles still live");
    assert_eq!(serviced(&host, RenderId::new(), &inst), vec![OfflineServiced::Failed]);
    drop(inst);
    host.submit(|_| ()).wait(STALL).unwrap();
    assert_eq!(here(), 1, "destroyed once");
    assert!(host.shutdown(STALL));
}

/// H.2, VST3: mid-render the plug-in calls `restartComponent(kLatencyChanged)` (inside a state
/// load its render asked the host thread for). The ticks leave the offline instance alone; the
/// offline servicing entry reactivates it on its main thread before the next block, and reports
/// the new latency; the render equals one without the request.
// timing: host-timeout every wait gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn a_vst3_restart_component_mid_render_is_serviced_before_the_next_block() {
    let (host, steps) = host();
    let render = RenderId::new();
    let (mut p, inst) = vst3_offline(&host);
    let (mut plain, _plain_inst) = vst3_offline(&host);
    let mut reader = p.state_reader().expect("state reader");
    assert_eq!(p.latency(), 0);
    let (mut out, mut want) = (Vec::new(), Vec::new());
    for block in 0..BLOCKS {
        if block == 3 {
            // On the host thread, inside a host call: the flag is recorded, nothing serviced.
            assert!(finish(reader.begin_load(b"LATENCY:32".to_vec())).is_some());
            assert!(p.main_thread_requests_pending());
            ticks(&steps, 3);
            assert_eq!(p.latency(), 0, "no tick reactivated the offline instance");
            assert_eq!(serviced(&host, render, &inst), vec![OfflineServiced::Done]);
            assert!(!p.main_thread_requests_pending());
            assert_eq!(p.latency(), 32, "reactivated before the next block, with the new latency");
        }
        out.extend(vst3_block(&mut p));
        want.extend(vst3_block(&mut plain));
    }
    assert_eq!(out, want, "the render equals one without the request");
    drop((reader, p, plain));
    assert!(host.shutdown(STALL));
}
