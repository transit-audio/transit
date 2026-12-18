//! ADR 0072 rule 2.12 and section 4.2, the review of the A1/H2 integration: the heard record's
//! ordinal is carried by runs of blocks keyed by output frame (`heard::OrdinalRing`), where the
//! settled text says "through segment history". This test computes the same ordinal from the
//! segment history instead, and asserts the two agree for every record, over loop wraps, a Locate,
//! a tempo split inside a block and a tempo re-anchor. Device-free: fakes, frames as time.
#![allow(clippy::unwrap_used, clippy::panic)]

use super::super::tests::{fixture_session, make};
use super::*;
use transit_mix::HeardBlock;
use transit_model::Session;
use transit_time::{Range, TICKS_PER_QUARTER as Q, TempoMap};

/// One callback of `frames` frames.
fn callback(audio: &mut Audio, frames: usize) {
    let mut buffer = vec![0.0f32; 2 * frames];
    audio.fill(&mut buffer, 2, &mut plan_bridge::callback_scope(), &mut action_lane::callback_scope()).unwrap();
}

/// The ordinal the segment history gives the record's heard sample: the segment holding its frame
/// (`timeline_map`), the ordinal of the block that began that segment (the mix's report of the
/// block keyed at the segment's first frame), plus how far the record's position lies past the
/// segment's start. `Err` when the segment does not begin where a played block began: the case in
/// which the two forms would differ.
fn from_segments(audio: &Audio, blocks: &[(u64, HeardBlock)], r: &crate::heard::HeardRecord) -> Result<Option<i64>, String> {
    let Some(seg) = audio.transport.history.segments().find(|s| s.first_output <= r.frame && r.frame < s.end_output) else {
        return Ok(None);
    };
    if !seg.playing {
        return Ok(None);
    }
    let Some((_, b)) = blocks.iter().rev().find(|(k, b)| *k == seg.first_output && b.playing) else {
        return Err(format!("segment at frame {} (position {:?}) begins where no played block began", seg.first_output, seg.session));
    };
    if b.position != seg.session.sample {
        return Err(format!("segment at frame {}: position {:?}, its block's {}", seg.first_output, seg.session, b.position));
    }
    Ok(Some(b.ordinal + (r.position.sample - seg.session.sample)))
}

/// `the_heard_ordinal_equals_the_ordinal_from_segment_history`: a 48 kHz session with a tempo
/// change inside a block (bar 2 at 150 BPM, so blocks straddle a tempo split), played looped over
/// `[0, 30,000)` in 256-frame callbacks; a Locate to 5,000 inside the loop; then the session's tempo
/// is edited while playing (a re-anchor). For every record whose heard sample was played, the
/// ordinal the record names equals the one computed from the segment history.
/// Negative control (run 2026-12-13): the ring's continuity test ignoring the position (a wrap
/// read as the run continuing): at the first wrap the record names 208, the segments 30,208.
#[test]
fn the_heard_ordinal_equals_the_ordinal_from_segment_history() {
    equal_to_segments(48_000, false);
}

/// The same with a latent path (`A` = the fake's latency) (review of the integration, N10). At a
/// converted rate (44.1 kHz under 48 kHz) this oracle does not apply as written: the converter's
/// segments do not begin at the output frame keying a rendered block (run 2026-12-13: a playing
/// segment at frame 64, position -17 99/147, before the first played block), so a segment cannot
/// be paired with the block that began it; reported to the coordinator, not asserted here.
#[test]
fn the_heard_ordinal_equals_the_ordinal_from_segment_history_behind_latency() {
    equal_to_segments(48_000, true);
}

