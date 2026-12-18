use super::*;

fn named(serial: u64, lanes: &[AutoParam]) -> Session {
    let mut s = named_as(TrackKind::Vca, lanes);
    s.write_serial = serial;
    s
}

/// A session whose one track of `kind` (a VCA or the master: lanes read at offset 0 with no strip
/// of its own) names `lanes`, under step 3.
fn named_as(kind: TrackKind, lanes: &[AutoParam]) -> Session {
    let mut s = Session::default();
    let t = s.add_track(kind, ChannelFormat::Stereo, Some("A"));
    s.write_serial = 3;
    if let Some(tr) = s.track_mut(t) {
        tr.mixer.writing = lanes.to_vec();
    }
    s
}

fn at<'a>(s: &'a Session, busses: &'a BusTable, pos: Samples, stopped: bool) -> ReportAt<'a> {
    ReportAt {
        session: s,
        busses,
        history: &crate::read_pos::EMPTY,
        ordinal: crate::stamp_ord::AppliedOrd::new(0),
        pos,
        frames: 64,
        stopped,
        latency: 0,
        main_arrival: 0,
    }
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
        w.report(
            ReportAt {
                session: &s,
                busses: &busses,
                history: h,
                ordinal: crate::stamp_ord::AppliedOrd::new(ordinal),
                pos,
                frames: 64,
                stopped,
                latency: 0,
                main_arrival: 0,
            },
            std::iter::empty(),
        );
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
            w.report(
                ReportAt {
                    session: &s,
                    busses: &busses,
                    history: &h,
                    ordinal: crate::stamp_ord::AppliedOrd::new(ordinal),
                    pos,
                    frames: 512,
                    stopped: false,
                    latency: 0,
                    main_arrival: 0,
                },
                std::iter::empty(),
            );
        }
        let mut got = Vec::new();
        r.drain(&mut got);
        let starts: Vec<(StampKind, i64, bool)> =
            got.iter().filter(|x| matches!(x.kind, StampKind::Start | StampKind::End)).map(|x| (x.kind, x.ordinal.get(), x.lead_in)).collect();
        assert_eq!(starts, vec![(StampKind::Start, floor, false)], "floor {floor}");
    }
}

/// Defect A of the S4 review, the mix's half (#826): a lane that stops being named ends its write
/// where its last read was, once, at the first block that no longer names it; it is not ended again
/// when it is named again, and a still-named lane gets nothing extra. A Master and a VCA track each,
/// with a single lane dropped while the track keeps writing another, and a whole track dropped.
/// Negative control: no End for a lane the block does not name (the cached Ends only at Stop).
#[test]
fn a_lane_that_stops_being_named_ends_at_its_last_read() {
    use crate::read_pos::History;
    for master in [false, true] {
        let kind = if master { TrackKind::Master } else { TrackKind::Vca };
        let (full, one, none) = (named_as(kind, &[AutoParam::Volume, AutoParam::Mute]), named_as(kind, &[AutoParam::Volume]), named_as(kind, &[]));
        let (mut w, mut r) = StampWriter::new();
        let busses = BusTable::default();
        let mut h = History::default();
        // Blocks of 64 from 1,000: both lanes, both, then Volume only (Mute dropped), Volume only,
        // nothing (the whole track dropped), nothing, both again, then a stopped block.
        let plan: [(&Session, bool); 8] =
            [(&full, true), (&full, true), (&one, true), (&one, true), (&none, true), (&none, true), (&full, true), (&full, false)];
        let mut pos = 1_000;
        for (sess, playing) in plan {
            let ordinal = h.begin(pos, 64, playing);
            w.report(
                ReportAt {
                    session: sess,
                    busses: &busses,
                    history: &h,
                    ordinal: crate::stamp_ord::AppliedOrd::new(ordinal),
                    pos,
                    frames: 64,
                    stopped: !playing,
                    latency: 0,
                    main_arrival: 0,
                },
                std::iter::empty(),
            );
            pos += 64;
        }
        let mut got = Vec::new();
        r.drain(&mut got);
        let ends: Vec<(StampLane, Samples)> = got.iter().filter(|x| x.kind == StampKind::End).map(|x| (x.lane, x.at)).collect();
        // Mute dropped at block 2 (its last read: block 1's last sample, 1,127); Volume dropped at
        // block 4 (last read 1,255, block 3's); both ended again at the Stop (the last playing
        // block's last read, 1,447), in the order the lanes are named.
        assert_eq!(
            ends,
            vec![(StampLane::Mute, 1_127), (StampLane::Volume, 1_255), (StampLane::Volume, 1_447), (StampLane::Mute, 1_447)],
            "master {master}: {got:?}"
        );
        assert_eq!(got.iter().filter(|x| x.kind == StampKind::Stopped).count(), 1);
    }
}

