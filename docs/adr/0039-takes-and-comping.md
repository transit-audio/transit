<!-- transit-index
title: Takes and comping: a take stack is clips across a track's playlists that overlap and hold two takes (copies of active clips excluded); `Clip::take` numbers takes; the active take is the one on the active playlist (all the mix renders), and choosing a take moves its clip there and what it replaces to its playlist (`takes.set_active`, one undo step); recording keeps the track's own playlist playing with the newest pass on top and opens the lanes after cycle recording; `takes.flatten`, `takes.delete`, `takes.list`; lanes per take, newest on top (Logic Take Folder, Live 11 Take Lanes); amendment 2026-12-06 (proposed): swipe comping as the take choice over a range (`takes.comp`), one take number per recording pass, comp crossfades as a recorded exception to "no unasked processing", the edit group comps together, lane audition
-->
# ADR 0039: Takes and comping: take stacks, the active take, take lanes and Flatten

- **Status:** proposed 2026-10-31 (#25 slice 1); amendment 2026-12-06 proposed: swipe comping (#25 slice 2), see the amendment at the end
- **Date:** 2026-10-31
- **Implementation:** #317 landed derived played-span labels in take-lane headers and take numbers in arrangement clip labels. The amendment of 2026-12-06 has four slices, none started.
- **Reopen when:** a user asks for saved alternate comps (several comps of one stack to switch between), which needs a comp kept apart from the takes (**Amended 2026-12-06**: this replaces "swipe comping lands", which the amendment answers); a user needs a take's material to play on two tracks at once; the "copy of a clip on the active playlist is no take" rule hides a take someone recorded on purpose; or a comp crossfade is heard as a defect on material where a hard cut was wanted and the Off setting is not enough.

## Context

Cycle recording keeps a take per lap ([ADR 0026](0026-cycle-recording-stacks-takes.md)), and recording over clips keeps the old clips as the previous take: both are stored as track playlists (plan 06, L8). Two things were implicit. Which take plays was the whole track's active playlist, so choosing a take switched every clip of the track; and after cycle recording the track played the last lap's playlist, which held only that lap, so the rest of the track went silent. A clip under the loop of an audio cycle recording was cut away. The take lanes showed one lane per playlist and could only switch the whole track or keep one playlist.

Convention (transit follows what Ableton and Logic agree on): Logic's Take Folder (takes stacked under the track, click a take to make it the one that plays, Quick Swipe Comping, Flatten) and Ableton's Take Lanes (Live 11: Show Take Lanes under the track, a lane per pass, click a take to make it the main clip, highlight a range to comp, Flatten). Both agree on lanes under the track, one per take; a click on a take makes it play for that region; Flatten keeps what plays and removes the other takes. After cycle recording, Logic opens the take folder and Live shows the lanes, with the newest take playing.

## Decision

1. **A take stack** is a set of clips across a track's playlists that overlap in time (transitively) and hold at least two takes on at least two playlists (`Track::take_stacks`). A clip on another playlist that equals one on the active playlist in everything but its id is no take: Duplicate Playlist does not stack the whole track.
2. **A take** is identified by its number, `Clip::take` (optional, written only when set, so files without stacks are unchanged). Recording writes it: the material a take is recorded over becomes take 1 (the whole old clip, as Logic keeps it), each pass the next number. A clip without a number belongs to its playlist's untagged take, numbered with the lowest number no tagged take uses, in playlist order (older sessions); a take command writes those numbers before it moves anything.
3. **The active take is explicit in the data:** it is the take on the active playlist, which is all the mix renders (verified: the mix reads only `Track::clips()`). Making a take play (`takes.set_active {track, clip}` or `{track, take, stack?}`, one undo step) moves its clip onto the active playlist and the material it replaces, cut at the clip's edges, onto the clip's playlist. Nothing is copied or lost, numbers stay, so lanes stay put. A shorter take plays over its own range with the longer take around it (Live's main lane, Logic's comp); the stack's active take is the one that plays most of it. Choosing a take back over its own pieces joins them into one clip again when they are exactly what the cut made (checked by splitting the joined clip again), so MIDI notes that crossed a cut and fades that a cut clamped come back whole and the take renders as before it was cut; the pieces keep the whole take's fade lengths for that (`Clip::whole_fades`, optional, written only when set).
4. **After recording,** the track plays the playlist it played before the passes, and each pass is made to play in turn, so the newest plays over its range (a partial last lap: the lap before it plays after it). An audio cycle recording over clips now duplicates the playlist first, as MIDI did, so the clip under the loop is take 1. After cycle recording the track's take lanes open.
5. **Flatten** (`takes.flatten {track, stack?}`, one undo step) keeps what plays in the stack (or all stacks), removes the other takes' clips, clears the numbers of what stays, and removes the playlists it emptied. **Delete Take** (`takes.delete {track, take, stack?}`) removes a take that does not play and refuses one that does. `takes.list` reports the stacks. Every take command except `takes.list` is refused on a frozen track before any change, even one that would only touch material that does not play: unfreeze first.
6. **Take lanes** (view state): one lane per take number, newest on top, under the track at a fixed lane height; the take's clips dimmed where another take plays and highlighted where it plays. A click on a lane's clip makes its take play there; a click on the lane's label makes the take play in every stack it has material in; the lane menu has Flatten Takes and Delete Take. The header's T button and the track menu show or hide the lanes; the track and clip menus have Flatten Takes. No new keys.

## Consequences

- Choosing a take never silences the rest of the track; old sessions' takes number themselves from playlist order.
- Playlists stay the storage, so Pro Tools style playlist commands keep working; after a take change a non-active playlist holds a mix of takes, which only the playlist selector shows.
- Cost: `Track::take_stacks` sorts the track's clips and groups them (O(n log n) per track; the copy check compares only clips that start together, field by field, cloning nothing). The arrange view asks for it several times a frame per track, so the UI caches it per track for the document revision (`TakeCache`, keyed on the engine's revision and the document's address): a frame with no edit recomputes nothing.
- Known limit: hand-made alternate playlists with overlapping clips (the playlist workflow) show as take stacks and take lanes. Choosing a take there moves material between those playlists; it is one undo step and nothing is lost.
- Known limit: pieces are joined only by the rule in decision 3 (exactly what a take cut made, the take chosen back over them). A piece edited after the cut stays apart. Swipe comping (ranges across takes with crossfades) is slice 2.
- Swipe comping, take names and colors, lane order and audition (per-lane solo) are slice 2. No recording time is stored, so lanes are labeled by number only.

## Migration

On open, a pre-slice-1 track whose active playlist holds only the newest lap of an unnumbered
take stack is migrated (#249). Detection uses `Track::take_stacks`, including its range and
`same_material` copy rules; numbered stacks, lone clips, duplicate playlists and an older
selected take stay unchanged. The earliest playlist participating in that stack becomes active,
the takes receive numbers in playlist order, and each lap is made to play in order through the
ordinary take cut/join operations. The newest lap plays over its range, the preceding lap plays
around a partial final lap, and material outside the stack stays on the original playlist.
No recording timestamp or original-playlist marker exists in these files: playlist order is the
evidence available, and a hand-made alternate playlist with this same shape also qualifies.

All migrated tracks form one **Migrate takes** undo step; the session opens modified and undo
restores the loaded shape. The load report names each track and says **N track(s) recorded with
an earlier build now show their laps as takes** in the status line. Frozen tracks are left alone
and reported. A file with no eligible track opens unmodified, and saving a migrated file makes
later opens unchanged. The corpus fixture `v0.5.1-pre-take-lanes.transit` pins the old shape;
`v0.6.0-takes.transit` and an ordinary session keep their bytes through load and save.

## Alternatives considered

- **Copy the chosen take onto a comp lane (Live's main lane holds copies).** Duplicates every chosen clip and needs a link back to its take; moving keeps one copy of each clip.
- **Keep the whole-playlist switch.** It is what silenced the rest of the track.
- **Number takes per playlist without a field.** Numbers would move when clips move between playlists.

## Amendment 2026-12-06: swipe comping (#25 slice 2)

Proposed 2026-12-06; not judged, not accepted. It adds to decisions 1 to 6 and changes none of them except
where a rule below says **Amended**. The maintainer decided the direction on 2026-12-05 ("do what Logic
does for swipe comping", read with the rule that workflow follows what Ableton and Logic agree on); the
decisions he made are marked **(maintainer)**, the rest are this record's and are listed at the end for him
to overturn. Each rule carries its own reason; "the convention Logic and Live share" accompanies a reason,
never replaces one. Facts about the code were read at `main` 2b407fcf; paths are under `crates/`.

### Context: what the code does today

- **Choosing a take is a move, not a copy.** `takes::activate_clip` (`engine/src/takes.rs:45-81`) cuts
  the active playlist at the clip's edges (`takes_join.rs:35-62`, `cut`, which splits only the active
  playlist), moves the active clips inside the clip's range onto the clip's playlist, moves the clip onto
  the active playlist, and rejoins pieces at the two edges (`takes_join.rs:141-168`).
- **Rejoining needs pieces that touch.** `run` (`takes_join.rs:120-136`) collects only pieces whose
  edges meet exactly (`c.end() == at`, `c.start == at`), and `join` (`:73-117`) accepts a run only when
  splitting the joined clip again gives the pieces back. A crossfade is an overlap
  (`edit::create_fades`, `engine/src/edit.rs:924-975`, extends both clips into each other's handles),
  so a crossfaded junction is never a rejoin candidate, and `activate_clip`'s inside test
  (`takes.rs:59`) leaves an extended neighbor where it is. `edit::delete_fades` (`edit.rs:978-1006`)
  trims an overlap back to its midpoint, which restores the original junction only when the overlap was
  centered on it.
- **Take numbers are per track.** `settle_new_takes` and `number_covered` (`takes.rs:229-298`) number a
  pass's clips as one more than the highest number on that track over the span. They are called once per
  track from `engine/src/io/recording.rs:260` and `:307`, `engine/src/midi_take.rs:351` and `:382`, and
  `engine/src/cmd/slice_to_midi.rs:313` and `:321`. A single new clip over nothing gets no number
  (`takes.rs:287-289`). The number is the index among the clips the track placed, not the lap: a MIDI
  lap with no events places nothing (`midi_take.rs:273-275`), so the laps after it number one lower than
  the audio laps of the same pass. An audio lap shorter than an eighth of the loop is dropped
  (`recording.rs:402-405`) while MIDI keeps it. A MIDI pass that is not looped and covers exactly one clip
  merges into it (`midi_take.rs:343-346`) and makes no take.
- **The status take count divides.** The pass report computes `ids.len() / tracks`
  (`ui-studio/src/host/recording.rs:737` for MIDI, `:807` for audio), so uneven lap counts across tracks
  give a wrong "Recorded N takes".
- **Edit groups.** `track.group` (Track > Edit Group…, `engine/src/cmd/track.rs:19`) stores a
  `Group` with `edit` and `active` flags (`model/src/markers.rs:45-58`); `track.group_toggle`
  (`track.rs:21`) toggles `active`. In the engine only `edit.select` expands an edit group, inline
  (`engine/src/cmd/edit.rs:484-492`); `takes.flatten` accepts `tracks` but does not expand groups
  (`cmd/mod.rs:314-332`).
- **Snap bypass is Shift today.** Clip moves and trims pass `m.shift` as "free" (`ui-studio/src/arrange.rs:622`,
  `:634`, `:639`), as do file drops (`drops.rs:162`) and the loop bar (`loopbar.rs:91`). Alt and
  Ctrl/Cmd make a clip drag copy (`arrange.rs:564-568`, `drag_copies`); Alt is "fine" or "this side only"
  on fade handles (`fades.rs:279`, `:204`).
- **Lanes take clicks only.** `arrange/take_lanes.rs:126` and `:140` sense `Sense::click()`; the lanes
  are drawn after the timeline's input (`:22`). The UI caches `Track::take_stacks` per document revision
  (`TakeCache`, `ui-studio/src/takes.rs:26-52`).
- **Refusals reach the status line with their command.** A failed take command sets the status line to
  the engine error's text (`ui-studio/src/takes.rs`, `take_run`; `frame_logic.rs:202-205`), which for a
  parameter refusal is "bad parameters for \`takes.…\`: <reason>" (`engine/src/lib.rs:69-83`). Every
  refusal text below is the `<reason>`, shown after that prefix as today's take commands show theirs.
- **The Player compiles any session it is given.** `Player::update_session(Arc<Session>)`
  (`playback/src/player/device.rs:195`, `runtime.rs:121-140`) compiles a plan on the control side from
  the session it receives (`mix/src/compile.rs:607`); nothing requires that session to be the document.
  The host publishes `engine.session_arc()` and skips republication while the Player already holds it
  (`ui-studio/src/host/plugin_state.rs:28-37`). Two readers compare the Player's session with the
  document: the state-job wait (`host/state_guard.rs:275`, `Player::plays`) and the plug-in header's
  delivery check (`plugin_header.rs:430`).

### A. Swipe comping is the take choice over a range (maintainer)

1. **Storage.** A swipe of take *n* over `[a, b)` on a track is decision 3's take choice applied to a
   time range: every playlist of the track is cut at the range's edges, take *n*'s pieces inside the
   range move onto the active playlist, what played there moves to the playlist those pieces came from,
   and pieces that meet again rejoin by decision 3's rule. The comp is what the active playlist plays.
   No field is added to clips or tracks, the session format does not change, and nothing is migrated.
   Reason: one source of truth (the active playlist), so the mix, Flatten, Delete Take, undo and the file
   need no change, and a comp is made of the same operation users already have. Saved alternate comps
   are out of scope; the reopen clause names them.
2. **The command.** `takes.comp {track | tracks, take, start, end, exact?: false}`, label "Comp Take",
   one undo step, reply `{changed, tracks: [id], skipped: [id], segments: [[start, end]]}` (`segments`:
   the sub-ranges actually changed, after section D's clipping and absorption). Until slice 3, `tracks`
   with more than one track is refused ("comp one track at a time") and `exact` is ignored. Refusals,
   checked in this order before anything changes:
   - a frozen track: `EngineError::TrackFrozen` ("Track is frozen; unfreeze to edit");
   - "\`take\`, \`start\` and \`end\` are required";
   - "the range is empty" (`start >= end`);
   - "{track} has no takes in that range" (no take stack of the track overlaps `[start, end)`);
   - "{track} has no take {n} in that range" (stacks overlap, take *n* has no material there).
   A swipe over a range where take *n* already plays everywhere it has material succeeds with
   `changed: false` and leaves no undo step (the existing `edit` helper in `engine/src/cmd/takes.rs:57-64`
   keeps a copy only when it changed).
3. **The operation, on one track,** in a new `engine/src/takes_comp.rs` (`takes.rs` is 305 lines; the
   crossfade code of section C goes in `engine/src/takes_xfade.rs`, since `edit.rs` is at 1,213):
   1. Write the numbers of every stack overlapping the range (`takes::materialize`).
   2. Compute the segments: `[a, b)` intersected with the union of take *n*'s clips on playlists other
      than the active one, then section D's minimum-segment rules. No segment: return unchanged.
   3. Lift the comp crossfades of every stack overlapping `[a, b)` (section C.3).
   4. Cut every playlist of the track at each segment edge: `cut_at(s, track, playlist, at)`, the
      existing `cut` generalized from the active playlist to any playlist index, keeping its whole-fade
      bookkeeping (`keep_whole`). `cut` becomes a call of it for the active playlist.
   5. For each take *n* clip now inside a segment and not on the active playlist, in time order, run
      `activate_clip`.
   6. Rejoin at every segment edge on the active playlist and on each playlist a piece came from.
   7. Lay comp crossfades (section C.4) at the track's junctions in the stacks touched.
4. **Choosing a take keeps working (Amended decision 3).** `takes.set_active` (the click on a dimmed
   clip and on a lane label) and recording's settle step make no comp crossfades, but around their own
   edit they lift and lay back existing comp crossfades in the stacks they touch (steps 3 and 7 with no
   new junction getting one), so neither ever leaves a fade inside a take. Reason: section C's exception
   is bounded to boundaries a swipe makes; a whole-take choice is today's behavior and stays a hard
   junction.
5. **MIDI takes.** The same operation. A note belongs to the piece it starts in (the existing
   partition of `edit::split_clip`, `edit.rs:36-70`, which ADR 0052 decision 17.5 keeps): a note of the
   left take that crosses a boundary sounds until the boundary (playback cuts every note at its clip's
   end, `mix/src/midi.rs:272`) and keeps its stored length; a note of the right take that started before
   the boundary does not sound. Choosing the left take back over the boundary rejoins the pieces and the
   note sounds whole again. MIDI boundaries get no crossfade. Reasons: the attack is the performance the
   user picked from the left take; starting the right take's held notes at the boundary would sound
   attacks nobody played; and keeping the stored length is what lets the rejoin restore the note.
6. **Takes shorter than the range.** Only the segments take *n* covers change; around and between them
   what played stays. A boundary is never made where take *n* has no material.
7. **Interactions.**
   - **Flatten** keeps what plays, crossfades included (they are overlaps on the active playlist), and
     clears the numbers of what stays, as decision 5 says; after it the crossfades are ordinary
     crossfades.
   - **Delete Take** refuses a take that plays anywhere in the stack (decision 5, `takes.rs:201-203`), so a
     take with comp pieces on the active playlist is refused with today's text.
   - **Re-recording after comping:** the new pass plays over its own range (decision 4, unchanged), the
     comp pieces it replaces move to the new take's playlist with their numbers, and nothing is lost.
     Comp crossfades whose junctions leave the active playlist are not kept; the old comp is not saved.
   - **Editing a take after comping:** a piece on the active playlist is the take's own clip, so a gain,
     trim, fade or move edits the take. A piece edited after its cut no longer rejoins (the known limit of
     decision 3, unchanged). A tempo change can only prevent a MIDI rejoin, never cause a wrong one:
     `join` accepts a run only when re-splitting gives the pieces back.
   - **Frozen tracks:** every comp command is refused before any change, as decision 5 refuses take
     commands.

### B. One take number per recording pass (maintainer; slice 1)

1. **A pass** is one placement of a recording by the host (`StudioApp::place_pass`,
   `ui-studio/src/host/recording.rs:466`): from the record latch to Stop, or to a take-safe locate that
   resumes recording, which places what came before it as its own pass. Each cycle lap of a pass is its
   own take: lap *k* (0-based, the index `take_laps::laps` gives, `engine/src/take_laps.rs:59`, shared by
   audio and MIDI since #567) gets number `first + k`.
2. **The pass's tracks** are the tracks the pass places at least one clip on, audio and MIDI. A MIDI track
   whose pass merges into a single clip (`midi_take.rs:343-346`) places no new take: it is not a pass
   track and its clip keeps its number.
3. **`first`** is computed once, before the pass places anything, by a new pure function
   `takes::pass_first(s: &Session, tracks: &[TrackId], span: Range) -> Option<u32>`. `span` is the pass's
   time span: the union of its laps' ranges, or `[start, start + end)` of the plan without laps, intersected
   with the plan's punch range. For each pass track, H is the highest number the track's clips overlapping
   `span` carry once numbered by today's rules: written numbers, the numbers `Track::take_stacks` derives
   for unnumbered takes, and, when an active clip overlapping `span` has no number and is in no stack, the
   lowest number no clip of that track overlapping `span` uses (what `number_covered` would write).
   `first = 1 + max(H)`. When `max(H) = 0` and every pass track places one clip, `pass_first` returns
   `None` and no clip of the pass gets a number (today's lone-clip rule, applied to the whole pass): a first
   recording over nothing writes nothing, so such files keep their bytes.
4. **Every pass track gets the pass's numbers.** `settle_new_takes` takes `(ClipId, lap)` pairs and the
   pass's `Option<u32>` instead of computing a number; a clip gets `first + lap`. A track armed later in
   the session, or one punched in, gets the same number for the same lap as the other tracks of the pass:
   it shows "Take 3" without a "Take 1" or "Take 2" because it was not recorded in those passes, which is
   true. A lone clip over nothing on one track gets the pass's number when another track of the pass makes
   the number exist (`first > 1`, or several laps). An audio lap dropped as too short leaves its number
   unused on that track; an empty MIDI lap leaves its number unused on that track; the other laps keep
   theirs.
5. **Callers.** The host computes `first` in `place_pass` and passes it to both placements
   (`io::place_recording_take` and `midi_take::place_midi_recording_wrapping` gain the parameter);
   `io::Piece` carries its lap index (today `take_pieces` drops it, `recording.rs:386-409`). Crash recovery
   (`engine/src/autosave.rs:404` and the MIDI recovery path) computes it the same way from the session it
   recovers into. Slice to MIDI (`slice_to_midi.rs:313-321`) is a one-track pass with one lap. Nothing new is
   stored: `Recording` and the journal are unchanged.
6. **Sessions saved before slice 1** load unchanged (alpha: no migration). Their numbers stay as written,
   so tracks recorded together may show different numbers for the same pass. The next pass gets one number
   on all its tracks, one more than the highest of them, so a track can skip numbers (Take 1, Take 2,
   Take 4). A group comp over such older takes matches takes by number: where the numbers disagree it is
   refused by section E's rules when the coverage differs, and where two different passes carry the same
   number on two members with the same coverage nothing can tell; the user guide says to check the lanes,
   or comp those members one at a time (Toggle Group Active), for takes recorded before this build.
7. **The status take count** (the carry-over in #25) shares the mechanism: the pass report counts the
   distinct take numbers the pass assigned, across every track. Audio says "Recorded {N} takes" (N > 1) or
   "Loop-recorded 1 take"; MIDI says "Recorded {N} takes ({notes}) on {tracks}" (N > 1), otherwise today's
   "Recorded {k} MIDI clip(s) …" line. A pass that numbered nothing counts one take.
8. Reason for the whole section: a group comp matches takes by number, so tracks recorded together must
   carry the same number for the same performance; per-track numbering diverges on a track added later,
   a punch-in, an empty MIDI lap or a dropped short audio lap.

### C. Comp crossfades: a recorded exception to "no unasked processing" (maintainer)

1. **The exception.** The project rule is that transit makes no automatic audible change: the user
   applies fades and similar processing by hand. Comp boundaries are the one recorded exception: a swipe
   makes a short crossfade at every boundary it creates, as Logic's Quick Swipe Comping does.
   - **Reason.** A hard cut between two takes of sustained material (cymbal wash, room mics, bass, held
     chords) jumps from one waveform to another and clicks, on every member of a drum group at once. Zero-
     crossing snapping cannot fix it: the mics of a kit and the two sides of a stereo track never cross
     zero at the same sample, so snapping each one alone breaks the phase relation between them at the
     seam (comb filtering), snapping them together is impossible, and even at a shared zero the two takes'
     slopes and low-frequency content differ, so a low click remains. A crossfade is part of what the user
     asked for when joining two takes.
   - **Bounds.** Only at boundaries a comp command creates (`takes.comp`, `takes.comp_boundary`, the lane
     swipe, Use Take n for Selection, a boundary drag). Never on a whole-take choice, a recording or any
     other edit. Always visible (drawn as the crossfade X every overlap already gets, `fades.rs`,
     `draw_cross`). Adjustable and removable per boundary (section C.6). The setting can be Off, which
     gives hard cuts. It is ordinary clip data, so undo removes it and Flatten keeps exactly what was heard.
2. **The setting** is per session: `Session::comp_crossfade: CompCrossfade { ms: u16, shape: FadeShape }`,
   the type in `model/src/takes.rs`, default `{ ms: 10, shape: EqualPower }`, serialized only when it
   differs from the default (as `touch_return_ms` is, `model/src/session.rs:384-385`), so files that never
   change it keep their bytes and no `needs` marker is added (an older build has no comping to apply it
   to). `ms` 0 is Off; the command accepts 0 to 100. It is set by `setup.session {comp_crossfade_ms?:
   0..100, comp_crossfade_shape?: <fade shape id as edit.fades_create takes it>}` (refusals:
   "comp_crossfade_ms must be an integer from 0 to 100", "unknown fade shape"; the reply gains both
   fields), one undo step, shown in the
   Session Settings dialog (`ui-studio/src/session_settings.rs`) and in the lane menu as **Comp
   Crossfade** with the entries Off, 5 ms, 10 ms and 20 ms (the current one checked; another value set over
   the protocol shows checked as "{x} ms"). A change applies to boundaries made after it; existing
   crossfades stay as they are. Reason for per session: the crossfade is part of what the session sounds
   like and what Flatten writes, so the same session must comp the same on any computer and for anyone it
   is sent to; per-machine preferences are for hardware, and per-boundary values already cover exceptions.
   Default: 10 ms equal power, long enough to blend a click away on sustained material and short enough not
   to smear a transient; equal power keeps the level steady across two uncorrelated takes (over two nearly
   identical takes it can rise by up to 3 dB for the fade's length, the trade-off for not dipping on the
   common case).
3. **What a comp crossfade is, and lifting it.** A comp crossfade is an overlap between two adjacent
   audio clips on the active playlist whose take numbers are both set and differ (an overlap the user drew
   there with the fade tools is the same data and is treated the same). Its junction J is the midpoint of
   the overlap, rounded down. Lifting it trims the left clip's end and the right clip's start to J and
   resets the left clip's fade-out and the right clip's fade-in to none, which gives back the pieces a cut
   at J made, and records (J, half-length, shape, curvature) for laying back.
4. **Laying one.** At a junction J between adjacent active audio clips of two different takes, both
   unlooped (no valid internal loop, ADR 0019) and unstretched (`stretch` 1.0), the half-length is h =
   min(L/2, the left clip's handle past its end, the right clip's handle before its start), with handles
   as `edit.rs:917-920` (`handles`) measures them and L the length in samples (the lifted length for a
   junction that had one, else the session setting at the session rate). The left clip is extended by h
   and the right clip's start moved h earlier, and both get a fade of length 2h with the shape and
   curvature (lifted, or the setting's shape and 0). The overlap is centered on J, so lifting it gives J
   back exactly. h = 0 (Off, no handle, or a looped or stretched neighbor) leaves a hard junction. Where h
   is less than L/2 the boundary's hover text says "crossfade shortened to {x} ms: take {n} has no audio
   past here", or "no crossfade next to a looped or stretched clip". Reason for centering: the boundary
   stays where the user put it and is recoverable from the data alone, with no new field.
5. **Where crossfades are laid back.** Only on the active playlist. A lifted crossfade whose junction
   still exists between two takes after the edit is laid back with its own length, shape and curvature;
   a junction the comp command created gets the setting's; a junction made by `takes.set_active` or a
   recording gets none.
6. **Per boundary.** `takes.comp_crossfade {track | tracks, at, ms: 0..100, exact?}`, label "Comp
   Crossfade", one undo step, reply `{changed, tracks, skipped, samples, shortened}` (`samples`: 2h laid):
   lifts the crossfade at junction `at` (a junction is addressed by J) and lays one of `ms` (0 removes it).
   Refusals: frozen; "{track} has no comp boundary at that position"; "ms must be an integer from 0 to 100".
7. **A comp boundary** is a junction J between adjacent clips of two different take numbers on the active
   playlist inside one stack, with or without a crossfade. Boundaries are stored nowhere; they are read
   from the clips.

### D. Boundaries

1. **Snapping.** A swipe's edges and a boundary drag snap to the arrangement grid through the function
   the loop bar uses (`automation::snap`, `loopbar.rs:92`), so they agree with the grid lines drawn.
   **Shift** while dragging turns snapping off for that gesture (the position is `at_or_after_start` of the
   pointer's sample at the current zoom). Reason: Shift is already the snap bypass of every arrangement
   drag (clip move and trims, file drops, the loop bar); Alt and Ctrl/Cmd already mean copy on a clip drag.
   This departs from the proposal's Alt/Cmd, which would collide; no general rule is needed because one
   exists.
2. **Minimum segment.** M = max(2 × the setting's length, 5 ms) on an audio track, 5 ms on a MIDI track,
   in samples at the session rate, rounded down. A segment (A.3 step 2) shorter than M is dropped. An edge
   that would leave a piece shorter than M between it and the next junction or clip edge outside the
   segment moves outward to that junction when take *n* covers it, repeated until no such piece is left or
   take *n*'s material ends; where it ends, the short piece stays (it is take *n*'s own end) and its
   crossfade is shortened by C.4. Reason: two crossfades never overlap, and a gesture never leaves a sliver
   nobody could hear or grab.
3. **Moving a boundary.** `takes.comp_boundary {track | tracks, at, to}`, label "Move Comp Boundary", one
   undo step, reply `{changed, tracks, skipped, at}`: moving J right to J' is `takes.comp` of the left take
   over `[J, J')`; moving it left is `takes.comp` of the right take over `[J', J)`. J' is clamped so the
   gaining take covers `[J, J')` (or `[J', J)`) and so neither neighboring segment becomes shorter than M;
   the reply's `at` is the position used. Refusals: frozen; "{track} has no comp boundary at that position";
   "give \`to\` or \`remove\`".
4. **Removing a boundary.** `takes.comp_boundary {…, at, remove: true}`, label "Remove Comp Boundary": the
   left take continues over the right segment, `takes.comp` of the left take from J to the right segment's
   end, clipped to the left take's material (where the left take ends, a boundary remains and the reply's
   `at` says where; otherwise `at` is null).
5. **Tempo.** A boundary is a clip edge in samples. Snapping reads the tempo map at the moment of the
   gesture; afterwards a tempo edit treats a comp boundary as it treats every clip edge. Crossfade lengths
   are milliseconds converted at the session rate, never beats. Follow Tempo clips (ADR 0063, not
   implemented) are out of scope.
6. **The pre-count zone (ADR 0052).** Positions are signed. A swipe or boundary may lie before bar 1
   wherever take material lies there (MIDI pickups today; audio after ADR 0052's slices 8 to 11). Snapping
   floors at `Session::start()`, as the grid does. No comp command moves material, so the derived session
   start does not change.

### E. The edit group comps together (maintainer; slice 3)

1. **Expansion.** Every take command that changes the session (`takes.comp`, `takes.comp_boundary`,
   `takes.comp_crossfade`, `takes.set_active`, `takes.flatten`, `takes.delete`) expands its tracks to every
   member of each group with `active && edit` that contains one of them, through one helper
   `edit_group_members(s, tracks) -> Vec<TrackId>` in a new `engine/src/edit_groups.rs`, moved out of
   `edit.select` (`cmd/edit.rs:484-492`) as a pure move that `edit.select` then calls. `exact: true` skips
   the expansion. The UI never passes `exact`; acting on one member is done by making the group inactive
   (Toggle Group Active, `track.group_toggle`). One command, one undo step, for all members. Reason: Logic's
   group editing and Live's linked-track editing agree on a persistent link, and a persistent link is what
   prevents the silent error: a member forgotten in an ad hoc selection plays a different performance than
   the rest of the kit at every seam. The folder group (Ctrl+G, ADR 0024) is a routing object and often
   holds a later overdub that must not comp with the kit.
2. **The lead track** is the track the command names first (the lane's track in the UI). Its refusals are
   those of A.2. Each other member is then classed:
   - no take stack overlapping the range: **skipped** and named (reply `skipped`; status line suffix
     "; skipped {names}: no takes there") **(maintainer)**;
   - stacks overlap but no take *n* material in the range: the whole command is refused, "{track} has no
     take {n} in that range" **(maintainer)**;
   - take *n* material whose coverage of the range differs from the lead's: the whole command is refused,
     "{track} has take {n} over a different range than {lead}".
   - any member frozen: the whole command is refused with `TrackFrozen`.
   Reason: a partial group comp is the phase error the group exists to prevent; differing coverage is the
   same error over part of the range.
3. **Identical results.** The segments and the minimum-segment absorption are computed once for the group
   (an edge moves outward while any member would keep a short piece next to it), and each crossfade's h is
   the minimum over the members at that junction, so boundaries and crossfades are identical on every
   member to the sample.
4. **Other take commands in a group.** `takes.set_active {track, clip}` activates, on each member, that
   member's take *n* clips overlapping the clicked clip's range, with the same refusal classes;
   `{track, take}` runs on each member that has take *n*, skipping and naming the others; `takes.flatten`
   flattens every member; `takes.delete` deletes take *n* on every member that has it, skips and names the
   others, and refuses all when take *n* plays on any member. A boundary command needs a boundary at `at`
   on every member that has takes there ("{track} has no comp boundary at that position" otherwise).
5. **Lanes in a group.** Showing or hiding one member's take lanes (T, the chip, the track menu) shows or
   hides every member's (view state).

### F. The gestures and the drawing

1. **Swipe.** In a take lane, a primary-button drag (egui's drag; a press egui does not report as a drag is
   still a click, so the click of decision 6 is unchanged) from x0 to x1 previews the snapped range and runs
   one `takes.comp` on release with `take` = the lane's number and `[min, max)` of the two snapped edges.
   The lane senses `Sense::click_and_drag()`; drag sensing, the ghost and the boundary handle live in a new
   `ui-studio/src/arrange/take_swipe.rs`; the gesture is a new `Gesture` variant. Success status: "Take {n}
   plays from {a} to {b} on {track}" (single) or "… on {k} tracks" (group), positions as the transport
   counter formats them; `changed: false`: "Take {n} already plays there".
2. **Ghost.** While dragging nothing in the session changes and nothing is cloned per frame: the lane under
   the range is filled with `accent` at 25 percent, the main row over the range gets a 1 px `accent`
   outline, and in a group the same is drawn on every member's main row and open take *n* lane. A boundary
   drag draws a 2 px `accent` line at the proposed position through the main row and the open lanes of every
   member. Reason: a live rebuild would clone the whole session every frame (five hours, eight tracks, four
   takes), and nothing needs to be heard during the drag.
3. **Highlight and dim** stay as decision 6 draws them (playing pieces at full, others at 35 percent).
4. **Boundary handle.** On the main row, a 2 px line at J in `selection.outline` at 60 percent and a 10 px
   wide tab, `CLIP_NAME_H` tall, at the top of the clip strip; the line continues at 30 percent through the
   open lanes. Hover: horizontal resize cursor and "Comp boundary: take {a} | take {b}. Drag to move;
   right-click for options" plus C.4's shortened note. Dragging it runs `takes.comp_boundary {at, to}` on
   release. Right-click menu: Crossfade 5 ms, Crossfade 10 ms, Crossfade 20 ms (the current length checked),
   Remove Crossfade, Remove Boundary. Statuses: "Comp boundary moved to {pos} on {…}", "Comp boundary
   removed on {…}", "Comp crossfade {x} ms on {…}", "Comp crossfade removed on {…}".
5. **Keyboard path (maintainer).** The lane menu gains **Use Take {n} for Selection**, which runs
   `takes.comp` with the arrangement's time selection (`EditState::selection`); disabled with the hover
   "Make a time selection first" when the selection is a point. No new keys. Reason: the lane menu and
   the time selection already reach every take operation from the keyboard and pointer; keys for moving a
   comp range between takes wait for someone to ask.
6. **The take cache.** `TrackTakes` (`ui-studio/src/takes.rs:19-24`) gains the track's boundaries
   (position, left and right take, crossfade length, shortened), computed with the stacks once per document
   revision; drawing and hit-testing read them, so a frame with no edit computes nothing (the existing
   counter test extends to boundaries). Layout records for tests: `TakeBoundary {track, at, left, right,
   xfade, rect}` and `CompGhost {track, take, start, end, rect}`, in a new file beside `finish.rs`
   (1,321 lines).
7. **Help.** New help ids for the boundary handle and the lane solo (slice 4) in
   `ui-studio/src/help/ids.rs`, with their entries.

### G. Lane audition (maintainer; slice 4)

1. **P7 verified.** The proposal's prerequisite holds: the Player compiles a plan from whatever
   `Arc<Session>` the host gives it (Context). Audition needs host work only, no audio-thread change.
2. **The control.** An **S** button at the right of each lane label (left of the menu button). On: the
   track (and, after slice 3, its active edit group) plays take *n* wherever it has material instead of the
   comp. One audition at a time per session; S on another lane moves it. View state: no undo step, not
   saved. Status: "Auditioning take {n} on {track | k tracks}: the comp is unchanged". S is disabled on a
   frozen track ("Track is frozen").
3. **How.** A pure engine function `takes::audition(s: &Session, tracks: &[TrackId], take: u32) -> Session`
   returns a copy with `takes::set_active` applied to every stack of each track that has take *n* (no undo,
   no command). The host keeps `published: Arc<Session>`: the audition copy while one is on, else the
   document; `sync_player_session` publishes and compares `published`, rebuilt only when the document
   revision or the audition changes; `Player::plays` in the state-job wait and `plays_instance_processed`
   in the plug-in header read `published`.
4. **Ends** on any document change (a new revision), Record, a session replacement or close, or S again.
   It does not end on Stop. Reason: S is a solo; a solo that turns itself off at Stop would play the comp
   the next time Play is pressed, which is not what the user left on.
5. **The lane label's hover** gains "Click to play this take everywhere (replaces the comp)".

### Implementation

Every commit builds; every slice runs the full local gates, ships alone and adds no surface a later slice
replaces. All tests are deterministic and device-free: sessions built in tests, offline renders
(`transit_mix::offline::render_range`), layout records, and the device-free Player
(`host/testing.rs:144`). Slice 2 changes a shared take primitive (`activate_clip`), so it runs the full
workspace test.

| Slice | Work | Files | Gate tests |
|---|---|---|---|
| 1. One take number per pass | `pass_first`; `settle_new_takes` with laps and the pass number; lap index on audio pieces; both placements, crash recovery and Slice to MIDI pass it; the status count of B.7. No UI change. | `engine/src/takes.rs`, `io/recording.rs`, `midi_take.rs`, `autosave.rs`, `cmd/slice_to_midi.rs`, `ui-studio/src/host/recording.rs`, new `engine/src/takes_pass_tests.rs` | `pass_numbers_agree_across_tracks_with_an_earlier_punch_and_a_later_track`, `a_lone_clip_takes_the_pass_number_when_another_track_stacks`, `a_first_pass_over_nothing_numbers_nothing`, `audio_and_midi_laps_share_numbers_and_a_dropped_short_lap_leaves_its_number_unused`, `an_empty_midi_lap_keeps_the_numbers_of_the_laps_after_it`, `a_midi_overdub_merge_is_no_pass_track`, `slice_to_midi_numbers_as_a_one_track_pass`, `crash_recovery_numbers_a_pass_as_placement_does`, `per_track_numbers_load_unchanged_and_the_next_pass_takes_one_number`, `uneven_lap_counts_report_the_pass_take_count`; existing take tests unchanged |
| 2. Swipe comping on one track | `takes.comp`, `takes.comp_boundary`, `takes.comp_crossfade`; `cut_at`; lift and lay (C.3 to C.5) in `activate_clip`'s callers; `CompCrossfade` and `setup.session`; the swipe, ghost, boundary handle and menu, lane menu entries, Session Settings row, take cache boundaries; user guide "Takes and comping" | new `engine/src/takes_comp.rs`, `takes_xfade.rs`, `takes_comp_tests.rs`; `takes.rs`, `takes_join.rs`, `cmd/takes.rs`, `cmd/options.rs`, `model/src/takes.rs`, `model/src/session.rs`; new `ui-studio/src/arrange/take_swipe.rs`, `arrange/take_lanes.rs`, `takes.rs`, `session_settings.rs`, `help/ids.rs`, a layout-record file beside `finish.rs`; `docs/user-guide.md` | `a_swipe_plays_the_take_exactly_over_the_range_and_conserves_material`, `swiping_the_old_take_back_rejoins_one_clip_with_whole_notes_and_fades`, `a_boundary_moved_and_moved_back_restores_the_session`, `removing_a_boundary_leaves_no_fade_inside_a_take`, `laying_and_lifting_a_comp_crossfade_is_the_identity` (gain envelope, sync point, whole fades), `no_comp_crossfade_next_to_a_looped_or_stretched_clip`, `a_comp_crossfade_is_shortened_symmetrically_to_the_handles`, `comp_crossfade_render_has_no_click_and_a_hard_cut_does`, `a_swipe_where_the_take_already_plays_leaves_no_undo_step`, `one_comp_command_is_one_undo_step`, `a_short_remainder_is_absorbed_and_a_short_segment_is_dropped`, `a_swipe_is_clipped_to_a_shorter_take`, `a_frozen_track_refuses_every_comp_command_before_any_change`, `comp_works_before_bar_one`, `a_midi_note_across_a_boundary_sounds_in_the_left_piece_and_returns_whole`, `choosing_a_take_and_recording_after_a_comp_leave_no_fade_inside_a_take`, `delete_take_refuses_a_partly_comped_take`, `flatten_keeps_what_the_comp_sounded_like`, `the_comp_crossfade_setting_round_trips_and_the_default_writes_nothing`, `setup_session_refuses_an_out_of_range_comp_crossfade`, `more_than_one_track_is_refused_until_group_comping`; UI: `a_lane_drag_runs_one_comp_with_the_snapped_range`, `shift_drag_comps_without_snapping`, `a_lane_click_still_chooses_the_whole_clip`, `the_ghost_changes_nothing_until_release`, `the_boundary_handle_drags_and_its_menu_removes`, `use_take_for_selection_comps_the_time_selection_and_is_disabled_without_one`, `the_take_cache_recomputes_no_boundaries_without_an_edit` |
| 3. The edit group | `edit_group_members` (pure move first, its own commit); expansion, refusal classes and `exact` for every take command; group lanes; group ghosts | new `engine/src/edit_groups.rs`; `cmd/edit.rs`, `cmd/takes.rs`, `takes_comp.rs`, `takes_xfade.rs`; `ui-studio/src/takes.rs`, `arrange/take_swipe.rs`, `arrange/take_lanes.rs` | `edit_select_expands_groups_through_the_shared_helper`, `a_group_comp_gives_every_member_identical_boundaries_and_crossfades`, `a_member_without_the_take_refuses_the_whole_group`, `a_member_with_the_take_over_a_different_range_refuses`, `a_member_without_takes_is_skipped_and_named`, `a_frozen_member_refuses_the_group`, `exact_comps_one_member`, `group_flatten_delete_and_set_active_expand`, `a_group_boundary_needs_a_boundary_on_every_member`, `group_render_sums_like_one_member_and_an_offset_boundary_does_not`, `one_group_command_is_one_undo_step`; UI: `showing_a_members_lanes_shows_the_group`, `the_ghost_draws_on_every_member` |
| 4. Lane audition | `takes::audition`; the host's `published` session; S per lane; ends of G.4 | `engine/src/takes_comp.rs` (or `takes.rs`), `ui-studio/src/host/plugin_state.rs`, `host/state_guard.rs`, `plugin_header.rs`, `arrange/take_lanes.rs`, `takes.rs`, `help/ids.rs` | `audition_publishes_a_copy_with_the_take_chosen_and_leaves_the_document_alone`, `an_auditioned_render_equals_the_render_with_the_take_chosen`, `an_edit_record_or_session_change_ends_the_audition_and_stop_does_not`, `audition_follows_the_edit_group`, `audition_is_unavailable_on_a_frozen_track`, `state_jobs_wait_on_the_published_session` |

What the named tests assert, where the name does not say it:

- `pass_numbers_agree_…`: three armed tracks, one punched in over part of an earlier pass and one created
  after pass 1, all show the same number for pass 3; the later track has no lane for 1 or 2.
- `comp_crossfade_render_has_no_click_and_a_hard_cut_does`: two audio takes of one 220 Hz sine at amplitude
  0.5, take 2 in antiphase, 48 kHz; a swipe puts the boundary at a peak of take 1. Over the 20 ms around the
  boundary, the largest sample-to-sample step of the offline render is at most twice the largest step of
  take 1 alone over the same window. Negative control in the same test: the same swipe with the setting Off
  gives a step above that bound (about the full peak-to-peak, 1.0).
- `group_render_sums_…`: three members holding identical takes; after the group comp, the render of the
  three summed equals three times one member's render within 1e-6 (an in-process comparison, no pinned
  hash); negative control: one member's boundary moved by 48 samples by hand exceeds that bound around the
  seam.
- `a_swipe_plays_the_take_exactly_…`: after the swipe the active playlist plays take *n* over exactly the
  segments; for every take, the total material (sum of clip lengths over all playlists, ignoring crossfade
  overlap) is what it was; no clip id appears twice.
- `audition_publishes_…`: on the device-free Player, after S the Player holds the audition copy
  (`has_requested_session`), the document is equal to before, and the undo history did not grow.

### Out of scope

Saved alternate comps (the reopen clause); comping tracks outside an edit group together; zero-crossing
snapping; per-boundary shapes beyond the existing fade shapes and the fade-shape menu; hearing the comp
while dragging; keys for moving a comp range between takes; Follow Tempo clips (ADR 0063); take names,
colors, lane order and Clear Take Lanes; the other loop-recording carry-overs of #25, which stay on #25;
playing a take's material on two tracks at once.

### Decisions

Made by the maintainer (2026-12-05):

1. Option A storage: a swipe is the take choice over a range; no format change, no migration; saved
   alternate comps out of scope.
2. Comp boundaries get an automatic crossfade, visible, adjustable, removable, with a setting that can be
   Off: the recorded exception of section C.
3. Multi-track comping follows the edit group.
4. One take number per recording pass, as slice 1 and the prerequisite of group comping.
5. Group refusal: all or nothing when a member lacks the take; a member with no takes there is skipped and
   named.
6. A snap-bypass modifier while dragging.
7. A ghost while dragging and one change on release: one undo step.
8. Lane audition as the last slice.
9. Use Take n for Selection in the lane menu; no new keys.

Decided by this record, which the maintainer may overturn:

1. **Shift, not Alt/Cmd, bypasses snapping** (D.1): Shift already does on every arrangement drag; Alt and
   Ctrl/Cmd copy. Alternative: Alt/Cmd for the comp drag only, which would make the comp drag the one
   arrangement drag with a different bypass.
2. **The setting is per session** (C.2), default 10 ms equal power, presets Off, 5, 10 and 20 ms, range 0 to
   100 ms over the protocol. Alternative: a per-machine preference.
3. **Crossfades are centered on the boundary and only between unlooped, unstretched audio clips** (C.4).
   Alternative: Logic-style placement before the boundary, which would need the junction stored.
4. **Whole-take choices and recordings make no crossfade** but keep the existing ones (A.4).
5. **A MIDI note belongs to the piece it starts in** (A.5).
6. **Minimum segment** max(2 × crossfade, 5 ms), 5 ms on MIDI, with outward absorption (D.2).
7. **Differing take coverage in a group refuses the command** (E.2, third class), an extension of
   decision 5.
8. **Every take command expands the edit group**, including Choose Take, Flatten and Delete Take, and
   showing one member's lanes shows the group's (E.4, E.5).
9. **A boundary's crossfade is set from a preset submenu**, not a length dialog (F.4).
10. **Audition does not end at Stop** (G.4); the proposal ended it there.
11. **The pass is the host's placement**, a take-safe locate starts a new pass, and a first recording over
    nothing on every track numbers nothing (B.1, B.3).
12. **Refusal texts follow today's take commands** and so appear after "bad parameters for \`takes.…\`:"
    in the status line. Alternative: strip the prefix for take commands, a change to every take refusal.
