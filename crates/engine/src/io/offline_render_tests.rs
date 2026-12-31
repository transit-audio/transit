//! ADR 0018, amendment 2026-12-09, installment G.2: an offline render makes, services and destroys
//! its hosted instances through the plug-in host (tests H.1 engine part, H.2 at render level, H.3,
//! H.4, H.5, H.7, the inline host with its wake hook, live instances left
//! alone, and output unchanged for plug-ins that ask for nothing).
//!
//! A fake hosted insert (a gain built-in wrapped to record threads and to ask for main-thread work)
//! on real host threads. Waits are handshakes with stall guards; the budgets that make a section
//! "stuck" are the host's own seams (`Config` timeouts), never an assertion on time.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use transit_dsp::{OfflineService, Plugin};
use transit_model::{ChannelFormat, Clip, Insert, Session, SourceAudio, SourceId, TrackKind};
use transit_plugin_host::{Config, Hooks};
use transit_time::Range;

const ID: &str = "clap:test.offline-render";
const DC: f32 = 0.5;
const GAIN_DB: f32 = -6.0;
/// A stall guard for every handshake: never a measurement.
const STALL: Duration = Duration::from_secs(30);

/// What the fake records and how it behaves.
#[derive(Default)]
struct Log {
    created: Mutex<Vec<ThreadId>>,
    processed: Mutex<Vec<ThreadId>>,
    serviced: Mutex<Vec<(ThreadId, usize)>>,
    dropped: Mutex<Vec<ThreadId>>,
    blocks: AtomicUsize,
    /// Ask for a restart (to `restart_latency`) inside this print block (1-based, run-in counted).
    ask_at: AtomicUsize,
    restart_latency: AtomicUsize,
    latency: AtomicUsize,
    pending: AtomicBool,
    /// A block ran while a request was pending (E.3 forbids it).
    processed_while_pending: AtomicBool,
    fail_service: AtomicBool,
    /// From this block on (1-based, run-in counted) every block reports a processing error.
    error_from: AtomicUsize,
    /// This block (1-based, run-in counted) comes out with NaN at its eighth frame.
    nan_at: AtomicUsize,
    /// The service waits for this before it answers (a stuck service).
    hold_service: Mutex<Option<mpsc::Receiver<()>>>,
    /// The instance says it refused its activation (`Plugin::refused_activation`).
    refused_activation: AtomicBool,
}

struct Fake {
    inner: Box<dyn Plugin>,
    log: Arc<Log>,
}

impl Plugin for Fake {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let log = &self.log;
        if log.pending.load(Ordering::Acquire) {
            log.processed_while_pending.store(true, Ordering::Release);
        }
        log.processed.lock().unwrap().push(std::thread::current().id());
        self.inner.process(io, frames);
        let n = log.blocks.fetch_add(1, Ordering::AcqRel) + 1;
        if n == log.nan_at.load(Ordering::Acquire) {
            io[0][7] = f32::NAN;
        }
        if n == log.ask_at.load(Ordering::Acquire) {
            log.pending.store(true, Ordering::Release);
        }
    }
    fn latency(&self) -> usize {
        self.log.latency.load(Ordering::Acquire)
    }
    fn process_errors(&self) -> u64 {
        let (from, n) = (self.log.error_from.load(Ordering::Acquire), self.log.blocks.load(Ordering::Acquire));
        if from == 0 || n < from { 0 } else { (n - from + 1) as u64 }
    }
    fn offline_service(&mut self) -> Option<Box<dyn OfflineService>> {
        Some(Box::new(Service(Arc::clone(&self.log))))
    }
    fn main_thread_requests_pending(&self) -> bool {
        self.log.pending.load(Ordering::Acquire)
    }
    fn refused_activation(&self) -> bool {
        self.log.refused_activation.load(Ordering::Acquire)
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.log.dropped.lock().unwrap().push(std::thread::current().id());
    }
}

struct Service(Arc<Log>);

impl OfflineService for Service {
    fn service(&mut self) -> transit_dsp::OfflineServiced {
        let log = &self.0;
        if let Some(hold) = log.hold_service.lock().unwrap().take() {
            let _ = hold.recv_timeout(STALL);
        }
        log.serviced.lock().unwrap().push((std::thread::current().id(), log.blocks.load(Ordering::Acquire)));
        log.pending.store(false, Ordering::Release);
        if log.fail_service.load(Ordering::Acquire) {
            return transit_dsp::OfflineServiced::Failed;
        }
        log.latency.store(log.restart_latency.load(Ordering::Acquire), Ordering::Release);
        transit_dsp::OfflineServiced::Done
    }
}

fn fake(log: &Arc<Log>, ch: usize) -> NewInstance {
    log.created.lock().unwrap().push(std::thread::current().id());
    let mut inner = transit_dsp::create("gain").unwrap();
    inner.set_param("gain", GAIN_DB);
    inner.prepare(48_000.0, 1024, ch);
    NewInstance { plugin: Box::new(Fake { inner, log: Arc::clone(log) }), refused_state: false }
}

fn factory(log: &Arc<Log>) -> OfflineFactory {
    let log = Arc::clone(log);
    Arc::new(move |spec: &InstanceSpec, _, _| Some(fake(&log, spec.ch)))
}

/// A mono DC track with the fake hosted insert on slot 0.
fn session(frames: usize) -> Session {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Keys"));
    s.pool.insert(SourceId(900), Arc::new(SourceAudio::new(transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![DC; frames]] })));
    let id = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(id, "dc", SourceId(900), 0, 0, frames as i64));
    tr.mixer.inserts[0] = Some(Insert::new(ID));
    s
}

fn host(config: Config) -> Host {
    Host::new(Config { inline: false, hooks: Hooks::default(), ..config })
}

/// Waits (stall-bounded) until no host thread reads wedged: after a held call is released, its
/// thread still has to leave the call, and until it has, a render started then stops by design
/// (ADR 0018 E.4, second class) and a shutdown skips the thread (decision 6).
fn returned(host: &Host) {
    // timing: stall-bound the host thread leaving the released call; STALL guard
    let deadline = std::time::Instant::now() + STALL;
    while host.wedged() > 0 {
        assert!(std::time::Instant::now() < deadline, "the host thread never returned from the released call");
        host.check();
        std::thread::yield_now();
    }
}

fn host_thread(host: &Host) -> ThreadId {
    host.submit(|_| std::thread::current().id()).wait(STALL).unwrap()
}