fn equal_to_segments(rate: u32, latent: bool) {
    use transit_model::{ChannelFormat, Insert, TrackKind};
    let mut session = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
    session.edit.click = false;
    session.tempo.set_tempo(4 * Q, 150.0).unwrap();
    if latent {
        let held = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        session.track_mut(held).unwrap().mixer.inserts.push(Some(Insert::new("clap:test.latent")));
    }
    let (mut control, mut audio, _shared) = fixture_session(rate, Arc::new(session.clone()));
    callback(&mut audio, 64);
    control.service(&mut make);
    control.send_action(Command::Play { from: 0, end: None, looped: Some(Range { start: 0, end: 30_000 }) }, true).unwrap();
    let mut blocks: Vec<(u64, HeardBlock)> = Vec::new();
    let (mut checked, mut wraps, mut last) = (0, 0, 0i64);
    let plan0 = audio.transport.heard.record().plan;
    let mut plans = std::collections::BTreeSet::new();
    for k in 0..600 {
        if k == 200 {
            control.send_action(Command::Locate(5_000), true).unwrap();
        }
        if k == 400 {
            session.tempo.set_tempo(0, 90.0).unwrap();
            control.request(Arc::new(session.clone()), None).unwrap();
        }
        callback(&mut audio, 256);
        control.service(&mut make);
        blocks.push((audio.transport.heard.last_key, audio.plans.engine().heard_block()));
        let r = audio.transport.heard.record();
        plans.insert(r.plan);
        if r.position.sample < last {
            wraps += 1;
        }
        last = r.position.sample;
        match from_segments(&audio, &blocks, &r) {
            Ok(Some(want)) => {
                assert_eq!(r.ordinal, Some(want), "callback {k}: the record at frame {} position {:?}", r.frame, r.position);
                checked += 1;
            }
            Ok(None) => {}
            Err(why) => panic!("callback {k}: {why}"),
        }
    }
    if latent {
        // The latent path is in effect: a compensation entry carries `A > 0` (review round 2).
        assert!(audio.transport.heard.entries().iter().any(|c| c.latency > 0), "the latent path's compensation is in effect");
    }
    assert!(checked > 400, "records compared: {checked}");
    assert!(wraps >= 3, "the loop wrapped and the Locate jumped ({wraps})");
    assert!(plans.iter().any(|p| *p != plan0), "the tempo edit was adopted (a re-anchor): {plans:?}");
    control.retire(audio.plans, audio.actions);
}

/// A rendered block as the hook in `AudioHeard::rendered` logs it: key, frames, render ordinal,
/// render position, playing, transport epoch.
type Logged = (u64, usize, i64, i64, bool, u64);

/// The per-frame check at any rate (review of the integration, round 2, R2-1): every output frame
/// of the kept segment history (merged with the re-anchors' leads, as the record reads it), once
/// its segment is closed, against the ordinal paired from the
/// segments by render ordinal. For a playing frame `g` at `p = floor(session_at(g))`, the block is
/// the one whose `[position, position + frames)` holds `p`, the nearest by key to `g` (blocks of
/// other laps hold `p` a lap away); the ordinal is that block's
/// plus `p - position`. No such block: the frame presents what was rendered before the play (a
/// Start's lead-in), and the answer is None.
#[derive(Default)]
struct PerFrame {
    /// Every block rendered and presented (a block keyed at or before an earlier one's key
    /// discarded that one: a restart).
    log: Vec<Logged>,
    seen: usize,
    /// Blocks discarded: their render-ordinal ranges.
    discarded: Vec<(i64, i64)>,
    /// The next output frame to check.
    next: u64,
    checked: u64,
    lead: u64,
    /// Frames within two of a boundary (a segment's first or last frame) checked.
    near: u64,
    /// Boundaries met, and those whose first block's key lies before the segment's first frame.
    boundaries: u64,
    early: u64,
    /// The loop iterations of the segments that began at such an early-keyed boundary.
    early_laps: std::collections::BTreeSet<u64>,
    /// The last frame checked with an ordinal, and that ordinal.
    last: Option<(u64, i64)>,
    /// Render ordinals rendered but never presented: between two consecutive presented frames
    /// whose ordinals jump by more than a frame's worth (a restart dropped the converter's input).
    skipped: Vec<(i64, i64)>,
}

impl PerFrame {
    /// The block holding render position `p`, nearest by key to `g` (of any epoch: the render's
    /// wrap opens the new epoch at the timeline's next frame, so a segment of it can begin with
    /// the old lap's last positions, run 2026-12-13: frame 27,626 at 29,983 in epoch 2).
    fn block(&self, g: u64, p: i64, _epoch: u64) -> Option<Logged> {
        let from = self.log.partition_point(|b| b.0 + 65_536 < g);
        self.log
            .get(from..)
            .unwrap_or(&[])
            .iter()
            .take_while(|b| b.0 <= g + 65_536)
            .filter(|b| b.4 && b.3 <= p && p < b.3 + i64::try_from(b.1).unwrap())
            .min_by_key(|b| b.0.abs_diff(g))
            .copied()
    }

