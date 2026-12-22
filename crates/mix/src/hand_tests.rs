//! Hand moves of continuous controls (ADR 0058, decision 7, slice G4, #526): a fader, the master, a
//! VCA, the static trim and its phase invert, a send level and a pan row changed by a new snapshot
//! glide to their target over 20 ms (the phase invert over 5 ms) instead of stepping at the next block;
//! the ramp sits before the gates, follows a moving target, restarts from the smoothed value, survives
//! Stop, a seek and a reused plan, and is gone in a rebuilt strip and in a bounce (record tests 3, 3a,
//! 4 and 6). Expected values come from the record's formulas evaluated here, with the stages' targets
//! through `transit_math`'s conversion and the pan law's `f32` outputs (decision 1's intentional inputs).

#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::fader_tests::{bits, faithful, lane, stereo_dc_at};
use crate::gate_tests::rounded_ratio;
use crate::tests::PlanRig;
use transit_audio_io::AudioBuffer;
use transit_dsp::pan::{PanLaw, gains};
use transit_math::gain::{FADER_CAP_DB, TRIM_CAP_DB, db_to_gain_f64, db_to_gain_f64_unrounded};
use transit_model::{AutomationMode, SendSlot, SourceAudio, SourceId};

#[test]
fn control_ramp_lengths_follow_decision_9() {
    for (rate, n) in
        [(44_100, 882), (48_000, 960), (88_200, 1_764), (96_000, 1_920), (176_400, 3_528), (192_000, 3_840), (352_800, 7_056), (384_000, 7_680)]
    {
        assert_eq!(control_samples(rate), n, "{rate} Hz");
    }
}

/// What happens before a block (at an output sample).
#[derive(Clone)]
#[allow(clippy::large_enum_variant)]
enum Act {
    Publish(Session),
    Locate(Samples),
    Stop,
    Play,
}

/// The partitions every scene is rendered at (the brief's sizes and a mixed one); blocks are cut at
/// each scripted act, so every act lands on a block edge in every partition.
const PARTITIONS: [&[usize]; 6] = [&[1], &[32], &[512], &[4096], &[3, 250, 64], &[1024]];

/// Renders `s` on one engine at `rate` (largest block 4096) for `total` output samples from timeline
/// position 0, in blocks cycling through `sizes`, applying `acts` before the output samples they name;
/// the live input is 1.0 on two channels. Channel-major main mix.
fn script(s: &Session, rate: u32, total: usize, sizes: &[usize], acts: &[(usize, Act)]) -> Vec<Vec<f32>> {
    let max = 4096;
    let mut rig = PlanRig::at_rate(max, rate);
    rig.eng.serial = true;
    rig.publish(s);
    rig.eng.input = vec![vec![1.0f32; max]; 2];
    let ch = rig.eng.main_channels().max(2);
    let mut out = vec![Vec::new(); ch];
    let mut buf = vec![vec![0.0f32; max]; ch];
    let (mut done, mut pos, mut k) = (0usize, 0i64, 0usize);
    while done < total {
        for (_, a) in acts.iter().filter(|(at, _)| *at == done) {
            match a {
                Act::Publish(x) => rig.publish(x),
                Act::Locate(p) => pos = *p,
                Act::Stop => rig.eng.monitor_only = true,
                Act::Play => rig.eng.monitor_only = false,
            }
        }
        let next = acts.iter().map(|(at, _)| *at).filter(|&at| at > done).min().unwrap_or(total).min(total);
        let n = sizes[k % sizes.len()].min(next - done).min(max);
        k += 1;
        rig.eng.render_active(pos, n, &mut buf);
        for (o, b) in out.iter_mut().zip(&buf) {
            o.extend_from_slice(&b[..n]);
        }
        done += n;
        if !rig.eng.monitor_only {
            pos += n as i64;
        }
    }
    out
}

/// Renders `s` with `acts` at every partition, asserts the renders are bit-identical, returns one.
fn every_partition(what: &str, s: &Session, rate: u32, total: usize, acts: &[(usize, Act)]) -> Vec<Vec<f32>> {
    let mut first: Option<(Vec<Vec<u32>>, Vec<Vec<f32>>)> = None;
    for sizes in PARTITIONS {
        let out = script(s, rate, total, sizes, acts);
        match &first {
            None => first = Some((bits(&out), out)),
            Some((b, _)) => assert_eq!(&bits(&out), b, "{what}: blocks {sizes:?} render as blocks {:?}", PARTITIONS[0]),
        }
    }
    first.unwrap().1
}

/// A session at `rate` with one stereo audio track playing 1.0 (both channels) into the main mix.
fn dc(rate: u32) -> (Session, TrackId) {
    let mut s = Session { sample_rate: transit_time::SampleRate::new(rate).unwrap(), ..Session::default() };
    let t = stereo_dc_at(&mut s, rate, 1.0, 96_000, 970);
    (s, t)
}

fn with(s: &Session, f: impl FnOnce(&mut Session)) -> Session {
    let mut x = s.clone();
    f(&mut x);
    x
}

/// Decision 7's ramp from `from` toward `to` (a fixed target) at its `k`-th sample of `n`.
fn ramp(from: f64, to: f64, k: usize, n: usize) -> f64 {
    if k >= n { to } else { from + (to - from) * (k as f64 / n as f64) }
}

