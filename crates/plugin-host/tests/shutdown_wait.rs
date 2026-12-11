//! Issue #789: the shutdown is started, then polled, so the UI keeps painting while a host thread
//! finishes a creation the shutdown job waits behind. The start returns at once, a poll never
//! blocks, the wait names the plug-in and the call the thread is inside, and the outcome is the one
//! the blocking shutdown gives.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::mpsc;
use std::time::Duration;
use transit_plugin_host::{Config, Host, Status, call};

/// A host with its own thread and long budgets (nothing here is meant to wedge).
fn host() -> Host {
    Host::new(Config { timeout: Duration::from_secs(60), creation_timeout: Duration::from_secs(60), inline: false, ..Config::default() })
}

/// A creation that names its plug-in and blocks until released; returns once it is running.
fn held_creation(host: &Host, name: &'static str) -> (mpsc::Sender<()>, transit_plugin_host::Pending<()>) {
    let (release, hang) = mpsc::channel::<()>();
    let (started_tx, started) = mpsc::channel::<()>();
    let creating = host.submit_for(name, move |ctx| {
        ctx.name_job(name);
        let _ = started_tx.send(());
        let _ = hang.recv();
    });
    // timing: stall-bound plugin-host-0 runs the held creation; a real host thread is the subject, 30 s is a give-up
    started.recv_timeout(Duration::from_secs(30)).expect("the creation started on the host thread");
    (release, creating)
}

/// The start returns at once with the shutdown job queued behind a held creation; polls answer
/// "waiting" without blocking and name the creation's plug-in; once the creation is released the
/// shutdown finishes clean, and the host takes no new job.
#[test]
fn a_started_shutdown_waits_behind_a_creation_without_blocking_and_names_it() {
    let host = host();
    let (release, creating) = held_creation(&host, "Held Synth");
    let mut wait = host.begin_shutdown();
    assert_eq!(wait.threads(), 1, "one host thread to wait for");
    // Polled as frames would, a fixed number of times: each poll returns (it never waits for the job).
    for _ in 0..5 {
        assert_eq!(wait.poll(), None, "the creation holds the thread; the shutdown job has not run");
    }
    let on = wait.waiting_on().expect("the thread is inside the creation");
    assert_eq!((&*on.plugin, on.call), ("Held Synth", call::CREATING));
    assert!(on.names_a_plugin());
    let lines = wait.unfinished_lines();
    assert_eq!(lines.len(), 1);
    assert!(lines[0].contains("Held Synth") && lines[0].contains(call::CREATING), "{}", lines[0]);
    assert!(matches!(host.submit(|_| ()).poll(), Status::Failed), "no new requests once the shutdown started");
    drop(release);
    // timing: stall-bound plugin-host-0 finishes the released creation and runs the shutdown job; 30 s is a give-up
    assert!(wait.wait(Duration::from_secs(30)), "the shutdown job ran once the creation returned");
    assert_eq!(wait.poll(), Some(true), "a finished wait stays finished");
    assert!(wait.waiting_on().is_none());
    drop(creating);
}

/// A host that never started a thread (inline) has nothing to wait for: finished at once.
#[test]
fn an_inline_host_finishes_its_shutdown_at_once() {
    let host = Host::new(Config { inline: true, ..Config::default() });
    let mut wait = host.begin_shutdown();
    assert_eq!(wait.threads(), 0);
    assert_eq!(wait.poll(), Some(true));
}

/// A zero bound while the creation still runs: the blocking form's verdict, false, and the wait is
/// still pending afterwards (a give-up then drops it).
#[test]
fn a_shutdown_given_up_while_a_creation_runs_is_not_clean() {
    let host = host();
    let (release, creating) = held_creation(&host, "Held Synth");
    let mut wait = host.begin_shutdown();
    assert!(!wait.wait(Duration::ZERO), "nothing finished at a zero bound");
    assert_eq!(wait.poll(), None);
    drop(wait);
    drop(release);
    drop(creating);
}
