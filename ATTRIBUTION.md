# Attribution

Every asset bundled with or committed to transit is listed here with its author, source and
license. `cargo xtask assets` fails CI when a tracked asset file has no row.

**Rule:** no Avid, Pro Tools, Adobe or other proprietary icons, images, sounds or presets — ever.
Assets must be original, public domain (CC0) or permissively licensed. See `AGENTS.md`.

## Icons

All UI icons (tools, transport, track buttons) are drawn procedurally in
`crates/ui-egui/src/icons.rs` (removed in #177, ADR 0032) by the SoundCraft contributors (MIT OR Apache-2.0). No UI icon image
files were used by SoundCraft. The transit app's studio UI (`crates/ui-studio`) uses Lucide icons
(ISC), listed under Files below. The app icon (`assets/app-icon/`, the wordmark's first t, original artwork by
@derekmwright) is listed under Files below.

## Audio

The demo session's audio (drums, bass, pad) and its MIDI parts are synthesised in code in
`crates/engine/src/demo.rs` by the SoundCraft contributors (MIT OR Apache-2.0). No sample files
are bundled.

## Third-party code

The Macro Oscillator instrument (`crates/macro-osc`, linked into the app through `transit-dsp`) is
a Rust port of Émilie Gillet's macro oscillator firmware and the stmlib helpers it uses (the
`eurorack` and `stmlib` repositories, MIT), vendored from Oliver Rockstedt's Rust port
`mi-plaits-dsp-rs` at commit `effe9864bb` (MIT) and corrected by transit against her C++ (ADR 0033).
All three MIT notices are in `crates/macro-osc/LICENSE-THIRD-PARTY` (provenance in
`crates/macro-osc/VENDOR.md`), and the app shows them under Help > About transit.

The resonator (`crates/resonator`, #198; linked into the app through `transit-dsp` as the
Resonator instrument) is a Rust port of Émilie Gillet's resonator firmware (`rings/dsp` in
`eurorack`) and the stmlib helpers it uses, written by transit from her C++ with no third-party Rust
code in between. Her MIT notices are in `crates/resonator/LICENSE-THIRD-PARTY` (provenance in
`crates/resonator/VENDOR.md`); the Resonator's panel, its help entry and Help > About transit credit
her, and the About window shows the notices.

The modal voice (`crates/modal-voice`, #198 slice 2; linked into the app through `transit-dsp` as
the Modal Voice instrument) is a Rust port of Émilie Gillet's modal synthesizer firmware
(`elements/dsp` and `elements/resources.cc` in `eurorack`, its nine strike samples and its noise
sample included as data) and the stmlib helpers it uses, written by transit from her C++ with no
third-party Rust code in between. Her MIT notices are in `crates/modal-voice/LICENSE-THIRD-PARTY`
(provenance in `crates/modal-voice/VENDOR.md`); the Modal Voice's panel, its help entry and Help >
About transit credit her, and the About window shows the notices.

The granular texture processor (`crates/granular`, #199) is a Rust port of Émilie Gillet's texture
processor firmware (`clouds/dsp` in `eurorack`, its granular and its pitch shifter / time stretcher
playback modes) and the stmlib helpers it uses, written by transit from her C++ with no third-party
Rust code in between. Its stretch mode is linked into the app through `transit-dsp` as the Time
Stretcher insert effect (the granular mode is not played). Her MIT notices are in
`crates/granular/LICENSE-THIRD-PARTY` (provenance in `crates/granular/VENDOR.md`); the Time
Stretcher's panel, its help entry and Help > About transit credit her, and the About window shows
the notices.

The texture processor (`crates/texture`, #241; linked into the app through `transit-dsp` as the
Texture insert effect) is a Rust port of Émilie Gillet's texture synthesizer firmware (`beads/dsp`
and `beads/gain_control.cc` in `eurorack`) and the stmlib helpers it uses, written by transit from
her C++ with no third-party Rust code in between. Her MIT notices are in
`crates/texture/LICENSE-THIRD-PARTY` (provenance in `crates/texture/VENDOR.md`); the Texture's panel,
its help entry and Help > About transit credit her, and the About window shows the notices.

