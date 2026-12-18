//! The render ordinal and the piece history (ADR 0058, amendment 2026-12-10, #614, P.4).

use super::*;

/// Continuous play pushes one piece; the ordinal counts every rendered sample, never a stopped one.
#[test]
fn continuous_play_is_one_piece_and_stopped_blocks_do_not_count() {
    let mut h = History::default();
    assert_eq!(h.begin(1_000, 64, false), 0, "stopped: no count");
    assert_eq!(h.begin(1_000, 64, true), 0);
    assert_eq!(h.begin(1_064, 64, true), 64);
    assert_eq!(h.begin(1_128, 1, true), 128);
    assert_eq!(h.pieces().collect::<Vec<_>>(), vec![Piece { k0: 0, x0: 1_000 }]);
    let r = Reads::new(&h, 128, 1_128, 100, false);
    assert_eq!(r.at(0), 1_028);
    assert!(r.straight(1));
}

/// A jump (a loop wrap) pushes a piece; a stage behind it reads the end of the previous lap first.
#[test]
fn a_loop_wrap_reads_the_previous_lap_behind_the_offset() {
    let mut h = History::default();
    // Loop [48,000, 96,000): one lap in blocks of 1,000, the last block ending at the loop end.
    let mut pos = 48_000;
    while pos < 96_000 {
        h.begin(pos, 1_000, true);
        pos += 1_000;
    }
    let k = h.begin(48_000, 1_000, true);
    assert_eq!(k, 48_000);
    // A stage 4,800 behind reads 91,200.. for the first 4,800 samples after the wrap.
    let r = Reads::new(&h, k, 48_000, 4_800, false);
    assert_eq!(r.segment(0, 1_000), (91_200, 1_000));
    let k2 = k + 4_000;
    let r = Reads::new(&h, k2, 52_000, 4_800, false);
    // 800 samples of the old lap, then the new lap from 48,000.
    assert_eq!(r.segment(0, 1_000), (95_200, 800));
    assert_eq!(r.segment(800, 1_000), (48_000, 1_000));
    assert!(!r.straight(1_000));
}

/// Reading before the oldest piece extends it backward (an offline render's first `Δ` samples, P.13).
#[test]
fn before_the_first_piece_the_read_extends_it_backward() {
    let mut h = History::default();
    let k = h.begin(10_000, 512, true);
    let r = Reads::new(&h, k, 10_000, 1_536, false);
    assert_eq!(r.segment(0, 512), (8_464, 512));
}

/// History bounds (P.14.11's unit half): past 64 pieces the oldest is dropped and extended backward;
/// a stopped engine's Stop clears everything and the ordinal starts at 0.
#[test]
fn past_sixty_four_jumps_the_oldest_kept_piece_extends_backward() {
    let mut h = History::default();
    for j in 0..70i64 {
        h.begin(1_000_000 + j * 10_000, 16, true);
    }
    let kept: Vec<Piece> = h.pieces().collect();
    assert_eq!(kept.len(), PIECES);
    assert_eq!(kept.first().copied(), Some(Piece { k0: 6 * 16, x0: 1_060_000 }));
    // Ordinal 0 is before the oldest kept piece: read on its line backward (limit L6).
    let r = Reads::new(&h, 70 * 16, 0, 70 * 16, false);
    assert_eq!(r.at(0), 1_060_000 - 96);
    let v = h.version();
    h.clear();
    assert_ne!(h.version(), v);
    assert_eq!(h.pieces().count(), 0);
    assert_eq!(h.begin(5, 16, true), 0);
}

/// A block of no samples is not a jump: it pushes nothing and counts nothing.
#[test]
fn a_block_of_no_samples_pushes_nothing() {
    let mut h = History::default();
    h.begin(100, 0, true);
    h.begin(500, 8, true);
    h.begin(900, 8, true);
    assert_eq!(h.pieces().collect::<Vec<_>>(), vec![Piece { k0: 0, x0: 500 }, Piece { k0: 8, x0: 900 }]);
}

/// Stopped, every sample reads the parked position with no offset; plain reads are the render
/// position.
#[test]
fn stopped_and_plain_reads_are_the_render_position() {
    let mut h = History::default();
    h.begin(0, 64, true);
    let r = Reads::new(&h, 64, 7_000, 300, true);
    assert_eq!(r.segment(5, 64), (7_000, 64));
    let p = Reads::plain(7_000, false);
    assert_eq!(p.at(5), 7_005);
    // No history: the block's own position, less the offset.
    let e = Reads::new(&EMPTY, 0, 7_000, 300, false);
    assert_eq!(e.at(5), 6_705);
}

/// A pure delay of `n` samples reporting `n` as its latency.
struct Delay {
    n: usize,
    ring: Vec<Vec<f32>>,
    w: usize,
}

impl Delay {
    fn new(n: usize) -> Self {
        Delay { n, ring: vec![vec![0.0; n.max(1)]; 2], w: 0 }
    }
}

impl transit_dsp::Plugin for Delay {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        transit_dsp::plugin_info("gain").unwrap()
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {
        self.ring.iter_mut().for_each(|r| r.fill(0.0));
    }
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let w0 = self.w;
        for (c, ch) in io.iter_mut().enumerate() {
            let Some(r) = self.ring.get_mut(c) else { continue };
            let mut w = w0;
            for x in ch.iter_mut().take(frames) {
                std::mem::swap(&mut r[w], x);
                w = (w + 1) % self.n;
            }
        }
        self.w = (w0 + frames) % self.n;
    }
    fn latency(&self) -> usize {
        self.n
    }
}

