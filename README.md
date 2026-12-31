<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/transit-wordmark-white.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/transit-wordmark-graphite.svg">
    <img alt="transit" src="assets/brand/transit-wordmark-graphite.svg" width="360">
  </picture>
</p>

<p align="center"><strong>A free, open-source digital audio workstation (DAW) in Rust for Windows, macOS and Linux: record, edit and mix audio and MIDI, host VST3 and CLAP plug-ins, play the built-in sampler and synths. Native ASIO and JACK, measured low latency.</strong></p>

<p align="center">
  <a href="https://github.com/transit-audio/transit/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/transit-audio/transit/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://transit-audio.com/"><img alt="Website" src="https://img.shields.io/badge/Website-transit--audio.com-1f6feb"></a>
  <a href="https://discord.gg/7PPUBZqA66"><img alt="Discord" src="https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white"></a>
  <a href="https://x.com/transit_audio"><img alt="X" src="https://img.shields.io/badge/X-follow-000000?logo=x&logoColor=white"></a>
  <a href="https://github.com/transit-audio/transit/releases"><img alt="Latest release" src="https://img.shields.io/github/v/release/transit-audio/transit?include_prereleases"></a>
  <a href="#license"><img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/github/license/transit-audio/transit"></a>
  <a href="https://github.com/transit-audio/transit/releases"><img alt="Downloads" src="https://img.shields.io/github/downloads/transit-audio/transit/total"></a>
</p>

A desktop DAW in pure Rust with Ableton/Logic-style ergonomics and its own audio engine, device
layer and egui UI.

