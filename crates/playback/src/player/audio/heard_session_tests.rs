//! ADR 0072 H1 through the callback, with sessions: the audio-age halves of the interval tests
//! (every record of an interval within its accumulated bound of the audio actually leaving Main),
//! a Start at a converted rate, a refit back past the oldest retained entry, and a tempo re-anchor
//! through a real plan adoption. Device-free: fakes, a scripted output clock, frames as time.
#![allow(clippy::unwrap_used, clippy::panic)]

use super::super::applied::{AppliedEvent, AppliedKind, channel};
use super::super::tests::{fakes, fixture_session, make};
use super::*;
use crate::device_clock::ClockMap;
use std::sync::atomic::Ordering as AtomicOrdering;
use transit_model::Session;
use transit_time::{SampleRate, TICKS_PER_QUARTER as Q, TempoMap};

/// The scripted clock's claimed output delay, in output frames.
const DELAY: u64 = 256;

/// Scripts the output clock for the next callback at device rate `rate`: frame `F` is presented
/// `DELAY` frames after the host time of `F`, the callback runs at the host time of its first
/// frame, and `shift` moves the line later by that many frames (a refit).
fn script(audio: &mut Audio, rate: u32, shift: u64) {
    let ns = 1e9 / f64::from(rate);
    let key = audio.transport.clock_key;
    let next = audio.transport.timeline.next_output();
    audio.transport.clock_map = Some(ClockMap::linear_for_test(key, ((DELAY + shift) as f64 * ns).round() as u64, rate));
    audio.transport.clock_now = Some((next as f64 * ns).round() as u64);
}

/// One callback of `frames` with the clock scripted: the presented frame `f` and the output, by
/// output frame.
fn run(audio: &mut Audio, rate: u32, frames: usize, shift: u64) -> (u64, Vec<(u64, f32)>) {
    script(audio, rate, shift);
    let next = audio.transport.timeline.next_output();
    let mut buffer = vec![0.0f32; 2 * frames];
    audio.fill(&mut buffer, 2, &mut plan_bridge::callback_scope(), &mut action_lane::callback_scope()).unwrap();
    let out = buffer.as_chunks::<2>().0.iter().enumerate().map(|(i, x)| (next + i as u64, x[0])).collect();
    (next.saturating_sub(DELAY + shift), out)
}

/// A 120 BPM session: an instrument track of clicks (`clap:test.impulse`) every sixteenth from
/// `from`, routed to Main or, with `bus`, through a bus read by an aux; and a track holding the
/// fake `clap:test.latent` (A = `LATENT`) when `latent`.
fn clicks(latent: bool, bus: bool) -> Session {
    use transit_midi::{Note, Sequence};
    use transit_model::{ChannelFormat, Clip, ClipId, Insert, Route, TrackKind};
    let mut s = Session::default();
    s.tempo.set_tempo(0, 120.0).unwrap();
    s.edit.click = false;
    let sr = s.sample_rate;
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let notes = (0..512).map(|k| Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: k * Q / 4, length: Q / 16 }).collect();
    let end = s.tempo.tick_to_samples(128 * Q, sr);
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::midi(ClipId(1), "clicks", 0, end, Sequence { notes, ..Default::default() }));
    tr.instrument = Some(Insert::new("clap:test.impulse"));
    if bus {
        let b = s.add_bus("Bus", ChannelFormat::Stereo);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(b);
        s.track_mut(t).unwrap().mixer.output = Route::Bus(b);
    }
    if latent {
        let held = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        s.track_mut(held).unwrap().mixer.inserts.push(Some(Insert::new("clap:test.latent")));
    }
    s
}

/// The session position of each click: one every sixteenth (6,000 samples at 120 BPM).
const SIXTEENTH: i64 = 6_000;

