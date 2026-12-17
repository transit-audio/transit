//! Audio clips while following (ADR 0043 item 4.3; clock follow slice 2), driven directly: the
//! engine renders blocks whose musical span (`follow_span`) is the followed tempo's share of the
//! saved one, and its output is compared with a second engine rendering, without following, the
//! layout a listener should hear: each clip at the output frame its bar is reached, at unit speed,
//! cut by the next clip or ended by its content. Every clip reads a source whose samples all
//! differ, so equal outputs mean the same source samples in the same order.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::plan_tests::{BLOCK, Rig};
use transit_audio_io::AudioBuffer;
use transit_model::{ChannelFormat, SourceAudio, SourceId, TrackKind};
use transit_time::TempoMap;

const SOURCE: SourceId = SourceId(733);
/// One bar at 120 BPM in 4/4 at 48 kHz.
const BAR: Samples = 96_000;
/// Where the second clip reads its source (so the two clips' samples differ).
const B_OFFSET: Samples = 480_000;

/// A mono source of `n` samples, all different, exact in f32: sample i is (i + 1) / 2^24.
fn ramp(n: Samples) -> Arc<SourceAudio> {
    let ch = (0..n).map(|i| (i + 1) as f32 / 16_777_216.0).collect();
    Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![ch] }))
}

/// A 120 BPM session with one mono audio track; its clips as (start, source offset, length).
fn session(clips: &[(Samples, Samples, Samples)]) -> Session {
    let mut s = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.pool.insert(SOURCE, ramp(1_000_000));
    for &(start, offset, len) in clips {
        let id = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "c", SOURCE, offset, start, len));
    }
    s
}

/// `frames` output frames of `s` from `from`, each block of [`BLOCK`] frames covering
/// `span` session samples while following (`None`: not following); the first output channel.
fn render(s: &Session, from: Samples, frames: usize, span: Option<i64>) -> Vec<f32> {
    let mut rig = Rig::new();
    assert_eq!(rig.publish(s), Adoption::Adopted);
    rig.eng.render_active(-10_000_000, BLOCK, &mut rig.out);
    let mut out = Vec::with_capacity(frames);
    let mut pos = from;
    while out.len() < frames {
        rig.eng.follow_span = span;
        rig.eng.render_active(pos, BLOCK, &mut rig.out);
        out.extend_from_slice(&rig.out[0][..BLOCK]);
        pos += span.unwrap_or(BLOCK as i64);
    }
    out.truncate(frames);
    out
}

/// The first frame where `got` and `want` differ, with both values, or `None`.
fn first_difference(got: &[f32], want: &[f32]) -> Option<(usize, f32, f32)> {
    got.iter().zip(want).enumerate().find(|(_, (g, w))| g.to_bits() != w.to_bits()).map(|(i, (g, w))| (i, *g, *w))
}

/// Two adjacent one-bar clips at bars 2 and 3. Followed at 180 BPM against the saved 120 (a block
/// covers 1.5 times its frames): each starts at the frame its bar is reached (64,000 and 128,000)
/// at unit speed; the first is cut where the second starts; the second plays its whole content
/// past its bar's end. Followed at 60 (0.5 times): the first's content ends at 288,000, silence
/// until the second's bar at 384,000. Clips starting inside a block (100 samples after their
/// bars) start at the first frame whose musical position reaches them (64,066.7 -> 64,067).
#[test]
fn every_clip_is_placed_by_its_bar_while_following() {
    let s = session(&[(BAR, 0, BAR), (2 * BAR, B_OFFSET, BAR)]);
    let fast = render(&s, 0, 240_000, Some(BLOCK as i64 * 3 / 2));
    let heard = session(&[(64_000, 0, 64_000), (128_000, B_OFFSET, BAR)]);
    let want = render(&heard, 0, 240_000, None);
    assert!(want[64_000] != 0.0 && want[224_000] == 0.0, "the reference layout is silent where it should sound");
    assert_eq!(first_difference(&fast, &want), None, "at 180 against 120: (frame, heard, expected)");
    let inside = session(&[(BAR + 100, 0, BAR), (2 * BAR + 100, B_OFFSET, BAR)]);
    let fast = render(&inside, 0, 240_000, Some(BLOCK as i64 * 3 / 2));
    let heard = session(&[(64_067, 0, 64_000), (128_067, B_OFFSET, BAR)]);
    let want = render(&heard, 0, 240_000, None);
    assert_eq!(first_difference(&fast, &want), None, "inside a block at 180 against 120: (frame, heard, expected)");
    let slow = render(&s, 0, 400_000, Some(BLOCK as i64 / 2));
    let heard = session(&[(192_000, 0, BAR), (384_000, B_OFFSET, BAR)]);
    let want = render(&heard, 0, 400_000, None);
    assert_eq!(first_difference(&slow, &want), None, "at 60 against 120: (frame, heard, expected)");
}

/// A Start (or any block that enters the arrangement) one second (two beats) into a clip at a
/// followed 180: the clip is entered at the content it would have played since its bar at 180,
/// 32,000 samples in, not at the saved map's 48,000 and not from its top; the next clip starts at
/// its bar.
#[test]
fn a_start_inside_a_clip_enters_it_at_the_followed_tempos_elapsed_time() {
    let s = session(&[(BAR, 0, BAR), (2 * BAR, B_OFFSET, BAR)]);
    let entered = render(&s, BAR + 48_000, 100_000, Some(BLOCK as i64 * 3 / 2));
    let heard = session(&[(0, 32_000, 32_000), (32_000, B_OFFSET, BAR)]);
    let want = render(&heard, 0, 100_000, None);
    assert_eq!(first_difference(&entered, &want), None, "entered at 180 against 120: (frame, heard, expected)");
}
