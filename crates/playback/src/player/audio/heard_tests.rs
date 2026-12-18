//! ADR 0072 H1 through the callback: the heard record is computed once per callback, in its last
//! chunk, without allocating, and each block's compensation is keyed before it renders.
#![allow(clippy::unwrap_used)]

use super::super::tests::{fakes::LATENT, fixture, fixture_generation, fixture_session, make};
use super::*;
use crate::device_clock::ClockMap;
use transit_model::Session;
use transit_rt::testing::measure;

/// One device callback of `frames` frames delivered in chunks of `chunk` frames, as the adapter
/// does when the callback is larger than its scratch: one callback scope, `rest` set per chunk.
fn callback(audio: &mut Audio, frames: usize, chunk: usize) {
    let mut plans = plan_bridge::callback_scope();
    let mut actions = action_lane::callback_scope();
    let mut buffer = [0.0f32; 2 * 1024];
    let mut done = 0;
    while done < frames {
        let n = chunk.min(frames - done);
        plans.set_rest(frames - done - n);
        audio.fill(&mut buffer[..2 * n], 2, &mut plans, &mut actions).unwrap();
        done += n;
    }
}

/// `the_heard_record_is_published_once_per_callback_without_allocating`: callbacks split into
/// several scratch chunks compute and publish one record each, from the last chunk; the `consumed`
/// calls before each block publish nothing; nothing is allocated. Negative control: publishing in
/// every chunk (dropping the `rest == 0` test in `fill_inner`) counts one record per chunk.
#[test]
fn the_heard_record_is_published_once_per_callback_without_allocating() {
    let (mut control, mut audio, _shared) = fixture(48_000);
    let (input, mut output) = triple_buffer::triple_buffer(&crate::heard::HeardPublication::none());
    audio.set_heard(input);
    callback(&mut audio, 64, 64);
    control.service(&mut make);
    control.send_action(Command::Play { from: 1_000, end: None, looped: None }, true).unwrap();
    let before = audio.transport.heard.computed;
    let ((), heap) = measure(|| {
        for _ in 0..8 {
            // 1,000 frames in chunks of 300: four chunks and two blocks of 512 per callback.
            callback(&mut audio, 1_000, 300);
        }
    });
    assert!(heap.is_zero(), "{heap:?}");
    assert_eq!(audio.transport.heard.computed - before, 8, "one record per callback, whatever its chunks and blocks");
    let published = *output.read();
    let record = published.record;
    assert!(record.playing);
    assert_eq!(published.ring.entries(), audio.transport.heard.entries(), "the ring goes with the record");
    assert_eq!(record.generation, 1);
    assert_eq!(record, audio.transport.heard.record(), "the record published is the record computed");
    control.retire(audio.plans, audio.actions);
}

/// `the_compensation_key_is_taken_before_the_block_renders`, through the callback at equal rates:
/// with 256-frame callbacks (one block each), the block rendered when the transport has consumed to
/// frame `k` is keyed `k`, the frame presenting its first sample. Negative control: the key taken
/// after the render (`ahead_after(pending, step)`) is one block late.
#[test]
fn the_compensation_key_is_taken_before_the_block_renders() {
    let (mut control, mut audio, _shared) = fixture(48_000);
    callback(&mut audio, 64, 64);
    control.service(&mut make);
    let start = audio.transport.timeline.next_output();
    for k in 0..4u64 {
        let next = audio.transport.timeline.next_output();
        assert_eq!(next, start + k * 256);
        callback(&mut audio, 256, 256);
        let newest = *audio.transport.heard.entries().last().unwrap();
        assert!(newest.key <= next, "the newest entry is keyed at or before the block's first frame");
        assert_eq!(audio.transport.heard.last_key, next, "keyed at the frame presenting its first sample");
    }
    control.retire(audio.plans, audio.actions);
}

