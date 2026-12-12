//! The audio continuation across a tempo re-anchor (ADR 0066 sections 2, 5 and 7), driven
//! directly: a live engine plays a session, a tempo edit is adopted as the callback adopts it (the
//! plan published, then [`MixEngine::re_anchor`] with the old session, R and R'), and the output is
//! compared with what a listener should hear, rendered by a second engine from a session laid out
//! that way. Every clip reads a source whose samples all differ, at unity gain, so equal outputs
//! mean the same source samples in the same order: nothing skipped, repeated or cut. Stepped
//! positions only; the host blocks of the record's sizes are rendered in pieces of at most the
//! engine's largest block, as the callback renders them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::plan_tests::{BLOCK, Rig};
use transit_audio_io::AudioBuffer;
use transit_model::disk::DiskSource;
use transit_model::{ChannelFormat, ClipId, MidiOutChannel, MidiOutPort, MidiOutput, SourceAudio, SourceId, TrackKind};
use transit_time::{TempoMap, to_samples};

/// The host block sizes every case runs at (the record's).
const BLOCKS: [usize; 5] = [1, 32, 97, 512, 1024];
const SR: f64 = 48_000.0;
const SOURCE: SourceId = SourceId(901);

fn sec(x: f64) -> Samples {
    (x * SR).round() as Samples
}

/// A mono source of `seconds` whose samples all differ, exactly in f32: sample i is (i + 1) / 2^24.
fn ramp(seconds: f64) -> Arc<SourceAudio> {
    let ch = (0..sec(seconds)).map(|i| (i + 1) as f32 / 16_777_216.0).collect();
    Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![ch] }))
}

/// A session at `bpm` with one mono audio track on the ticks (`ticks`) or samples timebase, its
/// clips given as (start, source offset, length) in seconds, all reading [`ramp`].
fn session(bpm: f64, ticks: bool, clips: &[(f64, f64, f64)]) -> (Session, TrackId) {
    let mut s = Session { tempo: TempoMap::new(bpm, 4, 4).unwrap(), ..Session::default() };
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.pool.insert(SOURCE, ramp(40.0));
    for &(start, offset, len) in clips {
        let id = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "c", SOURCE, sec(offset), sec(start), sec(len)));
    }
    s.track_mut(t).unwrap().ticks_timebase = ticks;
    (s, t)
}

fn clip_mut(s: &mut Session, t: TrackId, i: usize) -> &mut Clip {
    &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips[i]
}

fn clip_id(s: &Session, t: TrackId, i: usize) -> ClipId {
    s.track(t).unwrap().clips()[i].id
}

/// `s` at `bpm`, its material moved as the engine's retime moves it: on a ticks-timebase track each
/// clip that is not time-locked keeps its musical start and its length, and a clip that now runs
/// under the next one (and did not before: a crossfade stays) is trimmed to it; a samples-timebase
/// track stays.
fn retimed(s: &Session, bpm: f64) -> Session {
    let tempo = TempoMap::new(bpm, 4, 4).unwrap();
    let sr = s.sample_rate;
    let at = |x: Samples| to_samples(tempo.ticks_f_to_samples_f(s.tempo.samples_f_to_ticks_f(x as f64, sr), sr));
    let mut n = s.clone();
    for t in n.tracks.iter_mut().filter(|t| t.ticks_timebase) {
        let Some(pl) = t.playlist_mut() else { continue };
        let before: Vec<(Samples, Samples)> = pl.clips.iter().map(|c| (c.start, c.end())).collect();
        for c in pl.clips.iter_mut().filter(|c| !c.time_locked) {
            c.start = at(c.start);
        }
        let starts: Vec<(usize, Samples)> = pl.clips.iter().map(|c| c.start).enumerate().collect();
        for (i, c) in pl.clips.iter_mut().enumerate() {
            let next = starts.iter().filter(|&&(j, x)| j != i && x > c.start).min_by_key(|&&(_, x)| x).copied();
            let Some((j, next)) = next else { continue };
            let overlapped = before[j].0 < before[i].1;
            if c.end() > next && !overlapped {
                c.trim_end_to(next);
            }
        }
    }
    n.tempo = tempo;
    n
}

/// The position R' a re-anchor converts R to (rule 1.2).
fn converted(old: &Session, new: &Session, r: Samples) -> Samples {
    let sr = old.sample_rate;
    to_samples(new.tempo.ticks_f_to_samples_f(old.tempo.samples_f_to_ticks_f(r as f64, sr), sr))
}

/// A live engine playing a session from a position, its first output channel kept.
struct Live {
    rig: Rig,
    s: Session,
    pos: Samples,
    out: Vec<f32>,
    disk: Option<Arc<DiskSource>>,
}

impl Live {
    fn new(s: &Session, from: Samples) -> Self {
        let mut rig = Rig::new();
        assert_eq!(rig.publish(s), Adoption::Adopted);
        // A plan's first block may set things up (gates open); a warm-up far from any clip, so a
        // fresh engine renders a block as one in mid-play does.
        rig.eng.render_active(-1_000_000, BLOCK, &mut rig.out);
        Live { rig, s: s.clone(), pos: from, out: Vec::new(), disk: None }
    }

    /// On this thread marked as the audio thread, streaming `disk` (pumped after every block).
    fn with_disk(s: &Session, from: Samples, disk: &Arc<DiskSource>) -> Self {
        crate::render_pool::mark_audio_thread();
        transit_model::disk::prime_session(s, from);
        disk.pump();
        let mut live = Live::new(s, from);
        live.disk = Some(Arc::clone(disk));
        live
    }

    /// Plays `frames` in host blocks of `block`.
    fn play(&mut self, frames: Samples, block: usize) {
        let mut left = usize::try_from(frames).unwrap();
        while left > 0 {
            let host = block.min(left);
            let mut done = 0;
            while done < host {
                let n = (host - done).min(BLOCK);
                self.rig.eng.render_active(self.pos, n, &mut self.rig.out);
                self.out.extend_from_slice(&self.rig.out[0][..n]);
                self.pos += n as Samples;
                done += n;
                if let Some(d) = &self.disk {
                    d.pump();
                }
            }
            left -= host;
        }
    }

    /// Plays on to position `to`.
    fn play_to(&mut self, to: Samples, block: usize) {
        self.play(to - self.pos, block);
    }

    /// A tempo edit adopted at the next block boundary while playing: `new` is published and the
    /// transport re-anchors from R (the current position) to R'. Returns (R, R').
    fn tempo(&mut self, new: &Session) -> (Samples, Samples) {
        let was = self.pos;
        let at = converted(&self.s, new, was);
        assert_eq!(self.rig.publish(new), Adoption::Adopted);
        self.rig.eng.re_anchor(&self.s, was, at);
        self.s = new.clone();
        self.pos = at;
        (was, at)
    }

    /// An edit adopted with no re-anchor.
    fn edit(&mut self, new: &Session) {
        assert_eq!(self.rig.publish(new), Adoption::Adopted);
        self.s = new.clone();
    }