/// `a_plan_that_moves_a_delay_opens_an_interval`, `a_new_delay_line_after_a_latency_drop_is_inside_the_interval`
/// and `the_interval_covers_blended_audio_in_a_downstream_bus`, the audio-age halves: a latent
/// plug-in removed while playing drops `A` from 960 to 0, so every other path's delay shrinks
/// (directly into Main, and through a bus read by an aux). At each callback, the audio leaving
/// Main at the presented frame is found from the clicks themselves: the latest click copy
/// presented at or before `f` (a crossfade presents two weaker copies) is at its session position
/// plus the frames since. Every record inside the interval is within its entry's accumulated bound
/// of that, every record after it is exact and equal to it, and the playhead never moves back.
/// Negative control: `Interval::report` with `bound = s_new` alone (not `S_old + S_new`) gives a
/// bound the audio leaves.
#[test]
fn records_in_an_interval_stay_within_its_bound_of_the_audio_leaving_main() {
    for bus in [false, true] {
        let (mut control, mut audio, _shared) = fixture_session(48_000, Arc::new(clicks(true, bus)));
        run(&mut audio, 48_000, 64, 0);
        control.service(&mut make);
        control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
        let mut seen: Vec<(u64, f32)> = Vec::new();
        let mut last = 0u64;
        let (mut inside, mut after) = (0, 0);
        for k in 0..400 {
            if k == 120 {
                control.request(Arc::new(clicks(false, bus)), None).unwrap();
                control.service(&mut make);
            }
            let (f, out) = run(&mut audio, 48_000, 256, 0);
            seen.extend(out.into_iter().filter(|(_, x)| *x > 0.05));
            let r = audio.transport.heard.record();
            assert!(r.frame >= last, "bus {bus}: the playhead never moves back");
            last = r.frame;
            // The latest click copy presented at or before f, and the click it is.
            let Some(&(p, _)) = seen.iter().rev().find(|(at, _)| *at <= f) else { continue };
            // The copy presented at p is the render sample presented there, less the delay its path
            // applied (0 to 960): the click is the sixteenth at or below that render sample.
            let at = crate::heard::position_at(&audio.transport.history, p).unwrap().sample;
            let click = at.div_euclid(SIXTEENTH) * SIXTEENTH;
            assert!(at - click <= 2 * fakes::LATENT as i64, "bus {bus}: a click copy {at} is a click's");
            let truth = click + (f - p) as i64;
            let (entry, _) = audio.transport.heard.ring().entry_at(f).unwrap();
            let err = (r.position.sample - truth).unsigned_abs();
            if entry.approximate {
                inside += 1;
                assert!(err <= entry.bound, "bus {bus}, f {f}: off by {err}, bound {}", entry.bound);
            } else if k > 200 {
                after += 1;
                assert_eq!(err, 0, "bus {bus}, f {f}: exact after the interval");
            }
        }
        assert!(inside > 0 && after > 0, "bus {bus}: records inside ({inside}) and after ({after}) the interval");
        control.retire(audio.plans, audio.actions);
    }
}

/// `a_start_shows_its_position_until_its_frame_is_heard` at a converted rate (48 kHz on 44.1 kHz,
/// the scripted clock's 256 frames): the first record after Play shows the start's position, the
/// record holds it until the frame presenting the start is heard, and never moves back.
/// Negative control: no boundary at the Start record.
#[test]
fn a_start_holds_its_position_at_a_converted_rate() {
    let (mut control, mut audio, _shared) = fixture_session(44_100, Arc::new(Session::default()));
    run(&mut audio, 44_100, 64, 0);
    control.service(&mut make);
    for _ in 0..4 {
        run(&mut audio, 44_100, 256, 0);
    }
    control.send_action(Command::Play { from: 7_000, end: None, looped: None }, true).unwrap();
    run(&mut audio, 44_100, 256, 0);
    let first = audio.transport.heard.record();
    assert_eq!(first.position.sample, 7_000, "the start's own position");
    let mut last = first.position.sample;
    let mut moved = false;
    for _ in 0..20 {
        run(&mut audio, 44_100, 256, 0);
        let p = audio.transport.heard.record().position.sample;
        assert!(p >= last, "{p} after {last}");
        moved |= p > 7_000;
        last = p;
    }
    assert!(moved);
    control.retire(audio.plans, audio.actions);
}