/// P.14.2: where the offset is 0 nothing changes, bit for bit, against the base's reads at the
/// render position (the `PLAIN` seam, in process): a session with no latency; a latent track whose
/// gains are only its clip gain and a static fader; and a latent track with moving fader lanes when
/// delay compensation is off (limit L1). Each over a jump and a stopped block. Negative control:
/// offsetting with compensation off (dropping `fader_offset`'s compensation test) fails the third.
#[test]
fn zero_offset_reads_exactly_where_the_base_read() {
    use crate::fader_tests::lane;
    use transit_model::{AutoParam, AutomationMode};
    let lanes = |s: &mut Session, t: TrackId| {
        let tr = s.track_mut(t).unwrap();
        tr.mixer.automation_mode = AutomationMode::Read;
        tr.automation.push(lane(AutoParam::Volume, &[(0, -6.0), (700, 3.0), (1_500, -20.0)]));
        tr.automation.push(lane(AutoParam::Mute, &[(0, 0.0), (900, 1.0), (1_100, 0.0)]));
        tr.automation.push(lane(AutoParam::Plugin { slot: u8::MAX, param: "trim".into() }, &[(300, 0.0), (1_900, -9.0)]));
    };
    let (mut quiet, t) = crate::tests::session_with_dc(0.5, 48_000);
    lanes(&mut quiet, t);
    let (mut clip_only, c) = crate::tests::session_with_dc(0.5, 48_000);
    clip_only.edit.delay_compensation = true;
    if let Some(cl) = clip_only.track_mut(c).and_then(|t| t.playlist_mut()).and_then(|p| p.clips.first_mut()) {
        cl.gain_db = -4.5;
    }
    clip_only.track_mut(c).unwrap().mixer.volume_db = -2.0;
    let (mut off, o) = crate::tests::session_with_dc(0.5, 48_000);
    off.edit.delay_compensation = false;
    lanes(&mut off, o);
    for (name, s, latent) in [("no latency", &quiet, None), ("clip gain behind latency", &clip_only, Some(c)), ("compensation off", &off, Some(o))] {
        let render = |plain: bool| {
            PLAIN.with(|p| p.set(plain));
            let mut rig = crate::tests::PlanRig::new(256);
            if let Some(t) = latent {
                rig = rig.fake(t, 0, Delay::new(1_536));
            }
            let mut s = s.clone();
            if let Some(t) = latent {
                s.track_mut(t).unwrap().mixer.inserts[0] = Some(transit_model::Insert::new("clap:test.delay"));
            }
            rig.eng.serial = true;
            rig.publish(&s);
            let mut got = Vec::new();
            for pos in [0i64, 256, 512, 768, 1_024, 1_280, 512, 768, 1_024, 1_280, 1_536, 1_792] {
                got.extend(rig.render(pos).concat());
            }
            rig.eng.monitor_only = true;
            got.extend(rig.render(900).concat());
            PLAIN.with(|p| p.set(false));
            got.iter().map(|x| x.to_bits()).collect::<Vec<_>>()
        };
        assert_eq!(render(false), render(true), "{name}");
    }
}

/// A strip's own source positions (P.4, P.7): a samples-timebase strip's tempo re-anchors (its
/// render position jumping, its offset taking it back) push no piece, however many (a tempo drag);
/// a real jump of its material does; a ticks-timebase re-anchor clears them (reads before it extend
/// the re-anchored piece backward); a fresh start when the ordinal begins again; the fixed size.
/// Negative control: the backward-ordinal reset removed (a lead-in read after the restart extends
/// the stale piece).
#[test]
fn a_strips_own_history_holds_only_its_materials_jumps() {
    assert_eq!(std::mem::size_of::<Source>(), 1_080, "the per-strip memory the record states");
    let mut src = Source::default();
    // 500 re-anchors, one per 64-sample block: the material runs on, one piece.
    for b in 0..500i64 {
        src.note(b * 64, 1_000 + b * 64);
    }
    assert_eq!(src.history().pieces().count(), 1, "no piece for a re-anchor the offset continues");
    let reads = Reads::new(src.history(), 499 * 64, 1_000 + 499 * 64, 8_192, false);
    assert_eq!(reads.at(0), 1_000 + 499 * 64 - 8_192, "read exactly one latency back");
    assert!(reads.straight(64));
    // A Locate: a piece.
    src.note(500 * 64, 90_000);
    assert_eq!(src.history().pieces().count(), 2);
    let reads = Reads::new(src.history(), 500 * 64, 90_000, 10, false);
    assert_eq!((reads.at(9), reads.at(10)), (1_000 + 500 * 64 - 1, 90_000), "across the Locate");
    // A ticks-timebase re-anchor: cleared, the earlier reads extend the re-anchored piece back.
    src.re_anchored();
    src.note(501 * 64, 200_000);
    let reads = Reads::new(src.history(), 501 * 64, 200_000, 10, false);
    assert_eq!((reads.at(0), reads.at(9), reads.at(10)), (199_990, 199_999, 200_000));
    assert!(reads.straight(64));
    // Stop missed: the ordinal begins again, and a lead-in read extends this run's first piece.
    src.note(0, 0);
    assert_eq!(Reads::new(src.history(), 0, 0, 100, false).at(0), -100);
}