    fn offset(&self, t: TrackId) -> Samples {
        self.rig.eng.continuation_offset(t).unwrap()
    }

    /// The first two entry slots (the tests written when a track continued two clips).
    fn continued(&self, t: TrackId) -> [Option<ClipId>; 2] {
        let all = self.rig.eng.continued_clips(t);
        [all[0], all[1]]
    }

    /// Every clip the track continues, in slot order.
    fn continued_all(&self, t: TrackId) -> Vec<ClipId> {
        self.rig.eng.continued_clips(t).into_iter().flatten().collect()
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        if self.disk.is_some() {
            crate::render_pool::unmark_audio_thread();
        }
    }
}

/// `s` played from `from` for `frames` with no edit, in host blocks of `block`.
fn heard(s: &Session, from: Samples, frames: Samples, block: usize) -> Vec<f32> {
    let mut live = Live::new(s, from);
    live.play(frames, block);
    std::mem::take(&mut live.out)
}

fn at(x: f64) -> usize {
    usize::try_from(sec(x)).unwrap()
}

/// Equal, sample for sample (the first difference named).
fn same(got: &[f32], want: &[f32], what: &str) {
    assert_eq!(got.len(), want.len(), "{what}: lengths");
    if let Some(i) = got.iter().zip(want).position(|(a, b)| a.to_bits() != b.to_bits()) {
        panic!("{what}: first difference at frame {i}: {} against {}", got[i], want[i]);
    }
}

fn silent(got: &[f32], what: &str) {
    if let Some(i) = got.iter().position(|v| *v != 0.0) {
        panic!("{what}: sound at frame {i}: {}", got[i]);
    }
}

// --- Samples timebase (section 2) ---

/// The record's acceptance case for a track running in samples, and the sample-exact property:
/// back-to-back short clips three minutes in, a 200-step sweep (50 to 250 BPM, one step every 20
/// ms): the output is bit-identical to the same track played with no tempo change, at every block
/// size. Base failure: the track jumps by the playhead's move at the first step (its clips are read
/// at the render position). Control: the offset not grown in `Continuation::re_anchor` (its
/// `self.offset = ...` line removed).
#[test]
fn a_samples_timebase_track_of_short_clips_through_a_late_sweep_plays_on_without_skip_or_repeat() {
    let clips: Vec<(f64, f64, f64)> = (0..60).map(|i| (180.0 + 0.1 * f64::from(i), (0.37 * f64::from(i)) % 30.0, 0.1)).collect();
    let (s, t) = session(50.0, false, &clips);
    let from = sec(180.0);
    for block in BLOCKS {
        let mut live = Live::new(&s, from);
        let mut map = s.clone();
        for step in 1..=200 {
            live.play(sec(0.02), block);
            map = retimed(&map, 50.0 + f64::from(step));
            live.tempo(&map);
        }
        live.play(sec(0.1), block);
        assert_ne!(live.offset(t), 0, "the playhead moved");
        let n = live.out.len() as Samples;
        same(&live.out, &heard(&s, from, n, block), &format!("block {block}"));
    }
}

/// Section 2: a samples-timebase track's automation (its volume and pan lanes) is read at the
/// render position plus its offset, so it runs on with the track. Base failure: the lanes (and the
/// clip) jump at each step. Control: `process_strip` given the render position (its `material`
/// call replaced by `block.pos`; the volume lane jumps) and, separately, the `material` call in
/// `tail.rs` before `route_into` (the pan lane jumps).
#[test]
fn samples_timebase_automation_runs_on_through_a_sweep() {
    let (mut s, t) = session(120.0, false, &[(10.0, 0.0, 20.0)]);
    let tr = s.track_mut(t).unwrap();
    tr.lane_mut(&AutoParam::Volume).set_point(sec(10.0), -30.0);
    tr.lane_mut(&AutoParam::Volume).set_point(sec(14.0), 0.0);
    tr.lane_mut(&AutoParam::Pan(0)).set_point(sec(10.0), -1.0);
    tr.lane_mut(&AutoParam::Pan(0)).set_point(sec(14.0), 1.0);
    let from = sec(11.0);
    for block in BLOCKS {
        let mut live = Live::new(&s, from);
        let mut map = s.clone();
        for step in 1..=40 {
            live.play(sec(0.02), block);
            map = retimed(&map, 120.0 + 2.0 * f64::from(step));
            live.tempo(&map);
        }
        live.play(sec(0.2), block);
        let n = live.out.len() as Samples;
        same(&live.out, &heard(&s, from, n, block), &format!("block {block}"));
    }
}

/// Section 7: every clearing change returns the track to its stored place: a jump (Start, Locate,
/// Wrap and the count-in park all reach the mix as a block that does not continue the last one), a
/// Stop or End (the mix's reset) and a recording latch ([`MixEngine::clear_continuation`], at the
/// sample that continues). Base failure: there is no offset to clear (the track jumps at the
/// edit). Controls, one at a time: the `st.cont.clear()` line removed from the seek branch
/// (`active.rs`); removed from `reset_render_state`; `clear_jumping` not called in
/// `clear_continuation`.
#[test]
fn the_track_offset_clears_at_each_jump() {
    let (s, t) = session(120.0, false, &[(0.0, 0.0, 30.0)]);
    let new = retimed(&s, 90.0);
    for block in [97, 512] {
        for change in ["jump", "stop", "latch"] {
            let mut live = Live::new(&s, sec(8.0));
            live.play(sec(0.5), block);
            live.tempo(&new);
            live.play(sec(0.25), block);
            assert_ne!(live.offset(t), 0, "{change}");
            match change {
                "jump" => live.pos = sec(3.0),
                "stop" => live.rig.eng.reset(),
                _ => live.rig.eng.clear_continuation(),
            }
            let (from, mark) = (live.pos, live.out.len());
            live.play(sec(0.25), block);
            assert_eq!(live.offset(t), 0, "{change}: block {block}");
            same(&live.out[mark..], &heard(&new, from, sec(0.25), block), &format!("{change}: block {block}"));
        }
    }
}

/// Section 7: the continuation survives every adoption that is not a clearing change: a
/// structural edit (a track added, so the strips are rebuilt and moved) and an edit of another
/// track. Base failure: no offset (the track jumps at the tempo edit). Control: the `cont` swap
/// removed from `move_strip` (the structural case).
#[test]
fn an_unrelated_edit_during_a_sweep_keeps_the_track_offset() {
    let (s, t) = session(120.0, false, &[(0.0, 0.0, 30.0)]);
    for block in [32, 512] {
        let mut live = Live::new(&s, sec(8.0));
        live.play(sec(0.25), block);
        let mut map = retimed(&s, 100.0);
        live.tempo(&map);
        live.play(sec(0.25), block);
        let offset = live.offset(t);
        let aux = map.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        live.edit(&map);
        live.play(sec(0.25), block);
        assert_eq!(live.offset(t), offset, "a structural edit keeps it");
        map.track_mut(aux).unwrap().mixer.volume_db = -6.0;
        live.edit(&map);
        live.play(sec(0.25), block);
        assert_eq!(live.offset(t), offset, "an edit of another track keeps it");
        let n = live.out.len() as Samples;
        same(&live.out, &heard(&s, sec(8.0), n, block), &format!("block {block}"));
    }
}