/// `heard_position_without_a_presentation_map_is_approximate`: with no fitted map the presented
/// frame is the callback's first output frame less the newest valid stamp's claimed delay (none:
/// nothing), and every record is approximate. Negative control: treating the fallback as exact.
#[test]
fn heard_position_without_a_presentation_map_is_approximate() {
    let (mut control, mut audio, _shared) = fixture(48_000);
    callback(&mut audio, 64, 64);
    control.service(&mut make);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    for _ in 0..4 {
        callback(&mut audio, 512, 512);
    }
    assert!(audio.transport.clock_map.is_none());
    assert!(audio.transport.heard.record().approximate, "no map, no earlier stamp");
    // A stamp claiming 256 frames (5.333 ms at 48 kHz) of output delay moves the presented frame back.
    let mut plans = plan_bridge::callback_scope();
    plans.set_output_delay(crate::device_clock::Stamp {
        host_callback_ns: 0,
        backend_callback_ns: 0,
        backend_frame_ns: 5_333_334,
        quality: crate::device_clock::Quality::BackendEstimate,
        offset_uncertainty_ns: None,
        discontinuity: false,
    });
    let mut buffer = [0.0f32; 1024];
    audio.fill(&mut buffer, 2, &mut plans, &mut action_lane::callback_scope()).unwrap();
    let record = audio.transport.heard.record();
    assert!(record.approximate);
    assert_eq!(record.output_delay_ns, Some(5_333_334));
    control.retire(audio.plans, audio.actions);
}

/// The stamps' claimed output delay of the scripted clock: 256 frames at 48 kHz.
const DELAY_FRAMES: u64 = 256;

/// Review N1 on rule 2.4: the presented frame without a map and with one agree at the handover.
/// 48 kHz, 512-frame callbacks, every stamp claiming 256 frames (5.333 ms) of output delay, `A` =
/// 0. Twelve callbacks run with no fitted map (rule 2.4: the callback's first output frame less
/// the claimed delay), then the map is acquired (definition 2: the frame presented at the
/// callback's host time, its first frame less 256). Once the Start's hold has released, the heard
/// position steps by exactly 512 at every callback, across the handover too: it never stalls and
/// never steps back, and the records are approximate before the map and exact after it. Negative
/// control (run 2026-12-12 on the code before the fix, with this test's first version, one chunk
/// per callback): the unmapped form taken from the callback's end (`next_output` less the delay)
/// is one callback later than the mapped form, so the record stalls for one callback when the map
/// is acquired ("5888 then 5888", a step of 0 at the handover). Each callback comes in two chunks,
/// so the unmapped form counts back from the first chunk's first frame; control (run 2026-12-12):
/// `callback_start` keeping the last chunk's frame steps by 256 at the handover ("5632 then 5888").
#[test]
fn the_heard_position_is_continuous_when_the_map_is_acquired() {
    const FRAMES: usize = 512;
    let stamp = crate::device_clock::Stamp {
        host_callback_ns: 0,
        backend_callback_ns: 0,
        backend_frame_ns: 5_333_334,
        quality: crate::device_clock::Quality::BackendEstimate,
        offset_uncertainty_ns: None,
        discontinuity: false,
    };
    let (mut control, mut audio, _shared) = fixture(48_000);
    callback(&mut audio, 64, 64);
    control.service(&mut make);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    let mut records = Vec::new();
    for k in 0..24 {
        let mapped = k >= 12;
        if mapped {
            script_clock(&mut audio, 0);
        }
        assert_eq!(audio.transport.clock_map.is_some(), mapped);
        // Each callback in two chunks of 256, as the adapter delivers a callback larger than its
        // scratch: one callback scope, `rest` set per chunk.
        let mut plans = plan_bridge::callback_scope();
        let mut actions = action_lane::callback_scope();
        plans.set_output_delay(stamp);
        let mut buffer = [0.0f32; FRAMES];
        for rest in [FRAMES / 2, 0] {
            plans.set_rest(rest);
            audio.fill(&mut buffer, 2, &mut plans, &mut actions).unwrap();
        }
        let r = audio.transport.heard.record();
        assert_eq!(r.approximate, !mapped, "callback {k}: approximate exactly while no map is fitted");
        records.push(r.position.sample);
    }
    // The first callback whose record has moved past the start, then every step after it.
    let moved = records.iter().position(|&p| p > 0).expect("the heard position moved");
    assert!(moved < 6, "the Start's hold released well before the handover ({moved})");
    for (k, pair) in records.windows(2).enumerate().skip(moved) {
        let (callback, before, after) = (k + 1, pair[0], pair[1]);
        let when = if callback == 12 { "the map acquired" } else { "steady" };
        assert_eq!(after - before, FRAMES as i64, "callback {callback} ({when}): the heard position steps one callback, {before} then {after}");
    }
    control.retire(audio.plans, audio.actions);
}

