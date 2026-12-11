//! Issue #153: the automatic reopen for a Scale setting loses no parameter edit and takes no
//! initialization report for one. Real fixture plug-ins of both formats, hosted on a plug-in host
//! thread as the app hosts them, through the format hosts' own editor handles: an edit the plug-in
//! queued just before the reopen, and one it makes while its editor is being closed for the reopen,
//! each reach the UI exactly once with its value, through the editor handle's next idle (the path
//! that reports an edit, its echo note included, and publishes it), whether the editor opens again
//! or not. What reaches the UI is what the session takes (each changed session value an automation
//! touch); several ticks with processing are checked after the reopen. VST3: the reopened view's
//! stale reports inside its open never reach it. CLAP: the reopened GUI's report through the audio
//! side after the open is the format's compatibility policy (see `clap_case`). The instance is the
//! same running one throughout: no activation, state load or `prepare` (its lifecycle generation is
//! unchanged).
//!
//! Windows only: the reopen is asked for by an editor whose embedded window is shown, which these
//! fixtures get on Windows (a Linux test machine without an X server gets floating editors).
//!
//! The waits are completion signals with a stall bound: a job queued behind another has run on
//! the host thread, or a tick of the host thread (its editor idle) has begun. The CLAP case's
//! edit made during the close is a forced handshake: the fixture's GUI waits in its destroy until
//! this thread's blocks reported the edit.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use transit_dsp::{EditorHeader, EditorScale, JobPoll, Plugin, PluginEditor, ScaleMode, ScaleStep};
use transit_plugin_host::{Config, Hooks, Host};

/// Every wait for the host thread: the shared stall bound, a deadlock guard only (E49).
const WAIT: Duration = transit_rt::testing::stall::BOUND;
const CLAP_GAIN: &str = "clap:org.soundcraft.test.gain";

/// When the plug-in makes the edit.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum When {
    /// Queued before the Scale pick's header reaches the host thread.
    BeforeTheReopen,
    /// While its editor is being closed for the reopen.
    DuringTheClose,
}

/// Whether the plug-in's editor opens again.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Again {
    Opens,
    Fails,
}

const CASES: [(When, Again); 4] = [
    (When::BeforeTheReopen, Again::Opens),
    (When::BeforeTheReopen, Again::Fails),
    (When::DuringTheClose, Again::Opens),
    (When::DuringTheClose, Again::Fails),
];

/// Runs every case in turn (each with a new instance) and fails naming every case that failed, so
/// one failing case does not hide the others.
fn every_case(mut run: impl FnMut((When, Again))) {
    let failed: Vec<(When, Again)> =
        CASES.into_iter().filter(|&case| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(case))).is_err()).collect();
    assert!(failed.is_empty(), "failed cases: {failed:?}");
}

/// A host thread with `formats`' start and shutdown hooks and a tick that services the formats'
/// requests and then signals that a tick began (its editor idle follows).
fn host(start: Option<Arc<dyn Fn() + Send + Sync>>, shutdown: Option<Arc<dyn Fn() + Send + Sync>>) -> (Host, Receiver<()>) {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let tick: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        transit_clap_host::service_requests();
        transit_vst3_host::service_requests();
        let _ = tx.lock().unwrap().send(());
    });
    (Host::new(Config { inline: false, hooks: Hooks { start, tick: Some(tick), shutdown }, ..Config::default() }), rx)
}

/// Waits until every job sent so far has run on the host thread (one queue, in order).
fn settle(host: &Host) {
    assert!(host.submit(|_| ()).wait(WAIT).is_some(), "the host thread ran the queue");
}

/// Waits until a whole tick of the host thread, its editor idle included, ran after this call:
/// the ticks signalled before it are dropped, and the second new signal comes from a tick that
/// began after the first new one, whose idle had then finished.
fn idled(ticks: &Receiver<()>) {
    while ticks.try_recv().is_ok() {}
    for _ in 0..2 {
        // timing: stall-bound the host thread's tick (every 15 ms) runs the editor idle that reports the edits; 10 s only ends a broken test
        ticks.recv_timeout(WAIT).expect("the host thread ticks");
    }
}