    /// After a callback: take the blocks it rendered, then check every frame of the newly closed
    /// segments.
    fn step(&mut self, audio: &Audio, case: &str) {
        let h = &audio.transport.heard;
        while self.seen < h.blocks_seen {
            let b = h.blocks_log[self.seen % 256];
            self.seen += 1;
            while let Some(gone) = self.log.last().copied().filter(|g| g.0 >= b.0) {
                self.log.pop();
                if gone.4 {
                    self.discarded.push((gone.2, gone.2 + i64::try_from(gone.1).unwrap()));
                }
            }
            self.log.push(b);
        }
        // The segment history as the record reads it: each re-anchor's lead from the old
        // timeline's copy (rule 2.10; run 2026-12-13: the raw history's lead-in positions at the
        // re-anchor are the new plan's, which no presented block holds).
        let mut merged = [None; 2 * crate::timeline_map::SEGMENTS];
        let n = h.plans.merge(&audio.transport.history, &mut merged);
        let segments: Vec<Segment> = merged.get(..n).unwrap_or(&[]).iter().flatten().copied().collect();
        let produced = audio.transport.timeline.next_output();
        for (i, seg) in segments.iter().enumerate() {
            let end = seg.end_output.min(produced);
            if end <= self.next {
                continue;
            }
            let first = seg.first_output.max(self.next);
            self.next = end;
            if !seg.playing {
                continue;
            }
            // A boundary: a playing segment after another playing segment (a wrap, a Locate, a
            // re-anchor), or after a stop.
            if first == seg.first_output && i > 0 {
                self.boundaries += 1;
                let p0 = seg.session_at(seg.first_output).unwrap().sample;
                // Its block begins there (a run's first block, not a segment split inside a block)
                // and was keyed before the segment's first frame: the frame before it is the one
                // the ring's key claims early.
                if self.block(seg.first_output, p0, seg.transport).is_some_and(|b| b.0 < seg.first_output && p0 - b.3 <= 2) {
                    self.early += 1;
                    self.early_laps.insert(seg.loop_iteration);
                }
            }
            for g in first..end {
                let p = seg.session_at(g).unwrap().sample;
                let want = self.block(g, p, seg.transport).map(|b| b.2 + (p - b.3));
                let got = h.ordinals.ordinal_at(g, p);
                assert_eq!(
                    got, want,
                    "{case}: output frame {g} at position {p} (segment {}..{} from {:?}, epoch {}, lap {})",
                    seg.first_output, seg.end_output, seg.session, seg.transport, seg.loop_iteration
                );
                if want.is_none() {
                    self.lead += 1;
                }
                if let Some(o) = want {
                    if let Some((f, prev)) = self.last
                        && f + 1 == g
                        && o > prev + 3
                    {
                        self.skipped.push((prev + 1, o));
                    }
                    self.last = Some((g, o));
                }
                if g < seg.first_output + 3 || g + 3 > seg.end_output {
                    self.near += 1;
                }
                self.checked += 1;
            }
        }
    }
}

/// The loop's end: a length whose output frames at a converted rate carry a fraction that varies
/// lap to lap (30,001 render samples are 27,563.42 frames at 44.1 kHz under 48 kHz), so the
/// crossing's fraction rounds down on several laps, not on every other one or none.
const LOOP_END: i64 = 30_001;

/// Plays a session at `device` under a `render` session rate, looped over `[0, LOOP_END)` with a
/// tempo change inside a block, in `frames`-frame callbacks (about 16 laps); a Locate to 5,000 a
/// third of the way through and a tempo re-anchor two thirds through; checks every frame.
fn per_frame(device: u32, render: u32, frames: usize, latent: bool) -> PerFrame {
    use transit_model::{ChannelFormat, Insert, TrackKind};
    let case = format!("device {device} under {render}, {frames}-frame callbacks, latent {latent}");
    let mut session =
        Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), sample_rate: transit_time::SampleRate::new(render).unwrap(), ..Session::default() };
    session.edit.click = false;
    session.tempo.set_tempo(4 * Q, 150.0).unwrap();
    if latent {
        let held = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        session.track_mut(held).unwrap().mixer.inserts.push(Some(Insert::new("clap:test.latent")));
    }
    let (mut control, mut audio, _shared) = super::super::tests::fixture_rates(device, render, Arc::new(session.clone()), 1);
    callback(&mut audio, 64);
    control.service(&mut make);
    control.send_action(Command::Play { from: 0, end: None, looped: Some(Range { start: 0, end: LOOP_END }) }, true).unwrap();
    let n = 460_800 / frames;
    let mut check = PerFrame::default();
    for k in 0..n {
        if k == n / 3 {
            control.send_action(Command::Locate(5_000), true).unwrap();
        }
        if k == 2 * n / 3 {
            session.tempo.set_tempo(0, 90.0).unwrap();
            control.request(Arc::new(session.clone()), None).unwrap();
        }
        callback(&mut audio, frames);
        control.service(&mut make);
        check.step(&audio, &case);
    }
    if latent {
        assert!(audio.transport.heard.entries().iter().any(|c| c.latency > 0), "{case}: the latent path's compensation is in effect");
    }
    assert!(check.checked > 400_000, "{case}: frames checked {}", check.checked);
    assert!(check.boundaries >= 4, "{case}: boundaries met {}", check.boundaries);
    assert!(check.near >= 4 * check.boundaries, "{case}: frames near a boundary checked {}", check.near);
    control.retire(audio.plans, audio.actions);
    check
}