/// A session at 120 BPM: an instrument track playing one unit click (the fake `clap:test.impulse`)
/// at beat 3 (48,000 samples) and, when `latent`, a track holding the fake `clap:test.latent`
/// (`LATENT` samples), so the plan's compensation `A` is `LATENT`. With `master` the latent insert
/// sits on a master track instead, and delay compensation is off.
fn click_session(latent: bool, master: bool) -> (Arc<Session>, i64) {
    use transit_midi::{Note, Sequence};
    use transit_model::{ChannelFormat, Clip, ClipId, Insert, TrackKind};
    use transit_time::TICKS_PER_QUARTER as Q;
    let mut s = Session::default();
    s.tempo.set_tempo(0, 120.0).unwrap();
    s.edit.click = false;
    let sr = s.sample_rate;
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let note = Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 2 * Q, length: Q / 4 };
    let end = s.tempo.tick_to_samples(64 * Q, sr);
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::midi(ClipId(1), "click", 0, end, Sequence { notes: vec![note].into(), ..Default::default() }));
    tr.instrument = Some(Insert::new("clap:test.impulse"));
    if latent {
        let held = s.add_track(if master { TrackKind::Master } else { TrackKind::Audio }, ChannelFormat::Stereo, None);
        s.track_mut(held).unwrap().mixer.inserts.push(Some(Insert::new("clap:test.latent")));
    }
    if master {
        s.edit.delay_compensation = false;
    }
    let at = s.tempo.tick_to_samples(2 * Q, sr);
    (Arc::new(s), at)
}

/// Scripts the output clock for the next callback: frame `F` is presented `DELAY_FRAMES` after the
/// host time `F / 48 kHz` at which the backend renders it, and the callback runs at the host time
/// of its first frame. So the frame presented at the callback's host time is its first frame less
/// `DELAY_FRAMES` (definition 2). `shift` moves the whole line later by that many frames (a refit).
fn script_clock(audio: &mut Audio, shift: u64) {
    let ns = 1e9 / 48_000.0;
    let key = audio.transport.clock_key;
    let next = audio.transport.timeline.next_output();
    audio.transport.clock_map = Some(ClockMap::linear_for_test(key, ((DELAY_FRAMES + shift) as f64 * ns).round() as u64, 48_000));
    audio.transport.clock_now = Some((next as f64 * ns).round() as u64);
}

/// One 256-frame callback with the clock scripted: the frame presented at its host time and the
/// output frame of the click's first sample in it, if any.
fn scripted(audio: &mut Audio, shift: u64) -> (u64, Option<u64>) {
    script_clock(audio, shift);
    let next = audio.transport.timeline.next_output();
    let mut buffer = [0.0f32; 2 * 256];
    audio.fill(&mut buffer, 2, &mut plan_bridge::callback_scope(), &mut action_lane::callback_scope()).unwrap();
    let click = buffer.as_chunks::<2>().0.iter().position(|f| f[0] > 0.5).map(|i| next + i as u64);
    (next.saturating_sub(DELAY_FRAMES + shift), click)
}

/// `heard_position_subtracts_compensation_and_the_stamped_output_delay` (#788's reproduction): a
/// click through a path compensated by `A` = 960 samples, on a stream whose stamps claim 256 frames
/// of output delay. At every callback after the click was presented, the heard position is the
/// click's session position plus the frames since it was presented, to the frame and exact; so
/// at the host time the click's first sample is presented, the heard position is the click.
/// Negative control: the walk-back by 0 (`A(f)` ignored) puts the heard position 960 later.
#[test]
fn heard_position_subtracts_compensation_and_the_stamped_output_delay() {
    let (session, at) = click_session(true, false);
    let (mut control, mut audio, _shared) = fixture_session(48_000, session);
    scripted(&mut audio, 0);
    control.service(&mut make);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    let mut presented = None;
    let mut checked = 0;
    for _ in 0..600 {
        let (f, click) = scripted(&mut audio, 0);
        presented = presented.or(click);
        let Some(p) = presented.filter(|p| f >= *p) else { continue };
        let r = audio.transport.heard.record();
        assert!(!r.approximate, "f {f}: exact");
        assert_eq!(r.position.sample, at + (f - p) as i64, "f {f}: the click ({at}) presented at {p}");
        checked += 1;
    }
    assert!(presented.is_some() && checked > 10, "the click sounded and was heard ({checked} records)");
    assert_eq!(audio.plans.engine().heard_block().latency, LATENT, "A is the latent path's");
    control.retire(audio.plans, audio.actions);
}

