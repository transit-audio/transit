use super::*;

fn named(serial: u64, lanes: &[AutoParam]) -> Session {
    let mut s = Session::default();
    // A VCA: its lanes read at offset 0 with no strip of its own.
    let t = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("A"));
    s.write_serial = serial;
    if let Some(tr) = s.track_mut(t) {
        tr.mixer.writing = lanes.to_vec();
    }
    s
}

fn at<'a>(s: &'a Session, busses: &'a BusTable, pos: Samples, stopped: bool) -> ReportAt<'a> {
    ReportAt { session: s, busses, history: &crate::read_pos::EMPTY, ordinal: 0, pos, frames: 64, stopped }
}

/// P.14.10 and L9: a ring filled past 1,024 unconsumed reports keeps the first 1,024, drops the
/// rest and counts every one; the producer never waits. Draining makes room again.
///
/// Negative control: count nothing on a failed push (`dropped` stays 0).
#[test]
fn a_full_ring_drops_and_counts_the_reports_past_its_capacity() {
    let (mut w, mut r) = StampWriter::new();
    let busses = BusTable::default();
    let s = named(0, &[AutoParam::Volume, AutoParam::Mute]);
    let mut serial = 0;
    for _ in 0..515 {
        serial += 1;
        w.adopted(serial);
        assert!(w.due);
        w.report(at(&s, &busses, 1_000 + serial as i64, false), std::iter::empty());
        assert!(!w.due, "one report per adopted step");
    }
    assert_eq!(r.dropped(), 2 * 515 - WRITE_STAMPS as u64);
    let mut got = Vec::new();
    r.drain(&mut got);
    assert_eq!(got.len(), WRITE_STAMPS);
    assert_eq!((got[0].serial, got[0].lane, got[0].at), (1, StampLane::Volume, 1_001));
    assert_eq!((got[1].serial, got[1].lane), (1, StampLane::Mute));
    assert_eq!(got[WRITE_STAMPS - 1].serial, 512, "the oldest are kept, the newest dropped");
    w.adopted(serial + 1);
    w.report(at(&s, &busses, 9, false), std::iter::empty());
    got.clear();
    r.drain(&mut got);
    assert_eq!(got.len(), 2, "room again after a drain");
    assert_eq!(r.dropped(), 2 * 515 - WRITE_STAMPS as u64, "the count is never reset");
}

/// Only the lanes installment A1 moved are stamped by the mix; the step number 0 and an unchanged
/// number report nothing; a block of no samples keeps the report due.
#[test]
fn only_a1_lanes_and_new_step_numbers_report() {
    let trim = AutoParam::Plugin { slot: u8::MAX, param: "trim".into() };
    assert_eq!(StampLane::of(&AutoParam::Volume), Some(StampLane::Volume));
    assert_eq!(StampLane::of(&AutoParam::Mute), Some(StampLane::Mute));
    assert_eq!(StampLane::of(&trim), Some(StampLane::Trim));
    for p in [AutoParam::Pan(0), AutoParam::SendLevel(0), AutoParam::SendMute(1), AutoParam::Plugin { slot: 0, param: "gain".into() }] {
        assert_eq!(StampLane::of(&p), None, "{p:?} waits for its installment");
    }
    for l in [StampLane::Volume, StampLane::Trim, StampLane::Mute] {
        assert_eq!(StampLane::of(&l.param()), Some(l));
    }
    let (mut w, mut r) = StampWriter::new();
    w.adopted(0);
    assert!(!w.due, "no pass step");
    w.adopted(4);
    w.adopted(4);
    let busses = BusTable::default();
    let s = named(4, &[AutoParam::Pan(0), trim]);
    let mut empty = at(&s, &busses, 100, false);
    empty.frames = 0;
    w.report(empty, std::iter::empty());
    assert!(w.due, "a block of no samples renders nothing under the snapshot");
    w.report(at(&s, &busses, 100, false), std::iter::empty());
    w.adopted(4);
    assert!(!w.due, "the same step adopted again reports nothing");
    let mut got = Vec::new();
    r.drain(&mut got);
    assert_eq!(got.iter().map(|x| (x.serial, x.lane, x.at)).collect::<Vec<_>>(), vec![(4, StampLane::Trim, 100)]);
}

