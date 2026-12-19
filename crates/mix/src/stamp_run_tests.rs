//! ADR 0073 rule 3.10 as amended 2026-12-13, item 5, the run identity and the losses: every report
//! carries its track's run; the mix changes it where a run begins (a Start, a new play), after a
//! report it could not deliver, and when told so from outside; every End a Stop owes and could not
//! keep is counted.
#![allow(clippy::unwrap_used)]

use super::stamp_rig::Rig;
use super::*;

/// The reports of one track, without the Stopped ones.
fn lanes(v: &[WriteStamp]) -> Vec<WriteStamp> {
    v.iter().copied().filter(|x| x.kind != StampKind::Stopped).collect()
}

/// Every run begins at a Start: over a loop with wraps, consecutive reports share a run except
/// where the later one is a Start; a new play begins a new run; no report has run 0.
/// Negative control: no new run at a Start (`lanes`' push without `fresh`).
#[test]
fn a_run_begins_at_every_start_and_at_a_new_play() {
    let mut r = Rig::new(0);
    r.looped = Some(8_192);
    let mut got = Vec::new();
    for _ in 0..40 {
        r.step();
        r.block();
        got.extend(r.drain());
    }
    r.stopped_block();
    let first_play = lanes(&got).len();
    got.extend(r.drain());
    for _ in 0..4 {
        r.step();
        r.block();
        got.extend(r.drain());
    }
    let v = lanes(&got);
    assert!(v.iter().all(|x| x.run != 0), "every report names its run");
    assert!(v.iter().filter(|x| x.kind == StampKind::Start).count() >= 2, "the loop wraps");
    for (j, w) in v.windows(2).enumerate() {
        let new_play = j + 1 == first_play + 1;
        let changes = w[1].run != w[0].run;
        let want = w[1].kind == StampKind::Start || new_play;
        assert_eq!(changes, want, "report {}: {:?} after {:?}", j + 1, w[1], w[0]);
    }
}

/// A report the ring cannot hold is counted and breaks its track's run: the first report delivered
/// after the loss names another run than the last one delivered before it.
/// Negative control: `StampWriter::emit` without the new run on a failed push.
#[test]
fn a_report_the_ring_cannot_hold_breaks_its_run() {
    let mut r = Rig::sized(0, 64);
    for _ in 0..WRITE_STAMPS + 40 {
        r.step();
        r.block();
    }
    let before = r.drain();
    assert_eq!(before.len(), WRITE_STAMPS, "the ring filled");
    assert!(r.rx.dropped() >= 40, "the losses are counted: {}", r.rx.dropped());
    r.step();
    r.block();
    let after = r.drain();
    assert_ne!(after[0].run, before[WRITE_STAMPS - 1].run, "the run is broken across the loss");
}

/// [`MixEngine::break_write_runs`] reports nothing and breaks every track's run.
/// Negative control: `StampWriter::break_runs` doing nothing.
#[test]
fn breaking_the_runs_from_outside_reports_nothing_and_breaks_every_run() {
    let mut r = Rig::new(0);
    r.step();
    r.block();
    let a = r.drain();
    r.rig.eng.break_write_runs();
    assert!(r.drain().is_empty(), "nothing reported");
    r.step();
    r.block();
    let b = r.drain();
    assert_ne!(a.last().unwrap().run, b[0].run, "the next report begins a new run");
}

/// Item 5: an End a Stop owes that did not fit the preallocated Stop-end storage is counted as
/// dropped at the Stop (where it would have gone), beside any the ring could not hold.
/// Negative control: the old guard (an End that does not fit is skipped silently): 1 counted.
#[test]
fn an_end_the_stop_storage_could_not_keep_is_counted() {
    let (mut w, mut rx) = StampWriter::new();
    let x = WriteStamp::new(StampKind::End, 1, TrackId(1), StampLane::Volume, 0, SourceOrd::PLAY_START);
    for _ in 0..WRITE_STAMPS + 2 {
        w.cache_end(1, x);
    }
    w.playing = true;
    w.stopped();
    let mut v = Vec::new();
    rx.drain(&mut v);
    assert_eq!(v.len(), WRITE_STAMPS, "the kept Ends filled the ring");
    // Two Ends that did not fit, and the Stopped report the full ring could not hold.
    assert_eq!(rx.dropped(), 3);
}

/// #826's closure (a lane that stops being named ends at its cached End) through the shared path:
/// an End the ring cannot hold is counted and breaks every run, so nothing a lane writes later
/// continues a run across the lost cut.
/// Negative control: the failed push ignored (the base's closure): the epoch stays.
#[test]
fn an_unnamed_lanes_end_the_ring_cannot_hold_breaks_every_run() {
    let (mut w, rx) = StampWriter::new();
    let x = WriteStamp::new(StampKind::End, 1, TrackId(1), StampLane::Volume, 0, SourceOrd::PLAY_START);
    for _ in 0..WRITE_STAMPS {
        assert!(w.push(x));
    }
    w.prev.push(x);
    let epoch = w.epoch;
    w.end_unnamed();
    assert_eq!(rx.dropped(), 1, "counted");
    assert_ne!(w.epoch, epoch, "every run is broken");
}