/// `with_compensation_off_the_heard_position_follows_the_master_chain`, the Player's half: a master
/// insert of latency M = 960 with compensation off; the heard position is the session position at
/// the presented frame less M (the render position less M less the stamped delay), and every
/// record is approximate. Negative control: `engine.latency` (0) in place of M in the ring.
#[test]
fn with_compensation_off_the_heard_position_follows_the_master_chain_through_the_callback() {
    let (session, _) = click_session(true, true);
    let (mut control, mut audio, _shared) = fixture_session(48_000, session);
    scripted(&mut audio, 0);
    control.service(&mut make);
    control.send_action(Command::Play { from: 10_000, end: None, looped: None }, true).unwrap();
    for k in 0..40 {
        let (f, _) = scripted(&mut audio, 0);
        if k < 20 {
            continue;
        }
        let r = audio.transport.heard.record();
        let presented = crate::heard::position_at(&audio.transport.history, f).unwrap().sample;
        assert!(r.approximate, "compensation off: approximate");
        assert_eq!(r.position.sample, presented - LATENT as i64, "M behind the presented position");
    }
    control.retire(audio.plans, audio.actions);
}

/// `a_backward_refit_still_finds_its_compensation_entry` and
/// `the_shown_heard_frame_never_decreases_under_a_refit` through the callback: the map is refitted
/// 400 frames later mid-play (more than one 256-frame callback), so the presented frame steps back; the record keeps its heard frame
/// (never backward), its compensation entry is still found (the record stays exact), and it moves
/// on once the computed frame passes the shown one. Negative control: showing every computed
/// record (dropping `Decision::Keep`) moves the heard frame back.
#[test]
fn a_backward_refit_through_the_callback_keeps_the_heard_frame_and_its_entry() {
    let (session, _) = click_session(true, false);
    let (mut control, mut audio, _shared) = fixture_session(48_000, session);
    scripted(&mut audio, 0);
    control.service(&mut make);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    let (mut last, mut last_f, mut kept) = (0, 0, 0);
    for k in 0..60u64 {
        // A refit 400 frames later: more than one callback, so the presented frame steps back.
        let (f, _) = scripted(&mut audio, if k < 30 { 0 } else { 400 });
        let r = audio.transport.heard.record();
        assert!(r.frame >= last, "callback {k}: the heard frame never decreases ({} after {last})", r.frame);
        if f < last_f {
            assert_eq!(r.frame, last, "callback {k}: the presented frame stepped back, the shown record is kept");
            kept += 1;
        }
        if k > 10 {
            assert!(!r.approximate, "callback {k}: the entry is found after the refit");
        }
        (last, last_f) = (r.frame, f);
    }
    assert!(kept > 0, "the refit stepped the presented frame back at least once");
    assert!(last > 30 * 256, "the record moved on after the refit");
    control.retire(audio.plans, audio.actions);
}

/// `a_start_shows_its_position_until_its_frame_is_heard`, through the callback (equal rates, the
/// scripted clock's 256 frames of output delay): after Play the record shows the start's own
/// position until the frame presenting it is heard, never the parked position before it, and the
/// shown position never decreases. Negative control: no boundary at the Start record (the
/// walk-back then reads the parked position, 0).
#[test]
fn a_start_shows_its_position_until_its_frame_is_heard() {
    let (mut control, mut audio, _shared) = fixture(48_000);
    scripted(&mut audio, 0);
    control.service(&mut make);
    for _ in 0..4 {
        scripted(&mut audio, 0);
    }
    control.send_action(Command::Play { from: 7_000, end: None, looped: None }, true).unwrap();
    scripted(&mut audio, 0);
    let first = audio.transport.heard.record();
    assert_eq!(first.position.sample, 7_000, "the start's own position first, not the parked 0");
    let mut last = first.position.sample;
    for _ in 0..20 {
        scripted(&mut audio, 0);
        let p = audio.transport.heard.record().position.sample;
        assert!(p >= last, "{p} after {last}");
        last = p;
    }
    assert!(last > 7_000);
    control.retire(audio.plans, audio.actions);
}