/// Section 7: a speed change (a new transport epoch, as a Rate record brings) keeps the offset;
/// the clearing is not done in the epoch hook. Base failure: no offset. Control: `st.cont.clear()`
/// added to `MixEngine::set_transport_epoch` for every strip.
#[test]
fn a_speed_change_keeps_the_track_offset() {
    let (s, t) = session(120.0, false, &[(0.0, 0.0, 30.0)]);
    let mut live = Live::new(&s, sec(8.0));
    live.play(sec(0.25), 256);
    live.tempo(&retimed(&s, 140.0));
    let offset = live.offset(t);
    assert_ne!(offset, 0);
    live.rig.eng.set_transport_epoch(crate::TransportEpoch(77));
    live.play(sec(0.25), 256);
    assert_eq!(live.offset(t), offset);
    let n = live.out.len() as Samples;
    same(&live.out, &heard(&s, sec(8.0), n, 256), "after the epoch");
}

/// Section 7: a track whose timebase changes in an adopted plan is cleared at that adoption, so it
/// plays from its stored place. Base failure: no offset. Control: the timebase test removed from
/// `Continuations::adopt` (`same` always true).
#[test]
fn a_timebase_switched_during_a_continuation_returns_that_track_to_its_stored_place() {
    let (s, t) = session(120.0, false, &[(0.0, 0.0, 30.0)]);
    for block in [97, 1024] {
        let mut live = Live::new(&s, sec(8.0));
        live.play(sec(0.25), block);
        let mut map = retimed(&s, 80.0);
        live.tempo(&map);
        live.play(sec(0.25), block);
        assert_ne!(live.offset(t), 0);
        map.track_mut(t).unwrap().ticks_timebase = true;
        live.edit(&map);
        let (from, mark) = (live.pos, live.out.len());
        live.play(sec(0.25), block);
        assert_eq!(live.offset(t), 0, "block {block}");
        same(&live.out[mark..], &heard(&map, from, sec(0.25), block), &format!("block {block}"));
    }
}

/// Sections 5 and 7: a recording latch clears the offset at its sample, so a punch-in after a sweep
/// hears (and records against) the material at its stored place. Base failure: no offset (the
/// track jumped at the sweep instead). Control: `clear_jumping` not called in
/// `clear_continuation`.
#[test]
fn a_punch_in_after_a_sweep_records_against_material_at_its_stored_place() {
    let (s, t) = session(120.0, false, &[(0.0, 0.0, 30.0)]);
    let mut live = Live::new(&s, sec(8.0));
    let mut map = s.clone();
    for step in 1..=20 {
        live.play(sec(0.02), 97);
        map = retimed(&map, 120.0 + 3.0 * f64::from(step));
        live.tempo(&map);
    }
    assert_ne!(live.offset(t), 0);
    live.rig.eng.clear_continuation();
    let (from, mark) = (live.pos, live.out.len());
    live.play(sec(0.25), 97);
    assert_eq!(live.offset(t), 0);
    same(&live.out[mark..], &heard(&map, from, sec(0.25), 97), "after the latch");
}

/// Section 2 (delegated item 11): a samples-timebase MIDI track's external output reads its clip
/// events at the render position plus the track's offset, the same offset as its strip. Base
/// failure: the events are read at the render position (a jump by the playhead's move). Control:
/// the `own.time_offset` growth removed from `MixEngine::re_anchor_midi`.
#[test]
fn a_samples_timebase_midi_track_to_an_external_port_keeps_its_offset() {
    use transit_midi::{Note, Sequence};
    let mut s = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
    let q = transit_time::TICKS_PER_QUARTER;
    let notes =
        (0..64i64).map(|i| Note { pitch: 40 + (i % 40) as u8, velocity: 100, release_velocity: 64, channel: 0, start: i * q / 2, length: q / 4 });
    let seq = Sequence { notes: notes.collect(), ..Default::default() };
    let id = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::midi(id, "m", 0, sec(32.0), seq));
    tr.midi_output = MidiOutput::External { port: MidiOutPort::default(), channel: MidiOutChannel::AsRecorded, offset_ms: 0.0 };
    tr.ticks_timebase = false;
    let mut live = Live::new(&s, sec(4.0));
    live.play(sec(0.5), 256);
    let (was, now) = live.tempo(&retimed(&s, 150.0));
    assert_eq!(live.offset(t), was - now, "the strip's offset");
    let (pos, n) = (live.pos, 4096usize);
    let (session, mut own) = live.rig.eng.external_midi();
    let track = session.track(t).unwrap();
    let mut got = Vec::new();
    crate::external_midi_events_owned(session, track, own.of(t).unwrap(), pos, n, 0, false, |e| got.push((e.offset, e.bytes)));
    let mut want = Vec::new();
    crate::external_midi_events(session, track, pos + (was - now), n, false, |e| want.push((e.offset, e.bytes)));
    assert!(!want.is_empty(), "notes in the span");
    assert_eq!(got, want);
}

/// Section 2: the offset grows by R - R' at each re-anchor, so a disk-backed clip's clip time only
/// moves forward through an upward sweep (each step moves the render position back) and its ring
/// streams on: no underrun, and the same samples as from memory. Base failure: each step reads the
/// ring backward (an underrun per step). Control: as the short-clips case.
#[test]
fn a_disk_backed_clip_through_an_upward_sweep_has_no_underrun() {
    let data = crate::disk_tests::content(at(12.0));
    let disk = crate::disk_tests::fake_source(&data, 8_192);
    let place = |audio: Arc<SourceAudio>| {
        let mut s = Session { tempo: TempoMap::new(60.0, 4, 4).unwrap(), ..Session::default() };
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.pool.insert(SourceId(1), audio);
        let id = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "d", SourceId(1), 0, sec(1.0), sec(10.0)));
        s
    };
    let ds = place(Arc::new(SourceAudio::disk(Arc::clone(&disk))));
    let ms = place(Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: data.clone() })));
    let from = sec(4.0);
    let mut live = Live::with_disk(&ds, from, &disk);
    live.play(sec(0.1), 256);
    let before = disk.underruns();
    let mut map = ds.clone();
    for step in 1..=60 {
        live.play(sec(0.02), 256);
        map = retimed(&map, 60.0 + 3.0 * f64::from(step));
        live.tempo(&map);
    }
    live.play(sec(0.2), 256);
    assert_eq!(disk.underruns(), before, "no ring read backward");
    let n = live.out.len() as Samples;
    same(&live.out, &heard(&ms, from, n, 256), "as from memory");
}

// --- Ticks timebase: continued clips (section 7) ---