/// Renders to the end on this thread; the left channel.
fn run(render: &mut OfflineRender) -> Result<Vec<f32>> {
    let mut out = Vec::new();
    run_blocking(
        render,
        &|| false,
        |chunk, n| {
            out.extend_from_slice(&chunk[0][..n]);
            Ok(())
        },
        "",
    )?;
    Ok(out)
}

fn start(host: &Host, log: &Arc<Log>, s: &Session, range: Range) -> OfflineRender {
    OfflineRender::start_on(Some(host.clone()), factory(log), RangeRender::prepare(s, None, range, 1024), "Export")
}

/// The run-in's block count (4 s of 1024-frame blocks at 48 kHz).
fn run_in_blocks() -> usize {
    (48_000 * transit_mix::RUN_IN_SECONDS as usize).div_ceil(1024)
}

/// H.1 (engine part) and H.2 at render level: the instance is made, serviced and destroyed on the
/// host thread and processed on the render's; a restart asked inside a print block is serviced
/// before the next block, no block runs while it is pending, and the print has no silent block.
/// Base failure: the render made its instance on this thread (`create_instance_for` in
/// `RangeRender::build`), and nothing serviced it. Negative control: `service()` returning
/// `Ok(true)` at once (no servicing check): the restart is never serviced and
/// `processed_while_pending` is set.
#[test]
fn a_restart_asked_mid_render_is_serviced_on_the_host_thread_before_the_next_block() {
    let host = host(Config::default());
    let main = host_thread(&host);
    let log = Arc::new(Log::default());
    let ask = run_in_blocks() + 3;
    log.ask_at.store(ask, Ordering::Release);
    log.restart_latency.store(64, Ordering::Release);
    let mut render = start(&host, &log, &session(48_000), Range::new(0, 20_000));
    let out = run(&mut render).unwrap();
    assert_eq!(out.len(), 20_000);
    // A settled DC print: every sample the same, before and after the latency change.
    assert!(out[0].abs() > 0.01);
    assert!(out.iter().all(|x| (x - out[0]).abs() < 1e-6), "no silent block, nothing lost at the restart");
    assert_eq!(*log.serviced.lock().unwrap(), vec![(main, ask)], "serviced once, on the host thread, before the block after the one that asked");
    assert!(!log.processed_while_pending.load(Ordering::Acquire), "nothing processed while the request was pending");
    assert_eq!(*log.created.lock().unwrap(), vec![main]);
    let me = std::thread::current().id();
    assert!(log.processed.lock().unwrap().iter().all(|t| *t == me), "processed on the render's thread");
    assert!(render.issues().is_empty());
    drop(render);
    host.submit(|_| ()).wait(STALL).unwrap(); // the destroy job ran before this one
    assert_eq!(*log.dropped.lock().unwrap(), vec![main], "destroyed on the host thread");
    assert!(host.shutdown(STALL));
}

/// A request made during the run-in is serviced before the next run-in block (E.3: every slice).
/// Negative control: `stepping_run_in` false: the run-in runs whole inside `next_block` and the
/// service happens only after it (`serviced` block = the run-in's count).
#[test]
fn a_request_made_in_the_run_in_is_serviced_at_the_next_block() {
    let host = host(Config::default());
    let log = Arc::new(Log::default());
    log.ask_at.store(2, Ordering::Release);
    let mut render = start(&host, &log, &session(48_000), Range::new(0, 4096));
    run(&mut render).unwrap();
    assert_eq!(log.serviced.lock().unwrap().iter().map(|x| x.1).collect::<Vec<_>>(), vec![2]);
    assert!(!log.processed_while_pending.load(Ordering::Acquire));
    drop(render);
    assert!(host.shutdown(STALL));
}

/// Output unchanged for plug-ins that ask for nothing: the render through the host equals the same
/// render built on this thread with the same instances (compared in process, not by hash).
/// Negative control: the build passing `None` for the made instances: the outputs differ.
#[test]
fn a_render_whose_plugins_ask_nothing_equals_the_unserviced_render() {
    let host = host(Config::default());
    let s = session(48_000);
    let range = Range::new(100, 30_000);
    let log = Arc::new(Log::default());
    let mut render = start(&host, &log, &s, range);
    let through_host = run(&mut render).unwrap();
    let plain_log = Arc::new(Log::default());
    let b = RangeRender::prepare(&s, None, range, 1024);
    let made = b.hosted().iter().map(|spec| (spec.clone(), Some(fake(&plain_log, spec.ch)))).collect();
    let mut plain = b.build(made).unwrap();
    let mut direct = Vec::new();
    while let Some((chunk, n)) = plain.next_block() {
        direct.extend_from_slice(&chunk[0][..n]);
    }
    assert!(log.serviced.lock().unwrap().is_empty());
    assert_eq!(through_host, direct);
    drop(render);
    assert!(host.shutdown(STALL));
}

/// E.4, first class: a service that fails is "could not restart"; the render completes.
/// Negative control: dropping the `CouldNotRestart` push: `issues()` is empty.
#[test]
fn a_plugin_that_cannot_restart_completes_the_render_with_a_report_entry() {
    let host = host(Config::default());
    let log = Arc::new(Log::default());
    log.ask_at.store(run_in_blocks() + 2, Ordering::Release);
    log.fail_service.store(true, Ordering::Release);
    let s = session(48_000);
    let mut render = start(&host, &log, &s, Range::new(0, 8192));
    assert_eq!(run(&mut render).unwrap().len(), 8192);
    let issues = render.issues();
    assert_eq!(issues.iter().map(|x| x.issue).collect::<Vec<_>>(), vec![Issue::CouldNotRestart]);
    assert_eq!(issue_entry(&s, &issues[0]), format!("Keys: {ID} (insert 1) could not restart; it is silent from that point."));
    drop(render);
    assert!(host.shutdown(STALL));
}