> [!NOTE]
> transit is [alpha](docs/roadmap.md#beta) software under active development; the current release is [v0.8.1](https://github.com/transit-audio/transit/releases/tag/v0.8.1) (see [Downloads](#downloads)). transit checks once a day for a newer release with one anonymous request to GitHub and tells you; turn it off in the Help menu or with `TRANSIT_NO_UPDATE_CHECK=1` ([details](docs/building.md#the-update-check)). The current priority is core engine
> correctness, stability and performance, measured on real hardware, ahead of new features.
> Expect rough edges in the UI and some missing features; the audio engine, recording alignment
> and device handling get fixed first, following [the engineering principles](docs/principles.md).
> Releases are frequent, and each lists its
> [known issues](docs/known-issues/README.md). Measurements and bug reports are the most valuable
> help right now: see [How to help](#how-to-help).

## Why transit

- A native ASIO backend that builds without the Steinberg SDK, with transit's own driver hosting, threading and timing.
- Latency you can measure in the app, not just read off a box.
- Plug-in loading that cannot freeze the window.
- Ableton and Logic ergonomics on a measured engine.

## How we decide

transit changes a default only after a measurement on the reference hardware. The multicore render became the default on two records: the [gate 6 run on a Focusrite Scarlett](docs/benchmarks/2026-10-28-scarlett-render-workers-gate-6.md) and the eight-hour endurance run recorded on [issue #130](https://github.com/transit-audio/transit/issues/130), both listed in the [benchmark index](docs/benchmarks/README.md).

- Every defect that gets past a gate becomes an [escape record](docs/escapes) (47 so far) naming the gate that now catches it.
- Every design change is an [ADR](docs/adr) that cites its evidence, for example [ADR 0029](docs/adr/0029-strip-job-slots.md).
- Every merge gets a [refutation review](docs/contributing/evidence/refutation-review.md) that tries to break it.
- Design rounds come before code: the [judging-first record](docs/contributing/evidence/judging-first.md) counts what they bought.
- What we know is broken is public: the [known issues](docs/known-issues/README.md).

Send us a measurement with the [measurement issue template](https://github.com/transit-audio/transit/issues/new?template=measurement.md), and it can decide something too.

## Downloads

The current release is [v0.8.1](https://github.com/transit-audio/transit/releases/tag/v0.8.1). The files are `transit-v0.8.1-windows-x86_64.msi` and `.zip`, `transit-v0.8.1-macos-arm64.dmg` and `.tar.gz`, `transit-v0.8.1-linux-x86_64.tar.gz`, and `transit-0.8.1-linux-x86_64.AppImage`, `.deb` and `.rpm`.

- **Windows (x86_64):** one download, the `.zip` (portable) or the `.msi` (installer with the standard install dialogs and license; it registers `.transit` and `.transitz`). It has native WASAPI and native ASIO.
- **macOS (Apple silicon):** the `.dmg`; open it and drag `transit.app` to Applications.
- **Linux (x86_64):** the tarball; unpack it and run `transit`. Each release also carries an `.AppImage`, a `.deb` and an `.rpm` (see [Linux](#linux)).

The Windows builds are signed. A new publisher has little reputation with SmartScreen yet: if it still warns, click "More info", then "Run anyway". The macOS build is signed with a Developer ID and notarized by Apple since v0.7.3 (a tester confirmed it opens on Apple silicon with only the standard first-launch prompt, #674). If it is still blocked, run `xattr -dr com.apple.quarantine /Applications/transit.app` or right-click it and choose Open.

v0.7.0 is the Sampler release: one kit with three views (Pads, Slices and Instrument) and kit presets, shown here beside the Compressor in the new device design.

![The Sampler on its Pads view with a kit loaded, beside the Compressor](docs/images/transit-sampler.png)

![Arrangement view](docs/images/transit-arrange.png)

![Arrangement detail: a chopped clip with fades and gaps, an automation curve and stacked takes](docs/images/transit-arrange-detail.png)

![The Sampler's Slices view: a drum loop cut at its transients](docs/images/transit-sampler-slices.png)

![Mixer](docs/images/transit-mixer.png)

![Piano roll (a looped clip with ghost repeats)](docs/images/transit-pianoroll.png)

![MIDI Mappings](docs/images/transit-midi.png)

![Audio Devices](docs/images/transit-audio-devices.png)

## Linux

Each release has an `.AppImage` (any recent distribution: `chmod +x` it and run it), a `.deb` (Debian, Ubuntu, Mint) and an `.rpm` (Fedora, openSUSE), next to the tarball. They are unsigned.

To build, install `libasound2-dev pkg-config`; `--features native-jack` needs nothing more ([docs/building.md](docs/building.md#native-jack-backend-linux)).

**PipeWire.** Through ALSA the buffer size is not the latency: transit's buffer is split into periods (4), PipeWire runs transit at the period, and the graph runs at the server's quantum. Quantum and buffer size are the same thing only under JACK. Audio Devices shows the three ("Buffer 128 · period 64: period set by the server (PipeWire quantum 2048, forced ...)") and offers only the buffers whose periods the server allows. You hear about the buffer plus the quantum. To change the quantum, set it, for example `pw-metadata -n settings 0 clock.force-quantum 128` (`0` puts it back), then Reconnect, or use the JACK system.

**Native JACK/PipeWire backend.** It talks to JACK, or to PipeWire through its JACK library, so the server's quantum is the only figure. The Linux release builds carry it; Auto prefers it when a JACK or PipeWire server is running. When PipeWire is running, transit tries PipeWire's own JACK library before the loader's `libjack` (which is JACK 2's when `jackd2` is installed), so `pw-jack` should no longer be needed (a tester confirmation is pending); Audio Devices names the library it uses, and suggests `pw-jack` only when no PipeWire library was found. It is new and untested on most hardware, so testers are wanted ([#55](https://github.com/transit-audio/transit/issues/55)).

**Monitor this input.** An input that may carry the computer's own playback is recorded and metered, but monitored only after you tick **Monitor this input** in Audio > Audio Devices, each time the input opens: every ALSA input other than a sound card chosen by its own name (System default, `default`, `pipewire`, `pulse` and the like), and a virtual device on Native JACK. Turn your speakers down first. A sound card chosen by its own name is monitored without the tick ([user guide](docs/user-guide.md#hearing-an-input-that-may-carry-playback)).

Run `transit --report` and attach the file it writes: it lists your distribution, kernel, PipeWire or JACK versions, the devices transit sees and the end of the log (your user name is hidden, and it opens no audio device). Using a Linux interface? Tell us which, with distribution, kernel, server and buffer size, in [#49](https://github.com/transit-audio/transit/issues/49).

## How to help

Start at the website for downloads and a plain overview: https://transit-audio.com/. Join the Discord for announcements, testing reports and questions: [Discord invite](https://discord.gg/7PPUBZqA66). Development updates are posted on X: [@transit_audio](https://x.com/transit_audio)

transit is measured on real hardware, and the bench has only two Windows interfaces on it. Loopback
measurements from other machines are the most useful contribution right now.

### What we are looking for

- macOS with any Core Audio interface. We have no Mac; aggregate devices especially.
- Linux with ALSA, JACK or PipeWire.
- Windows with an interface other than the Focusrite Scarlett 2i2 or TASCAM Model 12 (RME, MOTU, Universal Audio, Behringer, Audient, PreSonus, SSL, onboard Realtek), on both its ASIO and its WASAPI path.
- Multichannel interfaces in general.

### What to run

`audio-bench` plays clicks out of one output and finds them again on one input. Cable one output
of your interface into one input of the same interface, turn the monitors down, set the input gain
to about the middle and the input to Line/Inst, and close other audio apps. From the next release
the bench ships in every release zip; until then build it with `cargo xtask audio-bench` (see
[docs/benchmarks](docs/benchmarks/README.md)). List your devices first (`--list-devices --system WASAPI`
or `--system ASIO`), then run, with your own names and channels:

```
audio-bench --backend cpal --system WASAPI --device "<output>" --in-device "<input>" --loopback --out-ch 1 --in-ch 1 --seconds 10 --out results.md
audio-bench --backend wasapi --loopback --out-device "<output>" --in-device "<input>" --out-ch 1 --in-ch 1 --seconds 10 --out results.md
audio-bench --backend asio --device "<ASIO driver>" --loopback --out-ch 1 --in-ch 1 --seconds 10 --out results.md
```

The first is shared WASAPI through cpal; on macOS and Linux use the platform's default system the
same way. The second is transit's native WASAPI backend and the third is ASIO, both Windows only.

### What to send

- The table row the bench prints, and the `render backend:` and `capture backend:` lines under it.
- The interface, driver version, OS build and CPU, and whether all the clicks were detected.

File it with the [measurement issue template](https://github.com/transit-audio/transit/issues/new?template=measurement.md)
or wherever you find us. <!-- TODO(owner): add the Discord invite here; the repo names none yet. -->

### Help wanted by platform

Most development happens on Windows. If you run Linux or macOS, the issues below need someone with your machine:

- Linux: [help wanted, platform:linux](https://github.com/transit-audio/transit/issues?q=is%3Aissue+is%3Aopen+label%3A%22help+wanted%22+label%3Aplatform%3Alinux)
- macOS: [help wanted, platform:macos](https://github.com/transit-audio/transit/issues?q=is%3Aissue+is%3Aopen+label%3A%22help+wanted%22+label%3Aplatform%3Amacos)
- Everything marked help wanted: [all help wanted issues](https://github.com/transit-audio/transit/issues?q=is%3Aissue+is%3Aopen+label%3A%22help+wanted%22)

Found a problem? [Troubleshooting](docs/troubleshooting.md) says where the log file is, how to turn on more detail (Help > Debug Logging, `--verbose`) and what to include in a report.

Issues labeled good first issue are scoped and documented enough to start with. Hardware reports (interface, driver, buffer, measured round trip) are welcome on any platform: open an issue with the numbers.

### Other ways to help

- Try the latest release and report what breaks, with the steps to make it happen.
- Read the [known issues](docs/known-issues/README.md) and pick one.
- Review an [ADR](docs/adr) draft when one is posted.
- Working with AI coding agents? Read [Working on transit with AI coding agents](docs/contributing/agents.md).

## Documentation

- [User guide](docs/user-guide.md)
- [Keyboard shortcuts reference](docs/shortcuts.md)
- [Troubleshooting](docs/troubleshooting.md)
- [Building and running transit](docs/building.md)

## Features

### Arrangement

- Adaptive grid down to 1/128, with Ctrl+1-4 for narrower, wider, triplet and snap on/off.
- Clips snap to the grid as you drag; Ctrl-drag or Alt-drag copies; Shift bypasses snap.
- Move and copy drags preview every selected clip at its destination, not only the one under the pointer.
- Drag a rectangle across empty lane space to select every clip it touches, as in Logic: Shift adds to the selection, Ctrl toggles, Escape cancels, and a click still sets the cursor.
- Loop strip on the ruler, in its own magenta hue (kept apart from the blue and amber of the device panels): drag to make a loop, drag its edges to resize it, double-click to toggle it. The loop follows tempo changes.
- Automation lanes under any track for volume, pan, mute, sends and every device parameter; Read, Touch, Latch and Write modes. A lane on a hosted plug-in's parameter reaches the plug-in whether or not you ever moved that parameter by hand, and volume and send levels from lanes, MIDI Learn and send drags follow the channel fader's own law (+6 dB at the top).
- Touch mode suspends a lane while you hold its control, and the lane takes over again over 0.2 s after you let go, as in Logic and Ableton.
- The automation mode (Off, Read, Touch, Latch, Write) shows on the track header, left of the A button, and a click changes it; a mode that writes shows filled red at every track height. The header column drags wider by its right edge.
- Automation writes what you heard: ride a fader in Write, Touch or Latch and the points land where the sound actually changed, even behind latency-heavy plug-ins (volume, trim and mute lanes; the other lanes are not yet latency-compensated, #872); when a plug-in's latency changes mid-pass, Write bridges the few uncertain milliseconds with a straight line. A whole pass is one undo step, even if you press Mute, Solo or Arm while you write.
- Tempo and meter changes along the timeline, edited by dragging or typing in the transport.
- Changing the tempo while the song plays keeps the bar and beat: the playhead, clips sounding across the edit, sustained notes and pedals continue on their own beat, and a device following transit's clock stays in step. A tempo change is refused while recording or during a real-time render, with a message saying why.
- Transport metronome button: right-click for click level and count-in bars. Count-in works at bar 1, and recording starts sample-exact at the end of it.
- Transport load readout (for example "30%  128 @ 48 kHz  ASIO") with an overload warning.
- The Play button dims and pulses while Play is pending or plug-ins are still loading; hover it for the reason.
- Piano roll with several clips open at once (select them, double-click one; up to 16), each in its color, edited together in one undo step; Focus Mode (N toggles it, hold N for a moment's focus) dims the other clips and edits only the foreground one.
- Editor tab (it was the Piano Roll tab): it follows your selection, MIDI or audio. Double-click an audio clip, or select it and press Ctrl+Alt+K, to see it in the audio editor: the clip's file on the song's timeline with the part that plays bright and the rest dimmed, bar and file-position rulers, one lane per channel (up to eight) and the file's own format in the header. This first step shows the clip; editing comes next. In a looped clip the editor stays on the cycle you are editing while its repeats play, and scrolling sideways by hand while the song plays stops it from following the playhead.
- Piano roll with a velocity lane, and step entry: play notes on your keyboard to enter them at the cursor. Keys you play live are accented on the piano roll's keyboard. It shares the adaptive grid (Ctrl+1-4), with step-cursor keys and a fixed-velocity setting. Tap Tie/Rest (the sustain pedal by default, or Tab/Enter) while holding keys to lengthen the notes, or with nothing held to enter a rest; a preference turns hold-to-lengthen off so lengths come only from taps.
- Quantize in the piano roll: a Quantize button opens grid, strength and swing controls plus a note-end option, with an outlined preview before you apply. Apply is one undo step, and Ctrl+U reuses the saved settings.
- Scale mode in the piano roll: pick a key and scale to highlight it, fold the view to the scale with F (Shift only adds to the selection), and edit by scale degree; a chord with an accidental keeps its shape when moved by a degree. Live input is never snapped. The key and scale list is Ableton's (major, minor, the modes, pentatonics, blues, harmonic and melodic minor and more) in a Root grid and a scrollable list.
- Controller lanes in the piano roll: edit CC lanes and sustain-pedal regions; a take that holds only the sustain pedal is kept. Each edit is one undo step.
- Pitch bend lane in the piano roll next to the other controller lanes. Select and Split Notes carries channel-wide controllers into the split-off clip and moves poly aftertouch with the notes, a MIDI file track that holds only controllers or program changes imports as a track, and a point drag in a lane locks to time or value by how the drag starts (a quick click never moves a point, and Escape cancels the drag).
- Note length in the piano roll: Alt-drag a note's edge to set a length shorter than the grid, Alt+Shift-drag a body to move it without snap (Alt-drag a body changes velocity), and a numeric Length field in the inspector. Shift snaps.
- Freeze, Unfreeze and Flatten a track (the snowflake on the track header); a frozen track plays its rendered audio, with its key sources running.
- Group tracks: Track > New Group Track or the "+ Group" quick-add; Ctrl+G folds the selected tracks into a group, Ctrl+Shift+G ungroups, and you can drag track headers into a folder. A group's R arms its eligible audio, MIDI and instrument members; I monitors its audio members and nested racks. Nested plain groups are included, but rack chains are not. A bar means some eligible members are on: clicking turns all on; when all are on, clicking turns all off. Record edit-group links still apply and can also arm tracks outside the folder. Edit Group… is the separate edit-group feature.
- Clip fades: the whole top corner of a clip is the fade zone, and fades are drawn as visible dimmed areas with their curve. Drag a fade to set its length, drag the curve to bend it, and drag a fade across the junction into an overlapping clip to crossfade. Fade In, Fade Out and Crossfade lengths and curves are in the clip inspector; Alt+[ and Alt+] fade to the cursor.
- Split to Mono Tracks: right-click a stereo or wider audio clip and each channel goes to a new mono track below it, with the clip's timing, fades and gain; the original is muted and the whole split is one undo step. A file dropped from the file manager lands on the track under the pointer, at the pointer's time, or on a new track below the tracks.
- Clip tools: Join or Consolidate (Ctrl+J), Crop (Ctrl+Shift+J), Trim Start and Trim End to the cursor (`[` and `]`), Nudge by grid with Alt+arrows (Alt+Shift for fine), and Rename and Color in the clip menu; right-clicking a clip shows clip actions only.
- Clip locks: right-click a clip and choose Lock Position or Lock Editing (Shift+F10 opens the same menu from the keyboard). A time-locked clip keeps its place, an edit-locked one its content and position; a move, paste, import or recording that would land on a locked clip is refused whole instead of cutting it, and a lock before the clip's name shows which lock it holds.
- Clip-internal loops: drag the loop handle at a clip header's upper right to repeat the clip in cycles (dividers show each cycle; Alt-drag makes independent copies, Ctrl/Cmd-drag overwrites the clips in the way). Edits inside the loop apply to every cycle.
- Track height from 24 to 440 points: drag a header's bottom edge (Alt resizes every track), Alt+wheel over one track, Alt+= and Alt+- for the presets, View > Track Height to reset. Heights are saved in the session; automation and take lanes follow their track.
- View > Grid Over Clips draws the grid above the clips as one structure carrying the tempo, meter and triplets, as Ableton draws it; off by default, as in Logic.
- Notes you play during the record count-in are kept where you played them, as in Logic, also when recording from bar 1 at the very start of a session: the clip then covers the whole count-in, before bar 1 (a pre-count zone whose bars count down 0, -1, ...), and Return to Zero and Play start there. Audio takes recorded from the zone are placed there too, and an audio clip's start drags back into it as far as its file reaches.
- Recording placement: a take recorded against plug-in latency lands where you heard it, with monitoring off, direct monitoring, an acoustic instrument or a hardware return, and the metronome and count-in click go through the same delay as the music so the click sounds on the beat it counts. Four limits are documented in the known issues: a latency change during a take is not announced, late notes while monitoring are not reported, Record pressed right after Play on an as-heard track loses the part before the start, and a hardware insert on the master strip has its return placed late.

### Mixer and routing

- Per-track device chains: drag a device to reorder the chain; Alt-drag copies it.
- Mixer strips in the design language: fixed sections, so faders line up across strips; one dB taper shared by the fader, its scale and a stereo meter with clip cells; insert slots with a power glyph for on and bypassed; faders top out at +6 dB. The docked mixer shows a short strip, with count buttons that open the inserts and sends.
- Sample-accurate volume automation: track and master faders, the trim lane and VCA faders follow their lanes sample by sample, and send levels, send mute and send pan follow theirs, so a mix sounds the same at every buffer size and a bounce matches playback. Mute and solo fade over 5 ms instead of clicking, and a fader, pan, send level or trim moved by hand glides to the new value over 20 ms.
- Group and VCA solo: soloing a group plays every track in it, nested groups included, and leaves the members' own Solo buttons as they were; soloing a VCA plays the tracks assigned to it, tracks that send MIDI to external hardware included. Muting a group or VCA, by its button or by automation, silences every track it controls, wherever that track is routed, tracks that play external hardware included, and it wins over Solo.
- The Master has a fader and no mute: its M is grayed out, and it has no Mute automation lane or MIDI Learn mute.
- Main bus monitoring: Mono, Dim (-20 dB) and Ref (a stored reference listening level, Alt+click to store) on the main bus strip, acting only on what you hear, never on an export or a bounce; a live integrated loudness readout (LUFS, BS.1770-4) under the main bus, reset with a click or a transport start.
- Low Latency mode (the transport bar or Options): bypasses the longest software inserts on armed and monitored tracks, their buses and the master, up to a limit you set in Audio Devices; saved per machine, never in the session or an export. An output path can be marked Live to hear a cue without waiting for slower outputs.
- Buses and sends, with a warning for routes that point nowhere and a refusal for routing loops.
- Sidechain any compressor or gate from any track or bus, pre- or post-fader, latency-aligned.
- Hosted plug-ins can take a sidechain key too.
- Multi-output instruments: a VST3 or CLAP instrument's extra outputs can feed other tracks. The Outputs button on the instrument's card lists them, and New Track from Output makes a track that takes that output. Export Stems and the DAWproject export give the source and each receiving track a stem of its own; Freeze, Flatten and the deactivating bounce choices are refused for a source whose outputs are taken.
- Plug-in delay compensation time-aligns audio: every track, bus, send and output, and the main mix. Fader volume, trim and mute automation, the metronome click, sidechain keys, notes into note-reading plug-ins, the heard playhead, MIDI clock send and offline bounces follow the compensated audio. Not yet aligned behind a latent plug-in: the song position handed to the plug-ins after it, so a tempo-synced effect there acts early (#866), and pan, send, plug-in parameter and master fader automation (#872).
- Mixer strips render on several cores with a bounded deadline, so one heavy plug-in no longer stretches the whole audio callback; sidechained sessions render on the workers too, through a dependency graph that starts a keyed strip once its key is ready (`TRANSIT_RENDER_POOL=0` turns the workers off).
- Opens every output on your interface; name your own paths and route tracks, buses and sends to any of them.
- Hardware inserts: send a track through outboard gear on your interface. Choose "Hardware Insert..." in the device chain's "+" menu, then pick a send path and a return path (a pair) on the insert. Audio Devices > I/O > Hardware inserts has a Measure button that plays a click train and records the round trip, which delay compensation then uses so the track stays aligned. Measure runs in the background with a progress count (n/8 clicks) and a Cancel button, so the UI stays responsive. Transport starts (Play, Record, Space) are refused while a measurement runs, and re-opening the audio device cancels it at once. The insert shows Ready, Unmeasured, No input, Missing send, Missing return or Disabled, with the reason. A route to a path an insert sends on is refused. Hardware inserts on the master track count in the shared latency.

### Instruments and effects

- Hosts CLAP and VST3 plug-ins, with their own editor windows, saved state, and reported latency. A preset picked in a plug-in's own editor does not show as modified, Audio > Scan Plug-ins rescans every file, a scan that finds files and loads none says why, and Help > Debug Logging adds a trace of the calls between transit and each plug-in.
- Audio Units (macOS) are not supported yet: a unit loads and processes audio, but its editor window cannot be opened, and sidechain inputs and extra buses are not connected ([#755](https://github.com/transit-audio/transit/issues/755)). Use the VST3 or CLAP build of a plug-in on the Mac.
- The plug-in window header has a preset dropdown (Save, Save As…, Load…, previous/next), Bypass and a menu (Reset, Copy/Paste state, Delete, Show in chain). User presets are `.vstpreset` files other hosts can read.
- Plug-in editors scale with the display: VST3 and CLAP editors receive the window's content scale, rescale when dragged between monitors with different scaling, and CLAP editors are sharp embedded and floating. On Windows, the plug-in window's menu has a Scale submenu (Auto, or 50% to 200%, remembered per plug-in on this machine), and an editor that cannot draw itself at the display's scale can be enlarged by Windows when you pick that explicitly; Automatic never stretches.
- The device card shows Loading while a heavy plug-in instantiates.
- Plug-ins load on a host thread, so a slow or stuck plug-in no longer freezes the UI: its slot reads "Loading…" while it instantiates and "Not responding" if it stops answering. A slow load shows how long it has taken, the phase it is in and how long it took last time; the status line reports loads and editor opens over 2 s. A live plug-in that refused to activate reads "Could not start" on its device card and mixer row, with a tip naming it, and while plug-ins wait behind a hung one the Play tooltip names the plug-in that is not responding.
- A plug-in that puts out invalid audio silences its own track until you press Stop or remove it. The status line names the plug-in, the mixer strip, the track header and the insert slot stay marked, and an export or a real-time render says when it happened.
- Plug-in browser with a background scan and your own search folders.
- Built-in instruments: Macro Oscillator (the default for a new instrument track), Resonator, Texture Synth, Modal Voice, Sampler. All built-ins open an editor window, and all start at -12 dB so a new track has mixing headroom.
- Sampler: one kit with three views ([ADR 0041](docs/adr/0041-sampler-one-instrument-three-views.md)). Pads: four banks of sixteen pads with names, choke groups, mute and solo, a per-kit Start note, and Load kit from a folder (it asks Replace, Fill free pads or Cancel when pads are loaded). Slices: a loop cut by cue points, transients, a grid or by hand; click to hear a slice and double-click to add a marker, a playhead at each sounding note, Slices to pads and Create clip, per-slice loops. Instrument: key and velocity zones, velocity layers, sequential or seeded random round robin, edge fades, loops with a crossfade. One Output level (-12 dB by default) sits after the pads and zones, which keep their own levels as trims. A file dropped on a pad becomes its sample, never an arrangement clip; samples keep their native rate; a new Sampler opens as an empty kit.
- Sampler kit presets: the title bar saves and recalls a whole kit as a `.tkit` file, with samples referenced by path; a sample that is missing loads as missing and the rest plays. Track presets and Save As Template carry a Sampler kit's samples by file, so a track or session started from them plays its kit.
- Resonator: a physical-modeling resonator ported from Émilie Gillet's firmware (MIT) and checked bit for bit against it: six models (modal, sympathetic strings, inharmonic string, FM voice, chord strings, string and reverb) played from MIDI, each note striking the next of up to four ringing voices, at the module's own 48 kHz (converted at the edge at other session rates, latency compensated), with the Macro Oscillator's shaper and matrix; presets Struck Bell, Sympathetic Harp, Steel Pluck, FM Mallet, Strummed Chords and Ambient Pluck.
- Texture Synth: the synth of Émilie Gillet's texture synthesizer firmware (MIT), checked bit for bit against it, played from MIDI as the Texture insert's instrument form: a wavetable oscillator and clouds of wavetable grains pitched by the notes, the notes holding the module's seed gate (a steady or random stream of grains while a key is held, or one grain per note), freeze that holds the cloud and saves it with the session, four quality resolutions, at the module's 48 kHz (converted at the edge, latency compensated), with the Macro Oscillator's shaper and matrix; presets Grain Pad, Grain Pulse, Frozen Cloud and Tape Keys.
- Modal Voice: a gated exciter-and-resonator voice ported from Émilie Gillet's modal synthesizer firmware (MIT) and checked bit for bit against it: a bow, a blow and a strike (samples, mallet, plectrum or particles) under an envelope, into a modal bank, a string or five chord strings (or the module's hidden FM voice), with its space reverb; played mono from MIDI with a real gate (the pedal holds it), velocity as the module's strength input, at the module's own 32 kHz converted at the edge (latency compensated), with the Macro Oscillator's shaper and matrix; presets Bowed Glass, Breath Pipe, Struck Bar, Temple Bell, Plucked Wire and Noise Pad.
- The Macro Oscillator's optional per-voice shaper (amp and filter envelopes, a multimode filter, two LFOs with tempo sync) and a 16-row modulation matrix with via sources and curves (aftertouch, poly aftertouch, the envelopes, the LFOs, rack macros and more), transit's own addition, off by default.
- The Macro Oscillator (Plaits) is a Rust port of all 24 synthesis engines of Émilie Gillet's firmware (MIT licensed), under [ADR 0033](docs/adr/0033-built-in-instruments-mutable-instruments-port.md): a dev-only test oracle wraps her original C++ DSP, and the port nulls against it bit for bit.
- Built-in panels with knobs, factory and user presets, and a scope and a gain-reduction display on the dynamics panels. Moving a plug-in knob while a lane is armed (Write, Latch, Touch) records into it.
- A device design language ([ADR 0045](docs/adr/0045-design-language-in-code.md), [the spec](docs/design/language/README.md)): graphite panels, blue for a value you set, amber for what modulates it, with its tokens, controls and window chrome in code. Dark only for now. The Macro Oscillator, the Compressor and the mixer strip are the first surfaces in it; the other panels follow.
- Macro Oscillator editor, rebuilt in that language: a floating window sized to its content with no resize handle, a title bar with the preset browser and an output meter, and a model picker with short names and a description of the model you chose. The Tone knobs and the pad's axes are relabeled per model.
- Macro Oscillator display and pad: the display draws one cycle of the current model and follows the note you hold; the Timbre/Morph pad sets both together.
- Macro Oscillator Shaper and modulation: amp envelope, filter and two LFO cards, a filter graph that shades how far the modulation can move the cutoff, and a matrix where you drag a source chip onto a knob to route it. A knob with a route shows a ring from its value to its reach.
- Macro Oscillator live modulation: a knob with a route also shows where the modulation has the value right now, a dot riding the amber ring with a short trail for fast movement, while the knob's pointer stays where you set it. The ring covers everything the knob's routes can reach.
- Time readouts show three significant digits, in milliseconds below a second and in seconds from there; type a bare number or `ms` for milliseconds, or a trailing `s` for seconds.
- Controls: a knob drag accumulates from where it started, so stepped parameters (choices, semitones, cents) follow the pointer at any speed and the dial shows the stored value; a double or triple click resets a knob, fader or pad; Ctrl+wheel (Cmd on macOS) nudges a knob, and a plain wheel scrolls the panel instead. Escape closes the editor you last clicked in, and Window > Close All Editors closes them all. A double click on an empty part of a device's title bar folds its window to the bar and back (Ableton's device fold); Window > Collapse All Editors and Expand All Editors do every window.
- Built-in dynamics and EQ: Compressor/Limiter, Expander/Gate, EQ 7-Band, EQ 1-Band.
- Multiband Dynamics insert: a three-band dynamics insert that pulls loud peaks down and lifts quiet detail in each band, with its own panel: the crossovers on a frequency strip, thresholds you drag on each band's level meter, gain change meters, and a Band detail section for the ratios, attack and release. A new one leaves the sound exactly as it was until Depth is raised or a preset is chosen; Neutral and Over the top are the factory presets.
- Built-in effects: Room and Plate Reverb, Saturator.
- The effects inherited from the SoundCraft fork are retired in stages ([ADR 0040](docs/adr/0040-inherited-built-in-effects-retired-in-stages.md)): twelve are gone in v0.6.0 (Pitch Shifter, Drum Synth, Channel Strip, Maximizer, De-Esser, Rectifier, Lo-Fi, Time Shift, Mod Delay, Chorus, Flanger, Phaser). A session that used one opens with that slot emptied and says so.
- Filter insert: a resonant multimode filter (low, high, band, notch; 12 or 24 dB) whose envelope plays from the track's notes, paraphonically, with an LFO (free or tempo-synced), an envelope follower, key tracking and an optional amp envelope; presets Pluck, Wah and Paraphonic Brass.
- Texture insert: a granular texture processor and tape delay ported from Émilie Gillet's texture synthesizer firmware (MIT) and checked bit for bit against it: grains with random time, size, shape and pitch, freeze, seed and trigger, four buffer qualities at the module's own rates (converted at the edges at any session rate, latency compensated), a 4 to 8 second buffer and the module's automatic input gain; presets Granular Cloud, Frozen Pad and Tape Delay.
- Time Stretcher insert: the pitch shifter and time stretcher of Émilie Gillet's texture processor firmware (MIT), checked bit for bit against it: pitch two octaves either way without changing speed, a read position that scrubs a frozen recording at its own pitch, a trigger that restarts the read, window, diffusion, tone, feedback and reverb, four buffer qualities, at the module's 32 kHz converted at the edges (latency compensated); presets Octave Shimmer, Sub Doubler and Stretch Pad.
- Cross Modulator insert: a meta-modulator ported from Émilie Gillet's firmware (MIT) and checked bit for bit against it: the track combined with a sidechain key (or its own oscillator) by crossfade, cross-folding, diode or digital ring modulation, XOR, comparison or a 20-band vocoder, at the module's own 96 kHz (converted at the edges, latency compensated); presets Ring Bell, Vocoder and XOR Grit.
- Tuner insert: a chromatic tuner for any audio track or an External Instrument's return. The audio passes through untouched, with no latency; the panel shows the note with its octave, a cents meter (green within 3 cents), the frequency, a reference pitch from 415 to 466 Hz and a Hold toggle, and says "No signal" when the input is too quiet or has no clear pitch. The pitch is read on the UI thread, so the device costs the audio callback nothing.
- Utilities: Gain, Trim, Invert, DC Offset Removal, Signal Generator, Dither.
- Random Sequencer MIDI effect: a random sampler ported from Émilie Gillet's firmware (MIT) and checked bit for bit against it: random gates on the tempo grid (six models, jitter, gate lengths) playing pitches drawn through a scale (spread, bias, steps), velocities from a fourth random channel, deja vu loops of 1 to 16 steps with Freeze, and a latched seed that replays a passage; presets Drifting Melody, Locked Loop and Sparse Random Bass.

### MIDI

- Play hosted instruments live from a USB controller; on Windows it uses the native WinMM driver.
- Window > MIDI Monitor: every message from every input port (routed or not) and every message sent to an output port, with filters by direction, device, channel and type, text search, a per-port Clock BPM and message-rate readout, Learn (see what a control sends) SysEx bytes in the rows, a transport-position Time column while playing, and a bug-report copy. A "MIDI" light at the right of the transport bar blinks on input.
- MIDI Monitor sync and logging: an input that sends MIDI Clock shows its tempo to a tenth of a BPM with a lock state on its port line (Acquiring, Locked, Waiting), Show clock pulses hides the clock transit sends as well as the clock it receives, and Log to File writes what the window sees to a new file per run, with a header for troubleshooting.
- MIDI Learn: right-click a fader, pan knob, mute, solo, record arm or send level, choose MIDI Learn and move a knob or press a key on any open controller. Knobs pick the control up as they cross its value (or jump, per mapping) over a range you set; notes and buttons toggle. Mappings live in the session or in a per-machine controller profile (the session wins a conflict); mapped controls carry a small marker and Window > MIDI Mappings lists, edits, re-learns and deletes them. A mapped sweep is one undo step. Plug-in parameters map the same way, built-in or hosted: right-click a knob in a built-in plug-in's editor, or use the hosted editor header's *MIDI Learn: next touched parameter* and move the control in the plug-in; the knob spans the parameter's own range, a hosted VST3 parameter follows the plug-in's own curve, and in Write, Latch or Touch a mapped move is recorded as automation, in Read it is applied but not written.
- MIDI Learn takeover: a mapped knob that is not where its control is takes over scaled by default (the control moves proportionally until they meet); a per-machine setting, in the mappings window or a mapped control's menu, switches to jump (straight to the knob) or pickup (wait until the knob reaches the control).
- MIDI Mappings window: add a mapping in the window itself with Add mapping (choose a target, then move a knob or type the port, channel and CC or note), and click a row's Target, Port, Ch, Source or Scope to change it. A source another mapping already uses asks Replace or Cancel and names what it replaces, and Undo and Redo of a mapping moved to another scope restore both mappings in one step.
- Transport from MIDI devices: MMC Play, Stop, Record, Pause, Fast Forward, Rewind and Locate, and MIDI Start, Stop, Continue and Song Position, with a per-device switch and an MMC device ID; Learn Play, Learn Stop and the other transport targets for a controller that sends notes or CCs ([ADR 0043](docs/adr/0043-hardware-sync-transport-and-clock.md)).
- Sending sync to MIDI devices ([ADR 0043](docs/adr/0043-hardware-sync-transport-and-clock.md)): in Audio Devices > MIDI each output can send Clock, Start, Stop and Continue, and Song Position on locate, so a drum machine or sequencer follows transit's tempo through tempo changes and keeps receiving clock while transit is stopped. With Song Position off, a pattern device is started, stopped and given tempo and never moved: a Play in the middle of a bar starts transit at once and the device on the next bar line, shown by a SYNC chip in the transport bar and a "Waiting for the next bar line" row. A per-output Delay moves the clock as well as Start and Stop.
- Following a device's transport: choose Follow: Transport for one MIDI input and transit follows that device's Start, Stop, Continue and Song Position (tempo stays transit's own). An EXT button in the transport bar switches following on and off (right-click opens the MIDI settings, hover shows what it is doing), transport is not sent back to that device, and a real-time bounce asks you to switch EXT off first.
- Following a hardware clock's tempo: choose Follow: Transport and Clock and transit plays at the tempo of a drum machine or sequencer's MIDI clock, starting, continuing and stopping with it, joining it when you press Play while it runs, and recording while it leads: Record from a stop waits for the device's Start, MIDI notes land where transit was when you played them, and a lost clock stops transit within a beat ([ADR 0043](docs/adr/0043-hardware-sync-transport-and-clock.md); limits in [Known issues](docs/known-issues/README.md)).
- Controller chase to hardware: when playback starts or jumps to another position, external MIDI outputs receive the controller, pedal, bank, program and pitch-bend state the song would have had by that point, so the first note sounds right. In a very large session a note that cannot get its synth state in time is skipped and reported on the status line. At one position controllers come before notes, in playback and every bounce, so a program change, bank select, pitch bend or sustain pedal on a note's tick reaches the instrument before the note.
- Options > Middle C: C3 (the default) or C4, applied to every note name in the app; sessions and mappings keep MIDI numbers.
- Input without usable timestamps is still played, with approximate timing, rather than dropped.
- External MIDI output per MIDI track: the mixer strip's Out button picks Instrument or a hardware MIDI port, a channel and a millisecond offset. Notes and controllers follow the playback clock (clip loops included), live input echoes while armed or monitoring, and All Notes Off is sent on stop, loop wrap, disarm, unplug and exit. A track that is heard again during playback, after a Mute or a Solo elsewhere, first gets the program, bank, pitch bend and controllers it missed.
- MIDI feedback protection: live input is not echoed back to the device it came from (a controller with MIDI thru would loop) unless the Out menu's "Allow echo to this device" is on, channel-mode messages are never echoed, and an input port caught in a feedback loop is muted (recording from it stops too) until you re-enable it from the track's MIDI input menu or the External Instrument card.
- External Instrument: choose "External Instrument" in an instrument track's instrument menu to play a hardware synth. Its MIDI goes to the port on the Out button, its audio comes back on an input you pick on the card, with a gain and a latency in ms that delay compensation uses to put the synth on the grid. An export asks before leaving it out (it can only be heard in real time). External MIDI on any track now follows delay compensation.
- External Instrument Measure: the card's Measure button plays a warm-up note and 8 notes to the synth and times their sound on the return, then keeps the median for that MIDI port, input, sample rate and buffer size on this machine (a value typed by hand still wins). Cancel, a refusal or a lost device always ends the note.
- External Instrument card: MIDI Out, Return, Latency and Gain in labeled rows, the lists open upward and work from the keyboard, the latency field shows the figure in use, a level bar while Measure runs, and one status row that says what the figure is based on, warns when the buffer or rate changed since it was measured, and offers Keep, and a one-click return to the measured figure when a typed latency is in force.
- Real-time render with hardware synths: Export Audio can play a mix with an External Instrument through your audio interface in real time, so the file is what you hear, with the synth on the grid and, if you like, its return as a separate stem. Cancel stops the synth cleanly and writes nothing; "Render without hardware" stays as the faster offline choice.
- MIDI recording: arm an instrument track and record, with a count-in. Overdub merges into the clip under the pass. With Cycle on, Record loops the range and keeps going until Stop, each lap a stacked take (audio too, also when Record is pressed in the middle of the loop; there is no separate Loop Record option), up to 10,000 laps, after which the recording stops by itself keeping every lap; the growing strip on an armed track shows the lap under way; stopping mid-lap keeps the partial lap, and the status line reports the take count. Recording runs at normal speed only: Record is refused during Half-Speed Playback. Cycle recording is at transit's own tempo: while transit follows an external clock, Record with Cycle on is refused, and Cycle cannot be switched on during a take recorded while following. While following, a recording ends where the device stops or restarts, and the take is kept up to there. Held notes are cut at the loop end and resume at the start of the next lap.
- A MIDI or instrument track that is armed or input-monitored keeps its MIDI input open and records even when it has no instrument (loading, replaced, failed or none).
- A take's start is placed from the timing your audio interface reports, and said as exact, estimated, or kept but not placed; a take that cannot be placed is kept, never thrown away, and the report says so first. When a start cannot be placed, the recording still goes on until you press Stop. Punch in on the fly keeps what you played from the moment you pressed Record, audio and MIDI alike, and pressing Record again punches out while playback continues.
- Recording tells you what it lost: when a take misses something, the notice names the tracks and says what (MIDI the input queue dropped, notes played before the count-in, controller positions it could not keep), and a recovered session says when MIDI was not recovered. The last note or controller of a MIDI pass is placed and plays back, also when the take is merged into an existing clip, and each pass's recovery journal is kept until a save holds its clips.
- Take lanes: a track's stacked takes show as lanes under it (the T button on the track header, and after cycle recording), newest on top. Click a take to play it over its range, or its label to play it everywhere; Flatten Takes keeps what plays and Delete Take removes a take that does not play, each one undo step.
- A MIDI take journal is written during the pass and kept until an autosave that holds the recording lands; after a crash, the next launch recovers it as a `<Track>_recovered` clip. Record works without a validated device clock: alignment is approximate, a take recorded that way says so, and when recording cannot start you get a plain-English reason.
- A hosted plug-in that re-sends an unchanged parameter value no longer registers an automation touch; only a real change does.
- Update check: once a day, one anonymous request to GitHub; turn it off in the Help menu or with `TRANSIT_NO_UPDATE_CHECK=1`.
- The window and taskbar show the transit icon and identity.

### Audio devices

- Audio Devices window to pick the audio system (WASAPI or ASIO on Windows, JACK or ALSA on Linux, CoreAudio on macOS), device and buffer size.
- Audio Devices has a sidebar of sections (System, I/O paths, Hardware inserts) so every option fits a laptop screen. Changing the driver, backend, device, rate or buffer size is pending until you press Apply: the window says what will change, highlights Apply, and Revert (or Esc) puts the running choices back.
- Native JACK: the buffer size chosen in Audio Devices is asked of the server when transit connects (64 to 2048 frames).
- `transit --help` lists the command-line flags; an unknown option is an error.
- Copy diagnostics (Audio Devices and Callback Telemetry) and `transit --report` write a text report of your system, devices and the end of the log, with your user name and paths redacted, to attach to a bug report.
- Named input and output paths, saved per machine. Output paths belong to the output device and input paths to the input device that actually opened, so switching inputs brings each input's own paths; a track on a path the open input cannot serve is silent and refuses to record, naming it, and never records another channel. Hardware insert and External Instrument measurements apply only through the input they were measured through.
- Audio > Monitor Armed Tracks (on by default, saved per machine): turn it off when your interface does its own direct monitoring, so arming an audio track does not monitor it through transit.
- Native WASAPI backend: on Windows the WASAPI system always opens through it, with no Backend choice; a device that does not open says why and stays closed. It plays, captures (filling any lost packets with zeros, so a take keeps its length) and runs duplex: an input is paired with its output by device, chosen with the Paired input selector. It opens the device shared by default; a "Take exclusive control of the device" checkbox opens it exclusive instead (other apps are silenced while transit runs), and an exclusive open that fails steps down to shared, with a message, rather than failing silently. `audio-bench --backend wasapi` measures it. Verified on a Scarlett 2i2 in shared and exclusive mode, and measured on a TASCAM Model 12 ([benchmark](docs/benchmarks/2026-10-22-ryzen-5900x-tascam-model12.md)). On Windows, native WASAPI gives any interface a dependable, calibrated stereo path with no SDK and no extra driver install. How many channels it sees is decided by the vendor's WDM driver: the TASCAM Model 12 registers one stereo playback and one stereo recording endpoint, so WASAPI shows 2 in and 2 out on it in every mode, and individual channels cannot be recorded over WASAPI. Multichannel and tracking-grade latency on Windows are the ASIO path (the native ASIO backend below).
- Native ASIO backend (on by default; no Steinberg SDK and no LLVM): choose Audio system ASIO. It lists every installed driver and says which failed to load, opens every channel of the interface (all 12 inputs and 10 outputs of the TASCAM Model 12, named as the driver names them), plays, records and runs hardware inserts duplex, shows the buffer, sample format and latency the driver reports, and opens the driver's own settings (Driver settings). About 6 ms round trip on the Scarlett 2i2 at 64 samples. The driver list comes from the registry, so listing drivers loads none of them; a driver loads only when transit opens it.
- On Windows, native WASAPI and native ASIO are the only paths; there is no cpal fallback ([ADR 0046](docs/adr/0046-retire-cpal-from-windows-builds.md)).
- Loopback calibration: `audio-bench --backend wasapi --loopback --settings` measures the interface's round trip and saves it, and the timing label then reads "calibrated". Over native ASIO the Calibration line in Audio Devices has a Measure button: a click through a cable from an output to an input times the loop at the current buffer size and rate, recordings are placed from it, and the driver's own latency figures are shown beside it (until then they are used; on the Scarlett 2i2 at 48 kHz they are within about 5 frames of the measured loop). Shared mode is not a low-latency path (about 248 ms round trip on the Scarlett 2i2); exclusive mode measured about 223 ms there (and about 276 ms, often silent, on a Model 12), and ASIO about 23 ms, so ASIO remains the tracking path on that interface.
- `audio-bench --midi-roundtrip` measures MIDI-to-audio onset latency; the benchmarks page lists results for several interfaces.
- Tracks, buses and sends route to any output path, with latency aligned across them.
- Native ASIO recovers from a driver reset request (the driver changing its buffer size or sample rate) and reopens the device, and its audio thread runs at MMCSS Pro Audio priority.
- The Calibration Measure button works per driver, sample rate and buffer size, and keeps a result for each combination.
- Linux: native JACK/PipeWire backend (the Linux release builds carry it; under PipeWire it tries PipeWire's own JACK library first, so `pw-jack` should no longer be needed, a tester confirmation is pending). It plays and records duplex in one server cycle at the server's rate and buffer size, counts the server's xruns, and reopens by itself when the server changes its buffer size or rate or comes back after stopping; links you or another program made to its ports come back after a reopen. Under PipeWire the rate and buffer size are read from the running graph, and Audio Devices shows the graph's figures, the latency the server reported at startup (display only) and a check of transit's own links. Show virtual devices (off by default) lists applications, sink monitors and virtual sources as inputs. These JACK changes have run against test servers only, not yet on a real PipeWire machine.
- Linux packages: an `.AppImage`, a `.deb` and an `.rpm` come with the tarball.
- Audio Devices shows "Requested 128 · running at 256" when the device runs a different buffer size or rate than you asked for.
- When the device runs at a different rate than the session, the converted output is the same whatever the buffer size (no wrong frames at block edges), and equal rates pass through bit for bit. The converter is band-limited (the output and the live input, and System Audio under its drift servo), with its measured limits in the [#525 record](docs/escapes/issue-525.md) and the [known issue](docs/known-issues/entries/device-rate-converter-quality.md); it adds a little delay to live monitoring, so measure hardware inserts again at the rate you use. The live input also no longer drifts later after a loop wrap or a count-in end.
- Audio clips with a stretch other than 1 (Conform to Tempo, Elastic Properties) play and render through a band-limited reader, in memory and from disk, so bounces, stems and freezes no longer print the old linear read's dull or folded treble. Neither command has a menu entry yet (#336).
- System Audio input: record what the computer plays (a browser video, another app) on an audio track, with no cable. On Windows a WASAPI loopback capture of the output you choose, at its own rate and clock, with its latency and drift shown in Audio Devices; on Linux an output's PipeWire or PulseAudio monitor is named as System Audio. System Audio captured from the output the session plays to is recorded but not monitored, and the track says so; with an ASIO driver that is always the case. On Linux an input that may carry the computer's own playback is monitored only after you tick Monitor this input in Audio Devices, each time the input opens.

### Sessions and rendering

- Export the main mix or any bus over the selection or loop range to WAV, AIFF or FLAC at 16-bit, 24-bit or 32-bit float; float files keep every sample as it is, even above 0 dBFS.
- Opus export for sharing: mix, stems and clips as `.opus` at 96 to 256 kb/s (160 by default), encoded by the reference libopus. No MP3, on purpose: Opus sounds better at every bitrate and its license is BSD.
- Stems by output path from the Export Audio dialog.
- A stem export says when a stem came out silent: Export Stems and the DAWproject export end by naming each track whose stem is silent because a group, VCA or aux on its way to the main output is muted, and what is muted.
- A take that could not be placed (a deleted track, an unreadable file) is listed under Unplaced takes with its reason and file, and Save As keeps the listing working. A hosted plug-in's own state changes mark the session modified, and transit autosaves the plug-ins' settings every two minutes. ASIO close, reopen and stop are safe against a driver or plug-in that misbehaves, and a recording says when and where a take lost input.
- Bounce in Place turns a track's clips, or only the selected clips, into audio: to a new track or an existing one, with the source left, muted or hidden, and its clips and takes always kept.
- Freeze, Flatten, Bounce in Place, Export Stems and the DAWproject export render in the export progress window, with a waiting line and Cancel, and the window stays usable. Quit asks one question before anything is cancelled, a render that is running can be left running by Cancel or ended first by Save and Quit, and a "Closing transit" dialog names the plug-in the close is waiting for.
- Dialogs hold the app: a modal dialog opens centered and cannot be dragged, dims everything behind it, and keys, shortcuts, the transport and clicks behind it do nothing until you answer it; Escape and Enter answer only the top dialog.
- Full undo history; every edit is a command.
- Autosave, and sessions saved as versioned, human-readable JSON in `.transit` files.
- Long takes stay with their session: a session recovered after a crash keeps its long takes and offline files in its own folder, and Save As, Save Copy In and the first save of an untitled session copy long take files into the session's Audio Files folder; if a copy fails, the save fails naming the file and the earlier session file is left as it was. After the copy the open session plays that take from the new folder at once, and a save warning (a take that could not be moved) shows in the status line. An unreadable take refuses bounces and exports naming the take, instead of rendering silence. A preset name keeps its dots ("Bass v1.5" and "Bass v1.2" are two presets), and saving a track preset, Sampler kit or plug-in preset over an existing file through the command channel is refused unless the call says `replace: true`.
- A launch splash that reports the audio device opening first, then plug-in scan progress, and Help > About with version info and a link to the transit repository.
- The main window opens the way you left it: its size, and maximized or full screen. On macOS it also opens where it was, or centered on the main screen when its monitor is gone; on Windows and Linux the window manager places it.
- Import audio and MIDI files. File > Open… also opens a DAWproject (`.dawproject`, from Bitwig, Studio One, Cubase and others) as a new session: its tracks, note clips, audio clips, tempo and meter, markers and MIDI expression. File > Export DAWproject writes those editable parts plus full-length WAV stems for audible audio and instrument tracks, each declared at its real channel count, and File > Export Audio… > Consolidated tracks writes one full-length stem per audio, instrument and MIDI track with a MIDI file per MIDI or instrument track and a tempo file (#261); in a session with clips before bar 1 those files start where the pre-count zone begins, and those MIDI files write each clip as it plays. File > Open Recent lists your last ten sessions (Ctrl+Shift+O).
- Browser preview: select a supported audio file in the Files tab and press play to hear it before you drag it in. A headphone toggle auto-previews each selection, and the preview has its own volume on a path that never records, meters or routes to a track. It stops on another file, on transport start or on Escape; every importer format works, including RF64.

### Under the hood

- An audio backend trait sits between the Player and the audio system ([ADR 0016](docs/adr/0016-native-wasapi-backend.md)), with native WASAPI and ASIO adapters on Windows, a native JACK adapter on Linux, and cpal for the other systems (ALSA on Linux, CoreAudio on macOS).
- One renderer: playback and offline render both use the plan renderer; the legacy renderer is gone.
- Offline render and playback are checked against each other by golden tests.
- Every edit is a named command, which is what makes undo and the command catalog uniform.
- App-wide polish: Lucide icons for every glyph (credited in [ATTRIBUTION.md](ATTRIBUTION.md)), option toggles in place of blue selectable labels, dropdown lists that open with a gap and a check beside the current value, user presets saved from the preset list, and Escape closing popups.
- Assistant access (the control server and MCP tools) addresses positions as bar|beat and can add chords.
- In-app help: Shift+? opens an Info panel that explains the control under the mouse. The diagnostics windows have question-mark markers, and the Callback Telemetry and Audio Devices figures are explained in the same help catalog the troubleshooting guide draws on.

## Status

[Alpha](docs/roadmap.md#beta). The product is now called transit, and its settings folder moved from `transitDAW` to `transit` (your settings are moved once on first launch). Windows is tested daily and needs Windows 10 version 1607 or later; macOS and Linux build but are untested (their packaging ids are `dev.derekmwright.transit`). The packaging scripts under `packaging/` build the transit app on every platform ([docs/building.md](docs/building.md#packaging)). The Windows release is one download (zip and MSI) with native WASAPI and native ASIO.
Expect rough edges and breaking changes to the session format. Back up anything you care about.

## Build

You need a Rust toolchain at 1.90 or newer (`rust-version` in `Cargo.toml`). On Linux, install
`libasound2-dev` and `pkg-config` first.

Every pull request and push to `main` is checked with clippy, tests and the layer rules on Windows,
Linux and macOS. Hardware tests are never CI gates.

```sh
cargo build -p transit --release
```

The binary is `target/release/transit` (`transit.exe` on Windows). On Windows this plain build includes Native WASAPI and Native ASIO (default features; they do nothing on Linux and macOS). `--no-default-features` leaves them, and the update check, out.

### ASIO on Windows

The native ASIO backend (`crates/audio-asio`) is part of the default Windows build and needs nothing
beyond the Windows prerequisites: no SDK, LLVM or environment variables. Choose Audio system ASIO
in Audio Devices. Details and the hardware tests:
[docs/building.md](docs/building.md#building-with-asio-windows).

## Run

```sh
cargo run -p transit --release            # empty session
cargo run -p transit --release -- --demo  # built-in demo song
transit --version
transit --null-audio                      # run on a silent built-in device, no audio hardware
```

Settings, autosaves and logs live in a per-user folder: `%APPDATA%\transit` on Windows,
`~/Library/Application Support/transit` on macOS, `$XDG_CONFIG_HOME/transit` (or
`~/.config/transit`) elsewhere. Set `TRANSIT_CONFIG_DIR` to use another folder. An empty value
disables saving settings.

Render settings are read once at startup; restart transit after changing them.

| Environment variable | Behavior |
|---|---|
| `TRANSIT_RENDER_POOL` | Unset or `1`: render workers on; `0`: render strips serially on the audio thread. |
| `TRANSIT_RENDER_GRAPH` | Unset or `1`: keyed strips use the task graph; `0`: keyed plans render serially and the tail graph is disabled. |
| `TRANSIT_RENDER_TAIL` | `1`: opt into the aux and bus tail graph; unset or `0`: keep the serial tail until the paired measurement. The graph opt-out wins. Eligibility counts live auxes toward the four-strip threshold; only an away tail strip forces the tail recovery path. See the [render-worker guide](docs/user-guide.md#multicore-mixer-render). |

`transit --control <port>` (or `TRANSIT_CONTROL_PORT`; `0` picks a free port) starts a JSON-lines control server for scripts and the MCP server. It binds to `127.0.0.1` only. At start it writes a random per-run token to `control-token` in the settings folder (override the path with `TRANSIT_CONTROL_TOKEN_FILE`) and logs the path; each connection must send `auth <token>` as its first line or it is closed. `transit-cli mcp --connect <port>` reads the file itself. The MCP tools are `list_commands`, `execute`, `batch`, `inspect_session`, `new_session`, `open_session`, `save_session`, `import_audio`, `bounce_mix`, and, with the app, `screenshot`, `ui_inspect`, `ui_set`, `click`, `drag` and `key`. See `docs/control-protocol.md` and `docs/mcp.md`.

## Status and known issues

- Alpha: the UI changes freely. The session format can still change, but not without need: a change that breaks older sessions is documented in the release notes, and none may silently corrupt or destroy session data. The guarantee that older sessions keep loading begins at [beta](docs/roadmap.md#beta).
- A heavy plug-in can still block the UI for the duration of its single create call.
- Approximate record alignment on devices whose clock never validates can differ by up to one input block (K14); Freeze renders a fixed 2 second tail.
- The Windows release is one download (zip and MSI) with native WASAPI and native ASIO. It is signed; if SmartScreen still warns, click "More info", then "Run anyway".

What comes next, by milestone: [docs/roadmap.md](docs/roadmap.md).

## Lineage

transit began in October 2026 as a fork of [SoundCraft](https://github.com/storytold/soundcraft) by
storytold, an open-source Rust digital audio workstation. transit has its own audio engine (native
WASAPI and native ASIO backends) and its own product direction; the plug-in hosts and a number of
crates were inherited (renamed from `soundcraft-*` to `transit-*` in #37).

## License

MIT OR Apache-2.0, at your option: see [LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE)
and [NOTICE](NOTICE).

## Contributing

Issues are welcome; see [CONTRIBUTING.md](CONTRIBUTING.md). Background on past decisions is in the [ADR index](docs/adr/README.md).

## For contributors and their agents

- [AGENTS.md](AGENTS.md): read this first.
- Every crate is `transit-*`; the inherited ones were renamed from `soundcraft-*` in #37 ([ADR 0014](docs/adr/0014-transit-gets-its-own-repository.md)).
- [docs/adr/](docs/adr/README.md): architecture decisions.
- [docs/contributing/](docs/contributing/README.md): evidence and knowledge notes.
- [docs/known-issues/](docs/known-issues/README.md): accepted, tracked limitations.

VST is a registered trademark of Steinberg Media Technologies GmbH.
ASIO is a registered trademark of Steinberg Media Technologies GmbH.
Mac and macOS are trademarks of Apple Inc., registered in the U.S. and other countries and regions.