#[test]
fn a_hand_fader_move_glides_over_20_ms_onto_its_exact_target_at_every_partition() {
    let (s, t) = dc(48_000);
    let at = 4_096;
    let moved = with(&s, |x| x.track_mut(t).unwrap().mixer.volume_db = -6.0);
    let out = every_partition("fader", &s, 48_000, 8_192, &[(at, Act::Publish(moved))]);
    let g = db_to_gain_f64_unrounded(-6.0, FADER_CAP_DB);
    for c in &out {
        for (n, &x) in c.iter().enumerate() {
            let want = if n < at { 1.0 } else { ramp(1.0, g, n - at + 1, 960) as f32 };
            assert_eq!(x.to_bits(), want.to_bits(), "sample {n}");
        }
        // The record's figures: the first sample, the 480th, the 959th, then exactly the target.
        for (k, fig) in [(1usize, 0.999_480_426f64), (480, 0.750_593_603), (959, 0.501_706_839)] {
            assert!((f64::from(c[at + k - 1]) - fig).abs() < 1e-9, "ramp sample {k}: {}", c[at + k - 1]);
        }
        assert_eq!(c[at + 959].to_bits(), db_to_gain_f64(-6.0, FADER_CAP_DB).to_bits(), "the 960th sample is the target");
        assert!(c[at - 1..at + 960].windows(2).all(|w| w[1] < w[0]), "strictly monotonic");
        // No step larger than the ramp allows: at most |target - start| / 960 per sample (plus rounding).
        let most = c.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(f64::from(most) <= (1.0 - g) / 960.0 + 1e-7, "largest step {most}");
    }
}

#[test]
fn a_move_mid_ramp_restarts_from_the_smoothed_value_and_a_mute_is_not_stretched_by_it() {
    let (s, t) = dc(48_000);
    let at = 4_096;
    let six = with(&s, |x| x.track_mut(t).unwrap().mixer.volume_db = -6.0);
    let twelve = with(&s, |x| x.track_mut(t).unwrap().mixer.volume_db = -12.0);
    let (g6, g12) = (db_to_gain_f64_unrounded(-6.0, FADER_CAP_DB), db_to_gain_f64_unrounded(-12.0, FADER_CAP_DB));
    // -6 dB at 4,096, -12 dB 480 samples later: the second ramp starts from the first's value there.
    let out = every_partition("restart", &s, 48_000, 8_192, &[(at, Act::Publish(six.clone())), (at + 480, Act::Publish(twelve))]);
    let from = ramp(1.0, g6, 480, 960);
    for (n, &x) in out[0].iter().enumerate().skip(at) {
        let want = if n < at + 480 { ramp(1.0, g6, n - at + 1, 960) } else { ramp(from, g12, n - at - 480 + 1, 960) };
        assert_eq!(x.to_bits(), (want as f32).to_bits(), "sample {n}");
    }
    // A mute 100 samples into the level ramp: the gate reaches exactly 0 on its 240th sample.
    let muted = with(&six, |x| x.track_mut(t).unwrap().mixer.mute = true);
    let out = every_partition("mute in a ramp", &s, 48_000, 8_192, &[(at, Act::Publish(six)), (at + 100, Act::Publish(muted))]);
    for j in 0..240usize {
        let n = at + 100 + j;
        let want = (ramp(1.0, g6, n - at + 1, 960) * ((239 - j) as f64 / 240.0)) as f32;
        assert_eq!(out[0][n].to_bits(), want.to_bits(), "mute sample {j}");
    }
    assert!(out[0][at + 100 + 239..].iter().all(|x| x.to_bits() == 0), "exactly 0 from the gate's 240th sample");
}

/// A scene with moving lanes on every continuous control: a stepped Volume lane, a trim lane, a VCA
/// lane, a mono track's pan and send-level lanes, and a master lane.
fn moving_scene() -> (Session, [TrackId; 2]) {
    let (mut s, t) = dc(48_000);
    let mono = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let buf = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 96_000]] };
    s.pool.insert(SourceId(971), Arc::new(SourceAudio::new(buf)));
    let id = s.new_clip_id();
    let bus = s.add_bus("Send", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Return"));
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    let tm = s.track_mut(mono).unwrap();
    tm.playlist_mut().unwrap().clips.push(Clip::audio(id, "dc", SourceId(971), 0, 0, 96_000));
    tm.mixer.automation_mode = AutomationMode::Read;
    tm.automation.push(lane(AutoParam::Pan(0), &[(0, -1.0), (16_384, 1.0)]));
    tm.automation.push(lane(AutoParam::SendLevel(0), &[(0, 0.0), (16_384, -30.0)]));
    tm.mixer.sends[0] = Some(SendSlot::new(Route::Bus(bus)));
    let tr = s.track_mut(t).unwrap();
    tr.mixer.automation_mode = AutomationMode::Read;
    tr.mixer.vca = Some(vca.0);
    tr.automation.push(lane(AutoParam::Volume, &[(0, 0.0), (16_384, -24.0)]));
    tr.automation.push(lane(AutoParam::Plugin { slot: u8::MAX, param: "trim".into() }, &[(0, -3.0), (9_000, 2.0)]));
    let tv = s.track_mut(vca).unwrap();
    tv.mixer.automation_mode = AutomationMode::Read;
    tv.automation.push(lane(AutoParam::Volume, &[(0, 0.0), (12_000, -9.0)]));
    let tmst = s.track_mut(master).unwrap();
    tmst.mixer.automation_mode = AutomationMode::Read;
    tmst.automation.push(lane(AutoParam::Volume, &[(0, -1.0), (16_384, -7.0)]));
    (s, [t, mono])
}

#[test]
fn a_publish_that_changes_no_target_changes_no_bit() {
    let (s, [t, _]) = moving_scene();
    let plain = script(&s, 48_000, 12_288, &[256], &[]);
    // The same snapshot again, and one with a change no stage reads (a track's name), mid-lane.
    let renamed = with(&s, |x| x.track_mut(t).unwrap().name = "Renamed".into());
    let scripts =
        [("same", vec![(4_096, Act::Publish(s.clone()))]), ("renamed", vec![(4_096, Act::Publish(renamed)), (6_000, Act::Publish(s.clone()))])];
    for (what, acts) in &scripts {
        for sizes in [&[256usize][..], &[1], &[3, 250, 64]] {
            assert_eq!(bits(&script(&s, 48_000, 12_288, sizes, acts)), bits(&plain), "{what}, blocks {sizes:?}");
        }
    }
}

