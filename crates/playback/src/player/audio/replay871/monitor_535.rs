//! The known monitoring drift with separate devices (#535), pinned on its own.
use crate::record::InputRing;

/// Host time of callback `k` of a stream of `frames`-frame blocks at 48 kHz whose clock runs `ppm`
/// against host time (its frames take `1 + ppm / 10^6` of their nominal duration).
fn at(k: u64, frames: u64, ppm: i64) -> u64 {
    u64::try_from(i128::from(k * frames) * 1_000_000_000 * (1_000_000 + i128::from(ppm)) / (48_000 * 1_000_000)).unwrap()
}

/// Input monitoring through the ring with the input and output on separate devices whose clocks
/// drift apart, the input +100 ppm and the output -50 ppm against host time, for `seconds`: the
/// backlog (and the ring's counters) every five seconds of host time.
pub(super) fn monitored(input_ppm: i64, output_ppm: i64, seconds: u64) -> Vec<String> {
    let ring = InputRing::with_pairing(2, 48_000, false);
    let block = [0.25f32; 2 * 256];
    let mut out = vec![vec![0.0f32; 256]; 2];
    let (mut i, mut o, mut report) = (0u64, 0u64, 5_000_000_000u64);
    let mut lines = Vec::new();
    let end = seconds * 1_000_000_000;
    while report <= end {
        let (ti, to) = (at(i, 256, input_ppm), at(o, 256, output_ppm));
        // The earlier callback runs first; at one host time the capture precedes the render.
        if ti.min(to) > report {
            let t = ring.telemetry();
            lines.push(format!(
                "t={report} backlog={} overflow={} underrun={} discarded={} recoveries={}",
                ring.buffered_input_frames(),
                t.overflow_frames,
                t.underrun_frames,
                t.discarded_frames,
                t.overflow_recoveries
            ));
            report += 5_000_000_000;
        } else if ti <= to {
            ring.push(&block);
            i += 1;
        } else {
            ring.pop_into(&mut out, 256, 48_000);
            o += 1;
        }
    }
    lines
}

/// DOCUMENTS A KNOWN LIMITATION (#535), it does NOT certify correct behavior: input monitoring has
/// no compensation for independent device clocks, so with the input 100 ppm slow and the output
/// 50 ppm fast the reader drains the backlog the ring aligned to and then runs dry, block after
/// block, as heard silence (a 256-frame underrun about every 35.6 s). This pins today's behavior so a parity run of the clock extraction
/// shows it unchanged; a fix of #535 changes these lines on purpose. It is not part of the
/// placement guarantees, and its frozen values are not evidence that monitoring is right.
#[test]
fn replay871_known_limitation_535_monitoring_drift_with_separate_devices() {
    let lines = monitored(100, -50, 120);
    // 150 ppm apart at 48 kHz is 7.2 frames a second: a 256-frame block of silence every 35.6 s.
    let want = [
        "t=5000000000 backlog=256 overflow=0 underrun=256 discarded=0 recoveries=0",
        "t=10000000000 backlog=0 overflow=0 underrun=256 discarded=0 recoveries=0",
        "t=15000000000 backlog=256 overflow=0 underrun=256 discarded=0 recoveries=0",
        "t=20000000000 backlog=0 overflow=0 underrun=256 discarded=0 recoveries=0",
        "t=25000000000 backlog=256 overflow=0 underrun=256 discarded=0 recoveries=0",
        "t=30000000000 backlog=0 overflow=0 underrun=256 discarded=0 recoveries=0",
        "t=35000000000 backlog=0 overflow=0 underrun=256 discarded=0 recoveries=0",
        "t=40000000000 backlog=256 overflow=0 underrun=512 discarded=0 recoveries=0",
        "t=45000000000 backlog=256 overflow=0 underrun=512 discarded=0 recoveries=0",
        "t=50000000000 backlog=256 overflow=0 underrun=512 discarded=0 recoveries=0",
        "t=55000000000 backlog=0 overflow=0 underrun=512 discarded=0 recoveries=0",
        "t=60000000000 backlog=0 overflow=0 underrun=512 discarded=0 recoveries=0",
        "t=65000000000 backlog=0 overflow=0 underrun=512 discarded=0 recoveries=0",
        "t=70000000000 backlog=0 overflow=0 underrun=512 discarded=0 recoveries=0",
        "t=75000000000 backlog=256 overflow=0 underrun=768 discarded=0 recoveries=0",
        "t=80000000000 backlog=256 overflow=0 underrun=768 discarded=0 recoveries=0",
        "t=85000000000 backlog=0 overflow=0 underrun=768 discarded=0 recoveries=0",
        "t=90000000000 backlog=256 overflow=0 underrun=768 discarded=0 recoveries=0",
        "t=95000000000 backlog=0 overflow=0 underrun=768 discarded=0 recoveries=0",
        "t=100000000000 backlog=256 overflow=0 underrun=768 discarded=0 recoveries=0",
        "t=105000000000 backlog=0 overflow=0 underrun=768 discarded=0 recoveries=0",
        "t=110000000000 backlog=0 overflow=0 underrun=1024 discarded=0 recoveries=0",
        "t=115000000000 backlog=256 overflow=0 underrun=1024 discarded=0 recoveries=0",
        "t=120000000000 backlog=0 overflow=0 underrun=1024 discarded=0 recoveries=0",
    ];
    let got: Vec<&str> = lines.iter().map(String::as_str).collect();
    assert_eq!(got, want, "the frozen drift trajectory (#535)");
}

/// The control: with both clocks on host time there is no drift, and the trajectory differs from
/// the drifting one, so the witness above sees the drift and not only the ring's own alignment.
#[test]
fn replay871_control_535_witness_sees_the_drift() {
    let still = monitored(0, 0, 120);
    let drifting = monitored(100, -50, 120);
    assert_ne!(still, drifting, "the drift changes what the ring holds");
}
