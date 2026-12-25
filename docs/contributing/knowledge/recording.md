# Recording

A lost take is a merge-blocking defect. Treat every change here as high risk.

- **Capture:** `crates/playback/src/record.rs` opens the input stream with the most channels the
  device offers and hands frames to the plan bridge (`plan_bridge.rs`) for monitoring and takes.
- **Record-start latch:** `crates/playback/src/record/start.rs`. A start is a prepared operation
  with a `Ticket` (engine epoch plus a non-wrapping sequence). The audio side marks it started when
  the applied action runs, not when the UI asks, so the take's start frame is the real one. A
  delayed or cancelled ticket can never start a later take. `start/mapping.rs` maps the start to
  the session position.
- **No-clock latch:** a record pass does not need a validated output clock map. MIDI-only passes latch on the output frame; duplex audio aligns by input frame ordinal within one block. At a converted rate the latch is the converter's lead after the next consumed output frame, and the ordinal moves by the same lead (#725).
  With no validated clock after 1 s the start fails with a plain-English message, never raw Debug text.
- **Placement:** takes are placed from the latched device frame and the clock fit, not from the
  time the user pressed the key (`clocks.md`).
- **Input selection:** monitoring and recording must resolve an input path the same way
  (`crates/engine/src/io.rs`; known issue list for gaps).
- **Data safety:** take data is the user's work. Never add a path that can discard captured frames
  on stop, device loss or a full buffer without surfacing it; cap allocations, but never by dropping
  a take silently.