/// `a_backward_refit_still_finds_its_compensation_entry`, the dropped-window half: a plug-in
/// whose latency changes every block fills the ring (an entry per block) and drops its oldest; a
/// refit that moves the presented frame back before the oldest retained entry makes the record
/// approximate, and the published ring says how many entries were dropped. Negative control:
/// `CompensationRing::lookup` reading a frame before the oldest entry as exact.
#[test]
fn a_refit_back_past_the_oldest_retained_entry_is_approximate() {
    use transit_model::{ChannelFormat, Insert, TrackKind};
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().mixer.inserts.push(Some(Insert::new("clap:test.varlat")));
    fakes::VARLAT.store(100, AtomicOrdering::Relaxed);
    let (mut control, mut audio, _shared) = fixture_session(48_000, Arc::new(s));
    run(&mut audio, 48_000, 64, 0);
    control.service(&mut make);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    for k in 0..(crate::heard::RING as u64 + 20) {
        fakes::VARLAT.store(100 + (k as usize % 7), AtomicOrdering::Relaxed);
        run(&mut audio, 48_000, 256, 0);
    }
    let ring = audio.transport.heard.ring();
    assert!(ring.dropped() > 0, "the ring overflowed");
    let oldest = ring.entries()[0].key;
    // A refit presenting a frame well before the oldest entry.
    let next = audio.transport.timeline.next_output();
    let (f, _) = run(&mut audio, 48_000, 256, next - oldest + 1_000);
    assert!(f < oldest, "the refit presents a frame before the oldest entry");
    // Every entry of this burst is approximate anyway; the ring itself must say the frame lies
    // before what it kept, which is what a consumer reads as unknown.
    assert!(audio.transport.heard.ring().entry_at(f).unwrap().1, "the ring reports the frame before its oldest entry");
    assert!(audio.transport.heard.record().approximate, "before the oldest retained entry: approximate");
    control.retire(audio.plans, audio.actions);
}

/// `a_tempo_re_anchor_is_heard_through_the_old_map_until_its_applied_frame` through a real plan
/// adoption: 48 kHz session on a 44.1 kHz device, playing at 96,000 under 120 BPM; the session's
/// tempo becomes 60 BPM. Records are taken every output frame around the re-anchor: before the
/// Tempo record's frame `B` they name the plan played until then (positions under 120 BPM, near
/// 101,500 where the re-anchor falls), from `B` the new plan (positions under 60 BPM, twice that); the heard tick,
/// each record's position under its own plan's map, never decreases and is continuous across `B`
/// (no step larger than a few frames' ticks). Negative control: `merge` ignoring leads (records in
/// `[s, B)` read T2's lead-in under the new identity: the tick steps back).
#[test]
fn a_tempo_re_anchor_through_a_plan_adoption_is_heard_through_the_old_map_until_its_frame() {
    const SR: SampleRate = SampleRate::HZ_48000;
    let old = TempoMap::new(120.0, 4, 4).unwrap();
    let new = TempoMap::new(60.0, 4, 4).unwrap();
    let mut session = Session { tempo: old.clone(), ..Session::default() };
    session.edit.click = false;
    let (mut control, mut audio, _shared) = fixture_session(44_100, Arc::new(session.clone()));
    let (publisher, mut consumer) = channel(1);
    audio.set_applied(publisher);
    run(&mut audio, 44_100, 64, 0);
    control.service(&mut make);
    control.send_action(Command::Play { from: 96_000, end: None, looped: None }, true).unwrap();
    for _ in 0..40 {
        run(&mut audio, 44_100, 128, 0);
        control.service(&mut make);
    }
    let before = audio.transport.heard.record().plan;
    session.tempo = new.clone();
    control.request(Arc::new(session), None).unwrap();
    control.service(&mut make);
    let mut records = Vec::new();
    for _ in 0..2_000 {
        run(&mut audio, 44_100, 1, 0);
        records.push(audio.transport.heard.record());
        control.service(&mut make);
        let mut notices = [None; 16];
        while control.poll_notices(&mut notices) > 0 {}
    }
    let mut events: Vec<AppliedEvent> = Vec::new();
    consumer.drain(&mut events);
    let tempo = events.iter().find(|e| e.kind == AppliedKind::Tempo).expect("a Tempo record");
    let b = tempo.output_frame;
    let tick = |r: &crate::heard::HeardRecord| {
        let p = r.position.sample as f64 + r.position.fraction as f64 / r.position.denominator as f64;
        if r.plan == before { old.samples_f_to_ticks_f(p, SR) } else { new.samples_f_to_ticks_f(p, SR) }
    };
    let mut last = f64::MIN;
    let (mut olds, mut news) = (0, 0);
    for r in &records {
        if r.frame < b {
            assert_eq!(r.plan, before, "before B ({b}): the plan played until then, frame {}", r.frame);
            assert!(r.position.sample < 150_000, "frame {}: an old-map position, {:?}", r.frame, r.position);
            olds += 1;
        } else {
            assert!(r.plan > before, "from B: the new plan, frame {}", r.frame);
            assert!(r.position.sample >= 150_000, "frame {}: a new-map position (twice the samples at half the tempo), {:?}", r.frame, r.position);
            news += 1;
        }
        let t = tick(r);
        assert!(t >= last - 1e-6, "the heard tick never decreases: {t} after {last} (frame {})", r.frame);
        if last > f64::MIN {
            assert!(t - last < 10.0, "the heard tick is continuous: {last} to {t} (frame {})", r.frame);
        }
        last = t;
    }
    assert!(olds > 0 && news > 0, "records on both sides of B ({olds}, {news})");
    control.retire(audio.plans, audio.actions);
}