The meta-modulator (`crates/modulator`, #200; linked into the app through `transit-dsp` as the
Cross Modulator insert effect) is a Rust port of Émilie Gillet's meta-modulator firmware
(`warps/dsp` and `warps/resources.cc` in `eurorack`) and the stmlib helpers it uses, written by
transit from her C++ with no third-party Rust code in between. Her MIT notices are in
`crates/modulator/LICENSE-THIRD-PARTY` (provenance in `crates/modulator/VENDOR.md`); the Cross
Modulator's panel, its help entry and Help > About transit credit her, and the About window shows
the notices.

The random sequencer (`crates/random-sequencer`, #202; linked into the app through `transit-dsp` as
the Random Sequencer MIDI effect) is a Rust port of Émilie Gillet's random sampler firmware
(`marbles/random`, `marbles/ramp`, `marbles/resources.cc` and `marbles/scale_recorder.h` in
`eurorack`, an STM32 project under MIT) and the stmlib helpers it uses, written by transit from her
C++ with no third-party Rust code in between. Her MIT notices are in
`crates/random-sequencer/LICENSE-THIRD-PARTY` (provenance in `crates/random-sequencer/VENDOR.md`);
the effect's card, its help entries and Help > About transit credit her, and the About window shows
the notices.

The Opus codec (`crates/opus`, #238, ADR 0048; linked into the app through `transit-audio-io` for
Opus export and import) is libopus 1.6.1, the Opus reference implementation by the Xiph.Org
Foundation and the Opus contributors, vendored unchanged from the release tarball and compiled with
`cc`. Its BSD 3-clause notice is in `crates/opus/LICENSE-THIRD-PARTY` (provenance and build
configuration in `crates/opus/VENDOR.md`); NOTICE and Help > About transit carry it.

| Path | Author | Source | License |
|---|---|---|---|
| `crates/macro-osc/src/` | Émilie Gillet (firmware and stmlib); Oliver Rockstedt (Rust port); transit contributors (corrections) | https://github.com/pichenettes/eurorack `08460a69`, https://github.com/pichenettes/stmlib `e3bd7c9c`, https://github.com/sourcebox/mi-plaits-dsp-rs `effe9864bb` | MIT (`crates/macro-osc/LICENSE-THIRD-PARTY`); transit's changes MIT OR Apache-2.0 |
| `crates/resonator/src/` | Émilie Gillet (firmware and stmlib); transit contributors (the port) | https://github.com/pichenettes/eurorack `08460a69`, https://github.com/pichenettes/stmlib `e3bd7c9c` | MIT (`crates/resonator/LICENSE-THIRD-PARTY`); transit's port MIT OR Apache-2.0 |
| `crates/modal-voice/src/` | Émilie Gillet (firmware, its sample tables and stmlib); transit contributors (the port) | https://github.com/pichenettes/eurorack `08460a69`, https://github.com/pichenettes/stmlib `e3bd7c9c` | MIT (`crates/modal-voice/LICENSE-THIRD-PARTY`); transit's port MIT OR Apache-2.0 |
| `crates/granular/src/` | Émilie Gillet (firmware and stmlib); transit contributors (the port) | https://github.com/pichenettes/eurorack `08460a69`, https://github.com/pichenettes/stmlib `e3bd7c9c` | MIT (`crates/granular/LICENSE-THIRD-PARTY`); transit's port MIT OR Apache-2.0 |
| `crates/texture/src/` | Émilie Gillet (firmware and stmlib); transit contributors (the port) | https://github.com/pichenettes/eurorack `f4cfa769`, https://github.com/pichenettes/stmlib `e3bd7c9c` | MIT (`crates/texture/LICENSE-THIRD-PARTY`); transit's port MIT OR Apache-2.0 |
| `crates/modulator/src/` | Émilie Gillet (firmware and stmlib); transit contributors (the port) | https://github.com/pichenettes/eurorack `08460a69`, https://github.com/pichenettes/stmlib `e3bd7c9c` | MIT (`crates/modulator/LICENSE-THIRD-PARTY`); transit's port MIT OR Apache-2.0 |
| `crates/random-sequencer/src/` | Émilie Gillet (firmware and stmlib); transit contributors (the port) | https://github.com/pichenettes/eurorack `08460a69`, https://github.com/pichenettes/stmlib `e3bd7c9c` | MIT (`crates/random-sequencer/LICENSE-THIRD-PARTY`); transit's port MIT OR Apache-2.0 |
| `crates/opus/vendor/` | Xiph.Org Foundation, Skype Limited, Octasic, Jean-Marc Valin, Timothy B. Terriberry, CSIRO, Gregory Maxwell, Mark Borgerding, Erik de Castro Lopo, Mozilla, Amazon (libopus) | https://downloads.xiph.org/releases/opus/opus-1.6.1.tar.gz (SHA-256 `6ffcb593207be92584df15b32466ed64bbec99109f007c82205f0194572411a1`) | BSD-3-Clause (`crates/opus/LICENSE-THIRD-PARTY`) |
| `crates/macro-osc-oracle/vendor/` | Émilie Gillet | the firmware's C++ (the macro oscillator, the resonator, the modal voice, the granular texture processor, the texture synthesizer, the meta-modulator and the random sampler), for the null tests only (never linked into the app) | MIT (`crates/macro-osc-oracle/LICENSE-THIRD-PARTY`) |

