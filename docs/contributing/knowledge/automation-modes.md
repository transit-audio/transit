# Automation modes

Read this before touching how the mix reads automation lanes, or how the UI's write pass records
them. Lanes, points and modes live in `crates/model/src/automation.rs`; the mix reads them in
`crates/mix/src/automation.rs` and `crates/mix/src/touch.rs`; the write pass is
`crates/ui-studio/src/automation/pass.rs`.

## The modes

| Mode | Reads the lane | Writes |
|---|---|---|
| Off | No | Nothing |
| Read | Yes | Nothing |
| Touch | Yes, except a parameter whose control is held (below) | The held control, while it is held |
| Latch | Yes | The moved control, from the first move until Stop or until the track leaves Latch |
| Write | Not the Volume lane | Volume while playing, and any other control while it is held |

The mode menu offers Off, Read, Touch, Latch and Write (Logic's terms). The model also has
TouchLatch and Trim, which the menu leaves out. The mode is the track's, for every lane, so it is
shown and set on the track header, left of A (#516, `crates/ui-studio/src/arrange/mode_chip.rs`;
also A's right-click menu and the track menu's Automation Mode submenu), never on a lane header.

## How long Latch holds a control (#847)

A touch latches one lane, and the lane is written until the first of two ends: Stop, or the track
leaving Latch (to Off, Read, Touch or Write, by the menu, a command or an Undo). After either,
nothing is written until a control is touched again, so a track that comes back to Latch in the
same pass waits. The rule is per lane, like the latch itself: a new touch of the fader resumes
Volume, and a Pan that was latched before waits for its own.

A loop, a locate and a punch-out (Record pressed again while playing) end no latch: playback goes
on. A locate while recording does, because it stops playback and starts a new recording pass. A
track whose take may be shifted is an exception: nothing is written on it while it records, and its
latches end there.

Where the latch ends, the lane has a vertical edge: the held value up to there, then the old curve.
Latch has no return ramp. The short ramp on release is Touch's.

A touch counts only if it is made in Latch, or still going on when the track enters it:

- A control the pointer holds when the track comes back is being touched.
- What is left of the last value of a plug-in editor or of a knob mapped to a plug-in parameter
  (`HOSTED_HOLD_S`) is not a touch when the track comes from Read or Off; its next value is. It is
  let go when the track enters Latch (`release_left_latches`, `pass.rs`) and at Stop. From Touch or
  Write the pass is writing that ride already, so it goes on into Latch without a gap.
- A drag whose control went away before the button came up ends with the button (`let_go`,
  `grab.rs`), so the next press is not its touch.

Stop ends the latches where it happens (`playback_stopped`, `pass.rs`), not when the write pass
next runs: a sequencer's restart sends Stop, Song Position and Continue together, and playback can
be under way again before that. `complete_stop` calls it for the simulated transport; with a Player,
the lifecycle entering Stopped does, which every Stop, natural end and fault goes through. A locate
while recording never enters Stopped, so the step that starts its new recording (`resume_check`)
calls it. The pass ends too, so the stretch after a restart is an undo step of its own; what the mix
reports after the old pass's Stopped report is not written.

TouchLatch, which the menu leaves out, counts as Latch.

Tests, in `crates/ui-studio/src/automation/`: `pass_gap_tests.rs` (from
`a_track_back_in_latch_waits_for_a_new_touch_on_each_lane` on), `pass_stop_tests.rs`, and with a
real mix `stamps_latch_tests.rs`.

## Leaving a session during a pass (#847)

A new document reuses the old one's track ids, so nothing of a running pass may reach it. Both
session resets (`reset_session` and the simulated one, `crates/ui-studio/src/host/admission.rs`)
call `discard` (`pass.rs`), which writes nothing: open holds, spans to thin, touches, latches and the
mix's pending reports go. New, Open, Close, Revert, an opened DAWproject and a crash recovery all go
through `Engine::replace_session` and so through that reset, which also clears the undo history: no
Undo crosses a session. With a Player the old audio plays until the reset's Stop is in; until then
the write pass treats playback as stopped.

What was played stays in the session it was played in. New, Open and Quit count a running pass as an
unsaved change (`unfinished`), and the save question stops playback, as it does for a take, and
shows only once the pass is written (`question_waits`). A command that replaces the session without
asking (the control channel) drops the pass with the other unsaved changes.

Tests: `crates/ui-studio/src/automation/pass_swap_tests.rs`.

## A pass replaces only what it writes (#826)

A lane's run ends where the lane stops being written: its track leaves the mode, a control other
than the fader is let go in Write, a Touch control is released. A control that was still up to
there is written up to there, since Write and Latch replace what they run over. The lane's next
point in the same pass starts a new run, so the automation between the two runs stays as it was.
For the lanes the mix stamps (Volume, the trim lane, Mute) the mix reports the end
(`end_unnamed`, `crates/mix/src/write_stamp.rs`); for the others the pass ends it (`end_runs`,
`pass.rs`): at its next write step when the track is still in its mode, and when the track left its
writing mode, at once from the header's mode menu (`end_track_runs`) or in the next frame after a command.

Tests: `crates/ui-studio/src/automation/pass_gap_tests.rs`, and with a real mix
`stamps_mix_tests.rs` `bus_tracks_written_through_a_real_mix_keep_their_runs_and_their_gaps`.

## A pass is one undo step (#847)

The write pass holds the engine's merge while it runs (`Engine::hold_merge`). What joins its step:
the points, the thinning, and the controls of the tracks being written (Mute, Solo, Record Arm, and
every fader, pan, send, device parameter, MIDI effect value and rack macro move, with resets and
device presets). What does not is its own step below the pass's, so Undo takes the whole pass
first:

- any other command sent through `StudioApp::run` (`run_in_pass`, `Engine::execute_beside_merge`);
- a gesture on a control of a track that is not being written, and on any track a device edit no
  lane records: a rack's zones and macro ranges, the Sampler's pads and zones (`run_beside_pass`,
  `Engine::execute_merged_beside`);
- automation points dragged, added or deleted by hand, on the written lane too
  (`execute_point_edit`).

Code that lets a control go calls `StudioApp::end_gesture`, never `Engine::end_merge`: during a
pass it ends only a gesture beside the pass. A plug-in's own editor gives the app no pointer, so
its run of values counts as one gesture until `HOSTED_HOLD_S` after the last (`hosted_touch`), with
or without a pass. When a step goes below the pass's, `pass_revert` works out the document the
pass's step gives back: a control kind added to the pass must be added there. A track that leaves
its mode while others go on names the pass's step and leaves it open. An Undo or a Redo during a
pass ends its step.

Not covered, still splitting the pass:

- edits that end the merge around their own commands (`Engine::end_merge`): notes and controllers
  in the piano roll, fades and grouping (`composite`), the clip tools and Join, deleting tracks,
  removing unused buses, a track's width, New FX Channel, a new instrument track from the browser,
  an import landing, swapping or clearing Sampler pads, the Touch return ramp;
- the tempo (drag, wheel, typed) and the meter; a tempo drag brought back to its start keeps the
  automation written meanwhile;
- commands sent through `execute_ui` (saving a device preset, a hosted plug-in's preset or state,
  Sampler group and slice edits);
- a take placed at a punch-out while the pass goes on.

Tests: `pass_step_tests.rs`, `pass_release_tests.rs`, `pass_gesture_tests.rs`,
`stamps_r12_tests.rs` and `stamps_r15_tests.rs` in `crates/ui-studio/src/automation/`, and
`crates/engine/src/merge_tests.rs`.

## Touch suspends the lane while a control is held (#188)

Convention: Logic and Ableton agree. In Logic's Touch mode a touched control replaces its
automation for as long as it is held; on release the parameter returns to the recorded automation
over the Ramp Time set in Logic's Automation settings (Logic Pro User Guide, "Automation modes"
and "Automation settings"). Ableton Live, recording automation with the mouse, records only while
the button is held and lets the existing envelope play again from the release, which its manual
names "touch" behavior (Live Reference Manual, "Automation and Editing Envelopes",
https://www.ableton.com/en/manual/automation-and-editing-envelopes/); Live returns without a ramp.
transit follows both, with a short return ramp as in Logic. Latch and Write are unchanged.

How it works:

- The UI knows what is held: a mixer or header gesture while the pointer is down, or a plug-in
  parameter a hosted editor sent less than `HOSTED_HOLD_S` ago. Every frame, playing or not,
  `sync_touched` (`pass.rs`) hands the parameters held on Touch tracks to `Engine::set_touched`,
  which sets `Mixer::touched`. That field is runtime state like `record_arm` (ADR 0011): never
  saved, no undo step, not dirty, kept across undo and redo, and setting it does not end a running
  gesture or write pass. The changed document reaches the audio thread with the next publish, the
  same path every control move already takes.
- The mix does not read a held parameter's lane: Volume, Pan, send level, insert and instrument
  parameters and the trim lane give the control's static value while
  `touch::held(track, param)` is true (Touch and listed in `touched`). The write pass keeps writing
  the held value as before.
- Each strip keeps a fixed table of held and returning parameters (`TouchRamps`, 8 slots, plain
  `Copy` data). `render_active` updates it once per block before anything reads automation; a
  parameter that was held and no longer is starts its return at that block's first sample. Its
  value is linear from the static value to the lane's value, the lane's weight going from 0 at the
  release to 1 after the session's configured return time (default 9,600 samples at 48 kHz),
  counted in samples the strip rendered (ADR 0058 slice G1: the strip notes what it rendered, and
  the next block's update advances by that, so a block whose preparation skipped the strip loses
  none). The table moves with the strip into new plan tables (`move_strip`). No allocation, no lock.
- The track and master faders, the trim lane and a VCA's fader blend the return per sample in `f64`
  (ADR 0058 slice G1, decision 8): while a return runs the level is converted exactly at every
  sample; otherwise it follows the lanes by anchored geometric stepping (decision 17's fallback,
  which G1 landed with: one exact conversion at every breakpoint and every 64th timeline sample, one
  multiply per sample between, within one rounding step of the exact level and identical at every
  buffer size). A send's level does the same (ADR 0058 slice G2 and its amendment: per sample while
  its return runs, stepped by the same anchored chain otherwise, a piece whose point values exceed
  2^20 dB in magnitude evaluated per sample). A pan returns per matrix row, each parameter on its
  own weight (`Pan(0)`, `Pan(1)` and each `SendPan(i)`): the row blends from the pan law of the held
  value to the row's knot interpolation, in coefficient space (decisions 8 and 10). Mute and send
  mute have no return: a held Mute or SendMute lane is not read, and the gate ramps over 5 ms.
  Plug-in parameters return in block steps (the block-start value, today's `f32` blend), and the
  lane's breakpoints go out at their offsets again from the ramp's end.

Switching a Touch track to Read or Latch while a control is held counts as a release: the
parameter ramps back to its lane in the new mode. (Write leaves the Volume lane unread, as always.)

File > Session Settings > Automation exposes **Touch return ramp**, Logic's **Ramp Time** (#223).
It is saved with the project as `Session::touch_return_ms`, a `u16` integer in milliseconds:
0 to 2000, default 200 (`TOUCH_RETURN_S` remains the default in seconds). Old session files
default to 200 ms; loaded values above the range are clamped. Zero returns immediately.
The immutable session snapshot reaches the mix through the existing plan publication path;
changes take effect at the next plan swap. A release captures its duration, so a return already
running finishes at its original duration. The duration is rounded to samples at the render
target's rate; faders, pans, sends and plug-ins keep the evaluation described above.

Not covered:

- A VCA master's fader read from a member strip is suspended while held but has no return ramp
  there (its ramp table lives on the VCA's own strip).
- Mute lanes are not suspended (no mixer control holds them).
- A Mute lane on a group or a VCA reaches every track its button reaches (ADR 0058 decision 6): the
  plan holds the lanes that reach each track merged into one (`crates/mix/src/compile/mute_lanes.rs`).
- Past 8 parameters held at once on one track, the extra ones are still not read while held but
  return without a ramp.
- The UI's control shows the lane's value again as soon as it is released, while the audio returns
  over the ramp.
- A strip that cannot move into a new plan's tables (it is rebuilt) starts with a fresh ramp table:
  a return running at that moment is lost and the lane applies at once; holds still work, since
  they read `Mixer::touched` directly.
- A strip still out with a render worker at a block's start (ADR 0029) does not update its table
  that block; the samples it renders are still counted, so the return loses none of them.
- `sync_touched` reports at most `MAX_HELD` (64) held parameters per track, the newest; older
  touches past it count as released.

Tests: `crates/mix/src/touch_tests.rs` (block-driven, measured in samples, no clock),
`crates/engine/src/lib.rs` `a_held_control_is_runtime_state`, and
`crates/ui-studio/src/automation/pass_tests.rs`
`holding_a_control_on_a_touch_track_tells_the_engine_until_release`.

## A hosted parameter driven only by a lane (#296)

A hosted plug-in's stored map holds only the parameters set statically, so a lane may be the only
place a parameter appears. While a lane (or a rack macro) rules such a parameter the mix sends
its value; when the lane is removed or the mode is Off the parameter keeps the last value it was
sent, because there is no static value to return to (Ableton and Logic leave a parameter where it
is in the same case). A lane on a parameter the slot's plug-in does not have, kept after the
plug-in was replaced, is skipped and never blocks the slot's parameter confirmation.