/// `a_new_delay_line_after_a_latency_drop_is_inside_the_interval`, through the callback: the click
/// track's latency (the fake `clap:test.varlat2`, which delays its input by what it reports) drops
/// from 960 to 0 in the running plan, ahead of a bus read by an aux of fixed latency 960 (the
/// delaying fake `clap:test.delay`), while another path (two inserts of 960) keeps
/// `A` = 1,920. The bus's edge into Main moves from 0 to 960 on a line that was idle: it starts
/// fresh and emits silence, then the clicks it holds. Every record inside the interval is within
/// its bound of the audio actually leaving Main, and exact after it. The fresh line's own mark is
/// not what opens this interval: the term that moved its delay is a change in the same block (run
/// 2026-12-12: with fresh lines and their taps not marked, the test still passes). What it pins is
/// that the interval's bound and length cover the fresh line's audio; its controls are the bound's
/// (`Interval::report` with the latest `S` alone, which `records_in_an_interval...` fails).
#[test]
fn a_new_delay_line_after_a_latency_drop_is_inside_the_interval() {
    use transit_midi::{Note, Sequence};
    use transit_model::{ChannelFormat, Clip, ClipId, Insert, Route, TrackKind};
    fakes::VARLAT2.store(960, AtomicOrdering::Relaxed);
    let mut s = Session::default();
    s.tempo.set_tempo(0, 120.0).unwrap();
    s.edit.click = false;
    let sr = s.sample_rate;
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let notes = (0..512).map(|k| Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: k * Q / 4, length: Q / 16 }).collect();
    let end = s.tempo.tick_to_samples(128 * Q, sr);
    let b = s.add_bus("Bus", ChannelFormat::Stereo);
    {
        let tr = s.track_mut(t).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::midi(ClipId(1), "clicks", 0, end, Sequence { notes, ..Default::default() }));
        tr.instrument = Some(Insert::new("clap:test.impulse"));
        tr.mixer.inserts.push(Some(Insert::new("clap:test.varlat2")));
        tr.mixer.output = Route::Bus(b);
    }
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(b);
    s.track_mut(aux).unwrap().mixer.inserts.push(Some(Insert::new("clap:test.delay")));
    let held = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    for _ in 0..2 {
        s.track_mut(held).unwrap().mixer.inserts.push(Some(Insert::new("clap:test.latent")));
    }
    let (mut control, mut audio, _shared) = fixture_session(48_000, Arc::new(s));
    run(&mut audio, 48_000, 64, 0);
    control.service(&mut make);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    let mut seen: Vec<(u64, f32)> = Vec::new();
    let (mut inside, mut after) = (0, 0);
    for k in 0..400 {
        if k == 120 {
            fakes::VARLAT2.store(0, AtomicOrdering::Relaxed);
        }
        let (f, out) = run(&mut audio, 48_000, 256, 0);
        seen.extend(out.into_iter().filter(|(_, x)| *x > 0.05));
        assert_eq!(audio.plans.engine().heard_block().latency, 1_920, "A is the other path's throughout");
        let Some(&(p, _)) = seen.iter().rev().find(|(at, _)| *at <= f) else { continue };
        let at = crate::heard::position_at(&audio.transport.history, p).unwrap().sample;
        let click = at.div_euclid(SIXTEENTH) * SIXTEENTH;
        assert!(at - click <= 3_000, "a click copy {at} is a click's");
        let truth = click + (f - p) as i64;
        let r = audio.transport.heard.record();
        let (entry, _) = audio.transport.heard.ring().entry_at(f).unwrap();
        let err = (r.position.sample - truth).unsigned_abs();
        if k > 40 && k < 120 {
            assert_eq!(err, 0, "f {f}: exact before the drop (the delaying fakes delay by what they report)");
        }
        if entry.approximate {
            inside += 1;
            assert!(err <= entry.bound, "f {f}: off by {err}, bound {}", entry.bound);
        } else if k > 200 {
            after += 1;
            assert_eq!(err, 0, "f {f}: exact after the interval");
        }
    }
    assert!(inside > 0 && after > 0, "records inside ({inside}) and after ({after}) the interval");
    control.retire(audio.plans, audio.actions);
}
