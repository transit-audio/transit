//! #820 through the VST3 host and a real plug-in: a call longer than the plug-in's maximum block
//! is cut into native calls (64 frames at most 16 a call), and each native call's `ProcessContext` (`projectTimeSamples`, `projectTimeMusic`)
//! is the transport at its own first frame, as if the caller had made four calls, read from
//! the fixture generator's own log.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::transport::{cmd, generator, log, processed, transport};

fn serial() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
    SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[test]
fn each_native_call_of_a_cut_call_reads_its_own_position() {
    let _serial = serial();
    let mut p = generator(16);
    cmd(&mut p, "CLEAR");
    log(&mut p);
    let mut io = vec![vec![0.0f32; 64]; 2];
    p.set_transport(&transport(96_000));
    p.process(&mut io, 64);
    let got: Vec<(usize, i64, f64)> = processed(&log(&mut p));
    let want: Vec<(usize, i64, f64)> = (0..4).map(|i| (16, 96_000 + 16 * i, transport(96_000 + 16 * i).quarters)).collect();
    assert_eq!(got, want);
}

/// A stopped transport is not advanced: every native call reads the block's position.
#[test]
fn a_stopped_transport_stays_put_across_the_native_calls() {
    let _serial = serial();
    let mut p = generator(16);
    cmd(&mut p, "CLEAR");
    log(&mut p);
    let mut io = vec![vec![0.0f32; 64]; 2];
    p.set_transport(&transit_dsp::Transport { playing: false, ..transport(96_000) });
    p.process(&mut io, 64);
    let got: Vec<(usize, i64, f64)> = processed(&log(&mut p));
    let one = (16usize, 96_000, transport(96_000).quarters);
    assert_eq!(got, vec![one; 4]);
}