/// Section 2's third bullet: an unfollowing audio clip sounding on a ticks-timebase track keeps its
/// read point through a sweep (its entry made at the first step and kept, the clip suppressed for
/// the ordinary renderer): the output is the clip played straight on, bit for bit. Base failure:
/// the clip is read at its retimed place each step (a jump per step). Control: no entry made (the
/// clip loop in `Continuation::re_anchor` skipped).
#[test]
fn an_unfollowing_audio_clip_on_a_ticks_track_through_a_tempo_sweep_is_sample_continuous() {
    let (s, t) = session(120.0, true, &[(0.0, 0.0, 30.0)]);
    for block in BLOCKS {
        let mut live = Live::new(&s, sec(2.0));
        let mut map = s.clone();
        for step in 1..=50 {
            live.play(sec(0.02), block);
            map = retimed(&map, 120.0 + f64::from(step));
            live.tempo(&map);
        }
        live.play(sec(0.2), block);
        assert_eq!(live.continued(t)[0], Some(clip_id(&s, t, 0)));
        let n = live.out.len() as Samples;
        same(&live.out, &heard(&s, sec(2.0), n, block), &format!("block {block}"));
    }
}

/// Section 7: a continued clip ends at the first sample where the adopted plan places another clip
/// of its playlist, and that clip starts there from its own start. A at 0 (10 s), B time-locked at
/// 17 s; 120 to 60 BPM at 8 s: R' = 16 s, A plays its clip time 8 to 9 s, then B from its start at
/// 17 s. Base failure: A is read at its retimed place from R' (clip time 16 s, past its end: a
/// second of silence). Control: `until` not set in `refresh` (left at `Samples::MAX`): A sounds
/// under B.
#[test]
fn a_continued_clip_ends_at_the_next_clip_on_its_playlist() {
    let (mut s, t) = session(120.0, true, &[(0.0, 0.0, 10.0), (17.0, 20.0, 5.0)]);
    clip_mut(&mut s, t, 1).time_locked = true;
    let new = retimed(&s, 60.0);
    let (want, _) = session(120.0, true, &[(0.0, 0.0, 9.0), (9.0, 20.0, 5.0)]);
    for block in BLOCKS {
        let mut live = Live::new(&s, sec(7.5));
        live.play_to(sec(8.0), block);
        assert_eq!(live.tempo(&new).1, sec(16.0));
        live.play(sec(2.0), block);
        let n = live.out.len() as Samples;
        same(&live.out, &heard(&want, sec(7.5), n, block), &format!("block {block}"));
    }
}

/// Section 7: two clips sounding inside a crossfade at the edit are both continued, and neither
/// ends the other. A at 0 (10 s), B at 9 s (10 s), 120 to 240 BPM at 9.5 s: both play straight on.
/// Base failure: both read at their retimed places. Control: `refresh` counts the other entry's
/// clip as a next clip (the `held` test removed): each ends the other at the boundary.
#[test]
fn a_crossfade_sounding_at_a_tempo_edit_continues_both_clips() {
    let (s, t) = session(120.0, true, &[(0.0, 0.0, 10.0), (9.0, 20.0, 10.0)]);
    let new = retimed(&s, 240.0);
    for block in BLOCKS {
        let mut live = Live::new(&s, sec(9.25));
        live.play_to(sec(9.5), block);
        live.tempo(&new);
        assert_eq!(live.continued(t), [Some(clip_id(&s, t, 0)), Some(clip_id(&s, t, 1))]);
        live.play(sec(1.5), block);
        let n = live.out.len() as Samples;
        same(&live.out, &heard(&s, sec(9.25), n, block), &format!("block {block}"));
    }
}

/// Section 7, layered clips (review r2): a clip the old plan sounded at the boundary with the
/// continued clips is a layer, not their next clip, so it never ends them. Three clips overlap at
/// the edit, A at 0 (10 s), B at 2 s and C at 4 s (10 s each), 120 to 240 BPM at 8 s: A and B are
/// continued (C too, since the capacity was lifted: `three_clips_sounding_at_a_tempo_edit_are_all_continued`),
/// and A and B play on through the edit and after it. Base failure: C, under the playhead at R', was
/// taken as their next clip, so both entries ended at the boundary and A and B fell silent
/// (suppressed). Control: `layers_of` returns no layers.
#[test]
fn a_clip_layered_with_the_continued_clips_at_a_tempo_edit_does_not_end_them() {
    let (s, t) = session(120.0, true, &[(0.0, 0.0, 10.0), (2.0, 12.0, 10.0), (4.0, 24.0, 10.0)]);
    let new = retimed(&s, 240.0);
    let (a, b) = (clip_id(&s, t, 0), clip_id(&s, t, 1));
    for block in BLOCKS {
        let mut live = Live::new(&s, sec(7.5));
        live.play_to(sec(8.0), block);
        assert_eq!(live.tempo(&new).1, sec(4.0));
        assert_eq!(live.continued(t), [Some(a), Some(b)], "block {block}: A and B continued");
        live.play(sec(1.5), block);
        assert_eq!(live.continued(t), [Some(a), Some(b)], "block {block}: still playing 1.5 s after the edit");
    }
}

/// ADR 0066 section 7, the entry capacity (judge G, ruled required 2026-12-12): three clips
/// sounding together at a tempo edit (A at 0, B at 2 s, C at 4 s, 10 s each; 120 to 240 BPM at
/// 8 s) are all continued, and the track sounds straight on through the edit, as if no edit had
/// been made. Base failure (two slots): C is not continued and is read at its retimed place (its
/// content jumps by the playhead's move). Control: `ENTRIES` back to 2.
#[test]
fn three_clips_sounding_at_a_tempo_edit_are_all_continued() {
    let (s, t) = session(120.0, true, &[(0.0, 0.0, 10.0), (2.0, 12.0, 10.0), (4.0, 24.0, 10.0)]);
    let new = retimed(&s, 240.0);
    let ids: Vec<ClipId> = (0..3).map(|i| clip_id(&s, t, i)).collect();
    for block in BLOCKS {
        let mut live = Live::new(&s, sec(7.5));
        live.play_to(sec(8.0), block);
        live.tempo(&new);
        assert_eq!(live.continued_all(t), ids, "block {block}: A, B and C continued");
        live.play(sec(1.5), block);
        let n = live.out.len() as Samples;
        same(&live.out, &heard(&s, sec(7.5), n, block), &format!("block {block}"));
    }
}

/// Beyond the capacity: nine clips sounding together at a tempo edit (one every half second from
/// 0, 10 s each; 120 to 240 BPM at 6 s): the first eight in playlist order are continued, the ninth
/// plays on at its retimed place and is counted ([`crate::continuation_overflow_total`]), never
/// silent. Base: holds the count rule (guard). Control: the overflow not counted.
#[test]
fn a_clip_beyond_the_entry_capacity_is_counted_and_plays_on() {
    let clips: Vec<(f64, f64, f64)> = (0..9).map(|i| (0.5 * f64::from(i), 3.0 * f64::from(i), 10.0)).collect();
    let (s, t) = session(120.0, true, &clips);
    let new = retimed(&s, 240.0);
    let ids: Vec<ClipId> = (0..8).map(|i| clip_id(&s, t, i)).collect();
    let mut live = Live::new(&s, sec(5.5));
    live.play_to(sec(6.0), 512);
    let before = crate::continuation_overflow_total();
    live.tempo(&new);
    assert_eq!(live.continued_all(t), ids, "the first eight continued");
    assert!(crate::continuation_overflow_total() > before, "the ninth is counted");
    // The ninth is their layer, not their next clip: they play on with it.
    live.play(sec(1.0), 512);
    assert_eq!(live.continued_all(t), ids, "still continued a second later");
}

