//! Clock follow slice 2, end to end: an audio clip through the real callback while following (rig
//! builds only). The same harness as `follow_tests` (the ingress worker's follower, the callback's
//! slot and `Audio::fill` block by block, the device clock the test's presentation line), with a
//! session of one mono audio track instead of the click: a clip at bar 2 of a 120 BPM session,
//! followed at 180. The clip's first sample sounds when the master reaches bar 2, its content plays
//! at unit speed, and after a Stop inside the clip a Continue enters it at the content the master's
//! tempo has reached since bar 2.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::{Arrangement, Presentation};
use super::follow_tests::{BASE, BLOCK, Ev, P180, RATE, Run, presented};
use std::sync::Arc;
use transit_audio_io::AudioBuffer;
use transit_model::{ChannelFormat, Clip, Session, SourceAudio, SourceId, TrackKind};

const SOURCE: SourceId = SourceId(733);
/// Bar 2 of the 120 BPM session in samples, and in Clock ticks (24 a beat, four beats a bar).
const BAR: i64 = 96_000;
const BAR_TICKS: f64 = 96.0;
/// The bound on the clip's onset and entry error against the received Clocks, in output frames
/// (2 ms: the click's settled phase bound in `follow_tests`).
const BOUND: f64 = 96.0;

/// A 120 BPM session with one mono audio track holding a two-bar clip at bar 2 whose source sample
/// `i` is `(i + 1) / 2^24` (every sample different, exact in f32).
fn session() -> Session {
    let mut s = Session { tempo: transit_time::TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let ramp = (0..4 * BAR).map(|i| (i + 1) as f32 / 16_777_216.0).collect();
    s.pool.insert(SOURCE, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![ramp] })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "loop", SOURCE, 0, BAR, 2 * BAR));
    s
}

/// The source index frame `f` of the output plays, given the track's gain `g` into the left
/// channel (`None` for silence).
fn content(left: &[f32], f: usize, g: f32) -> Option<f64> {
    let x = *left.get(f)?;
    (x != 0.0).then(|| f64::from(x / g) * 16_777_216.0 - 1.0)
}

#[test]
fn a_followed_audio_clip_starts_on_its_bar_plays_at_unit_speed_and_a_continue_enters_it_in_place() {
    for clock in [Presentation::Map, Presentation::Entry] {
        clip_end_to_end(clock);
    }
}

fn clip_end_to_end(clock: Presentation) {
    let at = |s: f64| BASE + (s * 1e9) as u64;
    // The master at 180: Start at 0.51 s; bar 2 is 4 beats (96 Clocks, 1.333 s) later; Stop inside
    // the clip, Continue a second later.
    let mut script = vec![(at(0.51), Ev::Start), (at(2.51), Ev::Stop), (at(3.51), Ev::Continue)];
    let mut t = BASE as f64;
    while t < at(6.0) as f64 {
        script.push((t as u64 + 300_000, Ev::Clock));
        t += P180;
    }
    script.sort_by_key(|(at, _)| *at);
    let clocks: Vec<u64> = script.iter().filter(|(_, e)| *e == Ev::Clock).map(|(t, _)| *t).collect();
    let after = |instant: u64| clocks.iter().position(|&c| c > instant).unwrap();
    let mut run = Run::with_session(clock, session());
    let until = |run: &mut Run, to: u64| {
        while presented(run.next_frame()) < to {
            run.block(&script, false);
        }
    };
    until(&mut run, at(2.4));
    assert!(run.audio.transport.playing, "{clock:?}: the Start played");
    // Bar 2 is the 96th Clock after the Start's first.
    let bar2 = clocks[after(at(0.51)) + 96];
    let onset = run.left.iter().position(|x| *x != 0.0).expect("the clip never sounded");
    let early = (presented(onset as u64) as f64 - bar2 as f64) * RATE / 1e9;
    eprintln!("{clock:?}: clip onset {early:.1} frames from the master's bar 2");
    assert!(early.abs() < BOUND, "{clock:?}: the clip sounded {early:.1} frames from its bar");
    // Unit speed: from its onset the output reads the source one sample per frame (the 180 against
    // 120 block covers 1.5 times its frames; a clip read at the render position would skip).
    // The track's gain into the left channel: the first sample is source sample 0, 1 / 2^24.
    let g = run.left[onset] * 16_777_216.0;
    let first = content(&run.left, onset, g).unwrap();
    assert!(first.abs() < 1e-3, "{clock:?}: the clip did not start at its first sample ({first})");
    // Half a second of it (rendered up to 2.4 s, the Stop at 2.51 s).
    for j in (0..24_000).step_by(997) {
        let k = content(&run.left, onset + j, g).unwrap_or(-1.0);
        assert!((k - j as f64).abs() < 0.05, "{clock:?}: {j} frames after the onset the clip plays source sample {k}, not {j}");
    }
    until(&mut run, at(2.6));
    assert!(!run.audio.transport.playing, "{clock:?}: the Stop stopped");
    let stopped = run.left.len();
    until(&mut run, at(3.6));
    let Arrangement::Playing { base, .. } = run.audio.follow.arrangement else { panic!("{clock:?}: the Continue did not resume") };
    let resumed = (stopped..run.left.len()).find(|&f| run.left[f] != 0.0).expect("the clip did not resume");
    // The Continue's first Clock is tick `base`; bar 2 lies `base - 96` ticks of the master's
    // tempo before it: the content index the clip has reached at frame `resumed`.
    let tick_ns = P180;
    let virtual_bar2 = clocks[after(at(3.51))] as f64 - (base - BAR_TICKS) * tick_ns;
    let want = (presented(resumed as u64) as f64 - virtual_bar2) * RATE / 1e9;
    let got = content(&run.left, resumed, g).unwrap();
    eprintln!("{clock:?}: Continue at tick {base}: entered at source sample {got:.0}, the master's tempo says {want:.0}");
    assert!((got - want).abs() < BOUND, "{clock:?}: the Continue entered the clip at {got:.0}, not {want:.0}");
    // Saved-map entry (1.5 times as far in) and a restart from the clip's top both fail this.
    assert!(got > BLOCK as f64, "{clock:?}: the Continue restarted the clip from its top");
    until(&mut run, at(4.2));
    for j in (0..24_000).step_by(991) {
        let k = content(&run.left, resumed + j, g).unwrap_or(-1.0);
        assert!((k - got - j as f64).abs() < 0.05, "{clock:?}: after the Continue the clip does not play at unit speed ({k} at +{j})");
    }
}
