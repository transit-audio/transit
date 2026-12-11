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