/// The Scale pick that only a new window can show: Stretched by Windows, from Automatic.
fn stretch_picked() -> EditorHeader {
    EditorHeader {
        title: "picked".into(),
        scale: EditorScale { step: ScaleStep::Auto, mode: Some(ScaleMode::WindowsStretch) },
        ..EditorHeader::default()
    }
}

/// One block of 1.0 in both channels, as the audio side runs it.
fn block(p: &mut Box<dyn Plugin>) -> Vec<Vec<f32>> {
    let mut io = vec![vec![1.0f32; 64]; 2];
    p.process(&mut io, 64);
    io
}

/// Makes an instance on the host thread, as the Player does (adopted there), after `setup`.
fn make(
    host: &Host,
    id: &'static str,
    create: fn(&str) -> Option<Box<dyn Plugin>>,
    setup: impl FnOnce(&mut Box<dyn Plugin>) + Send + 'static,
) -> Box<dyn Plugin> {
    host.submit(move |ctx| {
        let mut p = create(id).expect("the fixture plug-in");
        p.prepare(48_000.0, 64, 2);
        setup(&mut p);
        ctx.adopt(p)
    })
    .wait(WAIT)
    .expect("made on the host thread")
}

/// Holds the host thread until the returned sender is dropped, so the jobs sent meanwhile run in
/// one go after it, with no tick between them. Returns once the hold job has started: no tick
/// runs from then until the release.
fn hold(host: &Host) -> (mpsc::Sender<()>, transit_plugin_host::Pending<()>) {
    let (release, held) = mpsc::channel::<()>();
    let (started, has_started) = mpsc::channel::<()>();
    let hold = host.submit(move |_| {
        let _ = started.send(());
        let _ = held.recv();
    });
    // timing: stall-bound the host thread starts the hold job once the jobs and the tick before it ran; 10 s only ends a broken test
    has_started.recv_timeout(transit_rt::testing::stall::bound()).expect("the host thread runs the hold");
    (release, hold)
}

/// What the UI gets from the editor (the edits it writes into the session, each changed session
/// value an automation touch) over `rounds` successive observation intervals, each spanning
/// completed host ticks, one list per interval; `before_each` runs before each interval's wait (a
/// block of processing, or nothing).
fn reported_over(
    editor: &mut Box<dyn PluginEditor>,
    ticks: &Receiver<()>,
    rounds: usize,
    mut before_each: impl FnMut(usize),
) -> Vec<Vec<(String, f32)>> {
    (0..rounds)
        .map(|k| {
            before_each(k);
            idled(ticks);
            editor.idle()
        })
        .collect()
}

/// The editor after the reopen: open again with no error, or closed with the failed reopen's
/// error for the status line.
fn check_outcome(editor: &mut Box<dyn PluginEditor>, again: Again, case: (When, Again)) {
    match again {
        Again::Opens => {
            assert!(editor.is_open(), "{case:?}: open again");
            assert_eq!(editor.take_error(), None, "{case:?}");
        }
        Again::Fails => {
            assert!(!editor.is_open(), "{case:?}: closed");
            let error = editor.take_error().unwrap_or_default();
            assert!(error.starts_with("it did not open again after the Scale change"), "{case:?}: {error}");
        }
    }
}

// ---- CLAP -----------------------------------------------------------------------------------

/// Builds a fixture crate of a host crate (a cdylib outside the workspace) into the test target.
fn build(host_crate: &str, target_dir: &str) -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../{host_crate}/tests/fixture/Cargo.toml"));
    let target = tmp().join(target_dir);
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let st = Command::new(cargo)
        .args(["build", "--quiet", "--manifest-path"])
        .arg(&manifest)
        .arg("--target-dir")
        .arg(&target)
        .env_remove("RUSTFLAGS")
        .status()
        .expect("run cargo");
    assert!(st.success(), "building the {host_crate} fixture failed");
    target.join("debug")
}

