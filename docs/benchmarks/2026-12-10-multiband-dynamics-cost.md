# 2026-12-10, Ryzen 9 5900X, no audio device: what does Multiband Dynamics cost against the Compressor?

Issue #448. [ADR 0053](../adr/0053-multiband-dynamics.md) decision 11 sets a target: stereo at 48 kHz, the device costs at most four times the Compressor/Limiter at the same block size, recorded in slice 2 as a measurement, not a CI gate.

Setup: release build, stereo at 48 kHz, 512-frame blocks, ten seconds of a sine alternating between -6 dBFS and -46 dBFS every 40 blocks (so both curves work), the two devices run interleaved, minimum of five runs each, percent of one core. `cargo run --release -p transit-dsp --example multiband_bench`. Other builds were running on the machine at the time, so the absolute figures are high; the two devices shared the same load, interleaved.

| Device | Cost |
|---|---:|
| Compressor/Limiter | 0.304% |
| Multiband Dynamics (defaults) | 1.023% |
| Ratio | 3.37x |

The device runs seven state-variable section ticks per channel and sample, three linked detectors, three `log2` and three exact gain conversions (`exp2` in f64, rounded once, ADR 0055 2.9) per sample.

## Conclusion

Inside the target (3.37 times against at most 4). The exact gain conversion stays; the f32 fast variant ADR 0055 allows for an over-budget device is not needed.