#[test]
fn a_move_during_an_automated_ramp_glides_from_where_the_lane_was_and_follows_a_moving_target() {
    let (s, t) = dc(48_000);
    let lane_db = |n: usize| -24.0 * (n as f64 / 16_384.0);
    let s = with(&s, |x| {
        let tr = x.track_mut(t).unwrap();
        tr.mixer.automation_mode = AutomationMode::Read;
        tr.automation.push(lane(AutoParam::Volume, &[(0, 0.0), (16_384, -24.0)]));
    });
    let at = 4_096;
    // Pressed in Touch: the lane stops ruling and the held value (-30 dB) takes over over 20 ms.
    let pressed = with(&s, |x| {
        let tr = x.track_mut(t).unwrap();
        (tr.mixer.automation_mode, tr.mixer.volume_db, tr.mixer.touched) = (AutomationMode::Touch, -30.0, vec![AutoParam::Volume]);
    });
    let out = every_partition("press", &s, 48_000, 8_192, &[(at, Act::Publish(pressed))]);
    let from = 10f64.powf(lane_db(at - 1) / 20.0);
    let held = db_to_gain_f64_unrounded(-30.0, FADER_CAP_DB);
    for (n, &x) in out[0].iter().enumerate().skip(at).take(959) {
        assert!(faithful(x, ramp(from, held, n - at + 1, 960)), "press, sample {n}: {x:e}");
    }
    assert!(out[0][at + 959..].iter().all(|x| x.to_bits() == (held as f32).to_bits()), "the held value from the ramp's end");
    // A trim lane offset of -6 dB under the moving Volume lane: the target moves during the ramp.
    let trim = AutoParam::Plugin { slot: u8::MAX, param: "trim".into() };
    let trimmed = with(&s, |x| x.track_mut(t).unwrap().automation.push(lane(trim, &[(0, -6.0)])));
    let out = every_partition("moving target", &s, 48_000, 8_192, &[(at, Act::Publish(trimmed))]);
    for (n, &x) in out[0].iter().enumerate().skip(at).take(959) {
        let target = 10f64.powf((lane_db(n) - 6.0) / 20.0);
        assert!(faithful(x, ramp(from, target, n - at + 1, 960)), "moving target, sample {n}: {x:e}");
    }
}

#[test]
fn a_touch_release_returns_without_a_hand_ramp() {
    let (s, t) = dc(48_000);
    let held = with(&s, |x| {
        let tr = x.track_mut(t).unwrap();
        (tr.mixer.automation_mode, tr.mixer.volume_db, tr.mixer.touched) = (AutomationMode::Touch, -6.0, vec![AutoParam::Volume]);
        tr.automation.push(lane(AutoParam::Volume, &[(0, -20.0)]));
    });
    let released = with(&held, |x| x.track_mut(t).unwrap().mixer.touched.clear());
    let at = 4_096;
    let out = every_partition("release", &held, 48_000, 8_192, &[(at, Act::Publish(released))]);
    let len = crate::touch::return_samples(48_000) as f64;
    for (n, &x) in out[0].iter().enumerate().skip(at).take(2_000) {
        let left = len - (n - at) as f64;
        let want = db_to_gain_f64(-6.0 + (-20.0 - -6.0) * (1.0 - left / len), FADER_CAP_DB);
        assert_eq!(x.to_bits(), want.to_bits(), "the return alone, sample {n}");
    }
}

#[test]
fn stopped_monitoring_carries_a_ramp_and_playback_starts_on_the_target() {
    // An input-monitoring track (the live input is 1.0): heard stopped and playing alike.
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().mixer.input_monitor = true;
    let moved = with(&s, |x| x.track_mut(t).unwrap().mixer.volume_db = -6.0);
    let g = db_to_gain_f64_unrounded(-6.0, FADER_CAP_DB);
    // Stopped from the start; moved at 1,024; 1,024 stopped samples later the transport plays.
    let acts = [(0, Act::Stop), (1_024, Act::Publish(moved)), (2_048, Act::Play)];
    let out = every_partition("stopped", &s, 48_000, 4_096, &acts);
    for (n, &x) in out[0].iter().enumerate().skip(1_024) {
        let want = ramp(1.0, g, n - 1_023, 960) as f32;
        assert_eq!(x.to_bits(), want.to_bits(), "sample {n}");
    }
    assert_eq!(out[0][2_048].to_bits(), (g as f32).to_bits(), "playback starts on the target");
}

#[test]
fn playback_started_mid_ramp_carries_the_rest_of_a_ramp_begun_while_stopped() {
    // Moved at 1,024 while stopped; the transport plays 480 samples later, halfway through the
    // 960-sample ramp: the played samples go on with the same ramp (its counter counts every rendered
    // sample, stopped or playing), landing on the target at the ramp's 960th sample (ADR 0058,
    // decision 15 and the G4 amendment's H.2).
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().mixer.input_monitor = true;
    let moved = with(&s, |x| x.track_mut(t).unwrap().mixer.volume_db = -6.0);
    let g = db_to_gain_f64_unrounded(-6.0, FADER_CAP_DB);
    let acts = [(0, Act::Stop), (1_024, Act::Publish(moved)), (1_504, Act::Play)];
    let out = every_partition("playback mid-ramp", &s, 48_000, 4_096, &acts);
    for (n, &x) in out[0].iter().enumerate() {
        let want = if n < 1_024 { 1.0 } else { ramp(1.0, g, n - 1_023, 960) as f32 };
        assert_eq!(x.to_bits(), want.to_bits(), "sample {n}");
    }
    assert!(out[0][1_504] < out[0][1_503] && out[0][1_504] > g as f32, "the first played sample is mid-ramp");
    assert_eq!(out[0][1_024 + 959].to_bits(), db_to_gain_f64(-6.0, FADER_CAP_DB).to_bits(), "on the target at the ramp's 960th sample");
}