/// `a_new_stream_generation_restarts_the_heard_record`: a device change or a buffer-size change is
/// a new `Audio` on a new clock key; its records name its own generation and its shown frame
/// starts again (a frame of the old generation is never compared with one of the new). No
/// mutation of the code can fail it: each `Audio` makes its own heard state, so a carried shown
/// frame cannot be written; the test pins that the generation is named and the frame is the new
/// generation's.
#[test]
fn a_new_stream_generation_restarts_the_heard_record() {
    let mut frames = Vec::new();
    for generation in [1u64, 2] {
        let (mut control, mut audio, _shared) = fixture_generation(48_000, Arc::new(Session::default()), generation);
        callback(&mut audio, 64, 64);
        control.service(&mut make);
        control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
        for _ in 0..(if generation == 1 { 40 } else { 2 }) {
            callback(&mut audio, 256, 256);
        }
        let r = audio.transport.heard.record();
        assert_eq!(r.generation, generation);
        frames.push(r.frame);
        control.retire(audio.plans, audio.actions);
    }
    assert!(frames[1] < frames[0], "the new generation's heard frame starts again: {frames:?}");
}

/// Rule 2.3 with definition 4, through the callback: a Start from stopped opens no interval, and
/// neither does a quick Stop then Play; every compensation entry stays exact. Negative control:
/// `reset` not seeding the lines (the Play after the Stop appends an approximate entry).
#[test]
fn a_start_from_stopped_and_a_quick_stop_then_play_open_no_interval() {
    let (session, _) = click_session(true, false);
    let (mut control, mut audio, _shared) = fixture_session(48_000, session);
    callback(&mut audio, 64, 64);
    control.service(&mut make);
    for _ in 0..4 {
        callback(&mut audio, 256, 256);
    }
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    for _ in 0..8 {
        callback(&mut audio, 256, 256);
    }
    control.stop().unwrap();
    callback(&mut audio, 256, 256);
    control.send_action(Command::Play { from: 20_000, end: None, looped: None }, true).unwrap();
    for _ in 0..8 {
        callback(&mut audio, 256, 256);
    }
    assert!(audio.transport.heard.entries().iter().all(|e| !e.approximate), "{:?}", audio.transport.heard.entries());
    control.retire(audio.plans, audio.actions);
}

/// The callback's entry takes the mix's per-strip gap count (review r1, `report.gaps` in
/// `AudioHeard::rendered`): a block in which two strips resumed from a gap appends an entry whose
/// `gaps` is 2 and whose bound is unknown; a later resume of one strip inside the same interval
/// makes it 3. Driven at the entry point the callback calls after each render. Negative control:
/// `rendered` passing the per-block flag (`report(.., report.gap, ..)`) gives 1, then 2.
#[test]
fn two_strips_resuming_in_one_block_count_two_gaps_in_the_callbacks_entry() {
    use transit_mix::HeardBlock;
    let mut heard = AudioHeard::new(512, 1);
    let steady = HeardBlock { changed: false, gap: false, gaps: 0, s: 500, latency: 960, compensated: true, ..HeardBlock::default() };
    heard.rendered(0, 512, steady);
    heard.rendered(512, 512, HeardBlock { changed: true, gap: true, gaps: 2, ..steady });
    let e = *heard.entries().last().unwrap();
    assert_eq!((e.key, e.gaps, e.unknown, e.approximate), (512, 2, true, true), "two strips resumed in one block");
    heard.rendered(1_024, 512, HeardBlock { changed: true, gap: true, gaps: 1, ..steady });
    assert_eq!(heard.entries().last().unwrap().gaps, 3, "a third resume inside the same interval");
}