/// R2-1: the heard ordinal at every output frame, at a 44.1 kHz device under a 48 kHz session and
/// the reverse, in 32-, 128- and 512-frame callbacks, behind a latent path and without one, equals
/// the ordinal paired from the segment history by render ordinal; at least one wrap or Locate had
/// its block keyed before the segment's first frame (the case the ring's keying met).
#[test]
fn the_heard_ordinal_at_every_frame_at_a_converted_rate_equals_the_segment_history() {
    for (device, render) in [(44_100, 48_000), (48_000, 44_100)] {
        let mut laps = std::collections::BTreeSet::new();
        for frames in [32, 128, 512] {
            for latent in [false, true] {
                let c = per_frame(device, render, frames, latent);
                eprintln!(
                    "{device} under {render}, {frames}, latent {latent}: {} frames, {} lead, {} boundaries ({} early, laps {:?}), {} near",
                    c.checked, c.lead, c.boundaries, c.early, c.early_laps, c.near
                );
                laps.extend(c.early_laps);
            }
        }
        // Each direction met a run boundary keyed before the segment's first frame at the first
        // wrap (lap 1) and on later laps: the frame is right on both.
        assert!(laps.contains(&1) && laps.iter().any(|l| *l >= 2), "{device} under {render}: early-keyed boundaries on laps {laps:?}");
    }
}

/// The same check at equal rates (the pairing agrees with the 48 kHz form above).
#[test]
fn the_heard_ordinal_at_every_frame_at_the_session_rate_equals_the_segment_history() {
    for frames in [32, 256, 512] {
        per_frame(48_000, 48_000, frames, true);
    }
}

/// What one discard measured (review of the integration, N7 and clearance item (d)): the blocks a
/// restart discarded (rendered, never presented) as render-ordinal ranges, the write reports the
/// mix made in them, the converter restarts at the event, the render advance at the event, and
/// the frames checked per frame around it.
#[derive(Debug)]
struct Discards {
    ranges: Vec<(i64, i64)>,
    reports: Vec<transit_mix::WriteStamp>,
    /// Every report, in order.
    all: Vec<transit_mix::WriteStamp>,
    restarts: u64,
    advanced: i64,
    checked: u64,
}

/// A 48 kHz session played at a 44.1 kHz device from `from` in 128-frame callbacks with a track
/// writing Volume in Touch; after eight callbacks either a Locate to `locate` or the tempo edited
/// from 120 to 60 BPM (a re-anchor doubling the render position); eight more callbacks. Every
/// frame is checked with [`PerFrame`].
fn discards(from: i64, locate: Option<i64>) -> Discards {
    use transit_model::{AutoParam, AutomationMode, ChannelFormat, TrackKind};
    let mut session = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
    session.edit.click = false;
    let t = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    {
        let m = &mut session.track_mut(t).unwrap().mixer;
        m.automation_mode = AutomationMode::Touch;
        m.writing = vec![AutoParam::Volume];
    }
    session.write_serial = 1;
    let (mut control, mut audio, _shared) = super::super::tests::fixture_rates(44_100, 48_000, Arc::new(session.clone()), 1);
    callback(&mut audio, 64);
    control.service(&mut make);
    control.send_action(Command::Play { from, end: None, looped: None }, true).unwrap();
    let mut check = PerFrame::default();
    let mut stamps = Vec::new();
    let (mut restarts, mut advanced) = (0, 0);
    for k in 0..16 {
        if k == 8 {
            advanced = audio.transport.render_position - from;
            restarts = audio.restarts;
            if let Some(x) = locate {
                control.send_action(Command::Locate(x), true).unwrap();
            } else {
                session.tempo = TempoMap::new(60.0, 4, 4).unwrap();
                control.request(Arc::new(session.clone()), None).unwrap();
            }
            // Adopted at the next callback, as the host's edit is.
            control.service(&mut make);
        }
        callback(&mut audio, 128);
        control.service(&mut make);
        check.step(&audio, "discard");
        control.sessions.bridge.take_write_stamps(&mut stamps);
    }
    let mut ranges = check.discarded.clone();
    ranges.extend_from_slice(&check.skipped);
    let all = stamps.clone();
    let reports = stamps
        .into_iter()
        .filter(|s| s.kind != transit_mix::StampKind::Stopped && ranges.iter().any(|(a, b)| (*a..*b).contains(&s.ordinal.get())))
        .collect();
    let out = Discards { ranges, reports, all, restarts: audio.restarts - restarts, advanced, checked: check.checked };
    control.retire(audio.plans, audio.actions);
    out
}