/// H.5 (render level): a plug-in that could not be made and one that refused its stored state
/// complete the render, each named, the refused state worded as possibly partial.
#[test]
fn plugin_reported_failures_complete_the_render_with_their_entries() {
    let host = host(Config::default());
    let mut s = session(48_000);
    let t = s.tracks[0].id;
    s.track_mut(t).unwrap().mixer.inserts[1] = Some(Insert::new("clap:test.refuses-state"));
    s.track_mut(t).unwrap().mixer.inserts[2] = Some(Insert::new("clap:test.not-made"));
    let log = Arc::new(Log::default());
    let made = Arc::clone(&log);
    let factory: OfflineFactory = Arc::new(move |spec: &InstanceSpec, _, _| match spec.id.as_str() {
        "clap:test.not-made" => None,
        "clap:test.refuses-state" => Some(NewInstance { refused_state: true, ..fake(&made, spec.ch) }),
        _ => Some(fake(&made, spec.ch)),
    });
    let mut render = OfflineRender::start_on(Some(host.clone()), factory, RangeRender::prepare(&s, None, Range::new(0, 4096), 1024), "Export");
    assert_eq!(run(&mut render).unwrap().len(), 4096);
    let mut entries: Vec<String> = render.issues().iter().map(|x| issue_entry(&s, x)).collect();
    entries.sort();
    assert_eq!(entries, vec![
        "Keys: clap:test.not-made (insert 3) could not be created; its slot rendered silent.".to_string(),
        "Keys: clap:test.refuses-state (insert 2) did not accept its stored state; it rendered in whatever state it was left in, which may be partly restored."
            .to_string(),
    ]);
    drop(render);
    assert!(host.shutdown(STALL));
}

/// H.5, refused activation (installment G.3, ADR 0018 E.4 as amended 2026-12-11): a plug-in that
/// refuses to activate at creation (exposed through `Plugin::refused_activation`, forwarded by the
/// host's wrapper) completes the render, and its entry says it could not start and rendered silent.
/// Base failure: `Plugin::refused_activation` and `Issue::CouldNotStart` do not exist; on the base
/// nothing was reported. Negative control: drop the `CouldNotStart` push in `OfflineRender::prepare`:
/// `issues()` is empty.
#[test]
fn a_plugin_that_refuses_to_activate_completes_the_render_with_a_could_not_start_entry() {
    let host = host(Config::default());
    let log = Arc::new(Log::default());
    log.refused_activation.store(true, Ordering::Release);
    let s = session(48_000);
    let mut render = start(&host, &log, &s, Range::new(0, 4096));
    assert_eq!(run(&mut render).unwrap().len(), 4096, "the render completes");
    let issues = render.issues();
    assert_eq!(issues.iter().map(|x| x.issue).collect::<Vec<_>>(), vec![Issue::CouldNotStart]);
    assert_eq!(issue_entry(&s, &issues[0]), format!("Keys: {ID} (insert 1) could not start (it refused to activate); its slot rendered silent."));
    drop(render);
    assert!(host.shutdown(STALL));
}

/// H.5, not installed (owed since G.2): a hosted insert that no published scan lists, whose factory
/// makes nothing, completes the render with an entry saying it is not installed; one the scan lists
/// but cannot be made says it could not be created.
/// Base failure: none expected (G.2 built the classification); this is the test G.2's review found
/// missing. Negative control: classify every `Ok(None)` as `NotCreated`: the first entry reads
/// "could not be created".
#[test]
fn a_plugin_that_is_not_installed_completes_the_render_with_a_not_installed_entry() {
    let host = host(Config::default());
    let mut s = session(48_000);
    let t = s.tracks[0].id;
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.not-installed"));
    s.track_mut(t).unwrap().mixer.inserts[1] = Some(Insert::new("clap:test.listed-not-made"));
    // A scan has published and lists one of the two.
    crate::cmd::midi_effect::set_listed_for_test(Some(vec![("clap:test.listed-not-made".to_string(), "Listed Not Made".to_string())]));
    let factory: OfflineFactory = Arc::new(|_: &InstanceSpec, _, _| None);
    let mut render = OfflineRender::start_on(Some(host.clone()), factory, RangeRender::prepare(&s, None, Range::new(0, 4096), 1024), "Export");
    let out = run(&mut render);
    let entries: Vec<String> = render.issues().iter().map(|x| issue_entry(&s, x)).collect();
    crate::cmd::midi_effect::set_listed_for_test(None);
    assert_eq!(out.unwrap().len(), 4096, "the render completes");
    assert_eq!(
        entries,
        vec![
            "Keys: clap:test.not-installed (insert 1) is not installed; its slot rendered silent.".to_string(),
            "Keys: Listed Not Made (insert 2) could not be created; its slot rendered silent.".to_string(),
        ]
    );
    drop(render);
    assert!(host.shutdown(STALL));
}

/// H.4 at render level: the offline servicing entry held past its budget (the host's request
/// timeout, a seam) stops the render with the class-2 message; once the entry returns, a new
/// render on the same host completes (the session stays usable).
/// "Once the entry returns" is a handshake: releasing the hold only lets the host thread leave the
/// entry, and until it has, the one plug-in main thread still reads wedged and a render started then
/// stops at once by design (ADR 0018 E.4, second class). So the second render starts after the host
/// reports no wedged thread (it failed on a macOS runner without this wait).
/// Negative control: mapping `Status::Stuck` of the service to `Ok(false)` (keep waiting): the
/// render never stops and the test's stall guard fails it. Race control: the fake's service
/// sleeping 200 ms after its release, with the wait removed: the second render stops with
/// "... is not responding, so ... could not finish loading."; with the wait it completes.
#[test]
fn a_stuck_service_stops_the_render_and_a_later_render_completes() {
    let host = host(Config { timeout: Duration::from_millis(100), ..Config::default() });
    let log = Arc::new(Log::default());
    log.ask_at.store(run_in_blocks() + 1, Ordering::Release);
    let (release, hold) = mpsc::channel();
    *log.hold_service.lock().unwrap() = Some(hold);
    let s = session(48_000);
    let mut render = start(&host, &log, &s, Range::new(0, 8192));
    let err = run(&mut render).unwrap_err().to_string();
    assert!(err.starts_with("Export stopped: "), "{err}");
    assert!(err.ends_with("did not finish restarting (the plug-in host is not responding)"), "{err}");
    release.send(()).unwrap();
    drop(render);
    returned(&host);
    let again = Arc::new(Log::default());
    let mut render = start(&host, &again, &s, Range::new(0, 4096));
    assert_eq!(run(&mut render).unwrap().len(), 4096, "the host answers again: a new render completes");
    drop(render);
    assert!(host.shutdown(STALL));
}