#[test]
fn a_strips_hand_state_is_the_size_the_record_states() {
    // The G4 amendment (H.3) states this figure; a strip pool's spare cell carries one each.
    // 2026-12-12 (#614 P.8): 16 bytes more, the fader's last ramp the write stamps read.
    // 2026-12-22 (#818): 1,176 bytes more, 56 for each gate's glide: the fader's, and each send's own
    // and, pre-fader, the strip's.
    assert_eq!(size_of::<HandRamps>(), 10_504, "size of HandRamps on a 64-bit target");
}

#[test]
fn the_phase_invert_crosses_zero_over_5_ms_by_the_linear_law() {
    for (rate, ns) in [(48_000u32, 240usize), (44_100, 221)] {
        let (s, t) = dc(rate);
        let at = 4_096;
        let flipped = with(&s, |x| x.track_mut(t).unwrap().mixer.phase_invert = true);
        let out = every_partition("phase", &s, rate, 8_192, &[(at, Act::Publish(flipped.clone()))]);
        for (n, &x) in out[0].iter().enumerate().skip(at) {
            assert_eq!(x.to_bits(), (ramp(1.0, -1.0, n - at + 1, ns) as f32).to_bits(), "{rate} Hz, sample {n}");
        }
        if ns % 2 == 0 {
            assert_eq!(out[0][at + ns / 2 - 1].to_bits(), 0, "{rate} Hz: exactly 0 halfway");
        } else {
            let r = rounded_ratio(1, 221);
            assert_eq!((out[0][at + 109], out[0][at + 110]), (r, -r), "{rate} Hz: plus and minus 1/221 around the middle");
            assert!(out[0].iter().all(|x| *x != 0.0), "{rate} Hz: no sample is 0");
        }
        // Reversed 100 samples in: a full N_s ramp from the smoothed value (not back at the same slope).
        let out = every_partition("phase back", &s, rate, 8_192, &[(at, Act::Publish(flipped)), (at + 100, Act::Publish(s.clone()))]);
        let from = ramp(1.0, -1.0, 100, ns);
        for (n, &x) in out[0].iter().enumerate().skip(at + 100) {
            assert_eq!(x.to_bits(), (ramp(from, 1.0, n - at - 99, ns) as f32).to_bits(), "{rate} Hz back, sample {n}");
        }
    }
}

#[test]
fn a_static_trim_glides_toward_its_unrounded_target() {
    let (s, t) = dc(48_000);
    let at = 4_096;
    let trimmed = with(&s, |x| x.track_mut(t).unwrap().mixer.trim_db = -6.0);
    let out = every_partition("trim", &s, 48_000, 8_192, &[(at, Act::Publish(trimmed))]);
    let g = db_to_gain_f64_unrounded(-6.0, TRIM_CAP_DB);
    for (n, &x) in out[0].iter().enumerate().skip(at) {
        assert_eq!(x.to_bits(), (ramp(1.0, g, n - at + 1, 960) as f32).to_bits(), "sample {n}");
    }
    assert_eq!(f64::from(out[0][at + 60]), 0.968_304_634_094_238_3, "the record's sample 61");
}

#[test]
fn a_send_level_glides_onto_its_exact_target() {
    let (s, t) = crate::send_tests::send_scene(48_000, false, false, Vec::new());
    let at = 4_096;
    let moved = with(&s, |x| x.track_mut(t).unwrap().mixer.sends[0].as_mut().unwrap().level_db = -6.0);
    let out = every_partition("send level", &s, 48_000, 8_192, &[(at, Act::Publish(moved))]);
    let g = db_to_gain_f64_unrounded(-6.0, FADER_CAP_DB);
    for (n, &x) in out[0].iter().enumerate() {
        let want = if n < at { 1.0 } else { ramp(1.0, g, n - at + 1, 960) as f32 };
        assert_eq!(x.to_bits(), want.to_bits(), "sample {n}");
    }
    assert_eq!(out[0][at + 959].to_bits(), db_to_gain_f64(-6.0, FADER_CAP_DB).to_bits());
}

#[test]
fn a_master_and_a_vca_move_glide() {
    for vca_move in [false, true] {
        let (mut s, t) = dc(48_000);
        let m = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        let v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
        s.track_mut(t).unwrap().mixer.vca = Some(v.0);
        let moved = with(&s, |x| x.track_mut(if vca_move { v } else { m }).unwrap().mixer.volume_db = -6.0);
        let out = every_partition("master or VCA", &s, 48_000, 8_192, &[(4_096, Act::Publish(moved))]);
        let g = db_to_gain_f64_unrounded(-6.0, FADER_CAP_DB);
        for (n, &x) in out[0].iter().enumerate().skip(4_096) {
            assert_eq!(x.to_bits(), (ramp(1.0, g, n - 4_095, 960) as f32).to_bits(), "VCA {vca_move}, sample {n}");
        }
    }
}

/// A member of a VCA at -6 dB and of the same VCA muted, with the VCA deactivated at 4,096 and
/// reactivated at 8,192 (ruling of 2026-12-14: "Deactivation must not ... introduce audio
/// discontinuities"; ADR 0058 decision 6, amended 2026-12-14).
fn vca_toggled(mute: bool) -> (Session, Vec<(usize, Act)>) {
    let (mut s, t) = dc(48_000);
    let v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().mixer.vca = Some(v.0);
    if mute {
        s.track_mut(v).unwrap().mixer.mute = true;
    } else {
        s.track_mut(v).unwrap().mixer.volume_db = -6.0;
    }
    let off = with(&s, |x| x.track_mut(v).unwrap().inactive = true);
    let acts = vec![(4_096, Act::Publish(off)), (8_192, Act::Publish(s.clone()))];
    (s, acts)
}

