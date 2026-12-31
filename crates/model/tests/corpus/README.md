# Session compatibility corpus

Sessions saved by released builds. `tests/corpus.rs` loads every `*.transit` here with the
current code, checks that nothing in it needs a note, that a save then load is lossless, and that
no JSON key the old file had is missing after a save. A change to a serialized type that breaks
one of these files is a break of users' sessions: keep the test green, or follow rule 3 of
`docs/contributing/knowledge/session-format.md`.

## Files

Two per release, named `v<version>-<name>.transit`:

- `v<version>-demo.transit`: the demo session (`transit --demo`), saved.
- `v<version>-features.transit`: a small session that uses groups, an FX channel with a send, a
  looped MIDI clip, an audio clip with fades, an automation lane with two breakpoints, a MIDI
  mapping and an External Instrument track. When a release adds a serialized feature, extend the
  builder in `crates/engine/tests/corpus_generate.rs` to use it before generating that release's file.

v0.4.1 adds an optional `Session.unplaced_takes` (#192, recordings too long to decode). The v0.4.1 features session does not carry one: an entry is a load note, and the corpus test wants zero notes.

v0.5.0 adds optional fields (`Source::disk` for disk-backed takes, the Macro Oscillator's parameters and voice settings by id) that default on load. The v0.5.0 sessions do not carry a disk-backed source or a Macro Oscillator track: the generator builds neither without a file on disk or a hosted instrument, and the corpus test wants zero notes.

v0.6.0 adds its two files plus the rack, MIDI effect and take-stack fixtures. The v0.6.0 features session carries a rack with a macro, a MIDI effect slot (Transpose and the Random Sequencer) ahead of the instrument, a Resonator and a Modal Voice track, a Filter, a Time Stretcher and a Tuner insert, and a Touch return ramp of 350 ms. System Audio is off (nothing saved). It carries no Texture insert or take lanes: the Texture's frozen recording is a WAV beside the session, and the take stacks are in `v0.6.0-takes.transit`.

v0.6.1 and v0.6.2 serialized nothing new and have no files. v0.7.0 adds its two files. The v0.7.0 features session also carries a Sampler kit (ADR 0041) on a track of its own: two managed sources (one at its native 44.1 kHz), pads with names, a stored note, mute, solo and a choke group, a pad start note of 40, keyed zones with every playback field, forward and ping-pong loops with a crossfade, edge fades, a round-robin group and a velocity-layered group with a seed, zones bound to a slice of each marker set, the slice loop with both marker sets (each past a removed id) and every detector and grid field, and slot controls; a user page on the Sampler (ADR 0047); a Custom and a Fit track height; and Grid Over Clips on, so it lists the `device_pages`, `sampler_patch` and `sampler_slicing_modes` needs. Transport mappings and Live outputs are per machine and never in a session. Kit presets (`.tkit`) are separate files with their own schema, tested in the model's own tests, and are not in the corpus. Only `write_corpus_files` runs for a release: the other ignored generators in `corpus_generate.rs` write the rack and take fixtures, which stay as v0.6.0 wrote them.

v0.7.1 is a patch with no new serialized feature (the `pre_count` need exists in the model but nothing in 0.7.1 writes a session that needs it), so its two files are the demo session and the same features session as v0.7.0, saved by the 0.7.1 code.

v0.7.2 is a patch with no new serialized feature (what it adds to a recording's journal is not part of the session document), so its two files are the demo session and the same features session as v0.7.0, saved by the 0.7.2 code.

v0.7.3 adds its two files. The v0.7.3 features session also carries a MIDI clip that starts before bar 1 (a pre-count zone, the `pre_count` need) holding a note stored before its start, which its left edge hides (the `midi_hidden_notes` need, ADR 0052). It carries no unplaced take: an entry is a load note, and the corpus test wants zero notes.

v0.7.4 adds its two files. In them every built-in instrument stores its whole parameter table at the build's defaults (#753), as a track added in the app does: the Sampler's Output and each synth's Level are saved at -12 dB, where a v0.7.3 file stores none.

v0.7.5 adds its two files. The session format has no new content in this release: the measured hardware insert and External Instrument figures that gained a device rate (#709) are stored per machine with the path table, not in a session, so the features session is unchanged.

v0.7.6 adds its two files. The v0.7.6 features session also carries an audio clip played at half speed whose start was trimmed, so it keeps a nonzero anchor (#554, the `clip_anchor` need), and an instrument track that takes MIDI from the Synth track with Listen off (ADR 0065, the `midi_routes` need). It carries no hosted MIDI effect (ADR 0064, the `hosted_midi_effects` need): no menu makes one in this release, and `tests/hosted_midi_effects.rs` checks that no corpus session holds one.

v0.8.0 adds its two files. The v0.8.0 features session also carries an audio clip that starts before bar 1 (ADR 0052 decision 18.9, the `audio_pre_count` need) and a session identity (a fixed value, where the app draws one at random). It carries no recording timing setting (the `placement` need; `tests/placement_setting.rs` pins every corpus session on the default timing), no route from a plug-in output (the `plugin_outputs` need), no placed-pass list and no take with a pass identity (an unplaced take is a load note, which the corpus test does not allow).

v0.8.1 adds its two files. The session format has no new content that a plain session can hold: what the release adds to the document is on a kept recording's entry (what was captured, and the kept audio, #846), and such an entry is a load note, which the corpus test does not allow; the progress of a recording made while following a clock (#940) is written beside the take's files, not in the session. The features session is unchanged, so the two files differ from v0.8.0's only in their name.

One file is hand-written, not saved by a build: `v0.3.2-video.transit` has an audio track, a Video
track, a video clip and a `videos` entry. It pins the sanitize rule of ADR 0031 (it opens with the video
dropped and one note) and is loaded by its own test, so the lossless round trip skips it (`SANITIZED`
in `tests/corpus.rs`).

One more is saved ahead of its release: `v0.6.0-rack.transit` (#197, ADR 0034; its two members carry the Macro Oscillator, the default instrument since #234) holds one rack
(a routing folder with two instrument members, key and velocity zones with fades, a MIDI clip on
the rack, a mapped and automated macro and a learned one). It is written by `write_rack_fixture` in
`corpus_generate.rs` from the racks branch, named for the release that ships racks, and goes
through the same lossless round trip as the release files; its own test checks the rack loads.
Another is saved ahead of its release: `v0.6.0-midi-effects.transit` (#201, ADR 0036) holds an
instrument track playing a MIDI clip through two MIDI effects, Transpose with an automated
parameter and a bypassed Velocity. It is written by `write_midi_effect_fixture` in
`crates/engine/tests/devices_in_session/midi_effects.rs`, named for the release that ships the slot, and goes through
the same lossless round trip as the release files; its own test checks the chain loads.

Another is saved ahead of its release: `v0.6.0-takes.transit` (#25, ADR 0039) holds an audio
track and a MIDI track, each with a take stack of three numbered takes (`Clip::take`) on three
playlists; the audio track plays a shorter take inside a longer one. It is written by
`write_takes_fixture` in `corpus_generate.rs`, named for the release that ships take lanes, and
goes through the same lossless round trip; its own test checks the stacks and what plays.

The hand-assembled `v0.5.1-pre-take-lanes.transit` (#249) preserves the pre-#25 shape: three
unnumbered audio laps (the last partial), a later clip on the original playlist, and three MIDI
laps with different pitches. Each track has only its last lap active on playlist 3. The model
round trip preserves that shape; engine open migrates it in one undoable step. It is derived
from the take-lane fixture, with no embedded media or retired instruments.

Files hold the session JSON only, no `Audio Files/`. Nothing here reads audio.

## Producing a release's files

The files are what the release's code writes. Generate them from the release commit, without the
release binary:

```
cargo test -p transit-engine --test corpus_generate -- --ignored --nocapture write_corpus_files
```

That builds the demo session with the app's own builder (`transit_engine::demo`), builds the
features session with the model's constructors, and saves each through `save_session`, the call
File > Save As makes, so the version, ids and field layout are the build's own. The version in the
name is the workspace version. Alternatively save the same sessions from the release build
through the control channel (`transit --demo --control <port>`, then `file.save_as`) and copy
the `.transit` files here.

## The rule

Every release adds its two files before the tag (`docs/releasing.md`). Existing files are never
regenerated or edited: they are the record of what that release wrote.

## Sessions saved with the retired Subtractive Synth

Every released file above (v0.3.2 to v0.4.1) names `subtractive_synth` in an instrument slot, which v0.6.0 removed (#234, ADR 0033). They stay as they are, because they are what those builds wrote. Loading one substitutes a default Macro Oscillator and reports it: `a_release_session_with_the_old_synth_opens_with_a_macro_oscillator_and_one_report` checks that, and the lossless round-trip and key-drop tests read these files with the old id swapped for `macro_oscillator` in the text, so every other key still has to survive a save. A release's generated files from v0.6.0 on carry the Macro Oscillator.

The v0.3.2 to v0.5.0 demo sessions carry a Chorus on the Pad track and a Maximizer on the master, two of the twelve inherited effects retired in v0.6.0 (#264, ADR 0040), and they carry the Subtractive Synth (#234). Loading them removes those slots and says so, so the lossless round trip and the key-drop test read them with the retired ids swapped in the text (`without_retired_effects` in `tests/corpus.rs`), and the load rule has its own tests there.