/// The same through a real engine and an audio strip (#826): a track writing Volume and Mute that
/// has Mute dropped (the single lane), then the whole track dropped, then named again, with the
/// reads running on at their own pace. One End each, at the last read before the block that no
/// longer names the lane; a lane still named reports nothing extra.
/// Negative control: as the test above.
#[test]
fn an_audio_strip_lane_that_stops_being_named_ends_at_its_last_read() {
    use crate::tests::{PlanRig, add_dc_track};
    const B: usize = 256;
    let mut s = Session::default();
    s.edit.click = false;
    let t = add_dc_track(&mut s, 0.5, 100_000);
    s.track_mut(t).unwrap().mixer.writing = vec![AutoParam::Volume, AutoParam::Mute];
    s.write_serial = 1;
    let mut rig = PlanRig::new(B);
    rig.publish(&s);
    let mut rx = rig.eng.write_stamps();
    let mut pos = 0i64;
    let mut run = |rig: &mut PlanRig, n: usize| {
        for _ in 0..n {
            rig.render(pos);
            pos += B as i64;
        }
    };
    run(&mut rig, 2);
    s.track_mut(t).unwrap().mixer.writing = vec![AutoParam::Volume];
    s.write_serial = 2;
    rig.publish(&s);
    run(&mut rig, 2);
    s.track_mut(t).unwrap().mixer.writing.clear();
    s.write_serial = 3;
    rig.publish(&s);
    run(&mut rig, 2);
    s.track_mut(t).unwrap().mixer.writing = vec![AutoParam::Volume];
    s.write_serial = 4;
    rig.publish(&s);
    run(&mut rig, 1);
    let mut got = Vec::new();
    rx.drain(&mut got);
    let ends: Vec<(StampLane, Samples)> = got.iter().filter(|x| x.kind == StampKind::End).map(|x| (x.lane, x.at)).collect();
    assert_eq!(ends, vec![(StampLane::Mute, 511), (StampLane::Volume, 1_023)], "{got:?}");
}

/// Where a stage behind latency crosses the floor at a block's first sample and a new step is due
/// in that block, the crossing's Start comes before the step's Applied, and both are of the new run:
/// the Applied is the new run's (its value took effect at the floor, the run's first read), never a
/// point of the run the crossing closes. The stage reads 960 behind; the floor is source ordinal 64,
/// the first read of the block rendered at ordinal 1,024.
/// Negative control: the crossing at the first sample reported after the Applied (the old order):
/// the Applied comes first, under the old run.
#[test]
fn a_crossing_at_a_blocks_first_sample_starts_the_run_before_a_due_applied() {
    let mut r = super::stamp_rig::Rig::new(960);
    r.s.write_floor = 64;
    r.step();
    r.run_to(1_024);
    r.drain();
    r.step();
    r.block();
    let v: Vec<WriteStamp> = r.drain().into_iter().filter(|x| x.ordinal.get() == 64).collect();
    let got: Vec<(StampKind, i64, bool)> = v.iter().map(|x| (x.kind, x.ordinal.get(), x.lead_in)).collect();
    assert_eq!(got, vec![(StampKind::Start, 64, false), (StampKind::Applied, 64, false)]);
    assert_eq!(v[0].run, v[1].run, "one run");
}