/// H.3, second case: the render's own creation held past the creation budget (a seam) stops the
/// render naming the plug-in and the track.
/// Negative control: mapping a creation's `Status::Stuck` to waiting: the render never stops.
#[test]
fn a_creation_held_past_its_budget_stops_the_render() {
    let host = host(Config { creation_timeout: Duration::from_millis(100), timeout: Duration::from_millis(100), ..Config::default() });
    let (release, hold) = mpsc::channel::<()>();
    let hold = Arc::new(Mutex::new(Some(hold)));
    let log = Arc::new(Log::default());
    let made = Arc::clone(&log);
    let factory: OfflineFactory = Arc::new(move |spec: &InstanceSpec, _, _| {
        if let Some(h) = hold.lock().unwrap().take() {
            let _ = h.recv_timeout(STALL);
        }
        Some(fake(&made, spec.ch))
    });
    let s = session(48_000);
    let mut render = OfflineRender::start_on(Some(host.clone()), factory, RangeRender::prepare(&s, None, Range::new(0, 4096), 1024), "Export");
    let err = run(&mut render).unwrap_err().to_string();
    assert_eq!(err, format!("Export stopped: {ID} on Keys did not finish loading (the plug-in host is not responding)"));
    release.send(()).unwrap();
    drop(render);
    returned(&host);
    assert!(host.shutdown(STALL));
}

/// H.3, first case (installment G.3): the plug-in main thread is held in another plug-in's section
/// past its budget when a render starts. Nothing takes over (section F.1), so the render's creation
/// stays queued behind it: the render stops at once with a message that names the stuck plug-in
/// first and then its own plug-in and track (ruling D2, 2026-12-12), renders nothing, and its queued
/// creation is withdrawn (never made).
/// Base failure (before G.3): `Host::submit_for` ran `Host::check` first, which handed the queue to a
/// fresh thread, so the render's creation completed there and the render rendered. Negative
/// control: `OfflineRender::prepare` treating `Waiting` as waiting whatever
/// `creation_thread_answers` says: the render never stops and the stall guard fails it.
#[test]
fn a_render_started_while_the_main_thread_is_stuck_in_another_plug_in_stops_and_makes_nothing() {
    let host = host(Config { creation_timeout: Duration::from_millis(100), timeout: Duration::from_millis(100), ..Config::default() });
    let (release, hold) = mpsc::channel::<()>();
    let (inside_tx, inside) = mpsc::channel::<()>();
    let _other = host.submit(move |ctx| {
        ctx.name_job("Tape Hiss Pro");
        let _ = inside_tx.send(());
        let _ = hold.recv_timeout(STALL);
    });
    inside.recv_timeout(STALL).unwrap();
    // timing: stall-bound the watchdog marks the held section past its 100 ms budget; STALL guard
    let deadline = std::time::Instant::now() + STALL;
    while host.stuck().is_empty() {
        assert!(std::time::Instant::now() < deadline, "the held section never read stuck");
        host.check();
        std::thread::yield_now();
    }
    assert_eq!(&*host.stuck()[0].plugin, "Tape Hiss Pro");
    let log = Arc::new(Log::default());
    let mut render = start(&host, &log, &session(48_000), Range::new(0, 4096));
    let mut blocks = 0;
    let err = run_blocking(
        &mut render,
        &|| false,
        |_, _| {
            blocks += 1;
            Ok(())
        },
        "",
    )
    .unwrap_err()
    .to_string();
    assert_eq!(err, format!("Export stopped: Tape Hiss Pro is not responding, so {ID} on Keys could not finish loading."));
    assert_eq!(blocks, 0, "nothing rendered");
    drop(render);
    release.send(()).unwrap();
    returned(&host);
    assert!(host.shutdown(STALL));
    assert!(log.created.lock().unwrap().is_empty(), "the queued creation was withdrawn, never made");
}

/// H.7: Cancel while preparing ends the wait at once; the instance made afterwards is destroyed on
/// the host thread, and nothing renders.
#[test]
fn cancel_while_preparing_ends_at_once_and_the_late_instance_dies_on_its_thread() {
    let host = host(Config::default());
    let main = host_thread(&host);
    let (release, hold) = mpsc::channel::<()>();
    let (started_tx, started) = mpsc::channel::<()>();
    let hold = Mutex::new(Some((hold, started_tx)));
    let log = Arc::new(Log::default());
    let made = Arc::clone(&log);
    let factory: OfflineFactory = Arc::new(move |spec: &InstanceSpec, _, _| {
        if let Some((h, started)) = hold.lock().unwrap().take() {
            started.send(()).unwrap();
            let _ = h.recv_timeout(STALL);
        }
        Some(fake(&made, spec.ch))
    });
    let s = session(48_000);
    let mut render = OfflineRender::start_on(Some(host.clone()), factory, RangeRender::prepare(&s, None, Range::new(0, 4096), 1024), "Export");
    started.recv_timeout(STALL).unwrap();
    let err = run_blocking(&mut render, &|| true, |_, _| panic!("nothing renders"), "").unwrap_err().to_string();
    assert_eq!(err, "Export cancelled");
    drop(render);
    release.send(()).unwrap();
    // The first job runs after the released creation has ended, and so after it queued its late
    // instance's destroy; the second runs after that destroy.
    host.submit(|_| ()).wait(STALL).unwrap();
    host.submit(|_| ()).wait(STALL).unwrap();
    assert_eq!(*log.created.lock().unwrap(), vec![main]);
    assert_eq!(*log.dropped.lock().unwrap(), vec![main], "the late instance is destroyed on the host thread");
    assert!(log.processed.lock().unwrap().is_empty());
    assert!(host.shutdown(STALL));
}