/// Section 7, a layer an edit moves (the judge's case on review of the layers). Every sounding
/// clip within the entry capacity is continued, so an audio layer is a clip beyond it: nine clips
/// sound at a 120 to 240 BPM edit at 8 s (R' = 4 s), the first eight are continued and the ninth,
/// I, sounding with them, is their layer; half a second later an edit moves I, same clip, to start
/// at 5 s, after the playhead. I is now their next clip: from 5 s only I sounds, from its own
/// start. Base failure: the copied layer still exempts I, so the others sound on top of it.
/// Control: `revalidate_layers` keeps every layer.
#[test]
fn a_layer_an_edit_moves_after_the_playhead_ends_the_continued_clips_at_its_start() {
    let clips: Vec<(f64, f64, f64)> = (0..9).map(|i| (0.25 * f64::from(i), 3.0 * f64::from(i), 10.0)).collect();
    let (s, t) = session(120.0, true, &clips);
    let new = retimed(&s, 240.0);
    let mut moved = new.clone();
    clip_mut(&mut moved, t, 8).start = sec(5.0);
    let mut only_c = moved.clone();
    only_c.track_mut(t).unwrap().playlist_mut().unwrap().clips.drain(..8);
    for block in BLOCKS {
        let mut live = Live::new(&s, sec(7.5));
        live.play_to(sec(8.0), block);
        assert_eq!(live.tempo(&new).1, sec(4.0));
        live.play(sec(0.5), block);
        live.edit(&moved);
        live.play_to(sec(5.0), block);
        let mark = live.out.len();
        live.play(sec(0.5), block);
        same(&live.out[mark..], &heard(&only_c, sec(5.0), sec(0.5), block), &format!("block {block}"));
    }
}

/// Section 7: an entry ends when its clip leaves the track's active playlist in an adopted plan (a
/// take chosen, the clip edited away; here the clip is removed): from that adoption nothing of it
/// sounds. Base failure: the first half (no entry: the jump at the edit is heard). Control:
/// `refresh` keeps an entry whose clip is gone (its `*slot = None` removed; the entry renders
/// nothing then, so the entry check fails).
#[test]
fn a_take_chosen_during_a_continuation_ends_its_entry() {
    let (s, t) = session(120.0, true, &[(0.0, 0.0, 10.0)]);
    let mut new = retimed(&s, 240.0);
    let mut live = Live::new(&s, sec(7.5));
    live.play_to(sec(8.0), 97);
    live.tempo(&new);
    live.play(sec(0.5), 97);
    same(&live.out, &heard(&s, sec(7.5), sec(1.0), 97), "continued until the edit");
    new.track_mut(t).unwrap().playlist_mut().unwrap().clips.clear();
    live.edit(&new);
    assert_eq!(live.continued(t), [None, None]);
    let mark = live.out.len();
    live.play(sec(0.5), 97);
    silent(&live.out[mark..], "after the take changed");
}

/// Section 7: a locate after a tempo edit returns unfollowing audio to the grid: the entries and
/// the suppression go, and the clips play where the document puts them. Base failure: the entry
/// check (there is nothing to clear). Control: the `st.cont.clear()` line removed from the seek
/// branch.
#[test]
fn a_locate_after_a_tempo_edit_returns_unfollowing_audio_to_the_grid() {
    let (s, t) = session(120.0, true, &[(0.0, 0.0, 10.0), (10.0, 20.0, 10.0)]);
    let new = retimed(&s, 240.0);
    for block in [1, 97, 1024] {
        let mut live = Live::new(&s, sec(7.5));
        live.play_to(sec(8.0), block);
        live.tempo(&new);
        live.play(sec(0.25), block);
        assert!(live.continued(t)[0].is_some());
        live.pos = sec(2.0);
        let mark = live.out.len();
        live.play(sec(0.5), block);
        assert_eq!(live.continued(t), [None, None], "block {block}");
        same(&live.out[mark..], &heard(&new, sec(2.0), sec(0.5), block), &format!("block {block}"));
    }
}

/// The record's case for the copied bounds (revision 5): two adjacent ten-second clips A and B on
/// a ticks-timebase track, the tempo doubled 8 s into A. The retime moves B to 5 s and trims A to
/// 5 s; the playhead goes to 4 s. The output is A's clip time 8 s to 9 s, then B from its start at
/// 5 s, with no silence between. Base failure: A is read at its trimmed place from R' (clip time 4
/// s, a jump back). Control: the entry copies the adopted plan's trimmed clip (in
/// `Continuation::re_anchor`, `StreamMap::of` and the fades taken from the new track's clip): A
/// stops at once and a second of silence follows.
#[test]
fn a_continued_clip_trimmed_by_the_retime_plays_its_pre_edit_audio_until_the_next_clip() {
    let (s, t) = session(120.0, true, &[(0.0, 0.0, 10.0), (10.0, 20.0, 10.0)]);
    let new = retimed(&s, 240.0);
    assert_eq!(new.track(t).unwrap().clips()[0].length, sec(5.0), "A trimmed by the retime");
    let (want, _) = session(120.0, true, &[(0.0, 0.0, 9.0), (9.0, 20.0, 10.0)]);
    for block in BLOCKS {
        let mut live = Live::new(&s, sec(7.5));
        live.play_to(sec(8.0), block);
        assert_eq!(live.tempo(&new).1, sec(4.0));
        live.play(sec(2.0), block);
        let n = live.out.len() as Samples;
        same(&live.out, &heard(&want, sec(7.5), n, block), &format!("block {block}"));
    }
}

/// Revision 5: a continued clip ends with its pre-edit fade-out, though the retime trimmed it and
/// moved its fade. A at 0 (10 s, a one-second fade-out), B at 12 s; 120 to 240 BPM at 8.5 s: A is
/// trimmed to 6 s, R' = 4.25 s. A's last 1.5 s are heard as before the edit (its fade included),
/// then silence to B's start at 6 s, then B. Base failure: A read at its trimmed place. Control:
/// the entry's fades taken from the adopted clip in `Continuation::re_anchor`.
#[test]
fn a_continued_clip_ends_with_its_pre_edit_fade_out() {
    let (mut s, t) = session(120.0, true, &[(0.0, 0.0, 10.0), (12.0, 20.0, 5.0)]);
    clip_mut(&mut s, t, 0).fade_out.len = sec(1.0);
    let new = retimed(&s, 240.0);
    let (b, _) = session(120.0, true, &[(0.0, 20.0, 5.0)]);
    for block in BLOCKS {
        let mut live = Live::new(&s, sec(8.5));
        assert_eq!(live.tempo(&new).1, sec(4.25));
        live.play(sec(2.5), block);
        same(&live.out[..at(1.75)], &heard(&s, sec(8.5), sec(1.75), block), &format!("A's tail, block {block}"));
        same(&live.out[at(1.75)..], &heard(&b, 0, sec(0.75), block), &format!("B, block {block}"));
    }
}