/// Deactivating the VCA reaches its member as a change of target: the member glides to its own
/// level by decision 7's ramp at every partition, and reactivating glides it back the same way.
#[test]
fn deactivating_and_reactivating_a_vca_glide_its_member_without_a_step() {
    let (s, acts) = vca_toggled(false);
    let out = every_partition("VCA level", &s, 48_000, 12_288, &acts);
    let g = db_to_gain_f64_unrounded(-6.0, FADER_CAP_DB);
    for c in &out {
        for (n, &x) in c.iter().enumerate() {
            let want = if n < 4_096 {
                g
            } else if n < 8_192 {
                ramp(g, 1.0, n - 4_095, 960)
            } else {
                ramp(1.0, g, n - 8_191, 960)
            };
            assert_eq!(x.to_bits(), (want as f32).to_bits(), "sample {n}");
        }
        let most = c.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(f64::from(most) <= (1.0 - g) / 960.0 + 1e-7, "largest step {most}");
    }
}

/// The same with the VCA's Volume lane moving across both changes: the member glides from the lane
/// to its own level and back onto the moving lane, never by a step.
#[test]
fn deactivating_and_reactivating_a_vca_with_a_moving_lane_makes_no_step() {
    let (mut s, t) = dc(48_000);
    let v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().mixer.vca = Some(v.0);
    s.track_mut(v).unwrap().automation.push(lane(AutoParam::Volume, &[(0, -6.0), (12_288, -12.0)]));
    let off = with(&s, |x| x.track_mut(v).unwrap().inactive = true);
    let acts = vec![(4_096, Act::Publish(off)), (8_192, Act::Publish(s.clone()))];
    let low = db_to_gain_f64_unrounded(-12.0, FADER_CAP_DB);
    for c in &every_partition("VCA lane", &s, 48_000, 12_288, &acts) {
        assert!(c[4_095] < 0.45, "on the lane before the change: {}", c[4_095]);
        assert_eq!(c[8_191].to_bits(), 1.0f32.to_bits(), "at its own level while the VCA is inactive");
        assert!((f64::from(c[12_287]) - low).abs() < 1e-3, "back on the lane: {}", c[12_287]);
        // The 20 ms ramp over at most the whole distance, plus the lane's own slope (below 1e-4).
        let most = c.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(f64::from(most) <= (1.0 - low) / 960.0 + 1e-4, "largest step {most}");
    }
}

/// Deactivating a muted VCA opens its member's hand gate over the 5 ms switch ramp (decision 6);
/// reactivating closes it the same way, at every partition.
#[test]
fn deactivating_and_reactivating_a_muted_vca_ramp_its_members_gate() {
    let (s, acts) = vca_toggled(true);
    let out = every_partition("VCA mute", &s, 48_000, 12_288, &acts);
    for c in &out {
        for (n, &x) in c.iter().enumerate() {
            let count = if n < 4_096 {
                0
            } else if n < 8_192 {
                (n - 4_095).min(240)
            } else {
                240 - (n - 8_191).min(240)
            };
            assert_eq!(x.to_bits(), ((count as f64 / 240.0) as f32).to_bits(), "sample {n}");
        }
        let most = c.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(f64::from(most) <= 1.0 / 240.0 + 1e-7, "largest step {most}");
    }
}

/// Deactivating a soloed VCA in mid-play: the track it had soloed out opens over the 5 ms switch
/// ramp, its member's level does not move, and reactivating closes the other track the same way.
#[test]
fn deactivating_and_reactivating_a_soloed_vca_ramp_the_tracks_it_soloed_out() {
    let (mut s, t) = dc(48_000);
    stereo_dc_at(&mut s, 48_000, 0.5, 96_000, 971);
    let v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().mixer.vca = Some(v.0);
    s.track_mut(v).unwrap().mixer.solo = true;
    let off = with(&s, |x| x.track_mut(v).unwrap().inactive = true);
    let acts = vec![(4_096, Act::Publish(off)), (8_192, Act::Publish(s.clone()))];
    for c in &every_partition("VCA solo", &s, 48_000, 12_288, &acts) {
        for (n, &x) in c.iter().enumerate() {
            let count = if n < 4_096 {
                0
            } else if n < 8_192 {
                (n - 4_095).min(240)
            } else {
                240 - (n - 8_191).min(240)
            };
            let want = 1.0 + 0.5 * (count as f64 / 240.0);
            assert!((f64::from(x) - want).abs() < 1e-6, "sample {n}: {x}, want {want}");
        }
        let most = c.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(f64::from(most) <= 0.5 / 240.0 + 1e-6, "largest step {most}");
    }
}

/// A mono track playing 1.0 into the main mix at pan 0 (the -3 dB law), or a stereo track playing 1.0
/// on its left or its right channel alone (each of its rows on the balance law).
fn pan_scene(fmt: ChannelFormat, right: bool) -> (Session, TrackId) {
    let mut s = Session::default();
    let chans = match fmt {
        ChannelFormat::Mono => vec![vec![1.0; 96_000]],
        _ if right => vec![vec![0.0; 96_000], vec![1.0; 96_000]],
        _ => vec![vec![1.0; 96_000], vec![0.0; 96_000]],
    };
    let t = s.add_track(TrackKind::Audio, fmt, None);
    s.pool.insert(SourceId(972), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: chans })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "dc", SourceId(972), 0, 0, 96_000));
    (s, t)
}

/// Asserts each destination channel `d` of `out` holds `from[d]` before `at` and ramps to `to[d]`
/// from it (a row's coefficients times a source of 1.0).
fn assert_row(what: &str, out: &[Vec<f32>], at: usize, from: (f32, f32), to: (f32, f32)) {
    for (d, (a, b)) in [(from.0, to.0), (from.1, to.1)].into_iter().enumerate() {
        for (n, &x) in out[d].iter().enumerate() {
            let want = if n < at { a } else { ramp(f64::from(a), f64::from(b), n - at + 1, 960) as f32 };
            assert_eq!(x.to_bits(), want.to_bits(), "{what}, channel {d}, sample {n}");
        }
    }
}