/// Review of A1: a jump reaching a lane's stage reports where its reads ended and where they go on;
/// the first stopped block after playing reports the last playing block's last read and then
/// [`StampKind::Stopped`] with the step in force; stopped from the start, or still stopped, nothing.
/// A read before the first sample played since Play is flagged as lead-in.
///
/// Negative control: in `StampWriter::report`, skip the stopped branch's pushes (no End, no
/// Stopped).
#[test]
fn a_jump_and_a_stop_report_where_the_reads_ended() {
    use crate::read_pos::History;
    let (mut w, mut r) = StampWriter::new();
    let busses = BusTable::default();
    let s = named(3, &[AutoParam::Volume]);
    let mut h = History::default();
    let block = |w: &mut StampWriter, h: &mut History, pos: Samples, stopped: bool| {
        let ordinal = h.begin(pos, 64, !stopped);
        w.report(ReportAt { session: &s, busses: &busses, history: h, ordinal, pos, frames: 64, stopped }, std::iter::empty());
    };
    block(&mut w, &mut h, 900, true);
    w.adopted(3);
    block(&mut w, &mut h, 1_000, false);
    block(&mut w, &mut h, 1_064, false);
    block(&mut w, &mut h, 5_000, false);
    block(&mut w, &mut h, 5_064, true);
    block(&mut w, &mut h, 5_064, true);
    let mut got = Vec::new();
    r.drain(&mut got);
    let seen: Vec<(StampKind, Samples, u64)> = got.iter().map(|x| (x.kind, x.at, x.serial)).collect();
    assert_eq!(
        seen,
        vec![
            (StampKind::Applied, 1_000, 3),
            (StampKind::End, 1_127, 3),
            (StampKind::Start, 5_000, 3),
            (StampKind::End, 5_063, 3),
            (StampKind::Stopped, 0, 3),
        ]
    );
    assert!(got.iter().all(|x| !x.lead_in), "offset 0: every read played");
}

/// ADR 0066 T2 with ADR 0058 P.8 (the A1/H2 integration): every report of a playing block carries
/// the identity of the tempo map the block was rendered under (`TempoMap::fingerprint`), so the
/// interface converts its position from that map; the Stopped report, made without a block,
/// carries none. Negative control: `lanes` not stamping the map (0 on every report).
#[test]
fn every_report_names_the_tempo_map_it_was_rendered_under() {
    let (mut w, mut r) = StampWriter::new();
    let busses = BusTable::default();
    let mut s = named(3, &[AutoParam::Volume, AutoParam::Mute]);
    s.tempo = transit_time::TempoMap::new(97.0, 4, 4).unwrap();
    w.adopted(3);
    w.report(at(&s, &busses, 1_000, false), std::iter::empty());
    w.report(at(&s, &busses, 1_064, true), std::iter::empty());
    let mut got = Vec::new();
    r.drain(&mut got);
    let fp = s.tempo.fingerprint();
    assert!(fp != 0);
    let (stopped, played): (Vec<&WriteStamp>, Vec<&WriteStamp>) = got.iter().partition(|x| x.kind == StampKind::Stopped);
    assert!(!played.is_empty() && played.iter().all(|x| x.map == fp), "{played:?}");
    assert!(stopped.iter().all(|x| x.map == 0), "{stopped:?}");
}

/// The floor crossing of a lane with no stage lag (ADR 0058 P.8: the lane's first read at the floor
/// is reported when its earlier reads lay below it), where the floor falls exactly on a block
/// boundary: Play from 0, blocks of 512, the floor at render ordinal 1,024 (and, beside it, at
/// 1,000, inside a block). The reads 0 to 1,023 lie below the floor; the first read at it starts
/// the write: one Start at 1,024 (at 1,000), none other. Reachable when a pass begins at a heard
/// sample that falls on a block boundary with no latency between the mix and the stage.
/// Negative control: the crossing at a block's first sample taken only for a lagging stage
/// (`delta > 0`, as before): no Start at 1,024.
#[test]
fn a_floor_on_a_block_boundary_starts_the_write_with_no_stage_lag() {
    use crate::read_pos::History;
    for floor in [1_024i64, 1_000] {
        let (mut w, mut r) = StampWriter::new();
        let busses = BusTable::default();
        let mut s = named(3, &[AutoParam::Volume]);
        s.write_floor = floor;
        let mut h = History::default();
        for b in 0..4 {
            let pos = 512 * b;
            let ordinal = h.begin(pos, 512, true);
            w.report(ReportAt { session: &s, busses: &busses, history: &h, ordinal, pos, frames: 512, stopped: false }, std::iter::empty());
        }
        let mut got = Vec::new();
        r.drain(&mut got);
        let starts: Vec<(StampKind, i64, bool)> =
            got.iter().filter(|x| matches!(x.kind, StampKind::Start | StampKind::End)).map(|x| (x.kind, x.ordinal, x.lead_in)).collect();
        assert_eq!(starts, vec![(StampKind::Start, floor, false)], "floor {floor}");
    }
}