- **MIDI recording:** `crates/playback/src/midi_capture.rs` is a preallocated lock-free ring (64Ki
  events, a reserve kept for note-offs) the audio thread fills with each admitted live event and its
  device frame; the ring is shared by all tracks, and a full ring drops the event and counts it
  (surfaced as events lost). The same record-start latch and `start/mapping.rs` map frames to the
  session, so a MIDI take lines up with an audio take. `crates/engine/src/midi_take.rs` assembles
  takes at Stop: pairs note-ons with note-offs, converts to ticks, merges an overdub into the one
  clip under the pass, duplicates the playlist when several clips are in the way, and makes one
  playlist per loop pass. With Cycle on, Record always loops and stacks takes (one per lap until Stop; no
  separate Loop Record option, ADR 0026). A recording that started before the loop end and ran past it while
  Cycle was on is cut at each wrap into one clip per lap; a note held across the loop end is cut
  there and resumes at offset zero in the next lap with the same pitch and velocity, repeating
  at each wrap until the real release. Each loop lap stays exactly loop-length; a release exactly
  at the loop end produces no remainder. Journal recovery uses the same rule. Audio takes are cut by
  the same laps (`crates/engine/src/take_laps.rs`, shared with `build_wrapping`, #567): the host
  writes the take's loop into the plan (`Recording::cycle`), so Stop and crash recovery cut an audio
  take that ran past the loop end exactly as its MIDI. Every track of a pass is cut through one
  pass end (`Recording::end`, set by the host at Stop from the Stop position, the take files and
  the last MIDI event; `io::pass_end` works it out from the take files and journal for crash
  recovery), so audio and MIDI agree on whether the transport wrapped. A pass records at most
  `take_laps::MAX_LAPS` (10,000) laps. Once a frame on the control side, the host reads how far
  the pass has run from an unwrapped clock (`Player::samples_since`: the output frames the audio
  thread consumed since the latch, one relaxed store per consumed-progress publication (at render
  boundaries, including zero-progress calls, and at the end of each conversion chunk) beside the
  position; recording runs at 1x only (Record refused at another speed, Half-Speed refused while
  recording); the
  simulated transport counts its own wraps in `sim_laps`), counts completed laps with
  `take_laps::completed` and, at the first check that sees the limit, ends the recording like
  Record pressed again (`end_recording_at_lap_limit`), saying so on the status line and in the
  log (#522). Every lap is a take; what was recorded after the last wrap is one more lap window
  under the ordinary partial-lap rules. The cut never drops a lap: a pass that reaches lap 10,001
  keeps laps 0 to 9,999 as takes and everything from lap 10,000 on as one longer final take, said
  in the engine's messages. The short-lap summary counts take files from `Engine::short_laps`,
  never from the 100-entry message list. The host ends the status line
  with the lap notes of the pass (`report_lap_notes`), after Stop and after crash recovery. A last
  audio lap shorter than an eighth of the loop (`take_pieces` in `io/recording.rs`: fewer frames
  than the loop length / 8; the first lap is always a take) is still no take, but is said, naming
  the take file that keeps its frames (#634). The rule was inherited, and ADR 0026 records no
  reason for it. What it does: a Stop pressed just after a wrap makes no sliver take, which as the
  newest take would play over the start of the last whole lap. Making it a take instead is left
  open in ADR 0026. While a pass records, the arrangement draws only the lap under way, from the
  loop start after each wrap (`take_laps::live`, the same laps the takes are cut by). The first
  MIDI take of a pass goes on the playlist the track plays, as the first audio take does. Placing
  the takes on Stop costs work quadratic in the lap count per track, which is why there is a limit
  (ADR 0026, lap limit amendment).
- **Count-in pickups** (#327, Logic's behavior; ADR 0026 amendment): the audio thread also
  captures MIDI while a record count-in runs (`service_midi` in `player/audio.rs`), stamped with the
  device output frame like any captured event. That frame runs on through the count-in to the
  latch, so a pickup comes out before the latch (negative) in `MidiTake::timed` and
  `midi_journal::Journal::events`, both clamped so nothing lands before session sample 0.
  `midi_take::build_wrapping` starts the first clip of the pass at the earliest note-on before the
  latch (`pickup`), else at the latch exactly as before; releases and controllers before the latch
  without a pickup are still dropped. No journal field was added. A punch keeps its range (no
  pickups). `ui.inspect` reports the running pass as `recording_pass` (`record_start`, `count_in`,
  `capture_start`). Tests: `midi_pickup_tests.rs` (ui-studio), the pickup tests in
  `midi_take.rs`, `midi_journal.rs` and `player/audio/midi/tests.rs`.
- **Take stacks** (#25, [ADR 0039](../../adr/0039-takes-and-comping.md)): after placing passes,
  both recorders call `crate::takes::settle_new_takes`: the track plays the playlist it played
  before the passes (never the last pass's playlist alone, which silenced the rest of the track),
  the passes get take numbers (`Clip::take`) after the material they cover, and each pass is made
  to play in turn so the newest is on top. Material a take covers is numbered by
  `takes::number_covered` right after the playlist duplicate, inside the same "Record" step (never
  before it: `squash_undo` keeps the oldest snapshot). Audio cycle recordings over clips duplicate
  the playlist like MIDI ones. Choosing a take moves clips between playlists (`takes::activate_clip`);
  the mix still reads only the active playlist.
- **Cycle changed during a take** (#81): a pass keeps the loop it started with until Stop
  (`StudioApp::take_cycle`); laps and MIDI clips are cut by it, and the player is not retargeted
  meanwhile. Cycle turned on mid-take plays straight through with no lap cuts; turned off, the
  take keeps looping. The change reaches the transport when the take ends, if it is still running.
- **MIDI take journal:** `crates/engine/src/midi_journal.rs`. The control thread appends each drained event (newline JSON, header with the latch and plan first, flushed every 250 ms and at Stop) to `<Audio Files>/<session>_<stamp>.midijournal`, never the audio thread; a clean Stop deletes it.
  A crash leaves it named in the autosave's `recording.json`; the next launch's recovery prompt rebuilds `<Track>_recovered` through `midi_take::build`, and Discard deletes it.
  The header's `loop_range` is the loop the take recorded under (`take_cycle`, #85), `None` if it played straight through. Recovery cuts one clip per lap by that loop (ADR 0026: one take per lap, the partial last lap kept, a held note continued across each wrap) and never reads the session's Cycle state at recovery time, so a Cycle or region edit mid-take before a crash changes nothing. Tests: `recovery_cuts_laps_by_the_loop_the_take_recorded_with_not_the_cycle_state_now` and the controller and straight-through cases beside it in `midi_journal.rs`.

Tests: `crates/engine/tests/recorded_takes/recording.rs`, `crates/playback/tests/monitor_contract.rs`,
`crates/playback/tests/publication_contract.rs`.