/// `a_discarded_block_removes_its_compensation_entry` through the callback at a converted rate (48 kHz
/// on 44.1 kHz): a plug-in whose figure changes every block (`clap:test.varlat3`) makes every block
/// its own entry; a Locate serviced with a block pending restarts the converter, so the pending
/// block's entry names frames that are never presented. The fresh block is keyed at the restart
/// frame, no entry is keyed after it, and the keys stay strictly increasing. Negative control:
/// appending without removing entries at or after the new key leaves the discarded one.
#[test]
fn a_discarded_block_removes_its_compensation_entry_through_the_callback() {
    use std::sync::atomic::Ordering as AtomicOrdering;
    use transit_model::{ChannelFormat, Insert, TrackKind};
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().mixer.inserts.push(Some(Insert::new("clap:test.varlat3")));
    let (mut control, mut audio, _shared) = fixture_session(44_100, Arc::new(s));
    callback(&mut audio, 64, 64);
    control.service(&mut make);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    for k in 0..12 {
        super::super::tests::fakes::VARLAT3.store(100 + k % 5, AtomicOrdering::Relaxed);
        callback(&mut audio, 300, 300);
    }
    // One-frame callbacks until the converter has rendered a block whose first frame is not yet
    // presented (it renders a block as soon as its taps reach into it, ahead of presenting it).
    let mut found = false;
    for k in 0..4_000 {
        super::super::tests::fakes::VARLAT3.store(100 + k % 5, AtomicOrdering::Relaxed);
        callback(&mut audio, 1, 1);
        if audio.pending > 0 && audio.transport.heard.last_key > audio.transport.timeline.next_output() {
            found = true;
            break;
        }
    }
    assert!(found, "a pending block not yet presenting");
    let pending_key = audio.transport.heard.last_key;
    let restart = audio.transport.timeline.next_output();
    assert!(audio.transport.heard.entries().iter().any(|e| e.key == pending_key), "its entry was appended");
    control.send_action(Command::Locate(20_000), true).unwrap();
    callback(&mut audio, 1, 1);
    let keys: Vec<u64> = audio.transport.heard.entries().iter().map(|e| e.key).collect();
    assert_eq!(audio.transport.heard.last_key, restart, "the fresh block is keyed at the restart frame");
    assert!(keys.windows(2).all(|w| w[0] < w[1]), "strictly increasing: {keys:?}");
    assert!(keys.iter().all(|&k| k <= restart), "no entry of the discarded block ({pending_key}) is left: {keys:?}");
    control.retire(audio.plans, audio.actions);
}

/// ADR 0072 rule 2.12 and section 4.2: the heard record names the render ordinal of the heard
/// sample (ADR 0058 P.4's `k`: rendered samples since Play, counted across wraps and Locates), so a
/// write pass can floor its reports at the heard position by ordinal. A latent path (`A` = 960) on
/// the scripted clock (256 frames of output delay), played looped over `[10,000, 20,000)`: while the
/// Start is held the record names ordinal 0 (the start's own sample); then each record's ordinal is
/// the laps played times 10,000 plus its position less 10,000, though the position wraps. After a
/// Stop the record names no ordinal, and a new Play counts from 0 again. At a converted rate (44.1
/// kHz under 48 kHz) the ordinal is the whole samples played before the heard position.
///
/// Negative control: naming the newest rendered block's ordinal (not walked back to the heard
/// sample) is ahead by `A` plus the output delay and more.
#[test]
fn the_heard_record_names_the_render_ordinal_of_the_heard_sample() {
    use transit_time::Range;
    let (session, _) = click_session(true, false);
    let (mut control, mut audio, _shared) = fixture_session(48_000, session);
    scripted(&mut audio, 0);
    control.service(&mut make);
    control.send_action(Command::Play { from: 10_000, end: None, looped: Some(Range { start: 10_000, end: 20_000 }) }, true).unwrap();
    let (mut lap, mut last, mut checked, mut wrapped) = (0i64, 10_000i64, 0, 0);
    for _ in 0..200 {
        scripted(&mut audio, 0);
        let r = audio.transport.heard.record();
        let p = r.position.sample;
        if p < last {
            lap += 1;
            wrapped += 1;
        }
        last = p;
        assert_eq!(r.ordinal, Some(lap * 10_000 + p - 10_000), "position {p} in lap {lap}");
        checked += 1;
    }
    assert!(wrapped >= 3 && checked == 200, "three laps or more heard ({wrapped})");
    control.stop().unwrap();
    for _ in 0..8 {
        scripted(&mut audio, 0);
    }
    assert_eq!(audio.transport.heard.record().ordinal, None, "stopped: no sample is being played");
    control.send_action(Command::Play { from: 5_000, end: None, looped: None }, true).unwrap();
    for _ in 0..20 {
        scripted(&mut audio, 0);
        let r = audio.transport.heard.record();
        assert_eq!(r.ordinal, Some(r.position.sample - 5_000), "after Stop and Play the count begins again");
    }
    control.retire(audio.plans, audio.actions);
    // A converted rate: no presentation map, every record approximate, the ordinal still exact.
    let (session, _) = click_session(true, false);
    let (mut control, mut audio, _shared) = fixture_session(44_100, session);
    callback(&mut audio, 64, 64);
    control.service(&mut make);
    control.send_action(Command::Play { from: 3_000, end: None, looped: None }, true).unwrap();
    let mut moved = 0;
    for _ in 0..40 {
        callback(&mut audio, 300, 300);
        let r = audio.transport.heard.record();
        assert_eq!(r.ordinal, Some(r.position.sample - 3_000), "converted rate at {:?}", r.position);
        moved += usize::from(r.position.sample > 3_000);
    }
    assert!(moved > 10, "the heard position moved at the converted rate");
    control.retire(audio.plans, audio.actions);
}

