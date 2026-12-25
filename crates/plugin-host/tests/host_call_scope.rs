//! Issue #205: every call the host thread makes into plug-in code (a creation, a request for an
//! instance) runs inside a host-call scope, so the formats' servicing and editor `idle` reached
//! from inside it wait for the next tick; the tick itself runs outside any call.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Fake, Log};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use transit_plugin_host::{Config, Hooks, Host};

#[test]
fn jobs_run_inside_a_host_call_and_ticks_outside_one() {
    let (ticked, ticks) = mpsc::channel::<bool>();
    let ticked = Mutex::new(ticked);
    let hooks = Hooks {
        tick: Some(Arc::new(move || {
            let _ = ticked.lock().unwrap().send(transit_dsp::host_call::active());
        })),
        ..Hooks::default()
    };
    let host = Host::new(Config { hooks, inline: false, ..Config::default() });
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let (in_creation, mut plugin) = host
        .submit(move |ctx| (transit_dsp::host_call::active(), ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))))
        .wait(transit_rt::testing::stall::bound())
        .unwrap();
    assert!(in_creation, "a creation is a host call into plug-in code");
    assert!(!ticks.recv_timeout(transit_rt::testing::stall::bound()).expect("a tick ran"), "the tick runs outside any host call");
    // A request for the instance (a preset load) runs inside one too.
    let mut reader = plugin.state_reader().unwrap();
    let mut job = reader.begin_save();
    let saved = loop {
        match job.poll() {
            transit_dsp::JobPoll::Waiting => std::thread::yield_now(),
            other => break other,
        }
    };
    assert!(matches!(saved, transit_dsp::JobPoll::Ready(_)));
    assert!(!transit_dsp::host_call::active(), "the caller's thread has no call on its stack");
    drop((reader, plugin));
    assert!(host.shutdown(transit_rt::testing::stall::bound()));
}

#[test]
fn an_inline_job_runs_inside_a_host_call() {
    let host = Host::new(Config { inline: true, ..Config::default() });
    let inside = host.submit(|_| transit_dsp::host_call::active()).wait(transit_rt::testing::stall::bound());
    assert_eq!(inside, Some(true));
    assert!(!transit_dsp::host_call::active(), "and the scope ends with the job");
}

/// macOS: a hosted plug-in's popup menu runs a nested run loop from its own event handler and the
/// app's frame runs inside it (`transit_plugin_host::in_nested_loop`). The frame's drain of what
/// other threads queued for the plug-in main thread (creations, destructions, editor requests)
/// runs nothing then, nor inside a host call; the jobs stay queued and run at the next frame.
#[test]
fn queued_jobs_wait_while_the_main_thread_is_in_a_nested_loop_or_a_host_call() {
    let host = Host::new(Config { inline: true, ..Config::default() });
    let (to_ui, from_test) = mpsc::channel::<&'static str>();
    let (to_test, from_ui) = mpsc::channel::<usize>();
    let h = host.clone();
    // The "UI thread": the plug-in main thread, one drain per frame on request.
    let ui = std::thread::spawn(move || {
        assert!(h.adopt_main_thread());
        to_test.send(0).unwrap();
        while let Ok(frame) = from_test.recv() {
            let ran = match frame {
                "nested" => {
                    transit_plugin_host::force_nested_loop(true);
                    let ran = h.run_main_thread_jobs();
                    transit_plugin_host::force_nested_loop(false);
                    ran
                }
                "host call" => {
                    let _call = transit_dsp::host_call::enter();
                    h.run_main_thread_jobs()
                }
                _ => h.run_main_thread_jobs(),
            };
            to_test.send(ran).unwrap();
        }
    });
    let stall = transit_rt::testing::stall::bound();
    from_ui.recv_timeout(stall).unwrap();
    let job = host.submit(|_| std::thread::current().name().map(str::to_owned));
    let deferred = transit_dsp::host_call::deferred();
    to_ui.send("nested").unwrap();
    assert_eq!(from_ui.recv_timeout(stall).unwrap(), 0, "nothing runs inside a plug-in's nested loop");
    assert!(matches!(job.poll(), transit_plugin_host::Status::Waiting { .. }), "the job stays queued");
    to_ui.send("host call").unwrap();
    assert_eq!(from_ui.recv_timeout(stall).unwrap(), 0, "nor inside a host call");
    assert!(transit_dsp::host_call::deferred() >= deferred + 2, "both deferrals are counted");
    to_ui.send("frame").unwrap();
    assert_eq!(from_ui.recv_timeout(stall).unwrap(), 1, "the next ordinary frame runs it");
    assert!(matches!(job.poll(), transit_plugin_host::Status::Ready(_)));
    drop(to_ui);
    ui.join().unwrap();
}