fn tmp() -> PathBuf {
    PathBuf::from(option_env!("CARGO_TARGET_TMPDIR").unwrap_or(concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp")))
}

fn install_dir(name: &str) -> PathBuf {
    let dir = tmp().join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn clap_fixture() {
    transit_clap_host::set_scan_extra_dirs_only(true);
    let built = build("clap-host", "clap-fixture-target");
    let dir = install_dir("plugin-host-reopen-clap");
    std::fs::create_dir_all(dir.join("vendor")).unwrap();
    std::fs::copy(built.join("clap_fixture.dll"), dir.join("vendor/Fixture.clap")).unwrap();
    assert_eq!(transit_clap_host::add_search_dir(&dir), 2);
}

/// The CLAP gain fixture's GUI edits are output events of a block: `edit` is in the host's queue.
fn clap_queued(edit: f64) -> bool {
    transit_clap_host::queued_edits().contains(&(7, edit))
}

/// The gain a reopened CLAP GUI's `show` edits to (`CMD:show-edit`), told apart from every other.
const CLAP_SHOWN: f64 = 0.125;

/// One CLAP case. The fixture's GUI "edits" the gain when shown, reported by the next block;
/// `CMD:edit:<gain>` queues such an edit, `CMD:gui-destroy-edit:<gain>` makes one in the GUI's
/// destroy, and `create_false` makes its next GUI fail to be made.
///
/// After the reopen, processing and ticks go on. The genuine edit reaches the UI once, at the
/// first tick. The reopened GUI's show edit is the asynchronous report of the CLAP compatibility
/// policy (`ClapEditor::open_again`): the audio side reports it at the first block after the open
/// returned, the plug-in runs with it (the output follows it), and it reaches the UI as an edit,
/// once, at the next tick, as after the user's open. Nothing else arrives.
fn clap_case(host: &Host, ticks: &Receiver<()>, case: (When, Again)) {
    let (when, again) = case;
    let mut plugin = make(host, CLAP_GAIN, transit_clap_host::create, |p| assert!(p.load_state(b"CMD:gui-embedded")));
    let mut editor = plugin.editor().unwrap();
    editor.open().unwrap();
    settle(host);
    assert!(editor.is_open(), "{case:?}: the user's open");
    // The edit the GUI made when shown is reported as usual (the path works before the reopen).
    block(&mut plugin);
    idled(ticks);
    assert_eq!(editor.idle(), [("7".to_string(), 0.25)], "{case:?}: the GUI's own edit");
    assert!(plugin.load_state(format!("CMD:show-edit:{CLAP_SHOWN}").as_bytes()));
    let edit = match when {
        When::BeforeTheReopen => {
            assert!(plugin.load_state(b"CMD:edit:0.375"));
            0.375
        }
        When::DuringTheClose => {
            assert!(plugin.load_state(b"CMD:gui-destroy-edit:0.625"));
            0.625
        }
    };
    if again == Again::Fails {
        assert!(plugin.load_state(b"CMD:create_false"));
    }
    let life = plugin.lifecycle();
    let (release, held) = hold(host);
    if when == When::BeforeTheReopen {
        // The host thread is in the hold: no tick drains this before the reopen.
        block(&mut plugin);
        assert!(clap_queued(edit), "{case:?}: queued before the reopen");
    }
    editor.set_header(&stretch_picked());
    drop(release);
    if when == When::DuringTheClose {
        // The fixture's handshake (`destroy_edit`): blocks skip, touching only atomics, until the
        // destroy released the plug-in's state and waits; the next block reports the edit; the
        // one after it acknowledges that the host queued it, and the destroy returns. No block
        // runs from then until the reopen has finished.
        let deadline = Instant::now() + WAIT;
        // timing: stall-bound the host thread's reopen waits in the GUI's destroy until these blocks reported the edit; 10 s only ends a broken test
        while !clap_queued(edit) {
            if Instant::now() >= deadline {
                // The host thread may still hold the plug-in's state in its GUI call: end the
                // process (as the fixture's destroy does) instead of unwinding into its teardown.
                eprintln!("{case:?}: the edit made in the destroy was never queued");
                std::process::abort();
            }
            block(&mut plugin);
        }
        block(&mut plugin);
    }
    assert!(held.wait(WAIT).is_some());
    settle(host);
    check_outcome(&mut editor, again, case);
    let mut out = Vec::new();
    let reported = reported_over(&mut editor, ticks, 5, |k| {
        if k >= 2 {
            out.push(block(&mut plugin)[0][10]);
        }
    });
    let one = |v: f64| vec![("7".to_string(), v as f32)];
    let shown = if again == Again::Opens { one(CLAP_SHOWN) } else { Vec::new() };
    assert_eq!(reported, [one(edit), Vec::new(), shown, Vec::new(), Vec::new()], "{case:?}: what the UI got, tick by tick");
    assert_eq!(plugin.lifecycle(), life, "{case:?}: no activation, state load or prepare");
    // The same instance: out = in × the gain its edits set (a new one would play 1.0, or 0.25 once
    // its GUI showed).
    let gain = if again == Again::Opens { CLAP_SHOWN } else { edit } as f32;
    assert!(out.iter().all(|o| (o - gain).abs() < 1e-6), "{case:?}: the same instance, at gain {gain}: {out:?}");
    editor.close();
    drop((editor, plugin));
    settle(host);
}

/// CLAP: the gain fixture through `ClapEditor` on the host thread, every case in turn.
#[test]
fn a_clap_editors_reopen_keeps_the_edits_it_had_queued_or_got_while_closing() {
    clap_fixture();
    // CLAP only: no VST3 module is loaded on this thread.
    let (host, ticks) = host(None, None);
    every_case(|case| clap_case(&host, &ticks, case));
    assert!(host.shutdown(transit_rt::testing::stall::bound()), "the host thread ends");
}

// ---- VST3 -----------------------------------------------------------------------------------

fn vst3_fixture() -> String {
    transit_vst3_host::set_scan_extra_dirs_only(true);
    let built = build("vst3-host", "vst3-fixture-target");
    let dir = install_dir("plugin-host-reopen-vst3");
    let bin = dir.join("vendor/Fixture.vst3/Contents/x86_64-win");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::copy(built.join("vst3_fixture.dll"), bin.join("Fixture.vst3")).unwrap();
    assert_eq!(transit_vst3_host::add_search_dir(&dir), 3);
    transit_vst3_host::scan_paths(&[dir]).into_iter().find(|d| d.name == "Fixture Gain").unwrap().id
}

/// The Gain fixture's state: component gain 0.75 (normalized); controller Freq 0.5, no preset,
/// no timer, then the pick armed for the next `getState` (`arm`: 1 is preset 0 announced by
/// `performEdit`, 0 none), the Gain its view's next `removed` edits to (normalized; -1 none),
/// whether the reopened view's `attached` fails after its reports (1) or not (0), and the Gain
/// and Freq that `attached` reports through `performEdit` ([`VST3_STALE`]).
fn vst3_state(arm: f64, removed_edit: f64, attach_fails: bool) -> Vec<u8> {
    let (gain, freq) = VST3_STALE;
    let ctrl: Vec<u8> =
        [0.5f64, -1.0, -1.0, arm, removed_edit, if attach_fails { 1.0 } else { 0.0 }, gain, freq].iter().flat_map(|v| v.to_le_bytes()).collect();
    transit_vst3_host::preset::join_state(&0.75f64.to_le_bytes(), &ctrl).unwrap()
}

/// What the reopened view reports as it is made (normalized Gain, Freq): stale values, unlike
/// every genuine edit of these cases. Plain, they are Gain 1.6 and Freq 20 × 1000^0.7.
const VST3_STALE: (f64, f64) = (0.8, 0.7);

/// Freq's plain value for a normalized one (the fixture's curve, 20 Hz to 20 kHz).
fn vst3_freq(n: f64) -> f32 {
    (20.0 * 1000f64.powf(n)) as f32
}

/// One VST3 case. Before the reopen: preset 0 picked in the plug-in at the controller's
/// `getState` (a state save queued just before the header), announced by `performEdit` for Gain
/// (0.3), Mode (0.45) and Freq (0.3). During the close: the view's `removed` edits Gain to 0.25.
/// Either way the reopened view's `attached` then reports a stale Gain and Freq
/// ([`VST3_STALE`]); in the failing cases `attached` fails after that report. Freq has a genuine
/// edit queued before the reopen, not during the close: a report for a parameter with no pending
/// edit. The stale reports are initialization reports, dropped: across several ticks with
/// processing, the UI gets each genuine edit once, with its value, and never a stale one.
fn vst3_case(host: &Host, ticks: &Receiver<()>, id: &'static str, case: (When, Again)) {
    let (when, again) = case;
    let state = match when {
        When::BeforeTheReopen => vst3_state(1.0, -1.0, again == Again::Fails),
        When::DuringTheClose => vst3_state(0.0, 0.25, again == Again::Fails),
    };
    let mut plugin = make(host, id, transit_vst3_host::create, move |p| assert!(p.load_state(&state)));
    let mut editor = plugin.editor().unwrap();
    editor.open().unwrap();
    settle(host);
    assert!(editor.is_open(), "{case:?}: the user's open");
    // What setting the instance up reported is reported by now.
    idled(ticks);
    let _ = editor.idle();
    let life = plugin.lifecycle();
    let out = block(&mut plugin)[0][10];
    let mut reader = plugin.state_reader().unwrap();
    let (release, held) = hold(host);
    let mut save = (when == When::BeforeTheReopen).then(|| reader.begin_save());
    editor.set_header(&stretch_picked());
    drop(release);
    assert!(held.wait(WAIT).is_some());
    settle(host);
    if let Some(save) = &mut save {
        assert!(matches!(save.poll(), JobPoll::Ready(Some(_))), "{case:?}: the save before the reopen ran");
    }
    check_outcome(&mut editor, again, case);
    let mut outs = Vec::new();
    let mut reported = reported_over(&mut editor, ticks, 4, |k| {
        if k >= 1 {
            outs.push(block(&mut plugin)[0][10]);
        }
    });
    let first = {
        let mut edits = std::mem::take(&mut reported[0]);
        edits.sort_by(|a, b| a.0.cmp(&b.0));
        edits
    };
    let expected: Vec<(&str, f32)> = match when {
        // Freq 0.3, Mode 0.45 (step 1 of 0..2), Gain 0.3 (0.6 plain).
        When::BeforeTheReopen => vec![("12", vst3_freq(0.3)), ("3", 1.0), ("7", 0.6)],
        // Gain 0.25 (0.5 plain).
        When::DuringTheClose => vec![("7", 0.5)],
    };
    let ids: Vec<&str> = first.iter().map(|(i, _)| i.as_str()).collect();
    let wanted: Vec<&str> = expected.iter().map(|(i, _)| *i).collect();
    assert_eq!(ids, wanted, "{case:?}: the genuine edits at the first tick, once each: {first:?}");
    for ((i, v), (_, w)) in first.iter().zip(&expected) {
        assert!((v - w).abs() <= w.abs() * 1e-4, "{case:?}: {i} is {v}, not its genuine {w}: {first:?}");
    }
    assert!(reported[1..].iter().all(Vec::is_empty), "{case:?}: nothing more, no stale report: {reported:?}");
    assert_eq!(plugin.lifecycle(), life, "{case:?}: no activation, state load or prepare");
    assert!(outs.iter().all(|&o| o == out), "{case:?}: the same instance, processing as before: {outs:?} vs {out}");
    editor.close();
    drop((reader, editor, plugin));
    settle(host);
}

/// VST3: the Gain fixture through `Vst3Editor` on the host thread, every case in turn (one host
/// thread: the module's entry and exit run on it).
#[test]
fn a_vst3_editors_reopen_keeps_the_edits_it_had_queued_or_got_while_closing() {
    let id: &'static str = Box::leak(vst3_fixture().into_boxed_str());
    let formats = Hooks::formats();
    let (host, ticks) = host(formats.start, formats.shutdown);
    every_case(|case| vst3_case(&host, &ticks, id, case));
    assert!(host.shutdown(transit_rt::testing::stall::bound()), "the host thread ends");
}