/// Revision 5: an entry keeps its copy at every later adoption, so a sweep that trims the stored
/// clip again never shortens what the entry plays. A at 0 and B at 10 s (ten seconds each); 120 to
/// 150 BPM at 8 s (B to 8 s, A trimmed to 8 s, R' = 6.4 s), then 150 to 200 at 6.8 s (B to 6 s, A
/// trimmed to 6 s, R' = 5.1 s): A plays straight on to B's start, its clip time 9.3 s, then B.
/// Base failure: A jumps at each step. Control: the entry's map refreshed from the adopted clip in
/// `refresh` (`e.map = StreamMap::of(clip)`).
#[test]
fn a_sweep_never_re_trims_a_continued_clip() {
    let (s, _) = session(120.0, true, &[(0.0, 0.0, 10.0), (10.0, 20.0, 10.0)]);
    let one = retimed(&s, 150.0);
    let two = retimed(&one, 200.0);
    let (b, _) = session(120.0, true, &[(0.0, 20.0, 10.0)]);
    for block in BLOCKS {
        let mut live = Live::new(&s, sec(7.5));
        live.play_to(sec(8.0), block);
        assert_eq!(live.tempo(&one).1, sec(6.4));
        live.play_to(sec(6.8), block);
        assert_eq!(live.tempo(&two).1, sec(5.1));
        live.play_to(sec(6.5), block);
        // 0.5 s before the first edit, 0.4 s between, 0.9 s to B's start.
        let a = at(1.8);
        same(&live.out[..a], &heard(&s, sec(7.5), a as Samples, block), &format!("A, block {block}"));
        same(&live.out[a..], &heard(&b, 0, (live.out.len() - a) as Samples, block), &format!("B, block {block}"));
    }
}

/// Section 7: a clip the adopted plan already places under the playhead ends the entry at the
/// boundary itself, and is heard from its own clip time there. A at 0 (20 s) and C time-locked at
/// 12 s (5 s; a crossfade with A, so the retime keeps A's length); 120 to 60 BPM at 8 s: R' = 16 s
/// lies inside C, so from R' the output is C at its clip time 4 s, and A is silent. Base failure:
/// A read at its retimed place (its clip time 16 s) on top of C. Control: `until` computed from
/// clips starting at or after R' only (a `c.start >= at` filter in `refresh`): A sounds on top of C.
#[test]
fn a_continued_clip_ends_at_the_boundary_when_the_new_plan_places_another_clip_under_the_playhead() {
    let (mut s, t) = session(120.0, true, &[(0.0, 0.0, 20.0), (12.0, 25.0, 5.0)]);
    clip_mut(&mut s, t, 1).time_locked = true;
    let new = retimed(&s, 60.0);
    let mut only_c = new.clone();
    only_c.track_mut(t).unwrap().playlist_mut().unwrap().clips.remove(0);
    for block in BLOCKS {
        let mut live = Live::new(&s, sec(8.0));
        assert_eq!(live.tempo(&new).1, sec(16.0));
        live.play(sec(0.5), block);
        same(&live.out, &heard(&only_c, sec(16.0), sec(0.5), block), &format!("block {block}"));
    }
}

/// Revision 5: a disk-backed continued clip streams to its copied length, not the retimed one: the
/// trimmed case of the copied bounds from disk has no underrun and plays what memory plays. Base
/// failure: the trimmed clip's new mapping misses its ring (an underrun at R'). Control: the
/// entry's map taken from the adopted clip (another ring fingerprint: a miss).
#[test]
fn a_disk_backed_continued_clip_past_its_retimed_length_has_no_underrun() {
    let data = crate::disk_tests::content(at(25.0));
    let disk = crate::disk_tests::fake_source(&data, 16_384);
    let place = |audio: Arc<SourceAudio>| {
        let mut s = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.pool.insert(SourceId(1), audio);
        for (start, offset) in [(0.0, 0.0), (10.0, 12.0)] {
            let id = s.new_clip_id();
            s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "d", SourceId(1), sec(offset), sec(start), sec(10.0)));
        }
        s.track_mut(t).unwrap().ticks_timebase = true;
        s
    };
    let ds = place(Arc::new(SourceAudio::disk(Arc::clone(&disk))));
    let ms = place(Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: data.clone() })));
    let mut live = Live::with_disk(&ds, sec(7.0), &disk);
    live.play_to(sec(8.0), 256);
    let before = disk.underruns();
    live.tempo(&retimed(&ds, 240.0));
    live.play(sec(0.75), 256);
    assert_eq!(disk.underruns(), before);
    let mut mem = Live::new(&ms, sec(7.0));
    mem.play_to(sec(8.0), 256);
    mem.tempo(&retimed(&ms, 240.0));
    mem.play(sec(0.75), 256);
    same(&live.out, &mem.out, "from disk as from memory");
}

/// The record's case for the suppression (revision 6): an isolated ten-second clip A at 0, the
/// tempo doubled 8 s in. The retime keeps A at 0 (nothing to trim against) and the playhead goes to
/// 4 s: the output is A's source seconds 8 to 10 from 4 s to 6 s, then silence to 10 s; nothing
/// replays. Base failure: A's source seconds 4 to 10 play from 4 s (a replay). Control: the
/// `suppressed.is_on` test removed from `render_audio_clips`.
#[test]
fn an_isolated_continued_clip_that_runs_out_is_not_replayed() {
    let (s, _) = session(120.0, true, &[(0.0, 0.0, 10.0)]);
    let new = retimed(&s, 240.0);
    for block in BLOCKS {
        let mut live = Live::new(&s, sec(7.75));
        live.play_to(sec(8.0), block);
        live.tempo(&new);
        live.play(sec(6.0), block);
        let a = at(2.25);
        same(&live.out[..a], &heard(&s, sec(7.75), a as Samples, block), &format!("A to its end, block {block}"));
        silent(&live.out[a..], &format!("after A ran out, block {block}"));
    }
}

/// Revision 6: a suppressed clip is cleared by a locate: it plays at its stored place again.
/// Base failure: the silence check (no suppression: the replay is heard). Control: the
/// `st.cont.clear()` line removed from the seek branch.
#[test]
fn a_suppressed_clip_is_cleared_by_a_locate() {
    let (s, _) = session(120.0, true, &[(0.0, 0.0, 10.0)]);
    let new = retimed(&s, 240.0);
    for block in [32, 512] {
        let mut live = Live::new(&s, sec(8.0));
        live.tempo(&new);
        live.play(sec(3.0), block);
        silent(&live.out[at(2.0)..], "suppressed");
        // A locate back to 6 s (the mix continues from 7 s: a locate there would be no jump).
        live.pos = sec(6.0);
        let mark = live.out.len();
        live.play(sec(0.5), block);
        same(&live.out[mark..], &heard(&new, sec(6.0), sec(0.5), block), &format!("after the locate, block {block}"));
    }
}

