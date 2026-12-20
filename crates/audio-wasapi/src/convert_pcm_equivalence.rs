//! The adapter's integer conversions against `transit-audio-pcm`, before the adapter calls it
//! (#859): every 16-bit and packed 24-bit code read, every such code value written back with its
//! midpoints and neighbors, a deterministic sweep of 32-bit words read as samples and as floats,
//! and the float edges (NaN, infinities, both zeros, beyond full scale, the exact endpoints).

use super::Wire;
use transit_audio_pcm::{decode_i16_le, decode_i24_le, decode_i32_le, encode_i16_le, encode_i24_le, encode_i32_le};

/// Samples per adapter call: the adapter converts slices, the package one sample.
const BLOCK: usize = 4096;
/// Words of the 32-bit sweep: `i * 0x9e37_79b9` (wrapping) for `i` below this.
const SWEEP: u32 = 1 << 24;

/// Differences seen, and how many values were compared.
#[derive(Default)]
struct Tally {
    compared: u64,
    differences: Vec<String>,
}

impl Tally {
    fn differ(&mut self, line: std::fmt::Arguments<'_>) {
        if self.differences.len() < 32 {
            self.differences.push(std::fmt::format(line));
        }
    }

    fn finish(self, what: &str) {
        eprintln!("{what}: {} values compared, {} differences listed", self.compared, self.differences.len());
        assert!(self.differences.is_empty(), "{what} differs from transit-audio-pcm:\n{}", self.differences.join("\n"));
    }
}

/// Reads `codes` (little-endian, `wire.bytes()` each) through the adapter and the package.
fn compare_reads(wire: Wire, codes: &[u8], tally: &mut Tally) {
    let width = wire.bytes();
    let mut got = vec![0.0f32; codes.len() / width];
    wire.read(codes, &mut got);
    for (x, adapter) in codes.chunks_exact(width).zip(&got) {
        let package = match wire {
            Wire::I16 => decode_i16_le([x[0], x[1]]),
            Wire::I24 => decode_i24_le([x[0], x[1], x[2]]),
            Wire::I32 => decode_i32_le([x[0], x[1], x[2], x[3]]),
            Wire::F32 => unreachable!(),
        };
        tally.compared += 1;
        if adapter.to_bits() != package.to_bits() {
            tally.differ(format_args!("{wire:?} read {x:02x?}: adapter {:08x}, package {:08x}", adapter.to_bits(), package.to_bits()));
        }
    }
}

/// Writes `samples` through the adapter and the package.
fn compare_writes(wire: Wire, samples: &[f32], tally: &mut Tally) {
    let width = wire.bytes();
    for block in samples.chunks(BLOCK) {
        let mut got = vec![0u8; block.len() * width];
        wire.write(block, &mut got);
        for (x, adapter) in block.iter().zip(got.chunks_exact(width)) {
            let package: &[u8] = match wire {
                Wire::I16 => &encode_i16_le(*x),
                Wire::I24 => &encode_i24_le(*x),
                Wire::I32 => &encode_i32_le(*x),
                Wire::F32 => unreachable!(),
            };
            tally.compared += 1;
            if adapter != package {
                tally.differ(format_args!("{wire:?} write {:08x} ({x:e}): adapter {adapter:02x?}, package {package:02x?}", x.to_bits()));
            }
        }
    }
}

/// The float edges: NaNs of both signs and several payloads, infinities, both zeros, the exact
/// endpoints and their neighbors, values beyond full scale, the smallest normals and subnormals.
fn edges() -> Vec<f32> {
    let mut v = vec![
        f32::NAN,
        -f32::NAN,
        f32::from_bits(0x7f80_0001),
        f32::from_bits(0xff80_0001),
        f32::from_bits(0x7fff_ffff),
        f32::from_bits(0xffff_ffff),
        f32::INFINITY,
        f32::NEG_INFINITY,
        0.0,
        -0.0,
        1.0,
        -1.0,
        1.5,
        -1.5,
        2.0,
        -2.0,
        1e10,
        -1e10,
        f32::MAX,
        f32::MIN,
        f32::MIN_POSITIVE,
        -f32::MIN_POSITIVE,
        f32::from_bits(1),
        f32::from_bits(0x8000_0001),
    ];
    // 4096 steps either side of each endpoint, of one, and of the 16- and 24-bit maximum codes.
    for center in [1.0f32, -1.0, 32_767.0 / 32_768.0, -32_767.0 / 32_768.0, 8_388_607.0 / 8_388_608.0, -8_388_607.0 / 8_388_608.0] {
        let (mut up, mut down) = (center, center);
        for _ in 0..4096 {
            up = up.next_up();
            down = down.next_down();
            v.extend([up, down]);
        }
    }
    v
}

/// Writes the value of every code in `codes` at `scale`, the midpoint above it and its float
/// neighbors.
fn compare_code_writes(wire: Wire, codes: std::ops::Range<i32>, scale: f32, tally: &mut Tally) {
    let mut v = Vec::with_capacity(BLOCK);
    for k in codes {
        let x = k as f32 / scale;
        v.extend([x, (k as f32 + 0.5) / scale, x.next_up(), x.next_down()]);
        if v.len() >= BLOCK {
            compare_writes(wire, &v, tally);
            v.clear();
        }
    }
    compare_writes(wire, &v, tally);
}

/// The deterministic 32-bit sweep.
fn sweep() -> impl Iterator<Item = u32> {
    (0..SWEEP).map(|i| i.wrapping_mul(0x9e37_79b9))
}

#[test]
fn i16_reads_and_writes_match_the_package() {
    let mut tally = Tally::default();
    let codes: Vec<u8> = (i16::MIN..=i16::MAX).flat_map(i16::to_le_bytes).collect();
    compare_reads(Wire::I16, &codes, &mut tally);
    compare_code_writes(Wire::I16, -32_768..32_768, 32_768.0, &mut tally);
    compare_writes(Wire::I16, &edges(), &mut tally);
    tally.finish("I16");
}

#[test]
fn i24_reads_and_writes_match_the_package() {
    let mut tally = Tally::default();
    for start in (0..1u32 << 24).step_by(BLOCK) {
        let codes: Vec<u8> = (start..start + BLOCK as u32).flat_map(|c| <[u8; 3]>::try_from(&c.to_le_bytes()[..3]).unwrap()).collect();
        compare_reads(Wire::I24, &codes, &mut tally);
    }
    compare_code_writes(Wire::I24, -8_388_608..8_388_608, 8_388_608.0, &mut tally);
    compare_writes(Wire::I24, &edges(), &mut tally);
    tally.finish("I24");
}

#[test]
fn i32_reads_and_writes_match_the_package() {
    let mut tally = Tally::default();
    let ends = [i32::MIN, i32::MIN + 1, -1, 0, 1, i32::MAX - 1, i32::MAX, 1_073_741_888, 1_073_742_016, -1_073_741_888];
    let words: Vec<u32> = sweep().chain(ends.map(|k| k as u32)).collect();
    for block in words.chunks(BLOCK) {
        let codes: Vec<u8> = block.iter().flat_map(|w| w.to_le_bytes()).collect();
        compare_reads(Wire::I32, &codes, &mut tally);
    }
    let floats: Vec<f32> = words.iter().map(|w| f32::from_bits(*w)).collect();
    for wire in [Wire::I16, Wire::I24, Wire::I32] {
        compare_writes(wire, &floats, &mut tally);
    }
    compare_writes(Wire::I32, &edges(), &mut tally);
    tally.finish("I32 and the float sweep");
}
