//! The saved Focusrite ASIO trace as input observations of one generation per open, stamped as
//! the neutral stamp harness of the fitter tests does (backend times as signed offsets from the
//! open's first callback, estimated quality, no calibration).
use super::observed_feed::KEY;
use crate::device_clock::{ClockKey, Observation, Quality, Stamp};

pub(super) const TRACE: &str = include_str!("../../tests/focusrite_asio_trace.csv");

/// The input observations of open `open`, in callback order.
pub(super) fn focusrite(open: u64) -> Vec<Observation> {
    let key = ClockKey { generation: KEY.generation + open, ..KEY };
    let mut origin = None;
    let mut first_frame = 0u64;
    let mut observations = Vec::new();
    for line in TRACE.lines().filter(|line| !line.starts_with('#')) {
        let fields: Vec<&str> = line.split(',').collect();
        if fields[0].parse::<u64>().unwrap() != open || fields[1] != "input" {
            continue;
        }
        let frames: u32 = fields[2].parse().unwrap();
        let callback: i64 = fields[3].parse().unwrap();
        let frame: i64 = fields[4].parse().unwrap();
        let host: u64 = fields[5].parse().unwrap();
        let origin = *origin.get_or_insert(callback);
        let stamp = Stamp {
            host_callback_ns: host,
            backend_callback_ns: callback - origin,
            backend_frame_ns: frame - origin,
            quality: Quality::BackendEstimate,
            offset_uncertainty_ns: None,
            discontinuity: false,
        };
        observations.push(Observation { key, first_frame, frames, nominal_rate: 48_000, stamp });
        first_frame += u64::from(frames);
    }
    observations
}