/// The record's case (revision 7): the isolated clip, then a second doubling at 10.1 s, which puts
/// the playhead at 5.05 s inside A's stored range again: nothing replays. Base failure: A replays
/// its source seconds 4 to 10 after the first edit. Control: the suppression lifted when the render
/// position passes the clip's stored end (revision 6's rule: `suppressed.clear()` in
/// `render_entries` once `pos` is past every suppressed clip's end).
#[test]
fn a_suppressed_clip_stays_silent_after_a_second_tempo_edit() {
    let (s, _) = session(120.0, true, &[(0.0, 0.0, 10.0)]);
    let one = retimed(&s, 240.0);
    let two = retimed(&one, 480.0);
    for block in BLOCKS {
        let mut live = Live::new(&s, sec(8.0));
        live.tempo(&one);
        live.play_to(sec(10.1), block);
        assert_eq!(live.tempo(&two).1, sec(5.05));
        let mark = live.out.len();
        live.play(sec(1.0), block);
        silent(&live.out[mark..], &format!("block {block}"));
    }
}

/// Revision 6: a wrap clears the suppression, so the clip plays again in the next lap (a wrap
/// reaches the mix as a block that does not continue the last). Base failure: the silence check
/// (no suppression: the replay is heard). Control: the `st.cont.clear()` line removed from the
/// seek branch.
#[test]
fn a_wrap_clears_the_suppression_and_the_clip_plays_in_the_next_lap() {
    let (s, t) = session(120.0, true, &[(0.0, 0.0, 10.0)]);
    let new = retimed(&s, 240.0);
    for block in [97, 1024] {
        let mut live = Live::new(&s, sec(8.0));
        live.tempo(&new);
        live.play_to(sec(6.5), block);
        assert!(live.continued(t).iter().all(Option::is_none), "the entry ran out");
        live.play_to(sec(11.0), block);
        silent(&live.out[at(2.0)..], "the rest of the lap");
        live.pos = 0;
        let mark = live.out.len();
        live.play(sec(0.5), block);
        same(&live.out[mark..], &heard(&new, 0, sec(0.5), block), &format!("the next lap, block {block}"));
    }
}

// --- Bounce (rule 1.12) ---

/// Rule 1.12: an offline render has no re-anchors and no continuation, so a bounce is bit-identical
/// before and after a live play that left offsets and entries. Base failure: none (it guards the
/// rule). Control: offline strips made with a continuation offset (`Continuation::default()`
/// replaced by one with `offset: 1` in `Strip::new`).
#[test]
fn offline_bounce_is_bit_identical_before_and_after() {
    let (mut s, _) = session(120.0, false, &[(0.0, 0.0, 6.0)]);
    let t2 = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let id = s.new_clip_id();
    s.track_mut(t2).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "b", SOURCE, sec(9.0), sec(1.0), sec(4.0)));
    s.track_mut(t2).unwrap().ticks_timebase = true;
    let range = Range::new(0, sec(6.0));
    let before = render_range(&s, range, 512);
    let mut live = Live::new(&s, sec(2.0));
    live.play(sec(0.5), 256);
    live.tempo(&retimed(&s, 200.0));
    live.play(sec(0.5), 256);
    assert_eq!(live.continued(t2)[0], Some(id), "the live engine continues a clip");
    let after = render_range(&s, range, 512);
    for (a, b) in after.iter().zip(&before) {
        same(a, b, "the bounce");
    }
}

/// Rule 1.12: a bounce started while a track sits offset renders every track at its stored place:
/// the bounce of the edited session equals its bounce before any live play, not what the live
/// engine plays. Base failure: none (it guards the rule). Control: as above.
#[test]
fn a_bounce_started_while_a_track_is_offset_renders_stored_places() {
    let (s, t) = session(120.0, false, &[(0.0, 0.0, 12.0)]);
    let new = retimed(&s, 90.0);
    let moved = converted(&s, &new, sec(4.25));
    let range = Range::new(moved, moved + sec(0.5));
    let stored = render_range(&new, range, 512);
    let mut live = Live::new(&s, sec(4.0));
    live.play(sec(0.25), 256);
    assert_eq!(live.tempo(&new).1, moved);
    assert_ne!(live.offset(t), 0);
    let bounce = render_range(&new, range, 512);
    for (a, b) in bounce.iter().zip(&stored) {
        same(a, b, "stored places");
    }
    live.play(sec(0.5), 256);
    assert_ne!(live.out[at(0.25)..], bounce[0][..], "the live engine plays on in its own time");
}

/// Section 7's bounds for continued clips on a ticks-timebase track of 2000 audio clips: the
/// re-anchor finds the clip sounding at R in the adopted plan with a number of comparisons bounded
/// by the clips (one when the order is unchanged), and each later block finds an entry's clip in
/// one comparison (its index is the plan in force's). Step counts, not time. Base failure: a scan
/// of the playlist per entry per block (about 1000 comparisons per block here). Control:
/// `render_entries` looks the clip up from index 0 (`e.index` replaced by 0).
#[test]
fn a_continued_clip_on_a_track_of_two_thousand_clips_is_found_in_one_step_per_block() {
    const N: usize = 2_000;
    let clips: Vec<(f64, f64, f64)> = (0..N).map(|i| (0.01 * i as f64, 0.0, 0.01)).collect();
    let (s, t) = session(120.0, true, &clips);
    let mut live = Live::new(&s, sec(10.005));
    live.play(64, 64);
    let new = retimed(&s, 60.0);
    let steps = crate::continuation::find_steps(|| {
        live.tempo(&new);
    });
    assert_eq!(live.continued(t), [Some(clip_id(&s, t, 1_000)), None], "the sounding clip is continued");
    assert!(steps <= 4, "the adoption: {steps} comparisons");
    // 176 frames of the clip are left: four blocks of 32 while the entry plays.
    for _ in 0..4 {
        let steps = crate::continuation::find_steps(|| live.play(32, 32));
        assert!(steps <= 1, "a block: {steps} comparisons for one entry");
    }
}

/// Rule 1.5 on a ticks-timebase track: a tempo edit after the playhead moves nothing (R' equals R),
/// so it continues and suppresses nothing, and a later edit of the clip sounding there in the same
/// pass is heard at once, as today. Base failure: the sounding clip takes an entry and stays
/// suppressed, so after the move the old copy plays on. Control: the `was == at` return in
/// `Continuation::re_anchor` removed.
#[test]
fn a_tempo_edit_after_the_playhead_continues_nothing_and_a_later_clip_edit_is_heard() {
    let (s, t) = session(120.0, true, &[(0.0, 0.0, 10.0)]);
    let mut after = s.clone();
    after.tempo.set_tempo(16 * 960, 60.0).unwrap();
    let mut moved = after.clone();
    clip_mut(&mut moved, t, 0).start = sec(1.0);
    for block in [1, 97, 1024] {
        let mut live = Live::new(&s, sec(3.5));
        live.play_to(sec(4.0), block);
        let (was, at) = live.tempo(&after);
        assert_eq!(was, at, "an edit after the playhead moves nothing");
        assert_eq!(live.continued(t), [None, None], "block {block}: nothing continued");
        live.play(sec(0.25), block);
        live.edit(&moved);
        let (from, mark) = (live.pos, live.out.len());
        live.play(sec(0.5), block);
        same(&live.out[mark..], &heard(&moved, from, sec(0.5), block), &format!("block {block}: the moved clip heard"));
    }
}

