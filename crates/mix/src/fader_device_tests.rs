//! Device-parameter lanes are unchanged by slice G1 (ADR 0058, decision 2 and test 10): they keep
//! today's evaluator (`device_value_at`) and today's timed delivery. The expected calls come from a
//! model of the base commit's delivery (`apply_params`' block-start read through the base's `f32`
//! evaluator, copied below, and `apply_values`' breakpoints strictly inside the block at their
//! offsets), per partition.

use super::*;
use std::sync::Mutex;

/// The record's lane: an interior group at 64 holding 0 then 1.
const LANE: [(Samples, f32); 4] = [(0, 0.5), (64, 0.0), (64, 1.0), (128, 0.5)];

/// The base commit's `AutomationLane::value_at`, verbatim (a non-step lane).
fn base_value_at(pts: &[(Samples, f32)], at: Samples, default: f32) -> f32 {
    let Some(first) = pts.first() else { return default };
    if at <= first.0 {
        return first.1;
    }
    let idx = pts.partition_point(|p| p.0 <= at);
    match (pts.get(idx.wrapping_sub(1)), pts.get(idx)) {
        (Some(a), Some(b)) if b.0 > a.0 => a.1 + (b.1 - a.1) * ((at - a.0) as f32 / (b.0 - a.0) as f32),
        (Some(a), _) => a.1,
        _ => default,
    }
}

type Log = Arc<Mutex<Vec<(Option<u32>, f32)>>>;

/// A gain behind a third-party id that logs its parameter calls; `timed` says whether it takes
/// breakpoints at offsets (a hosted plug-in) or block-start values only (as a built-in does).
struct Logger {
    inner: Box<dyn Plugin>,
    log: Log,
    timed: bool,
}

impl Plugin for Logger {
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
        self.log.lock().unwrap().push((None, v));
        self.inner.set_param(id, v)
    }
    fn set_param_at(&mut self, offset: u32, id: &str, v: f32) -> bool {
        self.log.lock().unwrap().push((Some(offset), v));
        self.inner.set_param(id, v)
    }
    fn sample_accurate_params(&self) -> bool {
        self.timed
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.inner.process(io, frames);
    }
}

/// The calls of each block of `blocks` (start, length), rendered playing.
fn delivered(timed: bool, blocks: &[(Samples, usize)]) -> Vec<Vec<(Option<u32>, f32)>> {
    let mut s = Session::default();
    let t = stereo_dc(&mut s, 0.5, 4096, 920);
    let mut ins = transit_model::Insert::new("clap:test.logger");
    ins.params.insert("gain".into(), -3.0);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.inserts[0] = Some(ins);
    tr.mixer.automation_mode = AutomationMode::Read;
    tr.automation.push(lane(AutoParam::Plugin { slot: 0, param: "gain".into() }, &LANE));
    let log: Log = Arc::default();
    let mut rig = PlanRig::new(128).fake(t, 0, Logger { inner: transit_dsp::create("gain").unwrap(), log: Arc::clone(&log), timed });
    rig.eng.serial = true;
    rig.publish(&s);
    let mut buf = vec![vec![0.0f32; 128]; 2];
    blocks
        .iter()
        .map(|&(at, n)| {
            rig.eng.render_active(at, n, &mut buf);
            std::mem::take(&mut *log.lock().unwrap())
        })
        .collect()
}

/// The base commit's calls for the same blocks: a block-start value when it differs from the last
/// value sent, then (timed) each breakpoint strictly inside the block at its offset.
fn base_calls(timed: bool, blocks: &[(Samples, usize)]) -> Vec<Vec<(Option<u32>, f32)>> {
    let mut last = f32::NAN;
    blocks
        .iter()
        .map(|&(at, n)| {
            let mut calls = Vec::new();
            let v = base_value_at(&LANE, at, -3.0);
            if v.to_bits() != last.to_bits() {
                calls.push((None, v));
                last = v;
            }
            if timed {
                for &(p, value) in LANE.iter().filter(|(p, _)| *p > at && *p < at + n as i64) {
                    calls.push((Some((p - at) as u32), value));
                    last = value;
                }
            }
            calls
        })
        .collect()
}

/// The value the plug-in holds at each sample of the blocks, from their calls.
fn held(blocks: &[(Samples, usize)], calls: &[Vec<(Option<u32>, f32)>]) -> Vec<f32> {
    let mut out = Vec::new();
    let mut v = f32::NAN;
    for (&(_, n), calls) in blocks.iter().zip(calls) {
        for k in 0..n {
            for &(off, x) in calls {
                if off.map_or(k == 0, |o| o as usize == k) {
                    v = x;
                }
            }
            out.push(v);
        }
    }
    out
}

fn blocks(sizes: &[usize]) -> Vec<(Samples, usize)> {
    let mut at = 0i64;
    sizes
        .iter()
        .map(|&n| {
            let b = (at, n);
            at += n as i64;
            b
        })
        .collect()
}

#[test]
fn device_lanes_keep_todays_delivery_at_every_partition() {
    let ones = vec![1usize; 128];
    let partitions: [&[usize]; 5] = [&[128], &[64, 64], &[63, 65], &[65, 63], &ones];
    for timed in [true, false] {
        for p in partitions {
            let b = blocks(p);
            let got = delivered(timed, &b);
            assert_eq!(got, base_calls(timed, &b), "timed {timed}, partition {p:?}: the base commit's calls");
            let values = held(&b, &got);
            if timed {
                assert_eq!(values[64], 1.0, "partition {p:?}: 1 at sample 64");
            }
            match (timed, p.len()) {
                (true, 1) => assert_eq!(values[65], 1.0, "one block: 1 at 65"),
                (true, 128) => assert_eq!(values[127], 0.507_812_5, "one-sample blocks at 127"),
                _ => {}
            }
            if timed && p == [65, 63] {
                assert_eq!(values[65], 0.992_187_5, "65 + 63: the block start at 65");
            }
        }
    }
}

#[test]
fn device_value_at_is_the_base_evaluator_bit_for_bit() {
    // Random lanes of device parameters, duplicate groups included, against the base's arithmetic.
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..4_000 {
        let n = (next() % 9) as usize;
        let mut pts: Vec<(Samples, f32)> = (0..n).map(|_| ((next() % 400) as i64 - 50, (next() % 2_001) as f32 / 37.0 - 27.0)).collect();
        pts.sort_by_key(|p| p.0);
        let l = lane(AutoParam::Plugin { slot: 2, param: "cutoff".into() }, &pts);
        assert!(!l.param.is_mixer_gain());
        for at in -60..360 {
            let want = base_value_at(&pts, at, 1.5);
            assert_eq!(l.device_value_at(at, 1.5).to_bits(), want.to_bits(), "{pts:?} at {at}");
            assert_eq!(l.value_at(at, 1.5).to_bits(), want.to_bits(), "the dispatcher reads a device lane by the base evaluator");
        }
    }
}
