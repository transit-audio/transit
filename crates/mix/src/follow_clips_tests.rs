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

/// A disk-streamed clip while following (ADR 0035 rings; the streaming thread faked: one pump after
/// every block, about its 5 ms interval at 256 frames). Placed at its bar from a Start before it:
/// cued ahead by the block's musical span, it plays the memory clip's samples bit-exact. Entered in
/// its middle by a Start or Continue (no host prime: the callback owns the followed transport and
/// the entry depends on the followed tempo): PINNED, not fixed: the entering block finds no ring and
/// plays that block of the clip as silence (counted as a disk underrun); from the next block on the
/// clip plays exactly the memory clip's samples at their place. Late by the streamer's latency, never
/// shifted, never other content.
#[test]
fn a_streamed_clip_plays_on_its_bar_and_an_entry_in_its_middle_is_one_block_late_while_following() {
    use crate::disk_tests::{content, fake_source};
    let data = content(400_000);
    let with = |audio: Arc<SourceAudio>| {
        let mut s = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.pool.insert(SOURCE, audio);
        let id = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "c", SOURCE, 0, BAR, 2 * BAR));
        s
    };
    let memory = with(Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: data.clone() })));
    let span = BLOCK as i64 * 3 / 2;
    let streamed = |from: Samples, frames: usize| {
        let disk = fake_source(&data, 96_000);
        let s = with(Arc::new(SourceAudio::disk(Arc::clone(&disk))));
        crate::render_pool::mark_audio_thread();
        let mut rig = Rig::new();
        assert_eq!(rig.publish(&s), Adoption::Adopted);
        rig.eng.render_active(-10_000_000, BLOCK, &mut rig.out);
        let (mut out, mut pos) = (Vec::new(), from);
        while out.len() < frames {
            rig.eng.follow_span = Some(span);
            rig.eng.render_active(pos, BLOCK, &mut rig.out);
            out.extend_from_slice(&rig.out[0][..BLOCK]);
            pos += span;
            disk.pump();
        }
        crate::render_pool::unmark_audio_thread();
        out.truncate(frames);
        (out, disk.underruns())
    };
    let (placed, underruns) = streamed(0, 120_000);
    let want = render(&memory, 0, 120_000, Some(span));
    assert!(want[64_000] != 0.0, "the reference is silent at the bar");
    assert_eq!(first_difference(&placed, &want), None, "a streamed clip at its bar: (frame, heard, expected)");
    assert_eq!(underruns, 0, "a streamed clip at its bar underran");
    let (entered, underruns) = streamed(BAR + 48_000, 60_000);
    let want = render(&memory, BAR + 48_000, 60_000, Some(span));
    assert!(want[..BLOCK].iter().all(|x| *x != 0.0), "the reference does not sound from the entry");
    assert!(entered[..BLOCK].iter().all(|x| *x == 0.0), "the entering block was not silent: the pin is stale");
    assert_eq!(first_difference(&entered[BLOCK..], &want[BLOCK..]), None, "after the entering block: (frame - BLOCK, heard, expected)");
    assert_eq!(underruns, 1, "one underrun: the entering block");
}

/// Owed from slice 2 (clock follow slice 3): while following and stopped the host primes each
/// streamed clip at the content a master Start or Continue would enter it at the tracked tempo, less
/// a margin (`transit_model::disk::prime_followed`). Entered in its middle six seconds (saved) in at
/// 180 against 120, four seconds of content in, the streamed clip then plays the memory clip's
/// samples bit-exact from the entering block on, with no underrun. The saved map's offset (what
/// `prime_session` primes for a Locate) is 1.5 times too far in and leaves the entering block late.
#[test]
fn a_streamed_clip_primed_at_the_followed_entry_plays_from_the_entering_block() {
    use crate::disk_tests::{content, fake_source};
    let data = content(800_000);
    let with = |audio: Arc<SourceAudio>| {
        let mut s = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.pool.insert(SOURCE, audio);
        let id = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "c", SOURCE, 0, BAR, 6 * BAR));
        s
    };
    let memory = with(Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: data.clone() })));
    let span = BLOCK as i64 * 3 / 2;
    // Three bars (six seconds saved) into the clip.
    let from = 4 * BAR;
    let entered = |prime: &dyn Fn(&Session)| {
        let disk = fake_source(&data, 96_000);
        let s = with(Arc::new(SourceAudio::disk(Arc::clone(&disk))));
        prime(&s);
        crate::render_pool::mark_audio_thread();
        let mut rig = Rig::new();
        assert_eq!(rig.publish(&s), Adoption::Adopted);
        rig.eng.render_active(-10_000_000, BLOCK, &mut rig.out);
        let (mut out, mut pos) = (Vec::new(), from);
        while out.len() < 60_000 {
            rig.eng.follow_span = Some(span);
            rig.eng.render_active(pos, BLOCK, &mut rig.out);
            out.extend_from_slice(&rig.out[0][..BLOCK]);
            pos += span;
            disk.pump();
        }
        crate::render_pool::unmark_audio_thread();
        out.truncate(60_000);
        (out, disk.underruns())
    };
    let want = render(&memory, from, 60_000, Some(span));
    assert!(want[..BLOCK].iter().any(|x| *x != 0.0), "the reference does not sound from the entry");
    // The host's margin: 0.75 s.
    let (got, underruns) = entered(&|s| assert_eq!(transit_model::disk::prime_followed(s, from, 180.0, 36_000), 0, "not ready"));
    assert_eq!(first_difference(&got, &want), None, "primed at the followed entry: (frame, heard, expected)");
    assert_eq!(underruns, 0, "primed at the followed entry, the entry underran");
    let (got, underruns) = entered(&|s| {
        transit_model::disk::prime_session(s, from);
    });
    assert!(got[..BLOCK].iter().all(|x| *x == 0.0) && underruns >= 1, "the saved map's prime covered the followed entry ({underruns} underruns)");
}

/// A clip with a gain envelope (G3, #517) while following at 180 against 120: the envelope, a group
/// of three breakpoints sharing 20,000 included (ADR 0058 decision 13), is read at the clip's own
/// time, so the followed clip sounds as the same clip, envelope and all, placed at the frame its bar
/// is reached. The plan's group index only bounds the cost of crossing that group, never a value.
#[test]
fn a_followed_clips_gain_envelope_is_read_at_its_own_clip_time() {
    let env = vec![(0, -12.0), (20_000, 0.0), (20_000, -30.0), (20_000, 6.0), (60_000, -24.0)];
    let mut s = session(&[(BAR, 0, BAR)]);
    let mut heard = session(&[(64_000, 0, BAR)]);
    for x in [&mut s, &mut heard] {
        let t = x.tracks[0].id;
        x.track_mut(t).unwrap().playlist_mut().unwrap().clips[0].gain_env = env.clone();
    }
    let fast = render(&s, 0, 200_000, Some(BLOCK as i64 * 3 / 2));
    let want = render(&heard, 0, 200_000, None);
    let unit = render(&session(&[(64_000, 0, BAR)]), 0, 200_000, None);
    assert!(first_difference(&want, &unit).is_some(), "the envelope does not change the reference");
    assert_eq!(first_difference(&fast, &want), None, "followed at 180 against 120: (frame, heard, expected)");
}