#[test]
fn a_pan_move_glides_each_coefficient_of_its_own_row() {
    let at = 4_096;
    // Mono: center to hard left, each destination channel's coefficient from law(0) to law(-1).
    let (s, t) = pan_scene(ChannelFormat::Mono, false);
    let left = with(&s, |x| x.track_mut(t).unwrap().mixer.pan = vec![-1.0]);
    let out = every_partition("mono pan", &s, 48_000, 8_192, &[(at, Act::Publish(left))]);
    assert_row("mono pan", &out, at, gains(0.0, PanLaw::Minus3), gains(-1.0, PanLaw::Minus3));
    // Stereo: a move of Pan(1) ramps row 1 (the right channel's), and leaves row 0 untouched.
    let move_right = |s: &Session, t: TrackId| {
        let base = s.track(t).unwrap().mixer.pan.clone();
        (with(s, |x| x.track_mut(t).unwrap().mixer.pan = vec![base[0], 0.0]), base)
    };
    let (s, t) = pan_scene(ChannelFormat::Stereo, true);
    let (moved, base) = move_right(&s, t);
    let out = every_partition("stereo pan", &s, 48_000, 8_192, &[(at, Act::Publish(moved))]);
    assert_row("stereo pan row 1", &out, at, gains(base[1], PanLaw::Zero), gains(0.0, PanLaw::Zero));
    // Row 0 on a moving lane (a ramp started on it by mistake would leave the lane): bit-identical.
    let (s, t) = pan_scene(ChannelFormat::Stereo, false);
    let s = with(&s, |x| {
        let tr = x.track_mut(t).unwrap();
        tr.mixer.automation_mode = AutomationMode::Read;
        tr.automation.push(lane(AutoParam::Pan(0), &[(0, -1.0), (16_384, 0.5)]));
    });
    let (moved, _) = move_right(&s, t);
    let still = script(&s, 48_000, 8_192, &[256], &[]);
    let row0 = script(&s, 48_000, 8_192, &[256], &[(at, Act::Publish(moved))]);
    assert_eq!(bits(&row0), bits(&still), "row 0 is untouched by a move of Pan(1)");
}

#[test]
fn a_send_pan_move_glides() {
    let (s, t) = crate::send_tests::send_scene(48_000, true, false, Vec::new());
    let at = 4_096;
    let moved = with(&s, |x| x.track_mut(t).unwrap().mixer.sends[0].as_mut().unwrap().pan = 1.0);
    let out = every_partition("send pan", &s, 48_000, 8_192, &[(at, Act::Publish(moved))]);
    let base = s.track(t).unwrap().mixer.sends[0].as_ref().unwrap().pan;
    assert_row("send pan", &out, at, gains(base, PanLaw::Minus3), gains(1.0, PanLaw::Minus3));
}

#[test]
fn a_pan_return_blends_from_the_row_captured_at_its_release() {
    // Pan(0) of a mono track held at -1 over a lane, released at 4,096; 1,000 samples into the return
    // the stored pan is edited (as an undo would): the return goes on from the row it captured.
    let (s, t) = pan_scene(ChannelFormat::Mono, false);
    let held = with(&s, |x| {
        let tr = x.track_mut(t).unwrap();
        (tr.mixer.automation_mode, tr.mixer.pan, tr.mixer.touched) = (AutomationMode::Touch, vec![-1.0], vec![AutoParam::Pan(0)]);
        tr.automation.push(lane(AutoParam::Pan(0), &[(0, 1.0)]));
    });
    let released = with(&held, |x| x.track_mut(t).unwrap().mixer.touched.clear());
    let edited = with(&released, |x| x.track_mut(t).unwrap().mixer.pan = vec![0.5]);
    let plain = every_partition("return", &held, 48_000, 12_288, &[(4_096, Act::Publish(released.clone()))]);
    let edit = every_partition("return, edited", &held, 48_000, 12_288, &[(4_096, Act::Publish(released)), (5_096, Act::Publish(edited))]);
    assert_eq!(bits(&edit), bits(&plain), "the held row is the one captured at the release");
}

#[test]
fn live_state_is_partition_invariant_for_one_event_sequence_and_follows_decision_15() {
    // Events at multiples of 4,096, on controls no lane rules (the static trim of the monitored track,
    // the mono track's fader and send pan): a trim and a fader move; a mute; a send pan move with a
    // seek; a move with a Stop (input monitoring hears the trim ramp through the stopped blocks); a
    // move with Play; a reused-plan adoption mid-ramp; a rebuilt strip mid-ramp.
    let (s, [t, mono]) = moving_scene();
    let s = with(&s, |x| x.track_mut(t).unwrap().mixer.input_monitor = true);
    let step = |from: &Session, f: &dyn Fn(&mut Track)| with(from, |x| f(x.track_mut(t).unwrap()));
    let a = with(&step(&s, &|tr| tr.mixer.trim_db = -6.0), |x| x.track_mut(mono).unwrap().mixer.volume_db = -6.0);
    let b = step(&a, &|tr| tr.mixer.mute = true);
    let c = with(&step(&b, &|tr| tr.mixer.mute = false), |x| x.track_mut(mono).unwrap().mixer.sends[0].as_mut().unwrap().pan = 0.5);
    let d = step(&c, &|tr| tr.mixer.trim_db = 3.0);
    let e = step(&d, &|tr| tr.mixer.trim_db = -20.0);
    let f_plain = step(&e, &|tr| tr.mixer.trim_db = -3.0);
    let mut f = f_plain.clone();
    f.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let g = with(&step(&f, &|tr| tr.mixer.trim_db = -9.0), |x| x.track_mut(mono).unwrap().format = ChannelFormat::Stereo);
    let acts = vec![
        (4_096, Act::Publish(a)),
        (8_192, Act::Publish(b)),
        (12_288, Act::Publish(c)),
        (12_288, Act::Locate(2_000)),
        (16_384, Act::Publish(d)),
        (16_384, Act::Stop),
        (20_480, Act::Publish(e)),
        (20_480, Act::Play),
        (24_576, Act::Publish(f)),
        (28_672, Act::Publish(g)),
    ];
    let out = every_partition("live state", &s, 48_000, 32_768, &acts);
    // The reused-plan adoption kept the running ramp: the same as the move published without it.
    let mut plain = acts[..8].to_vec();
    plain.push((24_576, Act::Publish(f_plain)));
    let without = script(&s, 48_000, 28_672, &[256], &plain);
    for (c, w) in out.iter().zip(&without) {
        assert_eq!(bits(&[c[..28_672].to_vec()]), bits(std::slice::from_ref(w)), "kept through the adoption");
    }
}

