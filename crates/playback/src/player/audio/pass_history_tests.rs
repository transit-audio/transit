//! The history of what playback did against a record kept frame by frame.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::*;

/// Every output frame since the first: what it presented, or none when no block was rendered for it.
#[derive(Default)]
struct Frames {
    from: u64,
    was: Vec<Heard>,
    part: Option<u16>,
}

impl Frames {
    fn end(&self) -> u64 {
        self.from + self.was.len() as u64
    }

    fn block(&mut self, b: Block) {
        // Frames between a stop and the next block; two blocks always meet here.
        while self.end() < b.first {
            self.was.push(Heard::Stopped);
        }
        self.was.extend((0..b.frames).map(|k| Heard::Played { part: self.part, q: b.q + b.v * f64::from(k) }));
    }

    fn stop(&mut self, frame: u64) {
        self.was.truncate(usize::try_from(frame - self.from).unwrap());
    }

    fn part_from(&mut self, frame: u64, part: Option<u16>) {
        self.part = part;
        for was in self.was.iter_mut().skip(usize::try_from(frame - self.from).unwrap()) {
            if let Heard::Played { part: of, .. } = was {
                *of = part;
            }
        }
    }
}

fn same(a: Heard, b: Heard) -> bool {
    match (a, b) {
        (Heard::Played { part: p, q: a }, Heard::Played { part: r, q: b }) => p == r && (a - b).abs() < 1e-6,
        _ => a == b,
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % n
    }
}

/// Three times the entries kept: blocks of 0 to 300 frames at rates from a hold to twice the usual, stops
/// up to three blocks before what is rendered, parts that begin and end in the middle of a block with
/// blocks rendered after it. Every frame that is kept reads as it was played, whenever it is asked for.
#[test]
fn the_history_says_of_each_frame_what_a_frame_by_frame_record_says() {
    for seed in [0x9e37_79b9_7f4a_7c15u64, 0x2545_f491_4f6c_dd1d, 77] {
        let mut random = Random(seed);
        let (mut history, mut frames) = (History::new(), Frames { from: 1_000, ..Frames::default() });
        let (mut next, mut q, mut part) = (1_000u64, 0.0f64, 0u16);
        let (mut divided, mut stops) = (0, 0);
        for step in 0..3 * KEPT {
            let v = [0.0, 0.0005, 0.001, 0.001_25, 0.002][usize::try_from(random.below(5)).unwrap()];
            let n = if random.below(8) == 0 { 0 } else { u32::try_from(random.below(300)).unwrap() };
            let block = Block { first: next, frames: n, q, v };
            history.block(block);
            frames.block(block);
            let mut stopped = false;
            (next, q) = (next + u64::from(n), q + v * f64::from(n));
            // A place in what was rendered lately, or the end of it.
            let back = random.below(600).min(next - 1_000);
            match random.below(20) {
                0 => {
                    let at = next - back;
                    let kept = frames.was.iter().rev().take(usize::try_from(back).unwrap() + 1).all(|w| *w != Heard::Stopped);
                    if kept && at > 1_000 {
                        history.stop(at);
                        frames.stop(at);
                        (next, stopped, stops) = (at + random.below(2_000) + 1, true, stops + 1);
                        q = random.below(10_000) as f64;
                    }
                }
                1 | 2 => {
                    let at = next - back;
                    let kept = frames.was.iter().rev().take(usize::try_from(back).unwrap() + 1).all(|w| *w != Heard::Stopped);
                    if kept && at > 1_000 {
                        part += 1;
                        let to = (random.below(3) > 0).then_some(part);
                        history.part_from(at, to);
                        frames.part_from(at, to);
                        divided += 1;
                    }
                }
                _ => {}
            }
            if step % 97 == 0 || step + 1 == 3 * KEPT {
                let oldest = history.get(0).unwrap().first;
                let sparse = if step + 1 == 3 * KEPT { 1 } else { 211 };
                for f in (1_000..frames.end()).step_by(sparse) {
                    let want = frames.was[usize::try_from(f - 1_000).unwrap()];
                    let want = if f < oldest { Heard::Gone } else { want };
                    assert!(same(history.at(f), want), "seed {seed:x}, step {step}, frame {f}: {:?}, not {want:?}", history.at(f));
                }
                let after = if stopped { Heard::Stopped } else { Heard::NotYet };
                assert_eq!(history.at(frames.end()), after, "seed {seed:x}, step {step}: the frame after the last block");
                assert_eq!(history.at(frames.end() + 100_000), after);
            }
        }
        assert!(divided > 1_000 && stops > 300, "{divided} divisions, {stops} stops");
        assert_eq!(history.len, KEPT, "the ring came round");
    }
}

/// Nothing is known of a frame no block was rendered for, however steady the rate before it.
#[test]
fn a_frame_not_rendered_yet_has_no_position() {
    let mut history = History::new();
    assert_eq!(history.at(0), Heard::NotYet);
    history.block(Block { first: 100, frames: 32, q: 5.0, v: 0.001 });
    assert_eq!(history.at(99), Heard::Gone);
    assert_eq!(history.at(131), Heard::Played { part: None, q: 5.0 + 0.001 * 31.0 });
    assert_eq!(history.at(132), Heard::NotYet);
    assert_eq!(history.edge(132), Some(5.0 + 0.001 * 32.0), "a stop there knows where playback had got to");
    assert_eq!(history.edge(133), None);
    // The next block is held: the frames after it are where it held, not on along the rate before.
    history.block(Block { first: 132, frames: 32, q: 5.032, v: 0.0 });
    assert_eq!(history.at(150), Heard::Played { part: None, q: 5.032 });
}

/// Frames that lead in to a start present none of it, whatever part is said to begin among them.
#[test]
fn the_frames_before_a_starts_first_block_stay_silent() {
    let mut history = History::new();
    history.block(Block { first: 0, frames: 100, q: 0.0, v: 0.5 });
    history.stop(80);
    history.block(Block { first: 200, frames: 100, q: 48.0, v: 0.25 });
    history.part_from(196, Some(3));
    assert_eq!((history.at(80), history.at(196), history.at(199)), (Heard::Stopped, Heard::Stopped, Heard::Stopped));
    assert_eq!(history.at(200), Heard::Played { part: Some(3), q: 48.0 });
    assert_eq!((history.edge(199), history.edge(200)), (None, Some(48.0)));
}

/// The speed changes between two blocks: what the first was presented over more frames has no position, and over
/// fewer the next block has them. The rate before is never carried on.
#[test]
fn blocks_a_change_of_speed_parted_or_overlapped_leave_nothing_guessed() {
    let block = |first, q| Block { first, frames: 32, q, v: 0.001 };
    let played = |q| Heard::Played { part: None, q };
    let mut history = History::new();
    history.block(block(100, 5.0));
    history.block(block(140, 5.032));
    assert_eq!([131, 132, 139, 140].map(|f| history.at(f)), [played(5.031), Heard::Gone, Heard::Gone, played(5.032)]);
    assert_eq!((history.edge(132), history.edge(133)), (Some(5.032), None));
    history.block(block(160, 6.0));
    assert_eq!([159, 160].map(|f| history.at(f)), [played(5.032 + 0.019), played(6.0)]);
    // A block shorter than what was rendered ahead: the new one begins before it.
    history.block(block(192, 6.032));
    history.block(Block { frames: 2, ..block(224, 6.064) });
    history.block(block(200, 7.0));
    assert_eq!([199, 200, 224, 231, 232].map(|f| history.at(f)), [played(6.032 + 0.007), played(7.0), played(7.024), played(7.031), Heard::NotYet]);
}
