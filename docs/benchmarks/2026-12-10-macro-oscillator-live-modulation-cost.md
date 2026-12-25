# 2026-12-10, Ryzen 9 5900X, no audio device: what do the knob markers' live modulation cost the Macro Oscillator?

Issue #653. The Macro Oscillator folds the matrix sums of its most recently triggered sounding voice into a fixed record every 12-frame block (`MacroOscillator::track_live`), and the mix copies that record into the instrument's scope tap once per host block while the editor is open (`Plugin::live_modulation`, `ScopeTap::push_live`: three relaxed stores per destination, 18 destinations). Nothing allocates or locks; the allocation probe (`crates/mix/tests/audio_thread_budget/macro_osc_alloc_probe.rs`) covers the path with sixteen voices and the full matrix.

Setup: release build, one instance at 48 kHz in 256-frame blocks, four held voices, the shaper on and all sixteen matrix rows active, seven runs of ten seconds of audio each, median and minimum per run in microseconds per block. `cargo run --release --locked -p transit-dsp --example live_mod_bench`; the commit before #653 (5a6a13af, a `git archive` copy built in a fresh target with the same example, its publish step removed) and #653's head run interleaved, three rounds; `--publish` adds the `live_modulation` copy each block. The machine was running other agents' builds, so single cells move by more than the difference.

| Round | Before #653 (median, min) | #653 (median, min) | #653 with the per-block copy (median, min) |
|---|---:|---:|---:|
| 1 | 165.55, 156.82 us | 174.73, 162.14 us | 157.66, 145.05 us |
| 2 | 115.98, 108.85 us | 104.91, 102.41 us | 104.38, 102.32 us |
| 3 | 107.73, 103.21 us | 107.09, 101.38 us | 105.39, 103.44 us |

## Conclusion

Not measurable above the noise: the best minimum of each column is 103.21 us before, 101.38 us after and 102.32 us with the copy (about 1.9% of one core's 5333 us block at 48 kHz in every column); the rounds disagree on the sign of the difference. The fold is a few comparisons per destination per 12-frame block against the voices' own rendering.
