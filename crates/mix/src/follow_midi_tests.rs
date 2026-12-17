//! MIDI clips while following (ADR 0043 item 4.3; clock follow), driven directly: the engine
//! renders blocks whose musical span (`follow_span`) is the followed tempo's share of the saved
//! one, and an instrument that sounds one sample at each note-on's frame shows, in the output, the
//! frame each note was delivered at. Compared with the frame where the block's musical position
//! reaches the note, and, as a control, with the same session not following.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::tests::PlanRig;
use transit_midi::{Note, Sequence};
use transit_model::Insert;
use transit_time::TempoMap;

/// One block's frames.
const BLOCK: usize = 256;
/// One beat at 120 BPM at 48 kHz, in samples and in ticks.
const BEAT: Samples = 24_000;
const BEAT_TICKS: i64 = 960;
/// The notes' session samples: beats 2, 3 and 4 of bar 1, bar 2, and one 100 samples (4 ticks)
/// after beat 2 of bar 2, which no block boundary of any rate below holds.
const NOTES: [Samples; 5] = [BEAT, 2 * BEAT, 3 * BEAT, 4 * BEAT, 5 * BEAT + 100];

/// An instrument that sounds one sample (1.0 on every channel) at each note-on's frame and is
/// silent otherwise, so the output's nonzero frames are the note-ons' delivered frames.
#[derive(Default)]
struct Pulse {
    due: Vec<usize>,
}

impl Plugin for Pulse {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        &transit_dsp::plugins::utility::GAIN_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {
        self.due.reserve(16);
    }
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        Some(0.0)
    }
    fn note_on(&mut self, at: usize, _: u8, _: u8) {
        self.due.push(at);
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        for c in io.iter_mut() {
            c[..frames].fill(0.0);
            for &at in &self.due {
                if let Some(x) = c.get_mut(at).filter(|_| at < frames) {
                    *x = 1.0;
                }
            }
        }
        self.due.clear();
    }
}

/// A 120 BPM session with one instrument track and one MIDI clip at 0 holding [`NOTES`].
fn session() -> (Session, TrackId) {
    let mut s = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let mut seq = Sequence::default();
    for (k, &at) in NOTES.iter().enumerate() {
        assert_eq!(at % (BEAT / BEAT_TICKS), 0, "a whole tick");
        let start = at / (BEAT / BEAT_TICKS);
        seq.notes.push(Note { pitch: 60 + k as u8, velocity: 100, release_velocity: 64, channel: 0, start, length: BEAT_TICKS / 4 });
    }
    let id = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.instrument = Some(Insert::new("macro_oscillator"));
    tr.playlist_mut().unwrap().clips.push(Clip::midi(id, "notes", 0, 8 * BEAT, seq));
    (s, t)
}

/// The output frames where the instrument sounded, over `frames` output frames from session
/// sample 0, each block of [`BLOCK`] frames covering `span` session samples while following
/// (`None`: not following).
fn onsets(span: Option<i64>, frames: usize) -> Vec<usize> {
    let (s, t) = session();
    let mut rig = PlanRig::new(BLOCK).fake(t, INSTRUMENT_SLOT, Pulse::default());
    rig.publish(&s);
    rig.render(-10_000_000);
    let (mut pos, mut frame, mut got) = (0i64, 0usize, Vec::new());
    while frame < frames {
        rig.eng.follow_span = span;
        let out = rig.render(pos);
        got.extend(out[0].iter().enumerate().filter(|(_, x)| **x != 0.0).map(|(i, _)| frame + i));
        pos += span.unwrap_or(BLOCK as i64);
        frame += BLOCK;
    }
    got
}

/// Notes on beats 2, 3 and 4, on bar 2, and one inside a block. Followed at 180 BPM against the
/// saved 120 (a block covers 1.5 times its frames) each note-on sounds at the frame where the
/// musical position reaches it (beat k at 16,000 k); followed at 60 (0.5 times), at 48,000 k; not
/// following (the control), at its session sample, 24,000 k. The notes on beats land on whole
/// frames, so they are asserted exactly. The note inside a block lies between frames while
/// following at 180 (exact place 80,066.67): it is asserted within one frame of its exact place
/// (the scheduler delivers it in the frame whose musical span holds it), and never at its block's
/// first frame, where a block-start placement would put it.
#[test]
fn midi_notes_land_on_their_beat_while_following() {
    // The control: not following, every note at its session sample.
    let plain = onsets(None, 130_000);
    let want: Vec<usize> = NOTES.iter().map(|&n| n as usize).collect();
    assert_eq!(plain, want, "not following: each note-on at its session sample");
    for (what, span, rate) in [("180 against 120", BLOCK as i64 * 3 / 2, 1.5), ("60 against 120", BLOCK as i64 / 2, 0.5)] {
        let frames = (NOTES[4] as f64 / rate) as usize + 4 * BLOCK;
        let got = onsets(Some(span), frames);
        assert_eq!(got.len(), NOTES.len(), "{what}: one onset per note: {got:?}");
        for (k, (&note, &at)) in NOTES.iter().zip(&got).enumerate() {
            let exact = note as f64 / rate;
            if exact.fract() == 0.0 {
                assert_eq!(at, exact as usize, "{what}: note {k} at session sample {note}");
            } else {
                assert!((at as f64 - exact).abs() < 1.0, "{what}: note {k} at frame {at}, its musical place is frame {exact}");
                assert_ne!(at % BLOCK, 0, "{what}: note {k} at its block's first frame {at}");
            }
        }
        // Beat k at k times the followed beat's frames.
        let beat = (BEAT as f64 / rate) as usize;
        assert_eq!(got[..4], [beat, 2 * beat, 3 * beat, 4 * beat], "{what}: the beats");
    }
}