/// Section 4.2's Locate after a discarded render, the Player's half: at a converted rate (48 kHz
/// on 44.1 kHz), a Locate serviced with a block pending restarts the converter, so the pending
/// block's samples were rendered (their ordinals counted) but are never presented. The records
/// after the Locate name the ordinals of the run that begins at the restart: its block's own
/// ordinal (the discarded samples counted) plus how far the heard position lies past 20,000.
/// Negative control (run 2026-12-13): the restart block continuing its predecessor's run when only
/// the ordinal continues (the position check dropped): the record after the Locate names 20,000,
/// the pre-Locate run's count, instead of the restart's 3,920. (Removing a discarded block's run
/// matters only when that block began a run; this fixture's pending block continues one, so
/// dropping the removal passes it: that branch mirrors the compensation ring's.)
#[test]
fn after_a_locate_that_discards_a_block_the_heard_ordinal_counts_on() {
    // No latency-changing fake here: its figure is one global that another test varies per block
    // (`a_discarded_block_removes_its_compensation_entry_through_the_callback`), and a pending
    // block needs none.
    let (mut control, mut audio, _shared) = fixture_session(44_100, Arc::new(Session::default()));
    callback(&mut audio, 64, 64);
    control.service(&mut make);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    for _ in 0..12 {
        callback(&mut audio, 300, 300);
    }
    let mut found = false;
    for _ in 0..4_000 {
        callback(&mut audio, 1, 1);
        if audio.pending > 0 && audio.transport.heard.last_key > audio.transport.timeline.next_output() {
            found = true;
            break;
        }
    }
    assert!(found, "a pending block not yet presenting");
    let discarded = audio.plans.engine().heard_block();
    control.send_action(Command::Locate(20_000), true).unwrap();
    callback(&mut audio, 1, 1);
    let restart = audio.plans.engine().heard_block();
    assert_eq!(restart.position, 20_000, "the block rendered at the restart");
    assert!(restart.ordinal > discarded.ordinal, "the discarded block's samples were counted");
    let mut checked = 0;
    for _ in 0..60 {
        callback(&mut audio, 300, 300);
        let r = audio.transport.heard.record();
        if r.position.sample >= 20_000 {
            assert_eq!(r.ordinal, Some(restart.ordinal + r.position.sample - 20_000), "at {:?}", r.position);
            checked += 1;
        }
    }
    assert!(checked > 10, "the heard position passed the Locate ({checked})");
    control.retire(audio.plans, audio.actions);
}

