//! The press of a punch in on the fly under an observed start (the coordinator's ruling of
//! 2026-12-17 on the recording-start merge, option A): the press is placed on the latch's own line,
//! one timing source per take. Its frame is the latch's expression applied to the press's host time
//! (`round_half_away((P - λ)·R)`, the observed level `λ` the latch was placed from, the nominal
//! rate R), published as a clock press before the latch on Exact and on Estimated; an Unplaced start
//! publishes none; the duplex-ordinal path keeps its committed fallback (press_mapping.rs).
use super::*;
use crate::device_clock::{ClockKey, Observation, Quality, Stamp};
use crate::record::late_latch::{BLOCK, RATE, frames, gate, host_of, input_key, pumped};
use transit_audio_io::take_origin::flags;

/// An observed history of input `key` whose frame `f` is captured at 1 s plus `f`'s duration at
/// `RATE·(1 + ppm/10⁶)` (a device running `ppm` fast), each block delivered at its end, stamped with
/// `quality`, up to frame `frames`.
fn line(key: ClockKey, ppm: u64, quality: Quality, frames: u64) -> start::observed::History {
    let ns = |f: u64| u64::try_from(u128::from(f) * 1_000_000_000_000_000 / (u128::from(RATE) * u128::from(1_000_000 + ppm))).unwrap();
    let mut history = start::observed::History::new(key, RATE as u32);
    let mut first = frames % BLOCK;
    while first < frames {
        let delivered = ns(first + BLOCK);
        let _ = history.push(Observation {
            key,
            first_frame: first,
            frames: BLOCK as u32,
            nominal_rate: RATE as u32,
            stamp: Stamp {
                host_callback_ns: 1_000_000_000 + delivered,
                backend_callback_ns: delivered as i64,
                backend_frame_ns: ns(first) as i64,
                quality,
                offset_uncertainty_ns: None,
                discontinuity: false,
            },
        });
        first += BLOCK;
    }
    history
}

/// A pressed start at host times `latch_ns` and `press_ns`, serviced on `history` until it decides.
fn placed(key: ClockKey, history: &start::observed::History, latch_ns: u64, press_ns: u64) -> (start::Reader, start::mapping::InputStart) {
    let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(76));
    let reader = control.prepare_pressed(start::Press { host_ns: press_ns, fallback: None }).unwrap();
    let (mut mapping, input_start) = start::mapping::pair(reader.clone(), key);
    assert!(publisher.start(reader.ticket(), start::Point { host_ns: latch_ns, ..crate::record::late_latch::point(0) }));
    assert!(mapping.service(Some(history), Some(latch_ns + 600_000_000)), "decided");
    (reader, input_start)
}

fn approximate(reader: &start::Reader) -> bool {
    reader.fallback().is_some_and(|f| f.approximate)
}

fn descriptor(path: &std::path::Path) -> (u16, u64) {
    let bytes = std::fs::read(path).unwrap();
    match transit_audio_io::take_origin::scan(&bytes, bytes.len() as u64).unwrap().origin {
        transit_audio_io::take_origin::Origin::Verified(o) => (o.flags, o.lead_frames),
        other => panic!("the descriptor does not verify: {other:?}"),
    }
}

/// An Exact start with a punch press 0.2 s, 1.5 s and 4 s before its latch, through the real capture
/// callback and the production writer: the press frame is the latch frame less the press-to-latch
/// distance (exactly, on a clean line), the take starts at the press and holds every frame from it
/// once, and the descriptor names the lead. At 4 s the input history (4 s, counted back from the
/// newest captured frame) no longer holds the press's first frames: the lead starts at the earliest
/// frame kept, marked shortened. It is as exactly placed as a whole one; what it lacks is counted.
#[test]
fn a_punch_press_before_an_exact_latch_is_placed_on_the_latchs_line() {
    let (armed_at, after) = (800, 4);
    let end = (armed_at + after) * BLOCK;
    let latch = armed_at * BLOCK + 100;
    for (seconds, press_ns_before) in [("0.2", 200_000_000u64), ("1.5", 1_500_000_000), ("4", 4_000_000_000)] {
        let (_fake, recorder) = pumped(armed_at, after);
        let key = input_key();
        let history = start::observed::History::clean_for_test(key, RATE as u32, BLOCK as u32, 1_000_000_000, latch + RATE / 2);
        let latch_ns = host_of(latch);
        let (reader, input_start) = placed(key, &history, latch_ns, latch_ns - press_ns_before);
        let distance = press_ns_before * RATE / 1_000_000_000;
        let press = latch - distance;
        assert_eq!(input_start.frame(), Ok(Some(latch)), "{seconds} s: Exact at the latch");
        assert!(!approximate(&reader), "{seconds} s: Exact");
        assert_eq!(input_start.press(), Some(start::mapping::PressFrame::Clock(press)), "{seconds} s: on the latch's line");
        let path = transit_test_support::TestDir::file(&format!("press-line-{seconds}"), "wav");
        let _ = std::fs::remove_file(&path);
        let origin = press::PassOrigin { pass: transit_model::PassId::from_bits(0x76), session_rate: RATE as u32 };
        let takes = vec![TakeWriter::create_origin(TrackId(1), vec![0], path.to_path_buf(), RATE as u32, Some((0, origin))).unwrap()];
        let (takes, error) = write_takes_started(&recorder.shared, takes, 1, Some(gate(&reader, input_start)));
        assert!(error.is_none(), "{seconds} s: {error:?}");
        assert_eq!(takes.len(), 1);
        let kept_from = end - recorder.input_history().capacity();
        let first = press.max(kept_from);
        assert_eq!(decode(&path)[0], frames(first..end), "{seconds} s: every frame from the lead's first, once, in order");
        assert_eq!(recorder.press_lead(), press::PressLead::Written { frames: latch - first });
        let (flag, lead) = descriptor(&path);
        assert_eq!(lead, latch - first, "{seconds} s: the descriptor's lead");
        if press < kept_from {
            assert_eq!(seconds, "4");
            assert_eq!(flag & flags::SHORTENED, flags::SHORTENED, "{seconds} s: shortened, said");
            assert!(!approximate(&reader), "{seconds} s: a shortened lead lies where it was played");
            assert_eq!(recorder.press_missing(), kept_from - press, "{seconds} s: and says what it lacks");
        } else {
            assert_eq!(flag & (flags::SHORTENED | flags::PRESS_LOST | flags::DEGRADED_CLOCK), 0, "{seconds} s: the whole lead");
            assert!(!approximate(&reader));
        }
        std::fs::remove_file(path).unwrap();
    }
}