## Trademarks

transit uses these names to say what it works with. It uses no logo of any of them.

VST is a registered trademark of Steinberg Media Technologies GmbH.
ASIO is a registered trademark of Steinberg Media Technologies GmbH.
Mac and macOS are trademarks of Apple Inc., registered in the U.S. and other countries and regions.

## Fonts

SoundCraft bundles no font files; the transit app bundles IBM Plex Sans and IBM Plex Mono (rows under Files). SoundCraft uses the default fonts shipped inside the `egui` crate
(Ubuntu-Light: Ubuntu Font Licence 1.0; Hack: MIT; Noto Emoji: OFL-1.1; emoji-icon-font: OFL-1.1/MIT)
and, at runtime, the operating system's own UI fonts when available (never redistributed).

## Files

| Path | Author | Source | License |
|---|---|---|---|
| `assets/presets/` | @derekmwright | original parameter sets for the built-in plug-ins (JSON, one file per preset) | MIT OR Apache-2.0 |
| `assets/app-icon/transit.svg` | @derekmwright | original (the wordmark's first t on a rounded square; the app icon master) | MIT OR Apache-2.0 |
| `assets/app-icon/transit-1024.png` | @derekmwright | original, export of `transit.svg` | MIT OR Apache-2.0 |
| `assets/app-icon/transit-macos-512.png` | @derekmwright | original, derived from `transit-1024.png` (Apple-grid margin) | MIT OR Apache-2.0 |
| `assets/app-icon/transit.icns` | @derekmwright | original, derived from `transit-1024.png` | MIT OR Apache-2.0 |
| `assets/app-icon/transit.ico` | @derekmwright | original, export of `transit.svg` | MIT OR Apache-2.0 |
| `assets/app-icon/transit.icon/` | @derekmwright | original, generated from `transit.svg` by `packaging/macos/app-icon.py` (macOS 26 icon source) | MIT OR Apache-2.0 |
| `assets/app-icon/hicolor/` | @derekmwright | original, exports of `transit.svg` (16 to 512 px PNGs and the scalable SVG) | MIT OR Apache-2.0 |
| `assets/brand/transit-icon-dark.svg`, `assets/brand/transit-icon-dark-1024.png` | @derekmwright | original (pale t on charcoal; dark-surface icon variant) | MIT OR Apache-2.0 |
| `packaging/macos/dmg/` (all files) | @XusBadia | original (macOS DMG window background and layout, from the app icon; see `packaging/macos/dmg/README.md`) | MIT OR Apache-2.0 |
| `docs/images/transit-arrange.png` | @derekmwright | screenshot of transit (arrange) | MIT OR Apache-2.0 |
| `docs/images/transit-mixer.png` | @derekmwright | screenshot of transit (mixer) | MIT OR Apache-2.0 |
| `docs/images/transit-pianoroll.png` | @derekmwright | screenshot of transit (pianoroll) | MIT OR Apache-2.0 |
| `docs/images/transit-midi.png` | @derekmwright | screenshot of transit (midi) | MIT OR Apache-2.0 |
| `docs/images/transit-audio-devices.png` | @derekmwright | screenshot of transit (audio devices) | MIT OR Apache-2.0 |
| `docs/images/transit-arrange-detail.png` | @derekmwright | screenshot of transit (arrange, detail) | MIT OR Apache-2.0 |
| `docs/images/transit-sampler.png` | @derekmwright | screenshot of transit (Sampler and Compressor) | MIT OR Apache-2.0 |
| `docs/images/transit-sampler-slices.png` | @derekmwright | screenshot of transit (Sampler Slices view) | MIT OR Apache-2.0 |
| `assets/brand/transit-wordmark-white.svg` | @derekmwright | transit wordmark | MIT OR Apache-2.0 |
| `assets/brand/transit-wordmark-graphite.svg` | @derekmwright | transit wordmark | MIT OR Apache-2.0 |
| `assets/brand/transit-wordmark-white-2172.png` | @derekmwright | transit wordmark | MIT OR Apache-2.0 |
| `assets/brand/transit-wordmark-graphite-2172.png` | @derekmwright | transit wordmark | MIT OR Apache-2.0 |
| `assets/brand/social-preview-1280x640.png` | @derekmwright | GitHub social preview (wordmark on charcoal with tagline; derived from the wordmark PNG) | MIT OR Apache-2.0 |
| `assets/brand/transit-social-1024.png` | @derekmwright | square profile image for social accounts (graphite t on the app icon's blue; derived from the app icon) | MIT OR Apache-2.0 |
| `site/static/assets/transit-youtube-banner-2560x1440.png` | @derekmwright | video channel banner (the arrange screenshot faded into charcoal, with the white wordmark and tagline; derived from the screenshot and the wordmark PNG; tagline set in IBM Plex Sans) | MIT OR Apache-2.0 |
| `docs/images/transit-wordmark-dark.png` | @derekmwright | transit wordmark | MIT OR Apache-2.0 |
| `site/static/assets/transit-arrange.png` | @derekmwright | screenshot of transit (arrange) | MIT OR Apache-2.0 |
| `site/static/assets/transit-mixer.png` | @derekmwright | screenshot of transit (mixer) | MIT OR Apache-2.0 |
| `site/static/assets/transit-pianoroll.png` | @derekmwright | screenshot of transit (pianoroll) | MIT OR Apache-2.0 |
| `site/static/assets/transit-midi.png` | @derekmwright | screenshot of transit (midi) | MIT OR Apache-2.0 |
| `site/static/assets/transit-audio-devices.png` | @derekmwright | screenshot of transit (audio devices) | MIT OR Apache-2.0 |
| `site/static/assets/transit-arrange-detail.png` | @derekmwright | screenshot of transit (arrange, detail) | MIT OR Apache-2.0 |
| `site/static/assets/transit-sampler.png` | @derekmwright | screenshot of transit (Sampler and Compressor) | MIT OR Apache-2.0 |
| `site/static/assets/transit-sampler-slices.png` | @derekmwright | screenshot of transit (Sampler Slices view) | MIT OR Apache-2.0 |
| `site/static/assets/transit-story-lowlat-off.png` | @derekmwright | screenshot of transit (mixer, Low Latency off) | MIT OR Apache-2.0 |
| `site/static/assets/transit-story-lowlat-on.png` | @derekmwright | screenshot of transit (mixer, Low Latency on) | MIT OR Apache-2.0 |
| `site/static/assets/transit-story-count-in.png` | @derekmwright | screenshot of transit (metronome menu with count-in) | MIT OR Apache-2.0 |
| `site/static/assets/transit-story-hardware-inserts.png` | @derekmwright | screenshot of transit (Audio Devices, Hardware inserts page) | MIT OR Apache-2.0 |
| `site/static/assets/transit-story-mixer.png` | @derekmwright | screenshot of transit (mixer with an External Instrument track) | MIT OR Apache-2.0 |
| `site/static/assets/transit-story-macro-oscillator.png` | @derekmwright | screenshot of transit (Macro Oscillator editor) | MIT OR Apache-2.0 |
| `site/static/assets/transit-story-compressor.png` | @derekmwright | screenshot of transit (Compressor/Limiter editor) | MIT OR Apache-2.0 |
| `site/static/assets/transit-icon-dark-1024.png` | @derekmwright | original (pale t on charcoal; dark-surface icon variant) | MIT OR Apache-2.0 |
| `site/static/assets/transit-wordmark-white.svg` | @derekmwright | transit wordmark | MIT OR Apache-2.0 |
| `site/static/assets/transit-wordmark-graphite.svg` | @derekmwright | transit wordmark | MIT OR Apache-2.0 |
| `site/static/assets/transit-wordmark-white-2172.png` | @derekmwright | transit wordmark | MIT OR Apache-2.0 |
| `apps/transit/assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf` | IBM Corp. | IBM Plex Sans 1.1.0 release, https://github.com/IBM/plex | SIL OFL 1.1 (`apps/transit/assets/fonts/ibm-plex-sans/OFL.txt`); unmodified; Reserved Font Name "Plex" |
| `apps/transit/assets/fonts/ibm-plex-sans/IBMPlexSans-Medium.ttf` | IBM Corp. | IBM Plex Sans 1.1.0 release, https://github.com/IBM/plex | SIL OFL 1.1 (`apps/transit/assets/fonts/ibm-plex-sans/OFL.txt`); unmodified; Reserved Font Name "Plex" |
| `apps/transit/assets/fonts/ibm-plex-sans/IBMPlexSans-SemiBold.ttf` | IBM Corp. | IBM Plex Sans 1.1.0 release, https://github.com/IBM/plex | SIL OFL 1.1 (`apps/transit/assets/fonts/ibm-plex-sans/OFL.txt`); unmodified; Reserved Font Name "Plex" |
| `apps/transit/assets/fonts/ibm-plex-sans/OFL.txt` | IBM Corp. | license text | SIL OFL 1.1 |
| `apps/transit/assets/fonts/ibm-plex-mono/IBMPlexMono-Regular.ttf` | IBM Corp. | IBM Plex Mono 2.5.0 release (font version 2.005), https://github.com/IBM/plex | SIL OFL 1.1 (`apps/transit/assets/fonts/ibm-plex-mono/OFL.txt`); unmodified; Reserved Font Name "Plex" |
| `apps/transit/assets/fonts/ibm-plex-mono/IBMPlexMono-Medium.ttf` | IBM Corp. | IBM Plex Mono 2.5.0 release (font version 2.005), https://github.com/IBM/plex | SIL OFL 1.1 (`apps/transit/assets/fonts/ibm-plex-mono/OFL.txt`); unmodified; Reserved Font Name "Plex" |
| `apps/transit/assets/fonts/ibm-plex-mono/OFL.txt` | IBM Corp. | license text | SIL OFL 1.1 |
| `crates/ui-studio/assets/icons/` (all `.svg` files) | Lucide Contributors | lucide-static 1.50.0, https://github.com/lucide-icons/lucide | ISC (`crates/ui-studio/assets/icons/LICENSE.txt`); unmodified (tinted and, for transport glyphs and the favorite star, filled at load time) |
| `crates/ui-studio/assets/icons/LICENSE.txt` | Lucide Contributors | license text | ISC |
| `crates/engine/tests/fixtures/clipgroup_pre_0_7 Audio/k_1.wav` | transit contributors | generated by transit's own tests (`crates/engine/tests/older_sessions/inherited_file_tags.rs`): a short synthetic signal written by the test code as the pre-0.7 clip group fixture; no third-party material | MIT OR Apache-2.0 |