#[test]
fn a_bounce_renders_as_if_no_control_were_held() {
    let (s, t) = dc(48_000);
    let read = with(&s, |x| {
        let tr = x.track_mut(t).unwrap();
        (tr.mixer.automation_mode, tr.mixer.volume_db) = (AutomationMode::Touch, -6.0);
        tr.automation.push(lane(AutoParam::Volume, &[(0, 0.0), (4_096, -24.0)]));
    });
    let held = with(&read, |x| x.track_mut(t).unwrap().mixer.touched = vec![AutoParam::Volume]);
    let bounce = render_range(&held, Range::new(0, 4_096), 1024);
    assert_eq!(bits(&bounce), bits(&render_range(&read, Range::new(0, 4_096), 1024)), "the bounce reads the lane");
    assert_eq!(bits(&bounce), bits(&script(&read, 48_000, 4_096, &[256], &[])), "and equals playback of the unheld session");
    assert_ne!(bits(&bounce), bits(&script(&held, 48_000, 4_096, &[256], &[])), "live, the held control rules");
}

#[test]
fn a_rebuilt_strip_applies_its_target_at_once() {
    let (s, t) = dc(48_000);
    let rebuilt = with(&s, |x| {
        let tr = x.track_mut(t).unwrap();
        (tr.mixer.volume_db, tr.format) = (-6.0, ChannelFormat::Mono);
    });
    let out = script(&s, 48_000, 8_192, &[256], &[(4_096, Act::Publish(rebuilt))]);
    let settled = out[0][8_191];
    assert!(settled < 0.6 && out[0][4_096..].iter().all(|x| x.to_bits() == settled.to_bits()), "at its target at once");
}

/// A monitored stereo track (the live input is 1.0) on a Volume lane whose piece runs from -2^20 to
/// +2^20 dB over 2^40 - 1 samples (decision 17's stepping, at the edge of the amendment's bound, where
/// the anchored chain and the per-sample rule differ most), in Touch, read around 2^39.
fn chained_lane_scene() -> (Session, TrackId) {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let m = (1u64 << 20) as f32;
    let tr = s.track_mut(t).unwrap();
    tr.mixer.input_monitor = true;
    tr.mixer.automation_mode = AutomationMode::Touch;
    tr.mixer.volume_db = -6.0;
    tr.automation.push(lane(AutoParam::Volume, &[(0, -m), ((1i64 << 40) - 1, m)]));
    (s, t)
}

#[test]
fn a_block_with_the_gate_closed_throughout_keeps_the_target_the_open_render_would_keep() {
    // Muted at 4,096 (the gate closes over 240 samples), then pressed in Touch and unmuted together
    // at 8,192: the fader ramps from its smoothed value at 8,191. With blocks of 4,096 that sample
    // ends a block in which the gate closed (the anchored chain's value); with blocks of 1,024 it ends
    // a block closed throughout, which must keep the same value and the same evaluator, not the
    // per-sample one (the chain and the per-sample rule differ there by about 5e-15 relative, below
    // what the output shows except at a rare sample, so the state is compared as well).
    let (s, t) = chained_lane_scene();
    let muted = with(&s, |x| x.track_mut(t).unwrap().mixer.mute = true);
    let pressed = with(&s, |x| x.track_mut(t).unwrap().mixer.touched = vec![AutoParam::Volume]);
    for k in 0..4i64 {
        let start = (1i64 << 39) + k * 997;
        let mut first: Option<(String, Vec<Vec<u32>>)> = None;
        for sizes in PARTITIONS {
            let mut rig = PlanRig::at_rate(4096, 48_000);
            rig.eng.serial = true;
            rig.publish(&s);
            rig.eng.input = vec![vec![1.0f32; 4096]; 2];
            let mut buf = vec![vec![0.0f32; 4096]; 2];
            let mut out = vec![Vec::new(); 2];
            let (mut done, mut j, mut state) = (0usize, 0usize, String::new());
            while done < 9_216 {
                match done {
                    4_096 => rig.publish(&muted),
                    8_192 => {
                        let i = rig.eng.strip_index(t).unwrap();
                        state = format!("{:?}", rig.eng.plan.as_deref().unwrap().tables.strips[i].ramps.fader);
                        rig.publish(&pressed);
                    }
                    _ => {}
                }
                let next = if done < 4_096 {
                    4_096
                } else if done < 8_192 {
                    8_192
                } else {
                    9_216
                };
                let n = sizes[j % sizes.len()].min(next - done);
                j += 1;
                rig.eng.render_active(start + done as i64, n, &mut buf);
                for (o, b) in out.iter_mut().zip(&buf) {
                    o.extend_from_slice(&b[..n]);
                }
                done += n;
            }
            let got = (state, bits(&out));
            match &first {
                None => first = Some(got),
                Some(f) => {
                    assert_eq!(got.0, f.0, "offset {k}: blocks {sizes:?} keep the hand state blocks {:?} keep", PARTITIONS[0]);
                    assert_eq!(got.1, f.1, "offset {k}: blocks {sizes:?} render as blocks {:?}", PARTITIONS[0]);
                }
            }
        }
    }
}