/// The inline host (macOS's): a render on a worker thread queues its creation, service and drop to
/// the plug-in main thread, wakes it through the wake hook, and that thread runs them; never the
/// worker. The test's main thread runs its queue only when woken (no polling), so the render
/// completes only through the wake. Base failure: no wake hook exists (does not compile);
/// negative control: `after_send` not calling the wake: nothing wakes the main thread, its wait
/// gives up after the stall guard, the creation is never made and the worker's render stops
/// (`run(..).unwrap()` panics, `worker.join()` fails), and `woken > 0` fails.
#[test]
fn an_inline_host_runs_a_workers_render_jobs_on_its_main_thread_through_the_wake_hook() {
    let host = Host::new(Config { inline: true, hooks: Hooks::default(), ..Config::default() });
    let (wake_tx, wake_rx) = mpsc::channel::<()>();
    let stop_wake = wake_tx.clone();
    let (main_tx, main_rx) = mpsc::channel::<ThreadId>();
    let stop = Arc::new(AtomicBool::new(false));
    let ui = {
        let (host, stop) = (host.clone(), Arc::clone(&stop));
        std::thread::spawn(move || {
            assert!(host.adopt_main_thread());
            main_tx.send(std::thread::current().id()).unwrap();
            // Only a wake runs the queue; a stall guard ends the wait when nothing wakes it.
            while !stop.load(Ordering::Acquire) {
                if wake_rx.recv_timeout(STALL).is_err() {
                    return;
                }
                host.run_main_thread_jobs();
            }
        })
    };
    let main = main_rx.recv_timeout(STALL).unwrap();
    let woken = Arc::new(AtomicUsize::new(0));
    let w = Arc::clone(&woken);
    host.set_main_thread_wake(Arc::new(move || {
        w.fetch_add(1, Ordering::AcqRel);
        let _ = wake_tx.send(());
    }));
    let log = Arc::new(Log::default());
    log.ask_at.store(run_in_blocks() + 1, Ordering::Release);
    let s = session(48_000);
    let worker = {
        let (host, log) = (host.clone(), Arc::clone(&log));
        std::thread::spawn(move || {
            let mut render = start(&host, &log, &s, Range::new(0, 4096));
            let out = run(&mut render).unwrap();
            drop(render);
            (out.len(), std::thread::current().id())
        })
    };
    let (len, worker_thread) = worker.join().unwrap();
    assert_eq!(len, 4096);
    assert!(woken.load(Ordering::Acquire) > 0, "the worker woke the main thread");
    assert_eq!(*log.created.lock().unwrap(), vec![main]);
    assert_eq!(log.serviced.lock().unwrap().iter().map(|x| x.0).collect::<Vec<_>>(), vec![main]);
    assert!(log.processed.lock().unwrap().iter().all(|t| *t == worker_thread));
    // timing: stall-bound the UI thread under test drains the drop the worker queued; STALL guard
    let deadline = std::time::Instant::now() + STALL;
    while log.dropped.lock().unwrap().is_empty() {
        assert!(std::time::Instant::now() < deadline, "the drop never ran");
        std::thread::yield_now();
    }
    assert_eq!(*log.dropped.lock().unwrap(), vec![main]);
    stop.store(true, Ordering::Release);
    let _ = stop_wake.send(());
    ui.join().unwrap();
}

/// Live playback untouched while a render runs: a live (not offline) instance of the same plug-in
/// on the same host keeps processing on its own thread with its own output, its requests are left
/// to the live servicing (no offline service ever runs for it), and the render's service touches
/// only the render's instance.
#[test]
fn a_live_instance_is_left_alone_while_a_render_services_its_own() {
    let host = host(Config::default());
    let live_log = Arc::new(Log::default());
    let l = Arc::clone(&live_log);
    let mut live = host.submit(move |ctx| ctx.adopt(fake(&l, 1).plugin)).wait(STALL).unwrap();
    live_log.pending.store(true, Ordering::Release); // a live request the render must not answer
    let log = Arc::new(Log::default());
    log.ask_at.store(run_in_blocks() + 1, Ordering::Release);
    let mut render = start(&host, &log, &session(48_000), Range::new(0, 8192));
    let mut rendered = 0;
    // The same plug-in made here and never hosted: what the live instance must keep playing.
    let mut alone = fake(&Arc::new(Log::default()), 1).plugin;
    loop {
        // One live block per render step, on this thread, interleaved with the render.
        let (mut io, mut want) = (vec![vec![DC; 256]], vec![vec![DC; 256]]);
        live.process(&mut io, 256);
        alone.process(&mut want, 256);
        assert_eq!(io, want, "live output unchanged");
        match render.next_step().unwrap() {
            Next::Block(_, n) => rendered += n,
            Next::RunIn => {}
            Next::Waiting => render.settle(WAIT),
            Next::Done => break,
        }
    }
    assert_eq!(rendered, 8192);
    assert_eq!(log.serviced.lock().unwrap().len(), 1);
    assert!(live_log.serviced.lock().unwrap().is_empty(), "no offline service for a live instance");
    assert!(live_log.pending.load(Ordering::Acquire), "its request is the live servicing's");
    drop((render, live));
    assert!(host.shutdown(STALL));
}

/// E.4, first class: a hosted insert that reports processing errors during the render (ADR 0064
/// 7.4: CLAP_PROCESS_ERROR, counted by `Plugin::process_errors`, forwarded by the host's wrapper)
/// gets a "reported a processing error" entry; the render completes. The plan's slots are read after
/// the last block, and an offline render never calls `MixEngine::reset`, so nothing clears them.
/// Negative control: `failed_hosted_slots` returning an empty list.
#[test]
fn a_processing_error_during_the_render_is_reported() {
    let host = host(Config::default());
    let log = Arc::new(Log::default());
    log.error_from.store(run_in_blocks() + 2, Ordering::Release);
    let s = session(48_000);
    let mut render = start(&host, &log, &s, Range::new(0, 8192));
    assert_eq!(run(&mut render).unwrap().len(), 8192);
    let issues = render.issues();
    assert_eq!(issues.iter().map(|x| (x.slot, x.issue)).collect::<Vec<_>>(), vec![(0, Issue::ProcessingError)]);
    assert!(issue_entry(&s, &issues[0]).ends_with("reported a processing error; those blocks are silent."));
    drop(render);
    assert!(host.shutdown(STALL));
}

/// A hosted insert that puts out NaN during the render is taken out as in playback: the track is
/// silent from the failing block to the end of the render, never the insert's input, and the
/// render's report names the plug-in, its track and slot and where it happened. An offline render
/// never calls `MixEngine::reset`, so nothing puts the insert back. It is reported once, as taken
/// out, not as a processing error.
/// Negative control: `RangeRender::taken_out` returning an empty list.
#[test]
fn a_plugin_taken_out_during_the_render_is_reported_with_its_track_and_time() {
    let host = host(Config::default());
    let log = Arc::new(Log::default());
    // The third block of the range: samples 2048 to 3071.
    log.nan_at.store(run_in_blocks() + 3, Ordering::Release);
    let s = session(48_000);
    let mut render = start(&host, &log, &s, Range::new(0, 8192));
    let out = run(&mut render).unwrap();
    assert_eq!(out.len(), 8192);
    assert!(out[1024..2048].iter().all(|x| *x != 0.0 && *x == out[2047]), "the insert at work before it fails");
    assert!(out[2048..].iter().all(|x| *x == 0.0), "silent from the failing block to the end");
    let issues = render.issues();
    assert_eq!(issues.iter().map(|x| (x.slot, x.issue)).collect::<Vec<_>>(), vec![(0, Issue::TakenOut { at: 2048 + 7, input: false })]);
    assert_eq!(issue_entry(&s, &issues[0]), format!("Keys: {ID} (insert 1) put out invalid audio at 0:00.042; the track is silent from there on."));
    // An insert handed audio that was already out of range is not named as the cause; the time is
    // minutes, seconds and milliseconds.
    let fed = PluginIssue { issue: Issue::TakenOut { at: 62_345 * 48, input: true }, ..issues[0].clone() };
    assert_eq!(
        issue_entry(&s, &fed),
        format!("Keys: {ID} (insert 1) was fed invalid or far too loud audio at 1:02.345; the track is silent from there on.")
    );
    drop(render);
    assert!(host.shutdown(STALL));
}

