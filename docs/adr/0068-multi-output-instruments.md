# ADR 0068: Multi-output instruments: an extra output bus feeds an aux track chosen in its input picker

- **Status:** proposed 2026-12-10, revision 2 after one judging round (issue #365, milestone v0.8.0; the shape the maintainer agreed on 2026-11-08: extra outputs become strips with a source picker, no channel matrix; step 1, #298's bus-count rule, landed in 5084d904)
- **Date:** 2026-12-10
- **Implementation:** not started. Installments in the Installments section.
- **Reopen when:** a plug-in format reports a latency per output bus; a built-in instrument is given more than one output; users ask for a channel matrix or for an output to feed more than one track; the 64-bus rule of #298 changes; the incumbent DAWs are found to document source-mute or freeze behavior for multi-output instruments that disagrees with the choices below.

## Context

Facts read at `main` 5a6a13af; paths are under `crates/` unless named. *Observed* means read in the code; *inferred* means not checked by a run.

- **Nothing exposes an extra output today** (*observed*). `transit_dsp::Plugin::process` takes one planar buffer set in place (`dsp/src/lib.rs`, the trait at `:465` on; `process`, `process_with_key`), so an instrument has exactly one output, the strip's buffer. The VST3 host activates the main buses and the sidechain bus and leaves every other bus inactive (`vst3-host/src/ffi/instance.rs:475-483`); the CLAP host reads the audio-ports extension and picks the main port (`clap-host/src/plugin.rs:150-151`, `ffi.rs:54`, `MAX_PORTS` = 64). #298's rule (5084d904): at most 64 audio buses or ports per direction; a CLAP plug-in declaring more is refused before activation (silent slot, one warning); a VST3 plug-in's buses past the first 64 stay inactive with one warning; more than 1,024 declared VST3 buses is refused.
- **What the incumbent DAWs agree on** (the issue's statement and the maintainer's decision of 2026-11-08): an instrument's extra output buses appear as additional mixer strips, each with its own fader, inserts and sends, and each strip shows its source in a chooser; there is no per-track channel matrix. Beyond that shape, what either incumbent does on mute, solo, freeze or a changed bus layout is **not established** here: no manual page was read for this record, and nothing below is presented as their documented behavior.
- **The nearest record in transit is ADR 0065** (MIDI routing between tracks, accepted): a destination track takes its input from one source track, chosen in the destination's input chooser, stored as its own field (`Track::midi_from`, not an enum variant, because an older build fails to load an unknown variant and loads an unknown field), with a `needs` marker, disconnected and inert states with load notes, a route-graph edge so the destination renders after its source in the same block, a refused freeze of a source, and loops refused at edit and cut on load. This record reuses that shape for audio; where it departs, it says why.
- **ADR 0041** keeps the Sampler to one stereo output and gives per-pad outputs through Expand to rack (ADR 0034), "without inventing multi-output Sampler routing" (`docs/adr/0041-sampler-one-instrument-three-views.md`, Consequences). Nothing here changes that: built-in instruments keep one output.
- **The mixer's pieces this builds on** (*observed*): an aux or group strip reads a bus in the second render phase (`is_aux`, `mix/src/routing.rs`); delay compensation gives each strip an arrival and delays each edge to its summing point (`pdc_visit`, `route_into`); an aux whose input bus a soloed track feeds is not soloed out (`receives_solo`, `routing.rs:359-364`); a freeze render keeps the tracks that feed a key running (`key_feeders`, `mix/src/offline.rs:374`).

## Decision

### 1. The model

1. **An output is a plug-in's declared audio output bus other than its main one.** Output 1 is the main bus and stays where it is today: the instrument's own strip. Outputs 2 and up are the plug-in's other declared output buses, in the format's order, each with its declared name and channel count. A VST3 output is identified by its bus index, an AU output by its element index, a CLAP output by its port's stable `id` (with its index kept for display and order).
2. **A track takes at most one output; an output feeds at most one track.** The choice lives on the receiving track, as in ADR 0065 and as the issue's source picker states. One output feeding two tracks is refused ("Snare already feeds Drums Snare"): it would double the signal in the mix with no matrix to show it. A track that wants the same sound twice uses a send.
3. **What takes an output: an aux track.** The receiving track is an ordinary `TrackKind::Aux` (fader, inserts, sends, automation, no clips). Its input is either a bus (today's `mixer.input`) or one output. While it takes an output, its `mixer.input` is kept and not used, so clearing the output returns it to its kept bus (ADR 0065 1.6's pattern).
4. **Which plug-ins are sources.** In installments M1 to M5, the hosted instrument in an instrument track's instrument slot (VST3, CLAP, AU), on a track that is not a rack and not frozen. A rack member's instrument is not a source (a rack's members are summed by the group; ADR 0034). The External Instrument is not a source (its return is one hardware path). Insert effects with extra outputs come in installment M6 (decision 8).
5. **Session field.** `Track::audio_from: Option<AudioFrom>`, written only when set (`#[serde(default, skip_serializing_if = "Option::is_none")]`), where `AudioFrom { track: TrackId, slot: SourceSlot, plugin: String, output: OutputKey }`. `slot` names the **instance**: `SourceSlot::Instrument` (a track has one instrument slot, so the track and this name identify the instance) or, from M6, `SourceSlot::Insert(InsertKey)`, a persistent identity of one insert (decision 8). `plugin` is the slot's plug-in identity (format and id as the slot stores them), used only to detect that the instance in the slot was replaced by a different plug-in. `OutputKey { index: u32, id: Option<u32>, name: String, channels: u16 }`. Two instances of the same plug-in on one track (two splitters in slots 2 and 5) are therefore two different sources. `Session::needs()` lists `plugin_outputs` while any track has the field; `Session::KNOWN_NEEDS` gains it. An older build that knows markers warns, drops the field, and plays the aux from its kept bus input.
6. **Commands.** `track.input` gains `from: {track, output}` and `from: null`; `track.new_from_output {track, output}` creates the aux track; `track.new_from_outputs {track}` creates one per output no track takes. Each call is one undo step. Refused before any change, each with its reason on the status line: the source outside 1.4 ("<track> has no extra outputs: <reason>", the reason one of "it is a rack", "it is frozen", "it holds an External Instrument", "its instrument declares one output"); an output already taken (1.2); an output index the plug-in does not declare or that lies past the 64-bus limit (decision 6); a receiving track that is not an aux; a choice that would close a loop with any edge of the route graph (the route graph's existing loop wording).

### 2. Timing, latency and the mix graph

1. **Same block, after the source.** An output is an edge of the route graph from the source track to the receiving track, so the receiving track renders after its source in the same block, with sample-exact offsets, like a key edge or a MIDI route (ADR 0065 decision 2). The edge is cut on load in the route graph's existing order when it closes a loop, with a load note naming both tracks.
2. **Buffers.** At plan compile the mix allocates, for each output some track takes, one planar buffer of that output's width and the plan's largest block, counted in the compiler's storage measure before allocation (`compile/storage.rs`; a total over `PlanLimits::prepared_bytes` refuses the plan and the active plan keeps playing). Outputs no track takes get no mix buffer and are never read.
3. **The `Plugin` trait** gains an output description (one entry per output beyond the main, with its key, name and width; empty by default) and a processing entry that writes the taken outputs into those buffers in the same call as the main output. A host whose plug-in skips a block, is inactive, failed or contained writes silence into every taken output, as it does for the main one. Built-ins keep the defaults and so declare no outputs.
4. **What an output carries.** The plug-in's own signal on that bus, taken at the instrument slot: before the source track's trim, inserts, fader, gate, pan and sends. None of the source strip's processing applies to it.
5. **Latency.** Every supported format reports one latency per plug-in, so every output of an instrument shares it. The receiving track's input arrives at the source's instrument-slot latency: the MIDI effect chain's provisioned `L_midi` plus the instrument's latency (ADR 0057 decision 7; `head_latency`, `mix/src/strip.rs:597-601`). That is the receiving strip's input arrival in the delay compensation (as a bus's arrival is for an aux today), so the receiving track's output is aligned with every other strip at its summing point. ADR 0058's automation-latency amendment (#614), once accepted, reads that strip's lanes with this arrival as its input term.
6. **Width.** A receiving track created from an output takes the output's width. When a plug-in later changes an output's width, the edge maps channels by the existing bus-to-aux rules (as a bus of a different width feeding an aux does today).

### 3. Lifetime: the plug-in, its layout, the tracks

A receiving track is the user's: nothing ever deletes it or moves its automation. When its source cannot be resolved it is **disconnected**: it renders silence from its input (its inserts, sends and automation run on that silence as for an aux with an empty bus), its input label reads "No input", the tip gives the reason, and the picker marks the stored output "(previous)" so one choice restores it.

| Event | The receiving track |
|---|---|
| The source track is deleted | disconnected, tip "The track it took audio from was deleted"; undo of the deletion reconnects it |
| The source slot is emptied, or holds a different plug-in (`plugin` differs) | disconnected, tip "Drums no longer holds <plug-in>"; undo of the change reconnects it; a new instance of the same plug-in put in the instrument slot reconnects it by its output key (the slot is the same instance place); for an insert source (M6), a newly added insert has a new `InsertKey` and does not reconnect |
| An insert source is moved to another slot of the same track (M6) | stays connected: the `InsertKey` moves with the insert |
| An insert source is moved to another track, or removed (M6) | disconnected, tip "<effect> is no longer on Drums"; undo reconnects (undo restores the key) |
| An insert source is duplicated, copied or pasted (M6) | the copy gets a new `InsertKey` and feeds nothing |
| The same plug-in changes its layout (a preset or a setting, VST3 `restartComponent` with `kIoChanged`, CLAP audio-ports rescan, AU format change) | the output is resolved again by its key (CLAP `id`, else index); found: connected, channel mapping as 2.6; not found: disconnected, tip "<plug-in> no longer has output <name>" |
| The output is past the 64-bus limit after a layout change | disconnected, tip "transit takes the first 64 outputs of a plug-in" |
| The source track is inactive, or its instrument failed or is contained | connected but silent, tip "Drums is inactive" or the slot's failure text |
| The source track is frozen (only by a hand-edited file, decision 5) | inert, load note |
| The receiving track is deleted | nothing else changes; the output is free |
| The source track is duplicated | the copy's outputs feed nothing; the receiving tracks keep their source |
| A session is loaded whose `audio_from` names no track, a different plug-in, or an undeclared output | disconnected as above, one load note per track, the field saved unchanged |

### 4. Host activation and saved state

1. **A VST3 bus is active while a route to it exists.** The active set of a VST3 source is its main bus, its sidechain bus, and every output that some track's `audio_from` names and resolves to this instance (decision 3), **whatever that track's state**: connected, frozen, inactive or muted. Activation follows the route, not live consumption, because some instruments return a sound to the main bus when its extra bus is inactive: a frozen receiver must keep its bus active, or freezing it would put its sound back on the main output beside the frozen copy. The mix gives a buffer only to outputs it reads (2.2); the host keeps its own scratch buffers for active outputs nobody reads this block (a frozen receiver's), as VST3 requires buffers for every active bus.
2. **When the active set changes** (a route made, cleared or disconnected, a receiving track deleted), the host re-prepares the plug-in on the plug-in main thread with the new bus activation, following ADR 0018 as amended 2026-12-09 (one plug-in main thread per process, which also services offline renders; its waiting rules apply): the plug-in is deactivated, its buses set, reactivated, its state kept. What the user experiences: while that runs, the source track and every receiving track produce silence; notes sounding at that moment are cut and are not restarted (the instrument plays again from the next note); how long it takes depends on the plug-in and transit does not bound it; the status line says "Drums: outputs updated" when it is done. A layout change the plug-in itself requests (VST3 `restartComponent` with `kIoChanged`) uses the same path.
3. **CLAP.** CLAP has an optional audio-port activation extension (`audio-ports-activation`); leaving every port active is a valid host policy, and transit keeps it: CLAP ports stay active as today, so making or clearing a route changes nothing the plug-in sees and needs no restart. A structural layout change (a port added or removed, a width changed, for example output 2 growing from two to six channels) follows CLAP's audio-ports rescan protocol: the host deactivates the plug-in, rescans its ports, allocates the new buffers, and reactivates it before processing resumes, on the plug-in main thread, with the experience described in 4.2.
4. **AU** outputs are rendered per element on request; a route change needs no restart; a format change uses the deactivate, reconfigure, reactivate path of 4.2.
5. **Saved state.** Bus activation is not plug-in state and is not saved with it. On load the host prepares each source with the active set of 4.1 before its first block, so opening a session causes no re-preparation.
6. **Presets.** A plug-in preset or state load that changes the layout is a layout change (decision 3's row, and 4.2 or 4.3).

### 5. Mute, solo, freeze, flatten, bounce, stems

1. **Mute is per strip.** Muting the source track mutes its main output only; its receiving tracks keep playing; muting a receiving track mutes that track. Each strip's gate is ADR 0058 decision 6's, at that strip's fader. (Open question 1.)
2. **Solo follows the bus rule.** A receiving track is fed by its source as an aux is fed by a bus, so `receives_solo` extends to it: soloing the source keeps its receiving tracks audible; soloing a receiving track solos out the source's main strip (the instrument keeps rendering, since the gate acts after the slot) and every other track. Solo-safe applies as today.
3. **Freeze of a source is refused** while any track's `audio_from` names one of its outputs, a frozen receiving track's included: "Drums feeds 4 tracks from its outputs; freeze those tracks instead" (ADR 0065 6.3's shape). A receiving track **can** be frozen: its freeze render keeps the source's instrument running (the source is added to the render's feeders, as `key_feeders` adds a key's sources), with the source's own strip cut, so the frozen audio holds the output's signal. While frozen it reads nothing from its source, but its route stays and keeps the output active (4.1); unfreezing resumes it with no re-preparation. **No frozen-equals-unfrozen promise:** a frozen receiver plays its freeze render as ADR 0058 decision 15 defines freeze, which disclaims that equality (static trim, phase invert and VCA are applied a second time on frozen playback, so a receiver with +6 dB of trim plays +12 dB frozen); that defect is repaired on its own for every track and this record promises no more than decision 15 does.
   **A frozen source** can only come from a hand-edited file or an older build (freezing one is refused): its routes are inert with a load note, and its receivers stay inert after an unfreeze of their own, with the tip "Drums is frozen; unfreeze it to hear this output", until the source is unfrozen, when the source is prepared with its active set (4.1).
4. **Flatten (Commit).** A source cannot be flattened while any track's `audio_from` names its outputs, frozen receivers included ("remove those routes first"). Flattening a receiving track clears its `audio_from` in the same undo step; undo restores it.
5. **Bounce and export** render the whole graph, so receiving tracks are in every mix bounce, export and real-time render (ADR 0027) like any aux. **Stems, one rule for every stem path** (`file.bounce_stems`, `engine/src/io/bounce.rs:241-268`, and the DAWproject export's per-track renders, `engine/src/io/dawproject_export.rs:105-125`): *observed* today, both select only audio, instrument (and for stems MIDI) tracks and render each soloed, so with the solo rule of 5.2 a source's stem would contain its receivers and the receivers would have no stems. Under this record: every receiving track is a stem of its own; a receiving track's stem solos it with its source's instrument running and the source's own strip silent; a source's stem solos the source with its receiving tracks silent (the solo propagation of 5.2 is off for stem renders), so its stem is its main output only. This lands in M1 with the receivers. **Bounce in Place** of a source's MIDI clips prints the main output only, and the status line says "Bounce in Place printed the main output; Drums also feeds 4 tracks".

### 6. The #298 limits in the interface

- The picker and the instrument card offer outputs 2 to 64 at most. A VST3 plug-in declaring more shows one disabled line after the last offered output: "Outputs 65 to N are not available: transit takes the first 64".
- A CLAP plug-in over the limit is refused before activation (#298); its slot is silent and offers no outputs; the card shows the existing refusal.
- More than 1,024 declared VST3 buses: refused (#298), as above.

### 7. The user surface, in words (the mockup is a separate job)

- **The instrument card** (Devices pane), on an instrument whose plug-in declares outputs: its `⋯` menu gains **New Track from Output ▸**, listing each output as "2 · Snare (stereo)"; an output already taken shows the track it feeds and is disabled; at the end **New Tracks for All Unused Outputs**. Nothing appears on a card whose plug-in declares one output.
- **A new receiving track** is an aux track placed directly after the source track and its existing receiving tracks, in output order, named "<source track> <output name>" ("Drums Snare"), which the user can rename. Its color follows the source track's. It is not grouped. (Open question 2.)
- **The aux strip's input field** (mixer and track inspector) shows its source: a bus name as today, or "Drums · Snare". Clicking opens the design language's dropdown with sections **Busses** (as today), **Instrument outputs** (grouped by source track, then the plug-in, each output with its name and width; taken outputs show their track and are disabled; the 64-bus line of decision 6), and **No input**. A disconnected track shows "No input" with the reason as its tip and the stored output marked "(previous)".
- **No channel matrix,** no output assignment on the instrument's own strip, no per-pad routing inside the plug-in's window.

### 8. Insert effects with extra outputs (installment M6)

From the issue's scope note: an insert effect that declares extra output buses (a transient splitter, a band splitter) is a source too. Its main output stays in the insert chain as today; each extra output is a tap taken at that insert slot. Its arrival is the latency accumulated before the slot plus the slot's own latency (the slot's terms in the delay compensation's per-slot sum, `process_strip_inserts`). The picker lists it under **Effect outputs**, and **New Track from Output** appears on the effect's card. Removing the effect disconnects its receiving tracks (decision 3); bypassing it, or Low Latency mode bypassing it, leaves them connected but silent with the tip "<effect> is bypassed". Sidechain key inputs are unchanged.

**Prerequisite (M6): a persistent insert identity.** *Observed:* an insert's identity today is process-unique and not saved (`model/src/mixer.rs`, the comment above `Insert`'s id: "Not saved: every loaded or newly made insert gets a fresh one"). M6 adds `InsertKey`, a saved identity per insert: minted when an insert is created (added, pasted, duplicated, or a track duplicated: always new), kept when the insert moves between slots of its track and across save and load, restored by undo with the rest of the snapshot. `SourceSlot::Insert` names it; decision 3's rows give moving, removing and duplicating.

## Installments

Each installment lands alone with the full local gates and the tests named; the fakes are device-free test plug-ins (`test-support`) with a main bus and three extra outputs (mono, stereo, stereo) whose outputs carry distinct constant levels.

| # | What | A user can test | Tests |
|---|---|---|---|
| M1 | The `Plugin` output description and processing entry; the CLAP host's extra ports; the mix edge, buffers and their admission; `Track::audio_from`, the `plugin_outputs` need, the commands of 1.6 for one output; **New Track from Output ▸** on a CLAP instrument's card; the receiving track's input field showing its source; latency arrival (2.5); mute and solo (decision 5.1, 5.2); freeze and flatten of a source refused; the disconnected states for deletion and an emptied slot; **the stem rule of 5.5** for `file.bounce_stems` and the DAWproject export | Load a multi-output CLAP drum instrument, make tracks from its snare and hat outputs, put a compressor on the snare track, hear it; mute and solo behave as decision 5 says | each output reaches its own track at its level and nowhere else; an output no track takes costs no buffer and is never read; the receiving track is sample-aligned with the source's main output at Main with a latent instrument (delay compensation); the plan admission at the limit minus one byte and at the limit; save, reload, older-build need warning; deletion and undo reconnect; loop refusal; the allocation probe; with one source and three receivers, stems give four files: the source's main output alone and each receiver alone |
| M2 | The input picker's dropdown with its three sections; changing and clearing a source; **New Tracks for All Unused Outputs**; layout-change resolution and the 64-bus line (decisions 3, 6) | Move a track from the snare output to the kick output; change the plug-in's output setting and see a track go "No input" and come back | resolution by CLAP `id`; a width change maps channels; the "(previous)" choice restores; a 65-port fake is refused and offers nothing |
| M3 | The VST3 host: buses active while a route exists, with re-preparation on the plug-in main thread; activation from the session at load; `kIoChanged` (decision 4) | The same with a VST3 multi-output instrument; opening the saved session causes no dropout | the main bus keeps playing what it played until a route is made; freezing a receiver leaves its bus active (a fake that returns an inactive bus's sound to main shows no sound added to main); a load prepares the active set before the first block (no re-preparation counted); 64 and 65-plus bus fakes per #298 |
| M4 | The AU host's extra elements (macOS) | The same on macOS | as M1 for an AU fake |
| M5 | Freeze of a receiving track with its source kept running and its route kept active; flatten clears the field; Bounce in Place's note (decision 5) | Freeze the snare track; the snare does not reappear on the drum track's main output | the freeze render of a receiver with unity trim, no phase invert and no VCA equals its unfrozen playback; the frozen route keeps the bus active; the source's freeze and flatten stay refused with a frozen receiver; a hand-edited frozen source keeps an unfrozen receiver inert |
| M6 | Prerequisite: the saved `InsertKey` (decision 8); then insert effects' extra outputs (decision 8) | Split a drum bus with a transient splitter and process the transients on their own track | the tap's arrival equals the slot's accumulated latency; two instances of one splitter on a track are two sources; move, remove, duplicate and undo per decision 3; bypass state |

M1 is the user-testable first step and carries export correctness for what it exposes; M2 completes the surface the issue names. M3 and M4 can be built in parallel with M2 (host crates only, beside the shared trait); preparation and offline servicing in every installment go through ADR 0018's single plug-in main thread once that amendment is built. Later conflicts: `dsp/src/lib.rs` (the shared trait, so a full workspace test), `crates/mix` (graph, storage, routing), `crates/model` (the field and need), the three host crates, the mixer and Devices pane UI.

## Out of scope

- A channel matrix, or one output feeding several tracks (1.2).
- Built-in instruments with more than one output (ADR 0041 stands; per-pad routing stays Expand to rack).
- Extra outputs of an External Instrument, of a rack member, or of a MIDI effect.
- Multi-input plug-ins beyond today's sidechain key.
- Saving a plug-in's bus activation inside its state.

## Consequences

- Multi-output instruments work the way the issue describes: each extra output is a full aux track with its own fader, inserts, sends and automation, chosen in its input picker.
- The `Plugin` trait grows; built-ins are unaffected but the change touches a shared primitive, so its landing runs the full workspace test.
- A VST3 source re-prepares when a route to it is made or removed: the instrument and its receiving tracks fall silent until it is ready again, and held notes are cut.
- A source cannot be frozen or flattened while its outputs feed tracks; the receiving tracks can.
- Sessions that use outputs carry a `plugin_outputs` need; older builds warn and play those tracks from their kept bus.

## Alternatives rejected

- **A channel matrix on the instrument's strip** (assign any output to any bus). The issue and the maintainer chose the incumbents' shape instead; a matrix is a second routing surface beside the picker.
- **Every output as a hidden internal bus the user routes to an aux.** The same audio path with an extra object to name and manage; the picker on the aux already says what feeds it.
- **Activating every VST3 bus at load.** No re-preparation later, but some instruments move sound off the main bus when an extra bus is active, so loading a plug-in would change its main output unasked (decision 4.1).
- **Sub-strips owned by the instrument track** (deleted with it, not tracks of their own). Automation on them would be lost with the instrument, against "automation is precious", and they would need their own lifetime and save rules.
- **Freezing a source by printing every taken output.** Possible (one frozen file per output), but it ties the receiving tracks' audio to the source's frozen files and doubles the freeze machinery; freezing the receiving tracks covers the CPU case. Kept as Open question 3's alternative.

## Choices for the maintainer

Each was made where nothing settled it; the alternative is named.

1. **One output feeds at most one track** (1.2). Alternative: allow fan-out, each receiving track reading the same buffer.
2. **The receiving track is an ordinary aux track** (1.3). Alternative: a new track kind for plug-in outputs.
3. **The output is taken before the source strip's trim and inserts** (2.4). Alternative: after the source's trim (the incumbents' behavior is not established).
4. **A replaced plug-in disconnects its receiving tracks** rather than connecting them to whatever the new plug-in has at the same index (decision 3). Alternative: connect by index regardless of the plug-in.
5. **Unused outputs are silent**: nothing sums an untaken output into the main output; the plug-in decides what its main bus carries. Alternative: sum untaken outputs into the source's strip.
6. **Bounce in Place of a source prints its main output only**, with a note (5.5). Alternative: refuse it while outputs are taken.
7. **Naming and placement** of new receiving tracks: "<source> <output name>", after the source, the source's color (decision 7). Alternative: the output name alone.
8. **The VST3 re-preparation's silence** when a route is made or removed (4.2). Alternative: activate every bus at load (Alternatives rejected).
9. **CLAP ports stay active** (4.3), today's host policy, rather than using the optional activation extension. Alternative: activate on route as for VST3.
10. **Activation follows the route, not consumption** (4.1): a frozen, inactive or muted receiver keeps its bus active. Alternative: deactivate for frozen receivers (rejected: the sound would return to the main output).

## Open questions

1. **Does muting the source track silence its outputs too?** Recommended default: no, each strip mutes itself (5.1), so a user can mute the main mix of a drum instrument and keep its separated snare; a group or a VCA over the tracks mutes them all. Alternative: the source's mute silences every output (ADR 0065 6.1 made a MIDI source's mute stop its routes, for silent generator tracks; an audio source has no such case).
2. **Are new receiving tracks grouped with the source?** Recommended default: no, placed after it ungrouped (decision 7). Alternative: **New Track from Output** puts the source and its receiving tracks into a group (ADR 0024), so they fold and mute together.
3. **Freeze of a source.** Recommended default: refused while any output is taken (5.3). Alternative: the freeze prints the main output and every taken output to their own files, and the receiving tracks play those.

## Revision 2 responses (first judging round, 2026-12-10, REVISE with four criticals)

Each finding was checked against the code first and confirmed.

1. **Source identity** (confirmed: `AudioFrom` named a plug-in type; insert ids are not saved, `model/src/mixer.rs`). `AudioFrom` now names the instance (`SourceSlot::Instrument`, or from M6 `SourceSlot::Insert(InsertKey)`); `plugin` only detects replacement (1.5). Moving, removing, duplicating and undo are rows of decision 3. The saved `InsertKey` is a named prerequisite of M6 (decision 8).
2. **Activation versus consumption.** A VST3 bus is active while any track's route names it, frozen, inactive and muted receivers included (4.1); source freeze and flatten stay refused while a frozen receiver's route exists; a hand-edited frozen source keeps an unfrozen receiver inert until the source unfreezes (5.3).
3. **Freeze equality** (confirmed: ADR 0058 decision 15 disclaims it). The promise is narrowed: a receiver's freeze is decision 15's freeze; the M5 test compares only a receiver with unity trim, no phase invert and no VCA.
4. **Stems** (confirmed: `bounce_stems_with` selects audio, instrument and MIDI tracks and solos each, `engine/src/io/bounce.rs:241-268`; DAWproject's per-track renders likewise, `io/dawproject_export.rs:105-125`). One stem rule (5.5) lands in M1 with the receivers.
5. **Notes.** CLAP's optional activation extension and the rescan protocol for structural changes are stated (4.3); the re-preparation is described as what the user experiences, with no duration promise (4.2); preparation and offline servicing follow ADR 0018's single plug-in main thread (amendment 2026-12-09, accepted 2026-12-10, not built yet).

## Related

ADR 0065 (MIDI routing between tracks: the source, destination, field, need and disconnected-state shape reused here), ADR 0057 decision 7 (the MIDI effect chain's latency), ADR 0058 and its amendment for #614 (the gain path and lanes read at the compensated position), ADR 0041 (the Sampler's one output and Expand to rack), ADR 0034 (racks), ADR 0024 (groups), ADR 0018 (the plug-in host thread, where re-preparation runs), ADR 0015 (the route graph and delay compensation), ADR 0023 (`needs` markers), ADR 0027 (the real-time render). Issues #365, #298.