#[test]
fn a_vca_released_in_touch_glides_its_members_to_the_vca_lane() {
    // A VCA held in Touch at -6 dB over its flat -12 dB lane, released at 4,096: the member has no
    // return for the VCA's term (decision 4), so the release reaches it as a target change and the
    // member's hand ramp glides from -6 to -12 dB over 20 ms (pass 1's decision 1).
    let (mut s, t) = dc(48_000);
    let v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().mixer.vca = Some(v.0);
    let tv = s.track_mut(v).unwrap();
    (tv.mixer.automation_mode, tv.mixer.volume_db, tv.mixer.touched) = (AutomationMode::Touch, -6.0, vec![AutoParam::Volume]);
    tv.automation.push(lane(AutoParam::Volume, &[(0, -12.0)]));
    let released = with(&s, |x| x.track_mut(v).unwrap().mixer.touched.clear());
    let out = every_partition("VCA release", &s, 48_000, 8_192, &[(4_096, Act::Publish(released))]);
    let (g6, g12) = (db_to_gain_f64_unrounded(-6.0, FADER_CAP_DB), db_to_gain_f64_unrounded(-12.0, FADER_CAP_DB));
    for (n, &x) in out[0].iter().enumerate() {
        let want = if n < 4_096 { g6 as f32 } else { ramp(g6, g12, n - 4_095, 960) as f32 };
        assert_eq!(x.to_bits(), want.to_bits(), "sample {n}");
    }
    assert_eq!(out[0][4_096 + 959].to_bits(), db_to_gain_f64(-12.0, FADER_CAP_DB).to_bits(), "on the VCA lane at the 960th sample");
}

#[test]
fn a_fader_move_at_44_1_khz_glides_over_882_samples() {
    let (s, t) = dc(44_100);
    let moved = with(&s, |x| x.track_mut(t).unwrap().mixer.volume_db = -6.0);
    let out = every_partition("44.1 kHz fader", &s, 44_100, 8_192, &[(4_096, Act::Publish(moved))]);
    let g = db_to_gain_f64_unrounded(-6.0, FADER_CAP_DB);
    for (n, &x) in out[0].iter().enumerate() {
        let want = if n < 4_096 { 1.0 } else { ramp(1.0, g, n - 4_095, 882) as f32 };
        assert_eq!(x.to_bits(), want.to_bits(), "sample {n}");
    }
    assert_ne!(out[0][4_096 + 880], out[0][4_096 + 881], "still moving on the 881st sample");
    assert_eq!(out[0][4_096 + 881].to_bits(), db_to_gain_f64(-6.0, FADER_CAP_DB).to_bits(), "the 882nd sample is the target");
}

#[test]
fn a_strip_mute_closes_a_pre_fader_send_during_its_level_ramp() {
    // Send 0 pre-fader at 0 dB; its level moved to -6 dB at 4,096, the strip muted 100 samples later:
    // the send's gain is `(H · sendgate) · g_strip`, the strip gate reaching exactly 0 on its 240th
    // sample whatever the level ramp does.
    let (s, t) = crate::send_tests::send_scene(48_000, false, true, Vec::new());
    let level = with(&s, |x| x.track_mut(t).unwrap().mixer.sends[0].as_mut().unwrap().level_db = -6.0);
    let muted = with(&level, |x| x.track_mut(t).unwrap().mixer.mute = true);
    let out = every_partition("pre-fader send", &s, 48_000, 8_192, &[(4_096, Act::Publish(level)), (4_196, Act::Publish(muted))]);
    let g = db_to_gain_f64_unrounded(-6.0, FADER_CAP_DB);
    for (n, &x) in out[0].iter().enumerate() {
        let want = match n {
            0..4_096 => 1.0,
            4_096..4_196 => ramp(1.0, g, n - 4_095, 960) as f32,
            _ => (ramp(1.0, g, n - 4_095, 960) * (239u32.saturating_sub((n - 4_196) as u32) as f64 / 240.0)) as f32,
        };
        assert_eq!(x.to_bits(), want.to_bits(), "sample {n}");
    }
    assert!(out[0][4_196 + 239..].iter().all(|x| x.to_bits() == 0), "exactly 0 from the strip gate's 240th sample");
}

#[test]
fn an_output_rerouted_mid_ramp_applies_its_new_rows_at_once() {
    // A mono track playing 1.0 at pan 0 into the main mix; panned hard left at 4,096 (a 960-sample
    // row ramp), then, 300 samples in, its output rerouted to a bus read by an aux that passes it bit
    // for bit: the output's state counts for its destination (pass 1's decision 2), so the rerouted
    // rows are the law of the new pan at once.
    let (mut s, t) = pan_scene(ChannelFormat::Mono, false);
    let bus = s.add_bus("Reroute", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Return"));
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    let left = with(&s, |x| x.track_mut(t).unwrap().mixer.pan = vec![-1.0]);
    let rerouted = with(&left, |x| x.track_mut(t).unwrap().mixer.output = Route::Bus(bus));
    let out = every_partition("reroute", &s, 48_000, 8_192, &[(4_096, Act::Publish(left)), (4_396, Act::Publish(rerouted))]);
    let (a, b) = (gains(0.0, PanLaw::Minus3), gains(-1.0, PanLaw::Minus3));
    for (d, (from, to)) in [(a.0, b.0), (a.1, b.1)].into_iter().enumerate() {
        for (n, &x) in out[d].iter().enumerate() {
            let want = match n {
                0..4_096 => from,
                4_096..4_396 => ramp(f64::from(from), f64::from(to), n - 4_095, 960) as f32,
                _ => to,
            };
            assert_eq!(x.to_bits(), want.to_bits(), "channel {d}, sample {n}");
        }
    }
}