/// The same Locate where the pending block BEGINS a run (review of step 1: the removal of a
/// discarded block's run, which the fixture above does not reach): looped over `[0, 9,600)` at a
/// converted rate, the converter has rendered the block that wraps to 0 (a new run: its position
/// does not continue its predecessor's) without presenting it when a Locate restarts it. The
/// records after the Locate name the restart run's ordinals.
/// Control (run 2026-12-13): `OrdinalRing::rendered` not removing runs keyed at or after the
/// restart PASSES this test: `ordinal_at` takes the newest-appended run at or before a frame, so
/// a stale run keyed later than the restart is never chosen over the restart's own run. The
/// removal keeps the keys increasing for the held-boundary lookup (the next run after the frame's)
/// and the ring's capacity; no fixture found observes it (stated in the builder's note).
#[test]
fn after_a_locate_that_discards_a_wrapping_block_the_heard_ordinal_counts_on() {
    use transit_time::Range;
    let (mut control, mut audio, _shared) = fixture_session(44_100, Arc::new(Session::default()));
    callback(&mut audio, 64, 64);
    control.service(&mut make);
    control.send_action(Command::Play { from: 0, end: None, looped: Some(Range { start: 0, end: 9_600 }) }, true).unwrap();
    for _ in 0..12 {
        callback(&mut audio, 300, 300);
    }
    let mut found = false;
    for _ in 0..40_000 {
        callback(&mut audio, 1, 1);
        let newest = audio.plans.engine().heard_block();
        if audio.pending > 0 && audio.transport.heard.last_key > audio.transport.timeline.next_output() && newest.position == 0 && newest.ordinal > 0
        {
            found = true;
            break;
        }
    }
    assert!(found, "a pending block that wraps to the loop start, not yet presenting");
    control.send_action(Command::Locate(2_000), true).unwrap();
    callback(&mut audio, 1, 1);
    let restart = audio.plans.engine().heard_block();
    assert_eq!(restart.position, 2_000, "the block rendered at the restart");
    let (mut checked, mut last) = (0, 0);
    for _ in 0..60 {
        callback(&mut audio, 300, 300);
        let r = audio.transport.heard.record();
        if r.position.sample < last {
            break; // the next wrap: a new run
        }
        last = r.position.sample;
        if r.position.sample >= 2_000 {
            assert_eq!(r.ordinal, Some(restart.ordinal + r.position.sample - 2_000), "at {:?}", r.position);
            checked += 1;
        }
    }
    assert!(checked > 10, "the heard position passed the Locate ({checked})");
    control.retire(audio.plans, audio.actions);
}

/// ADR 0073 definition 1.3 (S2): a latch's heard delay `D_L` is the entry whose output frames
/// contain the latch frame, found by frame, never by position, and it is final only once a block
/// keyed at or after that frame was rendered. Two blocks present the same session position (a
/// loop replaying it) under different compensation: a latch in each gets its own block's `D`, so a
/// lookup by position (control) could not tell them apart. A latch inside a block not yet rendered
/// waits (None), then resolves. A latch before the oldest retained entry is approximate and
/// unknown.
#[test]
fn a_latchs_heard_delay_is_the_entry_containing_its_frame() {
    use transit_mix::HeardBlock;
    let mut heard = AudioHeard::new(512, 1);
    let at = |latency: usize| HeardBlock { latency, compensated: true, position: 48_000, playing: true, ..HeardBlock::default() };
    heard.rendered(0, 512, at(960));
    heard.rendered(512, 512, at(960));
    assert_eq!(heard.heard_delay_at(1_100), None, "the block presenting 1,100 is not rendered yet");
    heard.rendered(1_024, 512, at(2_400));
    assert_eq!(heard.heard_delay_at(1_100), None, "key 1,024 is before 1,100: the entry is not final");
    heard.rendered(1_536, 512, at(2_400));
    let first = heard.heard_delay_at(700).unwrap();
    let second = heard.heard_delay_at(1_100).unwrap();
    assert_eq!((first.latency, first.approximate), (960, false), "the first occurrence of 48,000");
    assert_eq!((second.latency, second.approximate), (2_400, false), "the second occurrence of 48,000, by frame");
    // Overflow drops the oldest entries: a frame before the oldest kept is approximate, unknown.
    for k in 0..crate::heard::RING as u64 {
        heard.rendered(2_048 + 512 * k, 512, at(if k % 2 == 0 { 100 } else { 200 }));
    }
    let gone = heard.heard_delay_at(700).unwrap();
    assert!(gone.approximate && gone.unknown, "before the oldest retained entry: {gone:?}");
}