/// Each Master and VCA track has its own run. With the master and one or two VCAs writing beside
/// an audio track across loop wraps (and the floor crossing of the audio track's stage, 960
/// behind), each track's run changes exactly at its own Starts: never because another bus track's
/// run began, so no End of one arrives under a run the interface would take as a cut.
/// Negative control: one run shared by every Master and VCA track (S4's first form).
#[test]
fn every_master_and_vca_track_has_its_own_run() {
    for vcas in [1usize, 2] {
        let mut r = Rig::new(960);
        r.looped = Some(8_192);
        if r.s.tracks.iter().all(|t| t.kind != TrackKind::Master) {
            r.s.add_track(TrackKind::Master, transit_model::ChannelFormat::Stereo, None);
        }
        for _ in 0..vcas {
            r.s.add_track(TrackKind::Vca, transit_model::ChannelFormat::Stereo, None);
        }
        for t in r.s.tracks.iter_mut().filter(|t| matches!(t.kind, TrackKind::Master | TrackKind::Vca)) {
            t.mixer.writing = vec![AutoParam::Volume];
        }
        let mut got = Vec::new();
        for _ in 0..40 {
            r.step();
            r.block();
            got.extend(r.drain());
        }
        let ids: Vec<TrackId> = r.s.tracks.iter().filter(|t| !t.mixer.writing.is_empty()).map(|t| t.id).collect();
        assert_eq!(ids.len(), 2 + vcas, "the audio track, the master and {vcas} VCA(s) write");
        for id in ids {
            let v: Vec<WriteStamp> = lanes(&got).into_iter().filter(|x| x.track == id).collect();
            assert!(v.iter().filter(|x| x.kind == StampKind::Start).count() >= 2, "{vcas}: track {id:?} wraps");
            for w in v.windows(2) {
                assert_eq!(w[1].run != w[0].run, w[1].kind == StampKind::Start, "{vcas}: track {id:?}: {:?} after {:?}", w[1], w[0]);
            }
        }
    }
}

/// As many Master and VCA tracks as the session has keep their own runs (main writes every one
/// from the playhead, with no cap). The master and 70 VCAs write across loop wraps: every one
/// reports, each one's run changes exactly at its own Starts, and nothing is dropped.
/// Negative control: the storage capped at 64 tracks (`BusRuns::prepare` taking 64).
#[test]
fn every_master_and_vca_track_keeps_its_run_however_many_there_are() {
    let mut r = Rig::new(0);
    r.looped = Some(8_192);
    if r.s.tracks.iter().all(|t| t.kind != TrackKind::Master) {
        r.s.add_track(TrackKind::Master, transit_model::ChannelFormat::Stereo, None);
    }
    for _ in 0..70 {
        r.s.add_track(TrackKind::Vca, transit_model::ChannelFormat::Stereo, None);
    }
    for t in r.s.tracks.iter_mut().filter(|t| matches!(t.kind, TrackKind::Master | TrackKind::Vca)) {
        t.mixer.writing = vec![AutoParam::Volume];
    }
    let mut got = Vec::new();
    for _ in 0..40 {
        r.step();
        r.block();
        got.extend(r.drain());
    }
    assert_eq!(r.rx.dropped(), 0, "nothing is dropped");
    let ids: Vec<TrackId> = r.s.tracks.iter().filter(|t| matches!(t.kind, TrackKind::Master | TrackKind::Vca)).map(|t| t.id).collect();
    assert_eq!(ids.len(), 71);
    for id in ids {
        let v: Vec<WriteStamp> = lanes(&got).into_iter().filter(|x| x.track == id).collect();
        assert!(v.iter().filter(|x| x.kind == StampKind::Start).count() >= 2, "track {id:?} reports and wraps");
        for w in v.windows(2) {
            assert_eq!(w[1].run != w[0].run, w[1].kind == StampKind::Start, "track {id:?}: {:?} after {:?}", w[1], w[0]);
        }
    }
}

/// The latest run among `id`'s reports in `v`.
fn run_of(v: &[WriteStamp], id: TrackId) -> u64 {
    v.iter().rev().find(|x| x.track == id).unwrap().run
}

/// The per-track break beside the global one (a discontinuity that only one track's reports
/// crossed): [`MixEngine::break_track_runs`] reports nothing and gives that track's next report a
/// new run, while every other track's run goes on. An audio track and a VCA both report a step at
/// every block; the audio track's run is broken, then the VCA's.
/// Negative controls: the break doing nothing (the broken track's run goes on); the break breaking
/// every track's run (the other track's run changes).
#[test]
fn breaking_one_tracks_run_leaves_every_other_run() {
    let mut r = Rig::new(0);
    let v = r.s.add_track(TrackKind::Vca, transit_model::ChannelFormat::Stereo, None);
    r.s.track_mut(v).unwrap().mixer.writing = vec![AutoParam::Volume];
    r.step();
    r.block();
    let mut before = r.drain();
    let t = r.s.tracks.iter().find(|x| x.kind == TrackKind::Audio).unwrap().id;
    for (broken, kept) in [(t, v), (v, t)] {
        r.rig.eng.break_track_runs(broken);
        assert!(r.drain().is_empty(), "nothing reported");
        r.step();
        r.block();
        let after = r.drain();
        assert_ne!(run_of(&after, broken), run_of(&before, broken), "{broken:?} begins a new run");
        assert_eq!(run_of(&after, kept), run_of(&before, kept), "{kept:?}'s run goes on");
        before = after;
    }
}