/// The same for a built-in insert, which no hosted instance stands for: a Gain that lifts a clip at
/// the float limit overflows, is taken out and is named from the session.
/// Negative control: the report listing hosted plug-ins only.
#[test]
fn a_builtin_taken_out_during_the_render_is_named_from_the_session() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Keys"));
    s.pool.insert(
        SourceId(900),
        Arc::new(SourceAudio::new(transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![f32::MAX; 8192]] })),
    );
    let id = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(id, "loud", SourceId(900), 0, 0, 8192));
    let mut gain = Insert::new("gain");
    gain.params.insert("gain".into(), 6.0);
    tr.mixer.inserts[0] = Some(gain);
    let mut render = OfflineRender::start_on(None, hooks::production(), RangeRender::prepare(&s, None, Range::new(0, 4096), 1024), "Export");
    let out = run(&mut render).unwrap();
    assert!(out.iter().all(|x| *x == 0.0), "silent from the first block");
    let issues = render.issues();
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert!(matches!(issues[0], PluginIssue { slot: 0, issue: Issue::TakenOut { at: 0..1024, input: false }, .. }), "{issues:?}");
    let entry = issue_entry(&s, &issues[0]);
    assert!(
        entry.starts_with("Keys: Gain (insert 1) put out invalid audio at 0:00.0") && entry.ends_with("; the track is silent from there on."),
        "{entry}"
    );
}

/// A session without hosted plug-ins never reaches the plug-in host (`host` stays `None`).
#[test]
fn a_render_without_hosted_plugins_builds_at_once_without_a_host() {
    let mut s = session(48_000);
    s.tracks[0].mixer.inserts[0] = Some(Insert::new("gain"));
    let mut render = OfflineRender::start_on(None, hooks::production(), RangeRender::prepare(&s, None, Range::new(0, 2048), 1024), "Export");
    assert!(matches!(render.next_step(), Ok(Next::RunIn | Next::Block(..))), "built at once, never waiting");
    assert!(render.host.is_none());
}

