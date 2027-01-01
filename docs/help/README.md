# Help catalog

The text behind the Info panel (Shift+? in the app, Ableton's Info View and Logic's Quick Help).
One entry per control or figure: an `id`, a `name`, one to three plain sentences (`text`), an
optional `key` (spelled as the shortcut table spells it) and an optional `link` (a path under
`docs/`, with an anchor). A file sets `area` and a default `link` for its entries; a file with
`page = "troubleshooting.md"` also fills a generated section of that page (see below).

| File | Covers |
|---|---|
| [`bounce.toml`](bounce.toml) | The Export Audio dialog's format and Opus bitrate rows. |
| [`track-menu.toml`](track-menu.toml) | Duplicate Track, Copy Track, Paste Track, Make Active and Make Inactive in the track menus. |
| [`track.toml`](track.toml) | A track's recording timing (the input-monitor control's context menu). |
| [`transport.toml`](transport.toml) | The transport bar: buttons, readouts, tempo, meter, meters. |
| [`options.toml`](options.toml) | The per-machine Low Latency option. |
| [`device.toml`](device.toml) | Adopted Low Latency bypass on insert chips and device cards. |
| [`diagnostics.toml`](diagnostics.toml) | Shared/Main path latency. |
| [`arrange-header.toml`](arrange-header.toml) | The track header in the arrangement. |
| [`clip-editor.toml`](clip-editor.toml) | The audio clip editor: header, rulers, waveform, lanes. |
| [`mixer-strip.toml`](mixer-strip.toml) | A mixer channel strip. |
| [`device-chain.toml`](device-chain.toml) | The device chain: instrument, effects, sidechain keys. |
| [`filter.toml`](filter.toml) | The Filter insert's panel. |
| [`compressor.toml`](compressor.toml) | The Compressor insert's history well. |
| [`texture.toml`](texture.toml) | The Texture insert's panel. |
| [`time-stretcher.toml`](time-stretcher.toml) | The Time Stretcher insert's panel. |
| [`cross-modulator.toml`](cross-modulator.toml) | The Cross Modulator insert's panel. |
| [`tuner.toml`](tuner.toml) | The Tuner insert's panel. |
| [`random-sequencer.toml`](random-sequencer.toml) | The Random Sequencer MIDI effect's controls. |
| [`macro-osc.toml`](macro-osc.toml) | The Macro Oscillator's panel. |
| [`resonator.toml`](resonator.toml) | The Resonator's panel. |
| [`texture-synth.toml`](texture-synth.toml) | The Texture Synth's panel. |
| [`modal-voice.toml`](modal-voice.toml) | The Modal Voice's panel. |
| [`sampler.toml`](sampler.toml) | The Sampler's panel: Output. |
| [`sampler-kits.toml`](sampler-kits.toml) | The Sampler's kit presets in its title bar. |
| [`telemetry.toml`](telemetry.toml) | The load readout and every figure of Callback Telemetry. |
| [`audio-devices.toml`](audio-devices.toml) | The Audio Devices status card and its buttons. |
| [`window.toml`](window.toml) | The Window menu's Collapse All Editors and Expand All Editors. |
| [`midi-monitor.toml`](midi-monitor.toml) | The MIDI Monitor window. |
| [`midi-mappings.toml`](midi-mappings.toml) | The MIDI Mappings window. |

## Adding a control

1. Add the entry to the area's file: what it does, or for a figure what it counts, what a healthy
   value is and what to do when it is not. American English, plain words, no more than three sentences.
2. Add its id to `crates/ui-studio/src/help/ids.rs` (`Variant => "area.name",`).
3. Register the widget: `crate::help::hover(ui, &response, Id::Variant)`.
4. Run `cargo xtask help --write`, then `cargo xtask help`.

`cargo xtask help` fails for an id without an entry, an entry without an id, an id no widget uses,
and a generated section that differs from the catalog. The sections `<!-- help:telemetry -->` and
`<!-- help:audio-devices -->` of [`../troubleshooting.md`](../troubleshooting.md) are written from
these files; edit the entry, not the page.
