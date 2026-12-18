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

/// A 120 BPM session: an instrument track of clicks (`clap:test.impulse`) every 64th note (1,500 samples) from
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
    let notes = (0..2048).map(|k| Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: k * Q / 16, length: Q / 64 }).collect();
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

/// The clicks' spacing in samples at 120 BPM: every 64th note (1,500) where no path delays more
/// than 960, every 32nd (3,000) where a path delays up to 1,920, so a copy names its click.
const SPACING_960: i64 = 1_500;
const SPACING_1920: i64 = 3_000;

/// Output frames after a change at which a click copy again shows the age of the audio after it:
/// the click copy at `p` names the age of what leaves at `f` only if no change lies between them.
/// A shorter delay is taken at once (one crossfade, within a block); a longer one waits for its
/// line's history (up to 1,920 plus a block) and then crossfades.
const SHORTER: u64 = 1_000;
const LONGER: u64 = 3_000;

/// `a_plan_that_moves_a_delay_opens_an_interval`, the audio-age half: a latent plug-in removed while
/// playing drops `A` from 960 to 0, so every other path's delay shrinks (directly into Main, and
/// through a bus with one source read by an aux; the bus with two sources of different age is
/// `the_interval_covers_blended_audio_in_a_downstream_bus`). At each callback, the audio leaving
/// Main at the presented frame is found from the clicks themselves: the latest click copy
/// presented at or before `f` (a crossfade presents two weaker copies) is at its session position
/// plus the frames since. Every record marked approximate is within its entry's accumulated bound
/// of that, every record not marked approximate is exact and equal to it (so the interval does not
/// end early), and the playhead never moves back. Negative control: `Interval::report` with
/// `bound = s_new` alone (not `S_old + S_new`) gives a bound the audio leaves. The control `W`
/// without its trailing `S_old + S_new` passes (run 2026-12-12): `S` counts every line's held delay,
/// the downstream line's too, so `(S_old + S_new) + XFADE + 2N` already outlasts the transition.
#[test]
fn records_in_an_interval_stay_within_its_bound_of_the_audio_leaving_main() {
    for bus in [false, true] {
        let (mut control, mut audio, _shared) = fixture_session(48_000, Arc::new(clicks(true, bus)));
        run(&mut audio, 48_000, 64, 0);
        control.service(&mut make);
        control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
        let mut seen: Vec<(u64, f32)> = Vec::new();
        let mut changed_at = u64::MAX;
        let mut last = 0u64;
        let (mut inside, mut after) = (0, 0);
        for k in 0..400 {
            if k == 120 {
                changed_at = audio.transport.timeline.next_output();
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
            if f >= changed_at && p < changed_at.saturating_add(SHORTER) {
                continue;
            }
            // The copy presented at p is the render sample presented there, less the delay its path
            // applied (0 to 960): the click is the one at or below that render sample.
            let at = crate::heard::position_at(&audio.transport.history, p).unwrap().sample;
            let click = at.div_euclid(SPACING_960) * SPACING_960;
            assert!(at - click < SPACING_960, "bus {bus}: a click copy {at} is a click's");
            let truth = click + (f - p) as i64;
            let (entry, _) = audio.transport.heard.ring().entry_at(f).unwrap();
            let err = (r.position.sample - truth).unsigned_abs();
            // Every record not marked approximate is exact, from the first click on: in particular
            // from the interval's end, whenever that comes.
            if r.approximate {
                inside += 1;
                assert!(err <= entry.bound, "bus {bus}, f {f}: off by {err}, bound {}", entry.bound);
            } else if k >= 20 {
                after += u32::from(k > 120);
                assert_eq!(err, 0, "bus {bus}, f {f}: exact whenever not approximate");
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
/// the interval around the fresh line: every record marked approximate within its bound, and every
/// record not marked approximate exact, so the interval does not end before the fresh line's audio
/// is settled. The control `W` without its trailing `S_old + S_new` passes (run 2026-12-12), as in
/// `records_in_an_interval...`: `S` already counts the fresh line's and the bus line's delays.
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
    let notes = (0..1024).map(|k| Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: k * Q / 8, length: Q / 32 }).collect();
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
    let mut changed_at = u64::MAX;
    let (mut inside, mut after) = (0, 0);
    for k in 0..400 {
        if k == 120 {
            changed_at = audio.transport.timeline.next_output();
            fakes::VARLAT2.store(0, AtomicOrdering::Relaxed);
        }
        let (f, out) = run(&mut audio, 48_000, 256, 0);
        seen.extend(out.into_iter().filter(|(_, x)| *x > 0.05));
        assert_eq!(audio.plans.engine().heard_block().latency, 1_920, "A is the other path's throughout");
        let Some(&(p, _)) = seen.iter().rev().find(|(at, _)| *at <= f) else { continue };
        if f >= changed_at && p < changed_at.saturating_add(LONGER) {
            continue;
        }
        let at = crate::heard::position_at(&audio.transport.history, p).unwrap().sample;
        let click = at.div_euclid(SPACING_1920) * SPACING_1920;
        assert!(at - click < SPACING_1920, "a click copy {at} is a click's");
        let truth = click + (f - p) as i64;
        let r = audio.transport.heard.record();
        let (entry, _) = audio.transport.heard.ring().entry_at(f).unwrap();
        let err = (r.position.sample - truth).unsigned_abs();
        // Every record not marked approximate is exact from the first clicks on: before the drop
        // (the delaying fakes delay by what they report) and from the interval's end, whenever
        // that comes.
        if r.approximate {
            inside += 1;
            assert!(err <= entry.bound, "f {f}: off by {err}, bound {}", entry.bound);
        } else if k >= 20 {
            after += u32::from(k > 120);
            assert_eq!(err, 0, "f {f}: exact whenever not approximate");
        }
    }
    assert!(inside > 0 && after > 0, "records inside ({inside}) and after ({after}) the interval");
    control.retire(audio.plans, audio.actions);
}

/// `the_interval_covers_blended_audio_in_a_downstream_bus`: two sources of different age meet in a
/// bus. The click track and a second track (the delaying fake `clap:test.varlat4`, 960) both feed a
/// bus read by an aux, while another path (two inserts of 960) holds `A` at 1,920. So the click
/// track's edge into the bus is 960 and the aux's edge into Main 960. The second track's latency
/// drops to 0 in the running plan: the click track's edge into the bus crossfades from 960 to 0
/// (the bus then holds a blend of two ages), and the aux's edge into Main moves from 960 to 1,920
/// on its line, so the blended audio is still in the aux's line after the strip's crossfade ends.
/// The bus's crossfade (`XFADE` from the change) leaves Main through the aux's line at its new
/// delay, so blended audio is leaving Main until `changed_at + 1,920 + XFADE` (`blend_frames`):
/// every record presenting a frame in `[changed_at, changed_at + blend_frames)` is marked
/// approximate, asserted directly (the click check below skips that window, where a click copy
/// cannot name its age).
/// Every record not marked approximate is exact, so the record stays approximate until that
/// audio has left Main; inside the interval every record is within its bound.
/// Negative control (run 2026-12-12): `W = XFADE + 2N` (both `S` terms dropped, 768 render
/// samples) ends the interval while the blend is still leaving Main, and fails the in-window
/// assertion ("f 32064, 1280 frames after the change"). Before that assertion existed it failed
/// only on `inside > 0` ("records inside (0) and after (262)"), which pins "approximate for at
/// least `LONGER` after the change", not the blend. The control `W` without its trailing
/// `S_old + S_new` (`W = (S_old + S_new) + XFADE + 2N`) passes, with the in-window assertion too
/// (run 2026-12-12): `S` counts both the bus edge's and the aux edge's held delays, so the shorter
/// interval still outlasts the blend; the trailing term is slack, and no test here pins it.
#[test]
fn the_interval_covers_blended_audio_in_a_downstream_bus() {
    use transit_midi::{Note, Sequence};
    use transit_model::{ChannelFormat, Clip, ClipId, Insert, Route, TrackKind};
    fakes::VARLAT4.store(960, AtomicOrdering::Relaxed);
    let mut s = Session::default();
    s.tempo.set_tempo(0, 120.0).unwrap();
    s.edit.click = false;
    let sr = s.sample_rate;
    let b = s.add_bus("Bus", ChannelFormat::Stereo);
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let notes = (0..1024).map(|k| Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: k * Q / 8, length: Q / 32 }).collect();
    let end = s.tempo.tick_to_samples(128 * Q, sr);
    {
        let tr = s.track_mut(t).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::midi(ClipId(1), "clicks", 0, end, Sequence { notes, ..Default::default() }));
        tr.instrument = Some(Insert::new("clap:test.impulse"));
        tr.mixer.output = Route::Bus(b);
    }
    let other = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    s.track_mut(other).unwrap().mixer.inserts.push(Some(Insert::new("clap:test.varlat4")));
    s.track_mut(other).unwrap().mixer.output = Route::Bus(b);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(b);
    let held = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    for _ in 0..2 {
        s.track_mut(held).unwrap().mixer.inserts.push(Some(Insert::new("clap:test.latent")));
    }
    let (mut control, mut audio, _shared) = fixture_session(48_000, Arc::new(s));
    run(&mut audio, 48_000, 64, 0);
    control.service(&mut make);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    let mut seen: Vec<(u64, f32)> = Vec::new();
    let mut changed_at = u64::MAX;
    let (mut inside, mut after, mut blend) = (0, 0u32, 0u32);
    // The frames after the change during which blended audio leaves Main: the aux edge's new delay
    // plus the bus edge's crossfade.
    let blend_frames = 1_920 + transit_mix::EDGE_CROSSFADE as u64;
    for k in 0..400 {
        if k == 120 {
            changed_at = audio.transport.timeline.next_output();
            fakes::VARLAT4.store(0, AtomicOrdering::Relaxed);
        }
        let (f, out) = run(&mut audio, 48_000, 256, 0);
        seen.extend(out.into_iter().filter(|(_, x)| *x > 0.05));
        assert_eq!(audio.plans.engine().heard_block().latency, 1_920, "A is the other path's throughout");
        if f >= changed_at && f - changed_at < blend_frames {
            blend += 1;
            let r = audio.transport.heard.record();
            assert!(r.approximate, "f {f}, {} frames after the change: the blend is leaving Main, so the record is approximate", f - changed_at);
        }
        let Some(&(p, _)) = seen.iter().rev().find(|(at, _)| *at <= f) else { continue };
        if f >= changed_at && p < changed_at.saturating_add(LONGER) {
            continue;
        }
        let at = crate::heard::position_at(&audio.transport.history, p).unwrap().sample;
        let click = at.div_euclid(SPACING_1920) * SPACING_1920;
        assert!(at - click < SPACING_1920, "a click copy {at} is a click's");
        let truth = click + (f - p) as i64;
        let r = audio.transport.heard.record();
        let (entry, _) = audio.transport.heard.ring().entry_at(f).unwrap();
        let err = (r.position.sample - truth).unsigned_abs();
        if r.approximate {
            inside += 1;
            assert!(err <= entry.bound, "f {f}: off by {err}, bound {}", entry.bound);
        } else if k >= 20 {
            after += u32::from(k > 120);
            assert_eq!(err, 0, "f {f}: exact whenever not approximate (the blend has left Main)");
        }
    }
    assert!(blend >= 8, "records presented while the blend leaves Main ({blend})");
    assert!(inside > 0 && after > 0, "records inside ({inside}) and after ({after}) the interval");
    control.retire(audio.plans, audio.actions);
}
