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
    assert!(checked > 400, "records compared: {checked}");
    assert!(wraps >= 3, "the loop wrapped and the Locate jumped ({wraps})");
    assert!(plans.iter().any(|p| *p != plan0), "the tempo edit was adopted (a re-anchor): {plans:?}");
    control.retire(audio.plans, audio.actions);
}