/// Measured (N7, clearance item (d)): a Locate at a converted rate with a block pending. Every
/// frame after it names the segment history's ordinal. Measured 2026-12-13: the restart drops 17
/// render samples (ordinals 1,098 to 1,114) rendered but never presented. The mix's End for the
/// writing lane at 1,114 lies in them; it was pinned as the defect N6 until the confirmed writes
/// (the maintainer's ruling of 2026-12-14 on the bounded design): it now arrives unheard (no point),
/// and the ride ends at the last presented read, 1,097 (position 97,097: the frames already given to
/// the device are heard), then starts at the new material (5,000). No block is discarded whole.
/// Negative control: the frontier one frame short (the last frame given to the device not counted
/// as presented): End at 1,096.
#[test]
fn a_locate_at_a_converted_rate_with_a_block_pending_measured() {
    let m = discards(96_000, Some(5_000));
    eprintln!("Locate at 44.1 kHz under 48 kHz: {m:?}");
    assert!(m.checked > 1_000, "frames checked: {m:?}");
    assert_eq!(m.restarts, 1, "the Locate restarts the converter: {m:?}");
    assert_eq!(m.ranges, vec![(1_098, 1_115)], "the samples rendered and never presented: {m:?}");
    let kinds: Vec<_> = m.reports.iter().map(|r| (r.kind, r.ordinal.get(), r.unheard)).collect();
    assert_eq!(kinds, vec![(transit_mix::StampKind::End, 1_114, true)], "the report made in them arrives unheard: {m:?}");
    let cuts: Vec<_> = m
        .all
        .iter()
        .filter(|r| !r.unheard && matches!(r.kind, transit_mix::StampKind::End | transit_mix::StampKind::Start))
        .map(|r| (r.kind, r.ordinal.get(), r.at))
        .collect();
    assert_eq!(cuts, vec![(transit_mix::StampKind::End, 1_097, 97_097), (transit_mix::StampKind::Start, 1_115, 5_000)], "{m:?}");
}

/// Measured (N7, clearance item (d)): the converter restart at a re-anchor whose lead the timeline
/// cannot represent (the target within the converter's lead of -2^40 samples, as
/// `tempo_tests::a_re_anchor_whose_lead_the_timeline_cannot_represent_restarts_the_converter`
/// sets it up), the samples it discards and the write reports made in them. Every frame names the
/// segment history's ordinal. Measured 2026-12-13 and pinned: the restart drops 17 render samples
/// (ordinals 1,098 to 1,114) rendered but never presented; no report lies in them (a re-anchor is
/// not a jump: the lane reports no End).
#[test]
fn a_re_anchor_whose_lead_cannot_be_represented_measured() {
    let near = discards(96_000, None);
    let from = (-transit_time::MAX_POSITION + 2) / 2 - near.advanced;
    let edge = discards(from, None);
    eprintln!("re-anchor near zero: {near:?}");
    eprintln!("re-anchor at the edge: {edge:?}");
    assert_eq!(near.restarts, 0, "a representable lead: the converter runs on");
    assert_eq!(edge.restarts, 1, "the edge case restarts the converter");
    assert!(edge.checked > 1_000, "frames checked: {edge:?}");
    assert!(near.ranges.is_empty(), "nothing dropped near zero: {near:?}");
    assert_eq!(edge.ranges, vec![(1_098, 1_115)], "the samples rendered and never presented: {edge:?}");
    assert!(edge.reports.is_empty(), "no report made in them: {edge:?}");
}

/// R2-1 at further ratios (review round 3, N3-1): 88.2, 96 and 192 kHz under 48 kHz and the
/// reverse, in 128-frame callbacks; every frame names the segment history's ordinal. Varispeed is
/// not exercised here (rule 2.12's note states it unmeasured).
#[test]
fn the_heard_ordinal_at_every_frame_at_higher_ratios_equals_the_segment_history() {
    for (device, render) in [(88_200, 48_000), (96_000, 48_000), (192_000, 48_000), (48_000, 88_200), (48_000, 96_000), (48_000, 192_000)] {
        let c = per_frame(device, render, 128, false);
        eprintln!("{device} under {render}: {} frames, {} boundaries ({} early, laps {:?})", c.checked, c.boundaries, c.early, c.early_laps);
    }
}