/// An Estimated observed start (arrival-only timing): the press is published on the same line and
/// the take is approximate.
#[test]
fn a_press_before_an_estimated_latch_is_published_and_the_take_is_approximate() {
    let key = input_key();
    let latch = 800 * BLOCK + 100;
    let history = line(key, 0, Quality::Arrival, latch + RATE / 2);
    let latch_ns = host_of(latch);
    let (reader, input_start) = placed(key, &history, latch_ns, latch_ns - 1_500_000_000);
    assert_eq!(input_start.frame(), Ok(Some(latch)), "placed");
    assert!(approximate(&reader), "Estimated: approximate");
    assert_eq!(input_start.press(), Some(start::mapping::PressFrame::Clock(latch - 72_000)));
}

/// An Unplaced start (no timing at all by its deadline) publishes no press, and its writer writes no
/// lead: the start is refused with its reason (its captured audio kept by the refused-start path).
#[test]
fn an_unplaced_start_publishes_no_press() {
    let key = input_key();
    let empty = start::observed::History::new(key, RATE as u32);
    let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(77));
    let reader = control.prepare_pressed(start::Press { host_ns: 2_000_000_000, fallback: None }).unwrap();
    let (mut mapping, input_start) = start::mapping::pair(reader.clone(), key);
    assert!(publisher.start(reader.ticket(), start::Point { host_ns: 3_000_000_000, ..crate::record::late_latch::point(0) }));
    assert!(!mapping.service(Some(&empty), Some(3_100_000_000)));
    assert!(mapping.service(Some(&empty), Some(3_100_000_000 + start::mapping::WAIT_NS)));
    assert!(input_start.frame().is_err(), "refused");
    assert_eq!(input_start.press(), None, "no press");
}

/// The disclosed limit, measured: an input running 100 ppm fast, the press 4 s before an Exact
/// latch. The press-to-latch distance is taken on the host clock at the nominal rate, so the press
/// lands later than the frame the device captured at the press by (T - P)·R·100 ppm (19.2 frames,
/// 0.4 ms, at 48 kHz): the lead starts that much late. Asserted within one frame of that figure.
#[test]
fn a_100_ppm_fast_input_places_a_4_s_press_within_the_stated_bound() {
    const PPM: u64 = 100;
    let key = input_key();
    let latch = 800 * BLOCK + 100;
    let history = line(key, PPM, Quality::BackendEstimate, latch + RATE / 2);
    // The host time the fast device captured the latch's frame at, and the press 4 s before it.
    let captured_ns =
        |f: u64| 1_000_000_000 + u64::try_from(u128::from(f) * 1_000_000_000_000_000 / (u128::from(RATE) * u128::from(1_000_000 + PPM))).unwrap();
    let latch_ns = captured_ns(latch);
    let press_ns = latch_ns - 4_000_000_000;
    let (reader, input_start) = placed(key, &history, latch_ns, press_ns);
    let placed_latch = input_start.frame().unwrap().unwrap();
    assert!(placed_latch.abs_diff(latch) <= 1, "the latch on its local level: {placed_latch} for {latch}");
    assert!(!approximate(&reader), "Exact: the level holds within 2 ms over the decision's span");
    let Some(start::mapping::PressFrame::Clock(press)) = input_start.press() else { panic!("a clock press: {:?}", input_start.press()) };
    // The frame the device captured at the press's host time (its own rate, from frame 0 at 1 s).
    let truth = u64::try_from(u128::from(press_ns - 1_000_000_000) * u128::from(RATE) * u128::from(1_000_000 + PPM) / 1_000_000_000_000_000).unwrap();
    let late = i128::from(press) - i128::from(truth) - (i128::from(placed_latch) - i128::from(latch));
    let expected = 4.0 * RATE as f64 * PPM as f64 * 1e-6;
    eprintln!(
        "100 ppm, 4 s press: the press placed {late} frames after the captured frame ({:.3} ms); stated {expected:.1}",
        late as f64 * 1e3 / RATE as f64
    );
    assert!((late as f64 - expected).abs() <= 1.0, "within one frame of (T - P)·R·ppm = {expected}: {late}");
}
