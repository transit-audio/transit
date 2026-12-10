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

## Crossover sweep (ADR 0053 amendment, slice 1)

A gliding crossover's coefficients are now recomputed every sample for the length of its glide (decision 2.5 as amended). The bench gained a third run in which automation moves both crossovers every block, so both glide for the whole run (the worst case). Same setup, measured in one session before and after the change, on a machine loaded with other builds (the Compressor's own figure moved from 0.262 % to 0.348 % between the two sessions, so compare the ratios within a session):

| Session | Compressor | Multiband Dynamics at rest | Both crossovers swept | Swept / at rest |
|---|---:|---:|---:|---:|
| Before (16-sample update) | 0.262% | 0.961% (3.67x) | 0.988% (3.78x) | 1.03 |
| After (every sample while gliding) | 0.348% | 1.175% (3.38x) | 1.463% (4.21x) | 1.25 |

At rest nothing changes. A continuous sweep of both crossovers costs about a quarter more than the device at rest, and on this loaded machine that is just above four times the Compressor; the decision 11 target is stated for the device as inserted, which stays inside it. A finer fixed tick was not taken: the per-sample update clears decision 14's -60 dB bound by 18.6 dB (Low · Mid) and 28.1 dB (Mid · High), and costs only while automation moves a crossover.