fn scratch(name: &str) -> transit_test_support::TestDir {
    let dir = transit_test_support::TestDir::new(&format!("scratch-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// H.4 at file level: Export Audio whose service is held past its budget stops with the class-2
/// message and leaves neither its file nor its part file.
/// Negative control: `Bounce`'s `Drop` not removing the part file: the `.part` remains.
#[test]
fn a_stopped_export_leaves_no_file() {
    let host = host(Config { timeout: Duration::from_millis(100), ..Config::default() });
    let log = Arc::new(Log::default());
    log.ask_at.store(run_in_blocks() + 2, Ordering::Release);
    let (release, hold) = mpsc::channel();
    *log.hold_service.lock().unwrap() = Some(hold);
    hooks::install(host.clone(), factory(&log));
    let dir = scratch("offline-render-stop");
    let path = dir.join("Mix.wav");
    let s = Arc::new(session(48_000));
    let err = super::super::Bounce::new(s, &path, Range::new(0, 20_000), &transit_audio_io::EncodeOptions::default(), None, false, false)
        .unwrap()
        .run()
        .unwrap_err()
        .to_string();
    hooks::clear();
    release.send(()).unwrap();
    assert!(err.starts_with("Export stopped: "), "{err}");
    assert!(!path.exists());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "no part file");
    returned(&host);
    assert!(host.shutdown(STALL));
}

/// ADR 0018 D.4: Export Stems keeps the stems it finished when a later one stops, and its message
/// names them and the ones not written. The hosted insert of the second track runs in every stem's
/// render (a track soloed out still processes its inserts), so its restart request is armed only
/// once the first stem is written: the job is stepped a block at a time until then.
/// Negative control: removing the files written so far on error: the first stem is gone.
#[test]
fn export_stems_keeps_the_finished_stems_when_a_later_one_stops() {
    let host = host(Config { timeout: Duration::from_millis(100), ..Config::default() });
    let mut e = crate::Engine::default();
    *e.session_mut() = session(48_000);
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Pads"));
    // The second track's hosted insert gets a service that never answers, once armed.
    e.session_mut().track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.stuck"));
    let (keys, stuck) = (Arc::new(Log::default()), Arc::new(Log::default()));
    let (release, hold) = mpsc::channel();
    *stuck.hold_service.lock().unwrap() = Some(hold);
    let (k, st) = (Arc::clone(&keys), Arc::clone(&stuck));
    hooks::install(host.clone(), Arc::new(move |spec: &InstanceSpec, _, _| Some(fake(if spec.id == ID { &k } else { &st }, spec.ch))));
    let dir = scratch("offline-render-stems");
    let opts = transit_audio_io::EncodeOptions::default();
    let mut job = super::super::StemsJob::new(&e, &dir.to_string_lossy(), Range::new(0, 8192), &opts, false).unwrap();
    let mut steps = 0;
    while job.written().is_empty() {
        steps += 1;
        assert!(steps < 1_000_000, "the first stem never finished");
        assert!(job.step(|| false).unwrap().is_none(), "two stems");
        job.settle(WAIT);
    }
    // The next block the stuck insert processes asks for a restart, whose service never answers.
    stuck.ask_at.store(stuck.blocks.load(Ordering::Acquire) + 1, Ordering::Release);
    let err = job.run().unwrap_err().to_string();
    hooks::clear();
    release.send(()).unwrap();
    let keys_file = dir.join(format!("{} - Keys.wav", super::super::sanitize_name(&e.session().name)));
    assert!(keys_file.exists(), "the finished stem stays: {err}");
    assert!(err.contains("did not finish restarting"), "{err}");
    assert!(err.contains("completed files: ") && err.contains("not written: ") && err.contains("Pads"), "{err}");
    returned(&host);
    assert!(host.shutdown(STALL));
}

// ---- Print jobs (G.2: the stepped forms of freeze, flatten and the track and clip bounces) ----

use crate::io::PrintJob;
use serde_json::{Value, json};

/// An engine on `session`, with its one track's id.
fn engine_with_fake() -> (crate::Engine, transit_model::TrackId) {
    let mut e = crate::Engine::default();
    *e.session_mut() = session(48_000);
    let t = e.session().tracks[0].id;
    (e, t)
}

/// H.6 (engine side): a freeze job started from the UI thread returns from every step while the
/// plug-in main thread is held in its creation, and leaves the document untouched; once the
/// creation returns it renders a slice per step and applies the freeze as one undo step. Frames are
/// counted, never timed.
/// Base failure: `PrintJob` does not exist; on the base `track.freeze` creates and renders inside
/// the command (it blocks for the whole creation). Negative control: `print_track` ignoring the job
/// (`from_job` returning `None`): the first step blocks on the held creation, so the handshake
/// below never sees a step return (stall guard).
#[test]
fn a_freeze_job_never_blocks_a_frame_and_applies_one_undo_step() {
    let host = host(Config::default());
    let (release, hold) = mpsc::channel::<()>();
    let (started_tx, started) = mpsc::channel::<()>();
    let hold = Mutex::new(Some((hold, started_tx)));
    let log = Arc::new(Log::default());
    let made = Arc::clone(&log);
    hooks::install(
        host.clone(),
        Arc::new(move |spec: &InstanceSpec, _, _| {
            if let Some((h, started)) = hold.lock().unwrap().take() {
                started.send(()).unwrap();
                let _ = h.recv_timeout(STALL);
            }
            Some(fake(&made, spec.ch))
        }),
    );
    let (mut e, t) = engine_with_fake();
    let before = e.session_arc();
    let mut job = PrintJob::new(&e, "track.freeze", json!({"tracks": [t.0]}));
    // One step (a frame): the command ran, asked for the print, was rolled back, and the creation
    // job is on the host thread.
    assert!(job.step(&mut e, || false).unwrap().is_none());
    started.recv_timeout(STALL).unwrap();
    for _ in 0..5 {
        assert!(job.step(&mut e, || false).unwrap().is_none(), "a frame returns while the creation is held");
        assert!(Arc::ptr_eq(&before, &e.session_arc()), "the document is untouched while it renders");
        assert!(job.waiting_for().is_some_and(|w| w.starts_with("Waiting for ")));
    }
    release.send(()).unwrap();
    let mut frames = 0;
    let result = loop {
        frames += 1;
        assert!(frames < 100_000, "the job never finished");
        if let Some(v) = job.step(&mut e, || false).unwrap() {
            break v;
        }
        job.settle(WAIT);
    };
    hooks::clear();
    assert!(frames > 1, "rendered over several frames");
    assert!(e.session().track(t).unwrap().freeze.is_some(), "{result}");
    e.execute("edit.undo", &json!({})).unwrap();
    assert!(e.session().track(t).unwrap().freeze.is_none(), "one undo step undoes the freeze");
    assert!(host.shutdown(STALL));
}

/// H.7 between slices (engine side): dropping a print job after it rendered some of its print
/// leaves the document unchanged, and its instance is destroyed on the host thread.
/// Negative control: `PrintJob::step` applying each finished print's edit at once (no replay): the
/// track is frozen before the job is dropped.
#[test]
fn cancel_between_slices_leaves_the_document_and_destroys_on_the_host_thread() {
    let host = host(Config::default());
    let main = host_thread(&host);
    let log = Arc::new(Log::default());
    hooks::install(host.clone(), factory(&log));
    let (mut e, t) = engine_with_fake();
    let before = e.session_arc();
    let mut job = PrintJob::new(&e, "track.freeze", json!({"tracks": [t.0]}));
    let mut frames = 0;
    while job.progress().0 <= 0.0 {
        frames += 1;
        assert!(frames < 100_000, "nothing rendered");
        assert!(job.step(&mut e, || false).unwrap().is_none());
        job.settle(WAIT);
    }
    drop(job);
    hooks::clear();
    assert!(Arc::ptr_eq(&before, &e.session_arc()), "Cancel leaves the document as it was");
    host.submit(|_| ()).wait(STALL).unwrap();
    assert_eq!(*log.dropped.lock().unwrap(), vec![main]);
    assert!(host.shutdown(STALL));
}

/// The stepped form prints exactly what the command form prints (compared in process, not by
/// hash): `track.bounce` through a job and through the command give the same new clip audio.
#[test]
fn a_bounce_job_prints_what_the_command_prints() {
    let host = host(Config::default());
    let log = Arc::new(Log::default());
    hooks::install(host.clone(), factory(&log));
    let (mut by_command, t) = engine_with_fake();
    let (mut by_job, _) = engine_with_fake();
    let p = json!({"tracks": [t.0], "destination": "new", "source": "leave"});
    let a = by_command.execute("track.bounce", &p).unwrap();
    let b = PrintJob::new(&by_job, "track.bounce", p.clone()).run(&mut by_job, &|| false).unwrap();
    hooks::clear();
    let audio = |e: &crate::Engine, v: &Value| {
        let id = transit_model::TrackId(v["tracks"][0].as_u64().unwrap());
        let s = e.session();
        let clip = &s.track(id).unwrap().clips()[0];
        s.pool.get(clip.source().unwrap()).unwrap().buffer.channels.clone()
    };
    assert_eq!(audio(&by_command, &a), audio(&by_job, &b));
    assert!(host.shutdown(STALL));
}

/// H.15 (engine side): a render queued behind two sections on the plug-in host thread that each
/// stay within their budget waits without failing, shows the running section's plug-in and call,
/// and ends at once on Cancel with no file.
/// Negative control: `creation_thread_answers` returning false while the thread is busy (treating a
/// busy thread as one that does not answer): the render stops instead of waiting.
#[test]
fn a_render_queued_behind_two_sections_waits_shows_them_and_cancels_with_no_file() {
    let host = host(Config::default());
    let (mut releases, mut holds) = (Vec::new(), Vec::new());
    for i in 0..2 {
        let (release, hold) = mpsc::channel::<()>();
        let (started_tx, started) = mpsc::channel::<()>();
        releases.push(release);
        holds.push(host.submit(move |ctx| {
            ctx.name_job(&format!("clap:test.holder-{i}"));
            // Only the first holder's start is awaited; the second's receiver is gone by then.
            let _ = started_tx.send(());
            let _ = hold.recv_timeout(STALL);
        }));
        if i == 0 {
            started.recv_timeout(STALL).unwrap();
        }
    }
    let log = Arc::new(Log::default());
    hooks::install(host.clone(), factory(&log));
    let dir = scratch("offline-render-queue");
    let path = dir.join("Mix.wav");
    let mut bounce = super::super::Bounce::new(
        Arc::new(session(48_000)),
        &path,
        Range::new(0, 4096),
        &transit_audio_io::EncodeOptions::default(),
        None,
        false,
        false,
    )
    .unwrap();
    hooks::clear();
    for _ in 0..5 {
        assert!(bounce.step(|| false).unwrap().is_none(), "it waits, it does not fail");
        let waiting = bounce.waiting_for().unwrap();
        assert!(waiting.contains("clap:test.holder-0") && waiting.contains(transit_plugin_host::call::CREATING), "{waiting}");
    }
    drop(bounce); // Cancel
    assert!(!path.exists());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "no part file");
    for r in releases {
        r.send(()).unwrap();
    }
    for h in holds {
        h.wait(STALL).unwrap();
    }
    assert!(host.shutdown(STALL));
}

/// H.1 (engine part, every command of B.3's table): with the fake hosted insert on the track, each
/// offline render command makes its instance on the plug-in host thread, processes it on the
/// command's thread, and destroys it on the host thread. (The studio's stepped forms run the same
/// renders; the UI tests cover their thread. `file.bounce_paths` needs a machine I/O table with
/// output paths, which a default engine has not; it renders through the same `OfflineRender` as
/// `file.bounce_mix`.)
/// Base failure: every command created and destroyed its instance on the calling thread
/// (`create_instance_for` inside `RangeRender::build`). Negative control: `OfflineRender::start`
/// creating the instances inline on the calling thread (the factory called directly).
#[test]
fn every_offline_render_command_makes_and_destroys_its_plugins_on_the_host_thread() {
    let host = host(Config::default());
    let main = host_thread(&host);
    let me = std::thread::current().id();
    let dir = scratch("offline-render-every-command");
    let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
    let commands: Vec<(&str, Value)> = vec![
        ("file.bounce_mix", json!({"path": path("mix.wav"), "start": 0, "end": 4800})),
        ("file.bounce_stems", json!({"dir": path("stems"), "start": 0, "end": 4800})),
        ("file.bounce_consolidated", json!({"dir": path("consolidated")})),
        ("file.export_dawproject", json!({"path": path("song.dawproject")})),
        ("track.freeze", json!({"tracks": []})),
        ("track.flatten", json!({"tracks": []})),
        ("track.bounce", json!({"tracks": [], "destination": "new", "source": "leave"})),
        ("track.commit", json!({"tracks": []})),
        ("clip.bounce", json!({"clips": [], "destination": "new", "source": "leave"})),
    ];
    for (id, mut p) in commands {
        let log = Arc::new(Log::default());
        hooks::install(host.clone(), factory(&log));
        let (mut e, t) = engine_with_fake();
        if p.get("tracks").is_some() {
            p["tracks"] = json!([t.0]);
        }
        if p.get("clips").is_some() {
            p["clips"] = json!([e.session().track(t).unwrap().clips()[0].id.0]);
        }
        e.execute(id, &p).unwrap_or_else(|err| panic!("{id}: {err}"));
        hooks::clear();
        host.submit(|_| ()).wait(STALL).unwrap(); // every destroy job queued before this one ran
        let created = log.created.lock().unwrap().clone();
        assert!(!created.is_empty() && created.iter().all(|t| *t == main), "{id}: made on the host thread");
        assert!(log.processed.lock().unwrap().iter().all(|t| *t == me), "{id}: processed on the command's thread");
        assert_eq!(log.dropped.lock().unwrap().len(), created.len(), "{id}: every instance destroyed");
        assert!(log.dropped.lock().unwrap().iter().all(|t| *t == main), "{id}: destroyed on the host thread");
    }
    assert!(host.shutdown(STALL));
}

/// E.4's first class in every render command's reply: a hosted insert that refused its stored
/// state is named once in `plugin_issues` (for DAWproject, in its notes), through the command form
/// and, for the prints, through the stepped job the studio runs; the studio's status lines read
/// these replies. Base failure: `file.bounce_paths`, `file.bounce_consolidated` and the five print
/// commands' replies carry no `plugin_issues` (the prints only through `PrintJob`). Negative
/// controls, one each: `with_entries` returning the reply unchanged (every command but the mix,
/// stems and DAWproject fails); `add_entries` pushing duplicates (a print run twice by its job
/// names the plug-in twice).
#[test]
fn every_render_commands_reply_names_a_plugin_that_refused_its_state() {
    const SAID: &str = "Keys: clap:test.offline-render (insert 1) did not accept its stored state";
    let host = host(Config::default());
    let dir = scratch("offline-render-every-reply");
    let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
    let commands: Vec<(&str, Value)> = vec![
        ("file.bounce_mix", json!({"path": path("mix.wav"), "start": 0, "end": 4800})),
        ("file.bounce_stems", json!({"dir": path("stems"), "start": 0, "end": 4800})),
        ("file.bounce_paths", json!({"dir": path("paths"), "paths": ["main"], "start": 0, "end": 4800})),
        ("file.bounce_consolidated", json!({"dir": path("consolidated")})),
        ("file.export_dawproject", json!({"path": path("song.dawproject")})),
        ("track.freeze", json!({"tracks": []})),
        ("track.flatten", json!({"tracks": []})),
        ("track.bounce", json!({"tracks": [], "destination": "new", "source": "leave"})),
        ("track.commit", json!({"tracks": []})),
        ("clip.bounce", json!({"clips": [], "destination": "new", "source": "leave"})),
    ];
    let log = Arc::new(Log::default());
    let made = Arc::clone(&log);
    hooks::install(host.clone(), Arc::new(move |spec: &InstanceSpec, _, _| Some(NewInstance { refused_state: true, ..fake(&made, spec.ch) })));
    for (id, mut p) in commands {
        for job in [false, true] {
            if job && !crate::io::PRINT_COMMANDS.contains(&id) {
                continue;
            }
            let (mut e, t) = engine_with_fake();
            if p.get("tracks").is_some() {
                p["tracks"] = json!([t.0]);
            }
            if p.get("clips").is_some() {
                p["clips"] = json!([e.session().track(t).unwrap().clips()[0].id.0]);
            }
            let reply = if job { PrintJob::new(&e, id, p.clone()).run(&mut e, &|| false) } else { e.execute(id, &p) };
            let reply = reply.unwrap_or_else(|err| panic!("{id}: {err}"));
            let key = if id == "file.export_dawproject" { "notes" } else { "plugin_issues" };
            let said: Vec<&str> = reply[key].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|x| x.starts_with(SAID)).collect();
            assert_eq!(said.len(), 1, "{id} (job: {job}): {reply}");
        }
    }
    hooks::clear();
    assert!(host.shutdown(STALL));
}