/// Section 5 with section 3: a recording latch (a punch-in on the fly) while a MIDI track's
/// ownership cursors are in force (an owed drain after a slowdown with a MIDI Track Offset) clears
/// them, and the offs they still owed would never go. Narrowed after review r2: the latch is no
/// jump for that track (it sat at no offset); its instrument path releases, at the next block, the
/// clip notes the track no longer sounds (the #556 edit release against the cleared ownership) and
/// chases its controllers, and its external output reports a latch, not a jump (it ends only what
/// the track no longer sounds). Base failure: neither (a note sounding then holds until the next
/// jump). Control: `clear_latched` sets neither flag, and `self.holding` dropped from `clear_latch`.
#[test]
fn a_punch_in_during_an_owed_drain_releases_the_tracks_clip_notes() {
    use transit_midi::{CtrlEvent, CtrlKind, Note, Sequence};
    let mut s = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
    let ctrls = (0..600).map(|i| CtrlEvent { tick: 3_700, channel: 0, kind: CtrlKind::Cc(1), value: i % 128 }).collect();
    let notes = vec![Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 3_600, length: 400 }];
    let id = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::midi(id, "m", 0, sec(30.0), Sequence { notes: notes.into(), ctrls }));
    tr.midi_output = MidiOutput::External { port: MidiOutPort::default(), channel: MidiOutChannel::AsRecorded, offset_ms: 0.0 };
    s.edit.values.insert(format!("midi.offset.{}", t.0), 4_800.0);
    let mut live = Live::new(&s, sec(1.5));
    live.play_to(sec(2.0), 256);
    live.tempo(&retimed(&s, 60.0));
    let strip = |live: &Live| {
        let plan = live.rig.eng.plan.as_deref().unwrap();
        plan.tables.strips.iter().find(|st| st.id == t).map(|st| (st.own.holding(), st.edited, st.chase)).unwrap()
    };
    assert!(strip(&live).0, "the instrument path holds cursors (the 600 owed points drain)");
    assert!(live.rig.eng.external_midi().1.of(t).unwrap().holding(), "the external output holds cursors");
    live.rig.eng.clear_continuation();
    assert_eq!(strip(&live), (false, true, true), "the latch releases what the track no longer sounds, and chases");
    let (_, mut own) = live.rig.eng.external_midi();
    let own = own.of(t).unwrap();
    assert!(!own.take_jumped(), "no jump: the track sat at no offset");
    assert!(own.take_latched(), "the external output ends what the track no longer sounds");
}

/// A fake instrument that keeps every MIDI message it is sent (notes as note-on and note-off
/// messages, all-notes-off as controller 123).
struct Hears {
    inner: Box<dyn Plugin>,
    heard: Arc<std::sync::Mutex<Vec<[u8; 3]>>>,
}

impl Plugin for Hears {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.inner.process(io, frames);
    }
    fn note_on(&mut self, _offset: usize, note: u8, velocity: u8) {
        self.heard.lock().unwrap().push([0x90, note, velocity]);
    }
    fn note_off(&mut self, _offset: usize, note: u8) {
        self.heard.lock().unwrap().push([0x80, note, 0]);
    }
    fn midi(&mut self, _offset: usize, msg: [u8; 3]) {
        self.heard.lock().unwrap().push(msg);
    }
    fn all_notes_off(&mut self) {
        self.heard.lock().unwrap().push([0xB0, 123, 0]);
    }
}

/// Section 5, the latch narrowed (review r2): a punch-in cuts no pad on a track whose cursors were
/// in force. An instrument track holds a pad (a musical clip from 0 s, one note from 9.48 s) and a
/// time-locked clip from 9 s; a tempo edit at 10 s (120 to 60 BPM) continues the time-locked clip,
/// so the track holds cursors. A recording latch then clears them: the pad is still sounding where
/// the track plays on, so it keeps sounding (no off, no all-notes-off) through the latch block and
/// after. Base failure: the latch released every clip note of the track (the pad's off at once).
/// Control: `clear_latched` jumps a holding track (`clear_jumping` with the release).
#[test]
fn a_punch_in_cuts_no_pad_on_a_track_whose_cursors_were_in_force() {
    use transit_midi::{Note, Sequence};
    use transit_model::Insert;
    let mut s = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.hears"));
    // The pad's note from tick 18 200 (9.48 s at 120 BPM) to well after the edit.
    let pad = vec![Note { pitch: 48, velocity: 100, release_velocity: 64, channel: 0, start: 18_200, length: 50_000 }];
    let (pad_id, locked_id) = (s.new_clip_id(), s.new_clip_id());
    let mut locked = Clip::midi(locked_id, "locked", sec(9.0), sec(20.0), Sequence::default());
    locked.time_locked = true;
    let clips = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips;
    clips.push(Clip::midi(pad_id, "pad", 0, sec(30.0), Sequence { notes: pad.into(), ..Default::default() }));
    clips.push(locked);
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hears = Hears { inner: transit_dsp::create("gain").unwrap(), heard: Arc::clone(&heard) };
    let mut rig = crate::tests::PlanRig::new(512).fake(t, INSTRUMENT_SLOT, hears);
    rig.publish(&s);
    let mut pos = sec(9.0) / 512 * 512;
    while pos < sec(10.0) {
        rig.render(pos);
        pos += 512;
    }
    assert!(heard.lock().unwrap().iter().any(|m| m[0] == 0x90 && m[1] == 48 && m[2] > 0), "the pad is sounding: {:?}", heard.lock().unwrap());
    let new = retimed(&s, 60.0);
    let at = converted(&s, &new, pos);
    rig.publish(&new);
    rig.eng.re_anchor(&s, pos, at);
    rig.render(at);
    let holding = |rig: &crate::tests::PlanRig| rig.eng.plan.as_deref().unwrap().tables.strips.iter().any(|st| st.id == t && st.own.holding());
    assert!(holding(&rig), "the track holds cursors (its time-locked clip is continued)");
    heard.lock().unwrap().clear();
    rig.eng.clear_continuation();
    for j in 1..=4 {
        rig.render(at + 512 * j);
    }
    let got = std::mem::take(&mut *heard.lock().unwrap());
    assert!(!holding(&rig), "the latch cleared the cursors");
    let off = |m: &[u8; 3]| (m[0] & 0xF0 == 0x80 || (m[0] & 0xF0 == 0x90 && m[2] == 0)) && m[1] == 48;
    assert!(!got.iter().any(|m| off(m) || (m[0] & 0xF0 == 0xB0 && m[1] == 123)), "the pad keeps sounding through the latch: {got:?}");
}
