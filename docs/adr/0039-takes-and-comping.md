<!-- transit-index
title: Takes and comping: a take stack is clips across a track's playlists that overlap and hold two takes (copies of active clips excluded); `Clip::take` numbers takes; the active take is the one on the active playlist (all the mix renders), and choosing a take moves its clip there and what it replaces to its playlist (`takes.set_active`, one undo step); recording keeps the track's own playlist playing with the newest pass on top and opens the lanes after cycle recording; `takes.flatten`, `takes.delete`, `takes.list`; lanes per take, newest on top (Logic Take Folder, Live 11 Take Lanes); amendment 2026-12-06 (accepted by delegation): swipe comping as the take choice over a range (`takes.comp`), one take number per recording pass, comp crossfades as a recorded exception to "no unasked processing", the edit group comps together, lane audition; amendment 2026-12-07 (accepted by delegation): the swipe comping surface, take lanes at least 44 points, a lane click switches the comp section under the pointer through one logical-partition planner, crossfaded and hard boundary marks, one edge-result format named in the status line, slice 2 in five installments, recording over a comp crossfade refused and kept until the recording integration; amendment 2026-12-08 (proposed): durable ownership of a refused recording pass, one owner from the refusal until it is stored, retention as a job off the UI thread with retries on events and a quit question, a save as the destination without an autosave folder, the pass identity carried by the recording plan and members matched by index, one listing per pass, unusable MIDI journals kept whole, the kept manifest's ordered track inventory
-->
# ADR 0039: Takes and comping: take stacks, the active take, take lanes and Flatten

- **Status:** proposed 2026-10-31 (#25 slice 1); amendment 2026-12-06 accepted by delegation after three judging rounds: swipe comping (#25 slice 2); the maintainer may overturn the seven listed product defaults; amendment 2026-12-07 accepted by delegation after four judging rounds: swipe comping surface and slice 2 installments; the maintainer may overturn the listed delegated decisions; amendment 2026-12-08 proposed, not yet judged: durable ownership of a refused recording pass; see the amendments at the end
- **Date:** 2026-10-31
- **Implementation:** #317 landed derived played-span labels in take-lane headers and take numbers in arrangement clip labels. The amendment of 2026-12-06 has four slices: slice 1 implemented at 7437e347, slices 2 to 4 not started (slice 2's installments: amendment 2026-12-07).
- **Reopen when:** a user asks for saved alternate comps (several comps of one stack to switch between), which needs a comp kept apart from the takes (**Amended 2026-12-06**: this replaces "swipe comping lands", which the amendment answers); a user needs a take's material to play on two tracks at once; the "copy of a clip on the active playlist is no take" rule hides a take someone recorded on purpose; or a comp crossfade is heard as a defect on material where a hard cut was wanted and the Off setting is not enough.

## Context

Cycle recording keeps a take per lap ([ADR 0026](0026-cycle-recording-stacks-takes.md)), and recording over clips keeps the old clips as the previous take: both are stored as track playlists (plan 06, L8). Two things were implicit. Which take plays was the whole track's active playlist, so choosing a take switched every clip of the track; and after cycle recording the track played the last lap's playlist, which held only that lap, so the rest of the track went silent. A clip under the loop of an audio cycle recording was cut away. The take lanes showed one lane per playlist and could only switch the whole track or keep one playlist.

Convention (transit follows what Ableton and Logic agree on): Logic's Take Folder (takes stacked under the track, click a take to make it the one that plays, Quick Swipe Comping, Flatten) and Ableton's Take Lanes (Live 11: Show Take Lanes under the track, a lane per pass, click a take to make it the main clip, highlight a range to comp, Flatten). Both agree on lanes under the track, one per take; a click on a take makes it play for that region; Flatten keeps what plays and removes the other takes. After cycle recording, Logic opens the take folder and Live shows the lanes, with the newest take playing.

## Decision

1. **A take stack** is a set of clips across a track's playlists that overlap in time (transitively) and hold at least two takes on at least two playlists (`Track::take_stacks`). A clip on another playlist that equals an active clip under `same_material` is no take. That comparison ignores the clip id, take number and whole-take fade-length bookkeeping, and compares the remaining fields. Duplicate Playlist therefore does not stack the whole track. (**Amended 2026-12-06**: the description of the comparison is corrected; the rule is unchanged.)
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

Accepted by delegation after three judging rounds (proposed 2026-12-06); the maintainer may overturn the seven listed product defaults. It adds to decisions 1 to 6 and changes none of them except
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
  (`recording.rs:402-405`) while MIDI keeps it.
  A nonlooped MIDI pass whose span overlaps exactly one active MIDI clip merges into that clip and makes no new take (`engine/src/midi_take.rs`, `merge_into`).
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
  Today `sync_player_session` publishes `engine.session_arc()`. It skips republication only when restoration is not pending, the document revision and requested session identity match, and the low-latency and monitoring publication conditions also match (`ui-studio/src/host/plugin_state.rs`). A matching requested identity is not confirmation that the audio side has applied that session. The state-job wait uses `Player::plays`; the plug-in header uses `plays_instance_processed`. These are not the complete lineage audit. `host/plugin_state.rs` also compares the requested session and passes `engine.session_arc()` to `capture_states` and `capture_states_for_reopen`; the runtime validates pointer identity and confirmed publication. Every such path must be addressed before an audition session can replace the document in the Player.

### A. Swipe comping is the take choice over a range (maintainer)

1. **Storage.** A swipe of take *n* over `[a, b)` on a track is decision 3's take choice applied to a
   time range: take *n*'s pieces inside the range move onto the active playlist, what played there moves
   to the playlist those pieces came from, and pieces that meet again rejoin by decision 3's rule.
   Participating clips are cut only where the atomic edit plan requires a range edge.
   The comp is what the active playlist plays. No field is added to clips or tracks.
   Clip and playlist storage retain their existing meaning. There is no format-version break and no new migration. Section C adds one optional, defaulted session setting; older builds ignore it and still render the stored clips and fades.
   Reason: one source of truth (the active playlist), so the mix, Flatten, Delete Take, undo and the file
   need no change, and a comp is made of the same operation users already have. Saved alternate comps
   are out of scope; the reopen clause names them.
2. **The command.** `takes.comp {track | tracks, take, start, end, exact?: false}`, label "Comp Take",
   one undo step, reply `{changed, tracks: [id], skipped: [id], segments: [[start, end]]}` (`segments`:
   the sub-ranges actually changed, after section D's clipping and absorption). Until slice 3, `tracks`
   with more than one track is refused ("comp one track at a time") and `exact` is checked but has no
   effect. Refusals, checked in this order (the shared command contract's order) before anything changes:
   - "\`take\`, \`start\` and \`end\` are required";
   - a frozen track: `EngineError::TrackFrozen` ("Track is frozen; unfreeze to edit");
   - "the range is empty" (`start >= end`);
   - "{track} has no takes in that range" (no take stack of the track overlaps `[start, end)`);
   - "{track} has no take {n} in that range" (stacks overlap, take *n* has no material there).
   A swipe over a range where take *n* already plays everywhere it has material succeeds with
   `changed: false` and leaves no undo step (the existing `edit` helper in `engine/src/cmd/takes.rs:57-64`
   keeps a copy only when it changed).

   **Shared command contract.** The new comp commands accept exactly one of `track` or a nonempty `tracks` array; entries use the existing track-id-or-name resolver and duplicates are removed while preserving the first entry as lead. Missing targets refuse with "give track or tracks"; conflicting targets refuse with "give track or tracks, not both". `take` is an integer in `1..=u32::MAX`; invalid values refuse with "take must be an integer from 1 to 4294967295". Positions use the existing `position_param` syntax and domain checks. `exact` defaults to false and must be Boolean.

   Boundary commands accept exactly one of `to` or `remove: true`; otherwise refuse with "give to or remove: true, not both". `at` is required. The `exact` parameter is supported consistently by comp, boundary and crossfade commands. Before slice 3, every multi-track form refuses with "comp one track at a time".

   Resolve targets and parameter types first, then check all frozen tracks, semantic range and boundary validity, group compatibility, and material-preservation constraints. Within each class use lead-first, then session order, so refusal selection is deterministic.

   `changed` describes a document change. `tracks` lists participating ids, including already-correct members; `skipped` lists omitted ids. `segments` lists sorted, nonoverlapping logical intervals whose take assignment changed, excluding fade handles. An empty `segments` list means no take assignment changed. `changed` may still be true for a boundary-fade change. A command is a no-op only when both the logical assignment and its requested boundary processing are unchanged. Boundary replies report the actual final position, and crossfade replies report actual samples and whether the request was shortened.
3. **Atomic planning.** Resolve the participating stacks and their clip membership from the original session, including the exclusion of active-playlist copies. Build a complete edit plan on a private copy. Determine logical take coverage after recognizing and virtually lifting only the crossfades the operation must alter. Coverage includes the requested take's active and inactive material.

   Compute the final selection map before allocating clip ids or writing derived take numbers. If that map and its requested boundary processing equal the existing result, return `changed: false`, with no document, allocator, revision or undo change.

   Cut only participating clips that the planned exchanges require. Do not cut unrelated takes or playlists merely because they cross an edge. Clips excluded as active-playlist copies must remain excluded; if the planned result would expose one as a new take, refuse with "{track} has a duplicate playlist copy that this comp would turn into a take".

   Apply all planned exchanges without intermediate rejoins. Then rejoin affected pieces using decision 3's exact re-split rule, lay eligible boundary fades, and validate the final result. Publish the complete result once. Any refusal discards the entire private result.
4. **Choosing a take keeps working (Amended decision 3).** `takes.set_active` and recording placement create no new comp crossfades. They recognize, lift and restore only existing comp crossfades that their planned exchanges must alter, under C.3 to C.5; unaffected overlaps remain unchanged. A comp crossfade whose logical junction disappears is removed through its reversible lift. This does not remove ordinary user-authored fades merely because the clips on both sides have the same take number. Reason: section C's exception
   is bounded to boundaries a swipe makes; a whole-take choice is today's behavior and stays a hard
   junction.

   Recording performs the required crossfade preflight and lifting before duplicating or replacing playlist material. Final settlement alone is too late to reconstruct an overlap already split or overwritten by placement. A placement-preparation refusal preserves the captured audio files and reports them through the unplaced-take path. MIDI placement distinguishes placed, empty and refused outcomes. A refused outcome keeps the flushed journal and its recovery plan discoverable, does not set `midi_placed`, and does not enter cleanup that deletes a successfully placed or corrupt journal. Number exhaustion and comp-preflight refusal are recoverable placement refusals, not corrupt-journal errors. Report "Recording kept but not placed: {reason}". Retained recovery material is not discarded when another recording begins.
5. **MIDI takes.** Unlooped MIDI uses `split_clip`'s tick partition: notes and controllers belong to the piece containing their start tick. Stored note lengths are retained. NoteOff is emitted no later than the left piece's `grid_end`, which may precede its sample edge; this does not promise that an instrument's release tail becomes silent at that sample. A right-take note whose attack was cut away is not retriggered.

   Existing clip-end pedal release applies to sustain, sostenuto, soft pedal and hold 2, with releases ordered before the next piece's events at the same sample. Comping adds no controller chase or reset: pitch bend, program and other controller state follow the resulting event stream, and a controller from the right take before the cut is not synthesized at the boundary. This limitation is stated in the user guide.

   Validly looped MIDI retains its complete loop material and existing phase-aware split semantics; the unlooped attack-partition rule does not apply to it. Invalid loops use the unlooped rule. Pickups before bar 1 and left-hidden events retain ADR 0052's visibility rules.

   Rejoining unchanged pieces must restore the stored notes, controllers, lengths and loop mapping. Tests cover internal instruments and external MIDI event ordering, including a boundary exactly at an audio-block edge.

   Reasons for the attack partition: the attack is the performance the user picked from the left take; starting the right take's held notes at the boundary would sound attacks nobody played; and keeping the stored length is what lets the rejoin restore the note.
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
8. **Material and edit preservation.** Outside the selected replacement intervals and their bounded crossfade windows, comping preserves source mapping and the placement and meaning of retained clip processing. Inside a selected interval, the chosen take retains its own processing; selecting it does not authorize resetting it. Loop phase, stretch, static gain, gain-envelope data, outer fades, sync points, mute, locks, names, colors, ratings and clip-group membership are preserved through the applicable split and mapping rules. Track automation remains at its existing absolute positions and is neither copied nor moved with take choices.

   Gain evaluation and envelope-split accuracy follow ADR 0056 section 9 and the applicable ADR 0058 implementation. This amendment promises neither bit-identical gain rendering across changed block partitions nor greater envelope-split accuracy than those records. Those existing numerical limits alone do not refuse a comp. A split that changes an existing fade's trajectory outside the authorized crossfade window, loses editable processing data, or cannot preserve the source mapping refuses atomically with "{track} has clip processing across this boundary that cannot be preserved". `whole_fades` alone does not preserve the rendering of a partial fade.

   The presence of an edge fade, gain envelope, nonzero static gain or clip-editor edit is not itself a refusal. Ordinary edge fades wholly outside the new cuts and crossfade windows remain on their original outer edges. Envelope cuts use the existing split contract, retain the original breakpoint data across the pieces, and must pass rejoin and save/reload tests. Crossfade lifting uses reversible coordinate changes rather than destructive envelope trimming.

   **Required ordinary-material case.** Eight grouped audio tracks with four aligned takes must support interior swipes, one-sample boundary moves, undo, save/reload and further comping when the takes have ordinary short outer edge fades, different static gains and gain envelopes. The gates must include these properties together, with different microphone signals. They must prove successful edits, not merely accept either success or refusal. File-length differences outside the operation's required coverage do not invalidate this case.

   Comp edits preserve clip-group ids on split pieces but do not expand through clip groups; track participation is governed only by section E. An affected edit-locked or time-locked clip refuses the transaction with "{track} has a locked clip in the comp edit".

   Conservation compares each take's source mapping over its logical intervals and its stored MIDI notes and controllers, including hidden material. Crossfade handles are explicit read extensions and are accounted for separately. Equal total lengths are not sufficient evidence.

   Undo and redo restore exact saved snapshots. A gesture followed by its inverse must restore the original take material and clip properties when no intervening edit prevents rejoin; equality for that comparison excludes newly allocated clip ids and allocator history, but no audible or editable property.

### B. One take number per recording pass (maintainer; slice 1)

1. **Pass identity.** A pass is one successfully latched capture finalized by the existing transport lifecycle, whether finalized by Stop, Pause, Record-off, take-safe locate, the lap limit or device/fault cleanup. Cancellation before the latch creates no recorded pass. A take-safe locate finalizes the old pass once; Resume prepares a new pass, whose number is assigned only if it produces placed material. Retargeting or canceling Resume creates no additional pass.

   Cycle laps retain their original `take_laps::Lap::index`, including gaps from empty MIDI laps and dropped audio laps. The merged final take at the lap limit retains the index of its first merged lap. Punch clipping does not renumber laps. Track arming does not create a separate numbering clock; only material actually captured and accepted for placement participates. This amendment does not add mid-pass audio arming.
2. **Prepare before numbering.** Prepare one pass-placement description containing all accepted audio and MIDI pieces, their track ids, final timeline ranges and original lap indices, and all MIDI merge destinations. Preparation includes existing file validation, rate conversion, punch, pre-count, empty-take and short-lap rules. Numbering is a pure function of the pre-placement session and this complete description.
3. **Compute the first number.** Use each participating track's union of actual new-piece placement intervals, not the bounding range across gaps. Resolve existing derived stack identities from the pre-placement session before exchanges. Existing active material overlapped by a new piece is a baseline take even when it is not yet a stack: assign its unnumbered material the lowest positive number unused by the existing identities in the affected coverage, as `number_covered` does today. Preserve existing explicit and derived identities and apply that baseline number to the whole original clip and its preserved copy.

   Let H be the highest existing or baseline take number in the affected coverage across participating tracks, or zero when none exists. The first new number is H + 1, computed with checked arithmetic together with every `first + lap_index`. The unnumbered-first-recording exception applies only when every new piece belongs to lap 0, each participating track places one clip, and no new piece overlaps existing take or baseline material. MIDI merges retain the destination number and are excluded from the new-take calculation.
4. All new pieces of lap k receive `first + k`. Check the complete number range before mutation. If it exceeds `u32::MAX`, do not wrap or saturate numbers: keep the recording recoverable and report "Recording kept but not placed: take numbers are exhausted" (A.4).
5. Live placement, audio recovery and MIDI recovery share the same prepared numbering result based on the session before either media kind is placed. Recovery must not recompute the number from a session already changed by audio recovery. The existing recovery APIs may retain a transient prepared result or share a common preparation function; no new persisted recording or journal field is required. Slice to MIDI supplies a one-track, lap-0 placement description.

   Preparation and number-range validation complete for both media kinds before either is committed. A numbering or comp-preflight refusal commits neither kind. Recovery uses the original recovery session and one complete prepared description; it must not derive MIDI numbers from already-recovered audio. No durable recovery checkpoint may mark this pass placed while only one media kind has committed. If the existing separate recovery entry points remain, their coordinator retains the original session and prepared result until both complete. This amends ADR 0026's description of separate audio and MIDI recovery placement for this path, without changing its lap construction.
6. **Sessions saved before slice 1.** Slice 1 introduces no additional load migration and never renumbers a previously numbered take. The existing ADR 0039 migration remains unchanged for the legacy files it already recognizes. Other files retain their existing stored numbers; unnumbered takes retain their existing derived identities until an edit materializes them.
   Tracks recorded together may therefore show different numbers for the same pass. The next pass gets one number
   on all its tracks, one more than the highest of them, so a track can skip numbers (Take 1, Take 2,
   Take 4). A group comp over such older takes matches takes by number: where the numbers disagree it is
   refused by section E's preflight when a member lacks the take or its coverage or comp layout differs, and where two different passes carry the same
   number on two members with the same coverage nothing can tell; the user guide says to check the lanes,
   or comp those members one at a time (Toggle Group Active), for takes recorded before this build.
7. **The status take count** (the carry-over in #25) shares the mechanism: the pass report counts the
   pass's takes across every track, by the rule that ends this item. Audio says "Recorded {N} takes", and "Recorded 1 take" for one (a loop pass that
   places nothing says "Loop-recorded 0 takes"); MIDI says "Recorded {N} takes ({notes}) on {tracks}" (N > 1), otherwise today's
   "Recorded {k} MIDI clip(s) …" line.
   Count distinct original lap indices that produced newly placed take clips. A successful unnumbered lap-0 placement counts one; a pass with no placed clips counts zero. MIDI merges retain their existing MIDI-clip report. Report actual audio and MIDI placement outcomes without inventing takes for empty, failed or wholly unplaced captures.
8. Reason for the whole section: a group comp matches takes by number, so tracks recorded together must
   carry the same number for the same performance; per-track numbering diverges on a track added later,
   a punch-in, an empty MIDI lap or a dropped short audio lap.

### C. Comp crossfades: a recorded exception to "no unasked processing" (maintainer)

1. **The exception.** The project rule is that transit makes no automatic audible change: the user
   applies fades and similar processing by hand. Comp boundaries are the one recorded exception: a swipe
   makes a short crossfade at every boundary it creates, as Logic's Quick Swipe Comping does, except where C.3's creation rule omits it or C.4's bounds reduce it to zero.
   - **Reason.** A hard cut between takes can introduce a waveform discontinuity and an audible click. Independently moving microphone boundaries to their zero crossings changes the relative timing of the group; a common zero crossing is not generally available and does not guarantee matching slopes or a click-free transition. A short, explicitly visible blend reduces discontinuity without moving the selected logical boundary. This exception authorizes only boundary crossfades described here, not normalization, gain matching, denoising, time alignment or other automatic processing.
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
   The proposed default is 10 ms, Equal Power. This is a product choice, not a measured universally transparent duration or law. Equal Power maintains power for uncorrelated takes but can raise identical in-phase material by about 3 dB at the midpoint; Linear is the equal-gain alternative and avoids that rise for identical material, while dipping in power for uncorrelated material. Correlation is between the outgoing and incoming takes, not between microphones within one take. Ten milliseconds can soften or double a transient and does not guarantee removal of every audible seam. Off and per-boundary adjustment remain available.

   `comp_crossfade` uses `serde(default)` and is omitted at its default. Sanitize a loaded `ms` above 100 to 100 using the session's existing repair-report mechanism. Commands reject invalid values rather than silently clamping them.

   Missing `comp_crossfade` uses the complete default. A present setting supplies defaults for omitted members. Values representable by `u16` but above 100 are repaired to 100 and reported. Wrong JSON types, negative or nonintegral lengths, values outside `u16`, and unknown serialized fade variants follow the existing session-deserialization error path; this amendment does not claim to repair them.
3. **Recognizable comp crossfades.** An overlap is eligible for comp lifting only when exactly two adjacent, unlooped, unstretched audio clips of different numbered takes overlap inside one stack; the overlap has positive even sample length; both inner fades span exactly that overlap and have identical shape and curvature; and lifting followed by laying reproduces both complete clips exactly, including mapping, gain envelope, sync point, outer fades and `whole_fades`. The junction is the integer midpoint. Recognition carries no claim about who created the overlap.

   An overlap that fails these checks is an ordinary edited overlap. A comp operation that would need to alter it refuses the entire transaction with "{track} has an edited overlap that cannot be comped without changing it". It does not trim, normalize or reset that overlap. Overlaps outside the operation's affected clips remain byte-for-byte unchanged.

   Lifting and laying use dedicated reversible mapping operations, not destructive ordinary trims. Their identity check is performed on complete clip values. Temporary inverse data is not persisted and may not be relied on after save and reload.

   **Creation must also be reversible.** Before laying a new crossfade, prove that laying it and then lifting it using only the resulting stored clips restores the complete pre-lay logical clips, apart from clip ids. Recognition of the resulting overlap alone is insufficient. No existing inner fade or other property may be overwritten unless that property is recoverable from the stored result. If a new automatic crossfade cannot satisfy this rule, keep the planned take choice with its preserved clip processing and omit that new crossfade; report "No automatic crossfade at {position}: existing clip processing is preserved". For a group, omit it on every participating audio member. An explicit nonzero `takes.comp_crossfade` request that cannot satisfy the rule refuses atomically with "{track} has clip processing across this boundary that cannot be preserved". Existing edited overlaps still follow the refusal rule above.
4. **Laying one.** At a junction J between adjacent active audio clips of two different takes, both
   unlooped (no valid internal loop, ADR 0019) and unstretched (`stretch` 1.0), the half-length is h =
   min(floor(L / 2), the left clip's handle past its end, the right clip's handle before its start, the fade bounds of D.2), with handles
   as `edit.rs:917-920` (`handles`) measures them and L the length in samples (the lifted length for a
   junction that had one, else the session setting at the session rate). The left clip is extended by h
   and the right clip's start moved h earlier, and both get a fade of length 2h with the shape and
   curvature (lifted, or the setting's shape and 0). The overlap is centered on J, so lifting it gives J
   back exactly. h = 0 (Off, no handle, or a looped or stretched neighbor) leaves a hard junction. Report the actual sample length and duration. A shortened request names the actual limiting reason: source handle, segment length, neighboring fade, existing clip processing, or session start. Looped or non-unit-rate mappings say "No automatic crossfade for this clip mapping". Odd-sample rounding is reported as rounding, not as missing source audio. Reason for centering: the boundary
   stays where the user put it and is recoverable from the data alone, with no new field.

   Convert milliseconds to samples by flooring once at the session rate, then use `h = floor(L / 2)` before applying the handle and segment bounds. The stored overlap is exactly `2h` samples. Report that actual length, including odd-length rounding, rather than claiming the requested length was achieved.

   A new fade's half-length is additionally limited to half the logical length of each adjacent segment, rounded down, to the distance from J to the pre-edit session start, and to the available space before any preserved outer fade or neighboring fade window. Unaffected existing fade windows are fixed constraints. Plan affected new windows in increasing junction order from the same logical partition. All audio members use the smallest admissible half-length. If preserving existing processing leaves no space, use zero and report the limiting reason.

   Eligibility is tested through ADR 0056's effective source mapping. A non-unit or reversed mapping is not treated as ordinary forward rate-one audio merely because `stretch` equals 1. Such clips retain their mapping during comping and receive no automatic comp crossfade under this amendment.
5. **Where crossfades are laid back.** Only on the active playlist. A lifted crossfade whose junction
   still exists between two takes after the edit is laid back with its own length, shape and curvature;
   a junction the comp command created gets the setting's, subject to C.3's creation rule and C.4's bounds; a junction made by `takes.set_active` or a
   recording gets none.
6. **Per boundary.** `takes.comp_crossfade {track | tracks, at, ms: 0..100, exact?}`, label "Comp
   Crossfade", one undo step, reply `{changed, tracks, skipped, samples, shortened}` (`samples`: 2h laid):
   lifts the crossfade at junction `at` (a junction is addressed by J) and lays one of `ms` (0 removes it).
   Refusals: frozen; "{track} has no comp boundary at that position"; "ms must be an integer from 0 to 100".

   Changing a boundary's length preserves its existing shape and curvature. Adding a fade to a hard boundary uses the current session shape and zero curvature. Setting zero removes the fade without removing the logical boundary. A request equal to the existing result is a no-op.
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
2. **Minimum resulting segment.** The minimum applies to resulting logical take segments, not to the distance a boundary moves. A newly requested isolated segment shorter than M is dropped. Boundary movement may be one sample when the resulting adjacent segments remain valid.

   For a new swipe, M is `max(2 × configured crossfade length, floor(5 ms × sample rate))` on audio and `floor(5 ms × sample rate)` on MIDI. Short remainders are absorbed outward, each in its entirety, only when the requested take covers the added interval. Compute both sides from the same pre-edit partition and repeat to a fixed point; do not process one track or edge in a way that changes the other's input.

   Coalesce adjacent intervals assigned to the same take before applying the minimum. The rule governs newly created segments and newly shortened remainders; an untouched pre-existing short segment does not refuse an unrelated edit. Absorb a short remainder only in its entirety and only when the requested take covers it on every participant. If that is impossible, discard the connected proposed replacement component that would create that remainder and recompute from the original partition. Each iteration either absorbs a whole remainder or removes a proposed component, so termination is bounded by the finite partition. For a mixed group, use the largest minimum required by any participating member.

   **Fade bounds.** Every fade creation, restoration and length change is additionally bounded by the logical lengths of its adjacent segments and neighboring fade windows. No two fade windows may overlap within a segment. These bounds apply even when the session setting has changed since the segments were made.

   Reason: constrain newly created slivers while preserving existing short material, and bound fade windows independently so neighboring fades do not overlap.
3. **Moving a boundary.** `takes.comp_boundary {track | tracks, at, to}`, label "Move Comp Boundary", one
   undo step, reply `{changed, tracks, skipped, at}` (`at`: the position used). Refusals: frozen;
   "{track} has no comp boundary at that position"; "give to or remove: true, not both".

   **Move.** A boundary move directly replaces the boundary position in the planned logical partition. Clamp it to the connected coverage of the gaining take and the valid neighboring-segment limits. It does not run the new-isolated-segment rejection on its displacement. A zero displacement is a no-op.

   For movement, each adjacent segment's minimum is the smaller of its pre-edit length and M. Thus an already-short segment may grow but may not be shortened further. If no nonzero movement satisfies both sides, return unchanged. Movement retains the moved boundary's existing fade request, shape and curvature, subject to the new bounds; a moved hard boundary uses the current automatic-crossfade setting.
4. **Removing a boundary.** `takes.comp_boundary {…, at, remove: true}`, label "Remove Comp Boundary".

   **Remove.** Boundary removal extends the left take through the right logical segment only as far as its connected material reaches. It stops at the first gap. The reply reports the surviving boundary, or null only when that boundary is actually removed.
5. **Tempo.** A boundary is a clip edge in samples. Snapping reads the tempo map at the moment of the
   gesture; afterwards a tempo edit treats a comp boundary as it treats every clip edge. Crossfade lengths
   are milliseconds converted at the session rate, never beats. Follow Tempo clips (ADR 0063, not
   implemented) are out of scope.
6. **The pre-count zone (ADR 0052).** Positions are signed. A swipe or boundary may lie before bar 1
   wherever take material lies there (MIDI pickups today; audio after ADR 0052's slices 8 to 11). Snapping
   floors at `Session::start()`, as the grid does.
   A comp choice does not shift source material in time. Crossfade handles may expose additional source material, but automatic comp crossfades must not extend before the pre-edit `Session::start()`. Comping therefore does not grow the pre-count zone. Explicit ordinary trims retain ADR 0052's rules.

### E. The edit group comps together (maintainer; slice 3)

1. **Membership.** Capture the lead track before expansion. Expand active edit groups transitively to a fixed point, deduplicate track ids, and return members in session order with the lead identified separately. Edit groups contain track ids, not nested group objects; overlapping edit groups therefore connect transitively. Inactive groups and routing-folder ancestry do not expand the operation. Extract today's one-hop selection helper as a pure move first; changing it to transitive expansion is a separate behavioral change with tests.

   Explicit multiple-track requests must belong to one connected active edit-group component; otherwise refuse with "tracks are not in one active edit group". `exact: true` suppresses expansion and requires exactly one explicitly addressed track.

   Every take command that changes the session (`takes.comp`, `takes.comp_boundary`, `takes.comp_crossfade`, `takes.set_active`, `takes.flatten`, `takes.delete`) expands this way, through one helper, `edit_group_members` in a new `engine/src/edit_groups.rs`. The UI never passes `exact`; acting on one member is done by making the group inactive (Toggle Group Active, `track.group_toggle`). One command, one undo step, for all members. Reason: Logic's group editing and Live's linked-track editing agree on a persistent link, and a persistent link is what prevents the silent error: a member forgotten in an ad hoc selection plays a different performance than the rest of the kit at every seam. The folder group (Ctrl+G, ADR 0024) is a routing object and often holds a later overdub that must not comp with the kit.
2. **Preflight.** Resolve and validate every member before mutation, including frozen members that would otherwise be skipped. A member with no overlapping stack is skipped and named. A member with a stack but no requested take refuses the transaction. Compare logical requested-take coverage after virtual lifting, not physical crossfade extensions.

   Within the edited interval and adjacent segments needed for absorption or fades, participating members must have the same logical active take partition. Otherwise refuse with "{track} has a different comp layout than {lead}". Boundary commands require the same boundary position and left and right take numbers; otherwise use that refusal. Different active playlist indices are allowed: each member edits its own active playlist.

   A member whose requested-take coverage differs from the lead's refuses the transaction with "{track} has take {n} over a different range than {lead}". A skipped member is named in the reply's `skipped` and in the status line suffix "; skipped {names}: no takes there". Skipping a member without stacks and refusing on a member without the take are the maintainer's decisions **(maintainer)**. Reason: a partial group comp is the phase error the group exists to prevent; differing coverage is the same error over part of the range.

   Within group compatibility checks, check missing requested takes first, requested-take coverage second, active comp layout third, and existing crossfade compatibility fourth. Within each class use lead-first, then session order. The coverage failure is "{track} has take {n} over a different range than {lead}"; the layout failure is "{track} has a different comp layout than {lead}". Coverage means the logical intervals needed by this operation, including any proposed absorption and handle extension, not the complete duration of the take elsewhere in the song. Differences outside those intervals do not refuse the command. A missing requested take uses "{track} has no take {n} in that range", subject to E.4's explicit whole-lane and Delete Take skipping rules.

   The addressed lead must have a stack and the requested take for a range comp; otherwise use A.2's refusal before comparing members. Commands that permit the lead to be skipped use the first participating member in session order as the compatibility reference. If every member is skipped, return `changed: false`, `tracks: []` and the complete `skipped` list.
3. Compute the complete resulting partition once. Mixed audio and MIDI members share logical boundaries; MIDI never receives fades and is excluded from audio-handle minima. Audio members use identical actual fade lengths, shapes and curvatures. Incompatible existing boundary fades refuse with "{track} has a different comp crossfade than {lead}". Audio handle or segment bounds on any member shorten the fade on all participating audio members.
4. **Other commands.** A clicked-clip choice uses that clip's range on every participating member; it must not activate a longer whole clip beyond that range. It uses the same transaction with automatic creation of new fades disabled. A whole-lane choice and Delete Take skip and name members lacking the number; Delete Take refuses all when the number plays on any participating member. Flatten skips and names members with no stacks. An explicit `stack` index remains a single-track address and requires `exact: true`; expanded commands refuse it with "stack requires exact: true". Group operations publish once and undo once.
5. **Lanes in a group.** Showing or hiding one member's take lanes (T, the chip, the track menu) shows or
   hides every member's (view state).

### F. The gestures and the drawing

1. **Swipe.** In a take lane, a primary-button drag (egui's drag; a press egui does not report as a drag is
   still a click, so the click of decision 6 is unchanged) from x0 to x1 previews the planned result of the snapped range (F.8) and runs
   one `takes.comp` on release with `take` = the lane's number and `[min, max)` of the two snapped edges.
   The lane senses `Sense::click_and_drag()`; drag sensing, the ghost and the boundary handle live in a new
   `ui-studio/src/arrange/take_swipe.rs`; the gesture is a new `Gesture` variant. Success text uses the reply's actual changed segments. For one segment: "Take {n} plays from {a} to {b} on {target}". For several segments: "Take {n} now plays in {count} changed ranges on {target}: {a1} to {b1}; {a2} to {b2}; ...". `{target}` is the participating track's name or "{k} tracks"; positions use the transport counter's format. Show at most three ranges in the status line, followed by "; and {remaining} more"; the reply retains every range. Append the skipped-member suffix from E.2. For `changed: false`, say "No comp change"; do not claim the take already plays there when minimum-length filtering removed the request.
2. **Ghost.** While dragging nothing in the session changes and nothing is cloned per frame: the lane under
   the planned segments (F.8) is filled with `accent` at 25 percent, the main row over them gets a 1 px `accent`
   outline, and in a group the same is drawn on every member's main row and open take *n* lane. A boundary
   drag draws a 2 px `accent` line at the proposed position through the main row and the open lanes of every
   member. Reason: a live rebuild would clone the whole session every frame (five hours, eight tracks, four
   takes), and nothing needs to be heard during the drag.
3. **Highlight and dim** stay as decision 6 draws them (playing pieces at full, others at 35 percent).
4. **Boundary handle.** On the main row, a 2 px line at J in `selection.outline` at 60 percent and a 10 px
   wide tab, `CLIP_NAME_H` tall, at the top of the clip strip; the line continues at 30 percent through the
   open lanes. Hover: horizontal resize cursor and "Comp boundary: take {a} | take {b}. Drag to move;
   right-click for options" plus the actual crossfade length and shape (F.8); a shortening is reported only as the command or gesture result (C.4, F.6). Dragging it runs `takes.comp_boundary {at, to}` on
   release. Right-click menu: Crossfade 5 ms, Crossfade 10 ms, Crossfade 20 ms (the actual length checked, F.8),
   Remove Crossfade, Remove Boundary. Statuses: "Comp boundary moved to {pos} on {…}", "Comp boundary
   removed on {…}", "Comp crossfade {x} ms on {…}", "Comp crossfade removed on {…}".

   After Remove Boundary, say "Comp boundary removed on {target}" only when the reply's `at` is null. Otherwise say "Comp boundary moved to {pos} on {target}; take {n} ends there". A no-op says "No comp boundary change".
5. **Keyboard path (maintainer).** The lane menu gains **Use Take {n} for Selection**, which runs
   `takes.comp` with the arrangement's time selection (`EditState::selection`); disabled with the hover
   "Make a time selection first" when the selection is a point. No new keys. Reason: the lane menu and
   the time selection already reach every take operation from the keyboard and pointer; keys for moving a
   comp range between takes wait for someone to ask.
6. **The take cache.** `TrackTakes` (`ui-studio/src/takes.rs:19-24`) gains the track's boundaries
   (position, left and right take, crossfade length and shape), computed with the stacks once per document
   revision; drawing and hit-testing read them, so a frame with no edit computes nothing (the existing
   counter test extends to boundaries). Layout records for tests are `TakeBoundary {track, at, left, right, xfade, rect}` and `CompGhost {track, take, segments: [{start, end, rect}]}`, in a new file beside `finish.rs`. Each ghost segment is a sorted, nonempty, nonoverlapping planned logical interval; its rectangle covers that interval on the recorded row. An empty plan has no segment rectangles. Group previews emit a record for each participating row and no changed-range ghost for skipped members.

   Boundary cache data stores the actual overlap length and shape. A requested length, shortening flag and limiting reason are transient command or gesture results; they are not recoverable provenance after reload. After reload show the actual value, labeled custom when it matches no preset, without claiming that it was shortened or why.
7. **Help.** New help ids for the boundary handle, the comp crossfade setting and the lane solo (slice 4) in
   `ui-studio/src/help/ids.rs`, with their entries (F.9).
8. **Gesture lifetime.** Escape, capture loss, session replacement, document change or removal of the addressed track cancels the ghost without a command. A release may not apply a plan computed from an older document. Hit testing gives the boundary handle priority over clip movement and the lane swipe priority over arrangement selection.

   The ghost shows the planned clipped and absorbed result, not only the raw pointer range. Its computation uses cached stack data and does not clone the session per frame. Success text reports actual changed segments; a disjoint result must not be described as one continuously replaced range.

   The boundary tooltip shows actual fade length and shape. The preset menu checks the actual value; custom values are displayed explicitly, and a shortening is shown only as the command or gesture result (F.6). The session-setting shape uses the existing fade-shape selector.
9. Every slice updates `docs/control-protocol.md`, command specifications and replies, the user guide and applicable help entries in the same landing. Slice 1 documents numbering gaps, recovery and historical-number ambiguity. Slice 2 documents swipe, clipping, absorption, processing refusals, fade defaults and Off. Slice 3 documents group expansion and refusals. Slice 4 documents audition lifetime, persistent-operation cancellation and plug-in-state limits. New boundary, comp-setting and audition help ids have catalog entries and layout coverage.

### G. Lane audition (maintainer; slice 4)

1. **P7 verified.** The proposal's prerequisite holds: the Player compiles a plan from whatever
   `Arc<Session>` the host gives it (Context). Audition needs no audio-thread change; the host work it
   needs is the publication, guard and lifetime rules of G.3 and G.4.
2. **The control.** An **S** button at the right of each lane label (left of the menu button). On: the
   track (and, after slice 3, its active edit group) plays take *n* wherever it has material instead of the
   comp. One audition at a time per session; S on another lane moves it. View state: no undo step, not
   saved. The status message and persistent audition indicator use "Auditioning take {n} on {target}: the comp is unchanged", where `{target}` is the participating track's name or "{k} tracks". The indicator remains visible while stopped and is independent of transient status messages. It does not replace ADR 0062's transport state or pending-operation message. S is disabled on a
   frozen track ("Track is frozen").
3. **How.** A pure engine audition planner returns `Result<Session, AuditionRefusal>`. It applies the corresponding whole-lane take-choice plan to a private session, with the same participation, mapping, processing and frozen-member checks, and with no new automatic fades. It never calls mutation helpers while ignoring their failures. A refusal publishes nothing and leaves the current audition unchanged.

   **Publication and lineage.** Audition is a transient alternative clip arrangement for playback only. The host retains both the source document identity and the published audition identity. Publication caching includes document identity, document revision and audition selection; revision alone is insufficient. Reopen, low-latency changes, monitoring changes and publication failures preserve this distinction and never silently substitute the wrong arrangement.

   **Guards.** Audition cannot begin while recording is engaged or finalizing, while a transport prerequisite is pending, or during a render. Refuse with "Finish recording or rendering before auditioning a take". Group audition applies the same frozen-member, coverage and participation checks as the corresponding take choice, atomically.

   **Persistent operations.** Before Save, Save Copy, autosave state capture, export, bounce, freeze, commit, real-time render, recording preparation, device-state preservation, or a plug-in state operation, end audition and restore publication of the document through the existing lifecycle and lineage barriers. An operation requiring confirmed state waits or refuses through its existing mechanism; it must never accept an audition identity as proof that the document was processed. All serialized sessions and render inputs come from the document.

   This guarantees that the auditioned clip arrangement is not saved or printed. It does not roll back stateful plug-ins' internal response to audio heard during audition; their state capture retains the project's existing semantics after document publication. The user guide states this distinction.

   Audition is not a new transport phase. Its publication uses ADR 0062's admission and synchronization barriers. It cannot supersede an admitted start's prerequisite. A failure to restore document publication prevents the dependent persistent operation from proceeding; the failure is reported through that operation's existing mechanism.
4. **Lifetime.** Audition ends on any document-identity change, edit, undo, redo, session replacement, close, S again, or any persistent operation listed above. Stop alone does not end it. The audition indicator follows G.2's shared rule. Record clears audition before preparing or submitting its start, including Resume after a take-safe locate; clearing it after submission is too late.
   Reason: S is a solo; a solo that turns itself off at Stop would play the comp the next time Play is pressed, which is not what the user left on.
5. **The lane label's hover** gains "Click to play this take everywhere (replaces the comp)".

### Implementation

Every commit builds; every slice runs the full local gates, ships alone and adds no surface a later slice
replaces. All tests are deterministic and device-free: sessions built in tests, offline renders
(`transit_mix::offline::render_range`), layout records, and the device-free Player
(`host/testing.rs:144`). Slice 2 changes a shared take primitive (`activate_clip`), so it runs the full
workspace test.

| Slice | Work | Files | Gate tests |
|---|---|---|---|
| 1. One take number per pass - implemented at 7437e347 (2026-12-06); recording-safety refutation review settled | The pass-placement description and one numbering function over it (B.1 to B.3); the pass's numbers on every new piece, the range checked before mutation (B.4); lap index on audio pieces; live placement, audio and MIDI crash recovery and Slice to MIDI share one prepared result (B.5); placed, empty and refused MIDI placement outcomes, a refused journal kept discoverable and no recovery checkpoint of half a prepared pass (A.4, B.5); the status count of B.7; user guide: numbering gaps, recovery and historical-number ambiguity (F.9). No UI change. | `engine/src/takes.rs`, `io/recording.rs`, `midi_take.rs`, `autosave.rs`, `cmd/slice_to_midi.rs`, `ui-studio/src/host/recording.rs`, `host/autosave.rs`, new `engine/src/takes_pass_tests.rs`; `docs/user-guide.md` | `pass_numbers_agree_across_tracks_with_an_earlier_punch_and_a_later_track`, `a_lone_clip_takes_the_pass_number_when_another_track_stacks`, `a_first_pass_over_nothing_numbers_nothing`, `audio_and_midi_laps_share_numbers_and_a_dropped_short_lap_leaves_its_number_unused`, `an_empty_midi_lap_keeps_the_numbers_of_the_laps_after_it`, `a_midi_overdub_merge_is_no_pass_track`, `slice_to_midi_numbers_as_a_one_track_pass`, `crash_recovery_numbers_a_pass_as_placement_does`, `per_track_numbers_load_unchanged_and_the_next_pass_takes_one_number`, `uneven_lap_counts_report_the_pass_take_count`, `recovery_audio_then_midi_uses_one_preplacement_number`, `single_clips_on_different_laps_do_not_trigger_unnumbered_exception`, `cancelled_resume_places_no_phantom_pass`, `record_off_pause_and_fault_finalize_one_pass`, `empty_unplaced_and_merged_passes_report_actual_counts`, `take_number_overflow_preserves_recording_without_duplicate_numbers`, `existing_explicit_and_derived_take_identities_do_not_change`, `number_overflow_does_not_mark_midi_placed`, `recovery_placement_refusal_does_not_delete_the_journal`, `recovery_checkpoint_never_records_only_half_a_prepared_pass`, `a_midi_playlist_that_cannot_be_copied_refuses_the_whole_pass`, `a_midi_clip_that_does_not_land_rolls_the_whole_pass_back`, `a_live_refused_pass_recovers_whole_after_its_autosave`, `a_refused_pass_stays_on_offer_through_another_recording_a_save_and_a_close`, `a_frozen_midi_track_refuses_the_whole_live_pass`, `a_journal_whose_track_is_gone_refuses_the_whole_recovered_pass`, `no_checkpoint_handed_over_holds_half_a_pass`, `a_pass_of_audio_over_a_clip_and_midi_is_one_step_after_the_last_edit`, `discarding_an_older_autosave_does_not_delete_a_retained_pass_journal`, `a_retained_pass_owns_a_whole_copy_of_its_journal`; existing take tests unchanged |
| 2. Swipe comping on one track | `takes.comp`, `takes.comp_boundary`, `takes.comp_crossfade` with the shared command contract (A.2); the atomic edit plan (A.3); recognition, lift and lay (C.3 to C.5), around `takes.set_active` and before recording's placement, with recoverable placement refusals (A.4); creation reversibility and omission of an unsafe automatic crossfade (C.3); deterministic fade bounds (C.4); material and edit preservation (A.8); `CompCrossfade`, its load repair and `setup.session`; the swipe, ghost, boundary handle and menu, lane menu entries, Session Settings row, take cache boundaries; control protocol and user guide "Takes and comping" (F.9) | new `engine/src/takes_comp.rs`, `takes_xfade.rs`, `takes_comp_tests.rs`; `takes.rs`, `takes_join.rs`, `cmd/takes.rs`, `io/recording.rs`, `midi_take.rs`, `cmd/options.rs`, `model/src/takes.rs`, `model/src/session.rs`; new `ui-studio/src/arrange/take_swipe.rs`, `arrange/take_lanes.rs`, `takes.rs`, `session_settings.rs`, `help/ids.rs`, a layout-record file beside `finish.rs`; `docs/control-protocol.md`, `docs/user-guide.md` | `a_swipe_plays_the_take_exactly_over_the_range_and_conserves_material`, `swiping_the_old_take_back_rejoins_one_clip_with_whole_notes_and_fades`, `a_boundary_moved_and_moved_back_restores_the_take_material`, `removing_a_boundary_leaves_no_fade_inside_a_take`, `laying_and_lifting_a_comp_crossfade_is_the_identity` (gain envelope, sync point, whole fades), `no_comp_crossfade_next_to_a_looped_or_stretched_clip`, `a_comp_crossfade_is_shortened_symmetrically_to_the_handles`, `comp_crossfade_render_passes_the_discontinuity_probe_and_a_hard_cut_fails`, `a_swipe_where_the_take_already_plays_leaves_no_undo_step`, `one_comp_command_is_one_undo_step`, `a_short_remainder_is_absorbed_and_a_short_segment_is_dropped`, `a_swipe_is_clipped_to_a_shorter_take`, `a_frozen_track_refuses_every_comp_command_before_any_change`, `comp_works_before_bar_one`, `a_midi_note_across_a_boundary_sounds_in_the_left_piece_and_returns_whole`, `choosing_a_take_and_recording_after_a_comp_leave_no_fade_inside_a_take`, `delete_take_refuses_a_partly_comped_take`, `flatten_keeps_what_the_comp_sounded_like`, `the_comp_crossfade_setting_round_trips_and_the_default_writes_nothing`, `setup_session_refuses_an_out_of_range_comp_crossfade`, `more_than_one_track_is_refused_until_group_comping`, `manual_asymmetric_crossfade_is_preserved_or_refused_without_change`, `unequal_inner_fade_shapes_are_not_normalized_by_comping`, `crossfade_round_trip_preserves_complete_clips_after_save_reload`, `crossfade_handles_preserve_gain_points_sync_points_and_outer_fades`, `comp_cut_through_existing_fade_preserves_render_or_refuses`, `comp_preserves_loop_phase_and_stretched_source_mapping`, `comp_does_not_expose_duplicate_playlist_copies_as_takes`, `unchanged_unnumbered_comp_does_not_materialize_or_allocate`, `batch_activation_does_not_invalidate_pending_piece_ids`, `one_sample_boundary_move_is_not_dropped_as_a_short_swipe`, `boundary_fade_resize_cannot_overlap_neighboring_fades`, `remove_boundary_stops_at_the_first_source_gap`, `comp_conserves_source_intervals_notes_and_controllers_not_only_lengths`, `recording_over_comp_lifts_before_duplicate_and_placement`, `flatten_render_matches_before_and_after_with_short_handles`, `comp_undo_redo_restores_exact_snapshots`, `midi_boundary_orders_note_off_and_pedal_release_before_right_events`, `midi_boundary_preserves_pitch_bend_and_program_stream_semantics`, `looped_midi_and_negative_pickups_keep_their_existing_mapping`, `refused_midi_placement_keeps_a_discoverable_unplaced_journal`, `new_crossfade_lay_then_persisted_lift_restores_logical_clips`, `unrepresentable_automatic_fade_is_omitted_without_resetting_processing`; UI: `a_lane_drag_runs_one_comp_with_the_snapped_range`, `shift_drag_comps_without_snapping`, `a_lane_click_still_chooses_the_whole_clip`, `the_ghost_changes_nothing_until_release`, `the_boundary_handle_drags_and_its_menu_removes`, `use_take_for_selection_comps_the_time_selection_and_is_disabled_without_one`, `the_take_cache_recomputes_no_boundaries_without_an_edit`, `stale_or_cancelled_swipe_commits_nothing` |
| 3. The edit group | `edit_group_members` (pure move first, its own commit; transitive expansion is a separate behavioral commit with tests, E.1); expansion, preflight, refusal classes and `exact` for every take command; group lanes; group ghosts; control protocol and user guide (F.9) | new `engine/src/edit_groups.rs`; `cmd/edit.rs`, `cmd/takes.rs`, `takes_comp.rs`, `takes_xfade.rs`; `ui-studio/src/takes.rs`, `arrange/take_swipe.rs`, `arrange/take_lanes.rs`; `docs/control-protocol.md`, `docs/user-guide.md` | `edit_select_expands_groups_through_the_shared_helper`, `a_group_comp_gives_every_member_identical_boundaries_and_crossfades`, `a_member_without_the_take_refuses_the_whole_group`, `a_member_with_the_take_over_a_different_range_refuses`, `a_member_without_takes_is_skipped_and_named`, `a_frozen_member_refuses_the_group`, `exact_comps_one_member`, `group_flatten_delete_and_set_active_expand`, `a_group_boundary_needs_a_boundary_on_every_member`, `group_render_sums_like_one_member_and_an_offset_boundary_does_not`, `one_group_command_is_one_undo_step`, `overlapping_edit_groups_expand_transitively`, `different_comp_layouts_refuse_the_entire_group`, `mixed_audio_midi_group_shares_boundaries_without_midi_fades`, `different_active_playlists_do_not_change_group_scope`, `ordinary_eight_track_comp_with_edge_fades_and_envelopes_succeeds`, `group_take_lengths_differing_only_outside_the_edit_do_not_refuse`; UI: `showing_a_members_lanes_shows_the_group`, `the_ghost_draws_on_every_member` |
| 4. Lane audition | the pure audition planner returning `Result<Session, AuditionRefusal>` (G.3); publication and lineage, guards, persistent-operation barriers and lifetime (G.3, G.4); S per lane; the stopped-state indicator; user guide (F.9) | `engine/src/takes_comp.rs` (or `takes.rs`), `ui-studio/src/host/plugin_state.rs`, `host/state_guard.rs`, `plugin_header.rs`, `arrange/take_lanes.rs`, `takes.rs`, `help/ids.rs`; the host's save, autosave, render and recording entry points; `docs/user-guide.md` | `audition_publishes_a_copy_with_the_take_chosen_and_leaves_the_document_alone`, `an_auditioned_render_equals_the_render_with_the_take_chosen`, `an_edit_record_or_session_change_ends_the_audition_and_stop_does_not`, `audition_follows_the_edit_group`, `audition_is_unavailable_on_a_frozen_track`, `state_jobs_end_the_audition_and_wait_on_the_document`, `audition_cannot_start_during_recording_or_rendering`, `save_autosave_and_reopen_restore_document_lineage_before_capture`, `offline_and_realtime_prints_never_use_audition_clip_selection`, `record_and_resume_restore_document_before_start_submission`, `audition_stop_persists_with_visible_indicator_and_undo_clears_it` |

Additional deterministic gates:

- `manual_asymmetric_crossfade_is_preserved_or_refused_without_change`
- `unequal_inner_fade_shapes_are_not_normalized_by_comping`
- `crossfade_round_trip_preserves_complete_clips_after_save_reload`
- `crossfade_handles_preserve_gain_points_sync_points_and_outer_fades`
- `comp_cut_through_existing_fade_preserves_render_or_refuses`
- `comp_preserves_loop_phase_and_stretched_source_mapping`
- `comp_does_not_expose_duplicate_playlist_copies_as_takes`
- `unchanged_unnumbered_comp_does_not_materialize_or_allocate`
- `batch_activation_does_not_invalidate_pending_piece_ids`
- `one_sample_boundary_move_is_not_dropped_as_a_short_swipe`
- `boundary_fade_resize_cannot_overlap_neighboring_fades`
- `remove_boundary_stops_at_the_first_source_gap`
- `comp_conserves_source_intervals_notes_and_controllers_not_only_lengths`
- `recording_over_comp_lifts_before_duplicate_and_placement`
- `flatten_render_matches_before_and_after_with_short_handles`
- `comp_undo_redo_restores_exact_snapshots`
- `recovery_audio_then_midi_uses_one_preplacement_number`
- `single_clips_on_different_laps_do_not_trigger_unnumbered_exception`
- `cancelled_resume_places_no_phantom_pass`
- `record_off_pause_and_fault_finalize_one_pass`
- `empty_unplaced_and_merged_passes_report_actual_counts`
- `take_number_overflow_preserves_recording_without_duplicate_numbers`
- `existing_explicit_and_derived_take_identities_do_not_change`
- `overlapping_edit_groups_expand_transitively`
- `different_comp_layouts_refuse_the_entire_group`
- `mixed_audio_midi_group_shares_boundaries_without_midi_fades`
- `different_active_playlists_do_not_change_group_scope`
- `midi_boundary_orders_note_off_and_pedal_release_before_right_events`
- `midi_boundary_preserves_pitch_bend_and_program_stream_semantics`
- `looped_midi_and_negative_pickups_keep_their_existing_mapping`
- `audition_cannot_start_during_recording_or_rendering`
- `save_autosave_and_reopen_restore_document_lineage_before_capture`
- `offline_and_realtime_prints_never_use_audition_clip_selection`
- `record_and_resume_restore_document_before_start_submission`
- `audition_stop_persists_with_visible_indicator_and_undo_clears_it`
- `stale_or_cancelled_swipe_commits_nothing`

Conservation tests compare interval mappings and complete event multisets. Rendering tests verify retained source mapping and processing outside the authorized fade windows under ADR 0056's applicable gain-accuracy contract. Unity-gain cases without fades or envelopes null against the unchanged material; envelope cases also compare stored breakpoints and exact reconstruction, and do not assert a stronger numerical guarantee than ADR 0056. Group tests include unequal source handles and nonidentical microphone signals. Device-free host tests inject publication failure and pending acknowledgments; requested-session identity alone is not evidence that the audio side applied the correct plan.

What the named tests assert, where the name does not say it:

- `pass_numbers_agree_…`: three armed tracks, one punched in over part of an earlier pass and one created
  after pass 1, all show the same number for pass 3; the later track has no lane for 1 or 2.
- `comp_crossfade_render_passes_the_discontinuity_probe_and_a_hard_cut_fails`: two audio takes of one 220 Hz sine at amplitude
  0.5, take 2 in antiphase, 48 kHz; a swipe puts the boundary at a peak of take 1. Over the 20 ms around the
  boundary, the largest sample-to-sample step of the offline render is at most twice the largest step of
  take 1 alone over the same window. Negative control in the same test: the same swipe with the setting Off
  gives a step above that bound (about the full peak-to-peak, 1.0). It is a discontinuity probe on one signal, not proof that a comp crossfade is click-free on
  arbitrary audio.
- `group_render_sums_…`: three members holding identical takes; after the group comp, the render of the
  three summed equals three times one member's render within 1e-6 (an in-process comparison, no pinned
  hash); negative control: one member's boundary moved by 48 samples by hand exceeds that bound around the
  seam. It detects unequal boundary processing across members; it does not prove the absence
  of comb filtering in general.
- `a_swipe_plays_the_take_exactly_…`: after the swipe the active playlist plays take *n* over exactly the
  segments; for every take, the source mapping over its logical intervals, including hidden material, is what
  it was (A.8: crossfade handles are counted separately, and equal total lengths are not taken as evidence); no
  clip id appears twice.
- `a_boundary_moved_and_moved_back_restores_the_take_material`: moving a boundary and moving it back restores
  the original take material and clip properties, excluding newly allocated clip ids and allocator history
  (A.8); undo restoring the exact snapshot is `comp_undo_redo_restores_exact_snapshots`.
- `audition_publishes_…`: on the device-free Player, after S the Player has requested the audition copy
  (`has_requested_session`) and its publication is confirmed (requested identity alone is not taken as evidence),
  the document is equal to before, and the undo history did not grow.

### Out of scope

Saved alternate comps (the reopen clause); comping tracks outside an edit group together; zero-crossing
snapping; per-boundary shapes beyond the existing fade shapes and the fade-shape menu; hearing the comp
while dragging; keys for moving a comp range between takes; Follow Tempo clips (ADR 0063); take names,
colors, lane order and Clear Take Lanes; the other loop-recording carry-overs of #25, which stay on #25;
playing a take's material on two tracks at once.

### Decisions

Made by the maintainer (2026-12-05):

1. Option A storage: a swipe is the take choice over a range; no new clip or track field, no format-version break, no new migration; saved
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

Decided by this record, which the maintainer may overturn. After the first judging round, items 1, 4, 5, 7, 11
and 12 are accepted (with the conditions now written into the body), item 3 is accepted with conditions, and
item 2's default, presets and range and items 6, 8, 9 and 10 are the maintainer's product calls.

Acceptance by delegation accepts the following defaults independently. The maintainer may overturn any one without reopening the storage model, pass identity, atomicity, preservation or publication-safety requirements.

- Crossfade default: 10 ms Equal Power. Alternatives include 10 ms Linear, another duration, or Off by default; the correlation and transient trade-offs are stated in C.2.
- Presets and protocol range: Off, 5, 10 and 20 ms, with integer lengths from 0 to 100 ms. Alternatives are a different preset set or range; all choices retain actual-value reporting and the same material and segment bounds.
- Minimum and absorption: `max(2 x configured crossfade length, 5 ms)` for audio, 5 ms for MIDI, with outward absorption. Alternatives are no product minimum beyond representable nonempty segments, a different minimum, or dropping/refusing short results without absorption. Fade-window safety remains mandatory independently.
- Group commands: every session-changing take command expands the active edit group. Alternative: expand range comp and boundary commands only, leaving Choose Take, Flatten and Delete Take local. Each retained group operation remains atomic.
- Group lane visibility: showing or hiding one member's lanes affects the group. Alternative: lane visibility remains local even while edits expand the group.
- Boundary length control: a preset submenu with actual and custom values shown. Alternative: a numeric length dialog or field using the same command and bounds.
- Audition lifetime: Stop preserves audition with a persistent indicator. Alternative: Stop ends audition and restores the document arrangement. Persistent-operation barriers apply in either case.

1. **Shift, not Alt/Cmd, bypasses snapping** (D.1): Shift already does on every arrangement drag; Alt and
   Ctrl/Cmd copy. Alternative: Alt/Cmd for the comp drag only, which would make the comp drag the one
   arrangement drag with a different bypass. *Judged: accepted.*
2. **The setting is per session** (C.2), default 10 ms Equal Power, presets Off, 5, 10 and 20 ms, range 0 to
   100 ms over the protocol. Alternative: a per-machine preference. *Judged: per-session storage accepted; the
   default, presets and range are the maintainer's product call.* The trade-off: Equal Power keeps the power of
   uncorrelated takes steady but raises identical in-phase material by about 3 dB at the midpoint; Linear (equal
   gain) avoids that rise on identical material but dips in power by about 3 dB on uncorrelated takes. The
   judging round would favor Linear for strongly correlated alternate material and does not block on Equal Power.
3. **Crossfades are centered on the boundary and only between unlooped, unstretched audio clips** (C.4).
   Alternative: Logic-style placement before the boundary, which would need the junction stored. *Judged:
   accepted with conditions: reversible recognition (C.3) and segment and fade bounds (D.2).*
4. **Whole-take choices and recordings make no crossfade** but lift and lay back only the existing ones their exchanges must alter, a recording
   before its placement (A.4). *Judged: accepted, with lifting before destructive placement and preservation of
   unaffected fades (A.4, A.8).*
5. **A MIDI note belongs to the piece it starts in** on unlooped MIDI (A.5). *Judged: accepted for unlooped MIDI,
   with the event and controller contract of A.5.*
6. **Minimum segment** max(2 × crossfade, 5 ms), 5 ms on MIDI, applied to resulting segments and not to boundary
   moves, with outward absorption (D.2). *The maintainer's product call:* the 5 ms floor and the absorption are
   product choices, not engineering necessities; the absorbed result is shown (F.8).
7. **Differing take coverage in a group refuses the command** (E.2), an extension of decision 5. *Judged:
   accepted; the current comp layout and boundary compatibility are preflighted too (E.2).*
8. **Every take command expands the edit group**, including Choose Take, Flatten and Delete Take, and
   showing one member's lanes shows the group's (E.1, E.4, E.5). *The maintainer's product call:* technically
   acceptable with the scope, stack addressing and atomic refusal rules of section E.
9. **A boundary's crossfade is set from a preset submenu**, not a length dialog (F.4). *The maintainer's product call:*
   acceptable while actual and custom values stay visible (F.4, F.8).
10. **Audition does not end at Stop** (G.4); the proposal ended it there. *The maintainer's product call:* acceptable with the
    stopped-state indicator and the persistent-operation barriers (G.3, G.4).
11. **A pass is one latched capture finalized by the transport lifecycle** (B.1): a take-safe locate finalizes
    it and Resume prepares a new pass; a first recording over nothing numbers nothing only when every new piece
    belongs to lap 0, each track places one clip and none has take material there (B.3). *Judged: lifecycle
    basis accepted; the mechanics number once from a complete pre-placement description (B.2, B.3).*
12. **Refusal texts follow today's take commands** and so appear after "bad parameters for \`takes.…\`:"
    in the status line. Alternative: strip the prefix for take commands, a change to every take refusal. *Judged: accepted.*

## Amendment 2026-12-07: swipe comping surface and slice 2 installments

**Status:** Accepted by delegation 2026-12-07 after four judging rounds; the maintainer may overturn the listed delegated decisions. It specifies what the amendment of
2026-12-06 leaves to the drawing and the gestures of slice 2, changes its rules where a rule below says
**Supersedes**, protects recordings while slice 2 lands in parts and afterwards, and splits slice 2 into five installments.
Nothing here touches slices 1, 3 and 4 except where a rule says so. A static mockup of slice 2 was shown to
the maintainer, who liked it, including its 44-point take lanes; the decisions below settle what the mockup
left open. Decisions S.1 to S.12 were made on the maintainer's behalf by delegation and are listed at the end
for him to overturn; choices this record made where every source was silent are marked **(choice)** and listed
for the judging round. Facts about the code were read at `main` e16a0225; paths are under `crates/`.

### Context: what the code does today

- **New tracks are Small, so their take lanes are 22 points with no waveform.** `Track::new` sets
  `TrackHeight::Small`, 46 points (`model/src/track.rs:326`), and ADR 0044 decision 1 makes Small the height of
  new tracks and of Reset; Medium (88) is only the enum's deserialization default (`track.rs:81`). ADR 0044
  decision 6 sizes a take lane `clamp(22 × H / 46, 22, 220)` for a main row of H points
  (`ui-studio/src/arrange/geometry.rs:51`): 22 at Micro, Mini and Small, 42.1 at Medium, 63.1 at Large, 105.2 at
  Jumbo, 210.4 at Extreme. A lane clip is drawn 3 points inside its lane with a 14-point name strip
  (`CLIP_NAME_H`, `theme.rs:299`) and its waveform or notes only when the body under the strip is more than
  4 points (`arrange/clips.rs`, `draw_clip`). A 22-point lane therefore draws names only: comping by eye is not
  possible on a new track without making it taller first. The mockup's "today: 22 points, no waveform" frame
  is the default case.
- **Lane clips are drawn and hit at their stored extents.** `take_lanes.rs:112-130` draws every clip of take n
  at its stored range, full strength when it is on the active playlist and 35 percent otherwise, and senses a
  click on that whole rectangle; a click on an active clip sends nothing. An active clip extended into a
  crossfade is therefore drawn full strength over the part where the neighboring take is the one chosen.
- **The "n takes" chip** is drawn once per playing clip of a stack (`arrange/take_lanes.rs:51-88`): at the
  clip's right end when the clip is at least 72 points wide, otherwise as a 10-point glyph at its left edge,
  which is where a boundary tab goes after a comp. Chips are hidden on a main row under 24 points (`:37`).
- **A lane click** runs `takes.set_active {track, clip}` on the whole clip under the pointer
  (`take_lanes.rs:126-130`, `ui-studio/src/takes.rs:121-127`), undo label "Choose Take"
  (`engine/src/cmd/takes.rs:13-14`), status "Take {n} plays on {track}".
- **The activation primitive and its callers.** `takes::activate_clip` (`engine/src/takes.rs:45`) returns a
  refusal; `takes::set_active` (`:107`), the load migration (`takes_migration.rs:19`) and
  `takes.set_active {clip}` (`cmd/takes.rs:97`) propagate it, but `settle_new_takes` discards it
  (`takes.rs:284`, `let _ = activate_clip(...)`). `settle_new_takes` is called by audio placement
  (`io/recording.rs:763`), MIDI placement (`midi_take.rs:508`) and Slice to MIDI (`cmd/slice_to_midi.rs:332`).
- **Placement has one pre-commit check point.** `place_core` (`io/recording.rs:357-422`) prepares both media
  kinds, numbers the pass and validates destinations before anything is committed; a failure there or later
  rolls the document back and takes the refused-pass path (`refuse`, `:445`): take files kept as sources and
  listed as unplaced, the MIDI journal kept. Live Stop, crash recovery (`Placement::Merged`, "no playlist
  duplicated", `:285`) and the retry of a retained pass (`place_kept_core`, `:343`) all run through it. Audio
  placement writes each piece with `edit::place_clip`, which clears whatever the piece covers on the active
  playlist (`edit.rs:254-261`); settlement runs after it.
- **Placement overwrites before settlement looks.** For each audio destination, `place_audio`
  (`io/recording.rs:716`) duplicates the playlist when the pass covers material, captures the active playlist
  as `base` (`:735`), overwrites the covered material with `edit::place_clip` (`:753`) and only then settles
  (`:763`), which selects `base` again; the first new clip already plays there, so `activate_clip` returns
  unchanged (`takes.rs:49`). Settlement therefore never sees the material the first clip overwrote. MIDI
  replacement has the same order (`midi_take.rs:470-508`), and a MIDI overdub merge changes the existing clip in
  place and bypasses settlement. Overwriting cuts the covered clips with `split_clip`, which resets the inner
  fades of both pieces (`edit.rs:53-54`), so a pass that covers part of a fade window changes how the kept
  piece outside the pass sounds.
- **Retention of a refused pass.** After a refusal the host retains the pass in its own folder
  (`ui-studio/src/host/recording.rs:574`, `host/autosave.rs:73`, `retain_refused`). When that write fails, the
  failure is appended to the report, but no owner of the pass is kept to retry it: the take files and the
  journal stay on disk and listed in the session, which is weaker than a pass the next launch offers.
- **Colors.** F.2's `accent` is the design language's `signal` (`TOKENS.accent` is `SIGNAL`,
  `ui-studio/src/theme.rs:136` and `:210`), and egui measures in points, so F.2's "px" are points.
- **Positions.** The transport counter prints `transit_time`'s bar, beat, sixteenth and tick as
  `"{bar:>3}. {beat}. {sixteenth}. {tick:03}"` (`ui-studio/src/transport.rs:192-197`), for example
  `  3. 2. 1. 000`; the export dialog and the Cursor menu line print it trimmed (`finish.rs:1025-1028`,
  `menus.rs:558`). Lane labels keep only bar and beat (`takes/labels.rs`, `lane_label`).
- **Undo** has no label in the Edit menu row ("Undo", `menus.rs:567`); command labels show in Undo History.
  `setup.session`'s label is "Session" (`engine/src/cmd/options.rs:150-152`).
- **Session Settings** has one section today, Automation, with the touch-return slider
  (`ui-studio/src/session_settings.rs`).
- **The recording-placement code** has open defects: a read-only review of the placement and recovery paths at
  e16a0225 found that crash recovery places audio without preserving the material it covers, placement onto a
  frozen track bypasses the freeze guard (including a MIDI overdub merge), a refused placement leaves its
  notices, counters and internal journal entries behind, a refused pass is not owned durably when retention
  fails, and a converted source loses its identity across repeated recovery.

### S.1 Take lanes are at least 44 points (by delegation)

1. **Height.** An open take lane is `clamp(22 × H / 46, 44, 220)` points for a main row of H points: the
   proportional rule of ADR 0044 decision 6 with its minimum raised from 22 to 44. New tracks (Small, 46) and
   every height up to 92 points, Medium included, therefore get 44-point lanes, the mockup's height; Large gets 63.1, Jumbo 105.2,
   Extreme 210.4. At Micro the main row is 16 points and each open lane 44, so a Micro track with its lanes
   open is `16 + 44 × lanes` points tall; that is accepted, because lanes are opened to comp and comping needs
   the waveform. There is no separate lane resize handle and no new setting or view state: the user makes
   lanes taller by making the track taller (the existing height gestures, keys and View > Track Height).
2. **One lane form.** Every lane draws its clips as the main row does: name strip, then the waveform or notes in
   the body. At 44 points the lane clip is 38 points with a 24-point body, above `draw_clip`'s 4-point threshold,
   so a lane never draws names only. Round 1's 36-point threshold and names-only form are dropped: no lane
   height reaches them.
3. **Supersedes** ADR 0044 decision 6's sentence "A take lane is `clamp(22 * H / D, 22, 220)`", which becomes
   "A take lane is `clamp(22 * H / D, 44, 220)`", and the take-lane half of its gate line "At H=46, default
   automation/take lanes are 56/22; at H=92 they are 112/44", which becomes "56/44" and "112/44". ADR 0044's
   "Take lanes gain no separate handle", its automation-lane rules and every other rule stay. Reason: comping
   is done by eye, a lane without a waveform defeats it, and new tracks are Small.

### S.2 A lane click switches the comp section under the pointer (by delegation)

1. **One logical-partition planner.** One pure engine function reads a take stack's active-playlist clips,
   with their take numbers (explicit or derived, decision 2), and returns, in time order, two kinds of region:
   **logical comp intervals**, each owned by one take, and **unsupported overlap regions**. It drops nothing:
   every position that some active clip of the stack covers lies in exactly one logical interval or exactly
   one unsupported region, and the positions no active clip covers are gaps, which belong to no take.
   - **Recognized comp crossfades.** Where two active clips of different take numbers intersect, the
     intersection is a recognized comp crossfade when C.3 recognizes it (two unlooped, unstretched audio
     clips with a positive even overlap, both inner fades spanning exactly that overlap with identical shape
     and curvature, and the lift-then-lay identity) and no third active clip of the stack shares a sample
     with that overlap (this is how the planner reads C.3's "exactly two adjacent" clips). Its junction J is
     C.3's integer midpoint: the left clip's take owns the overlap up to J and the right clip's take from J.
   - **Unsupported overlap regions.** Every other intersection of two active clips of different take numbers
     is unsupported: a clip nested inside another, a clip inside another's handle or crossfade window, fade
     windows that do not match, three or more takes over the same samples, and every overlap between MIDI
     clips (C.3 recognizes only audio). The union of these intersections, merged where they share a sample,
     gives the unsupported regions, each a half-open range `[s, e)`. The midpoint rule never assigns them and
     nothing in them is dropped.
   - **Logical comp intervals.** Every other covered position belongs to the one take that covers it, or, inside
     a recognized comp crossfade, to the side of J it lies on. Clips of one take number that overlap each
     other, with no other take sharing those samples, are one take's interval (an ordinary edit, A.8's
     material). Adjacent positions owned by the same take form one interval.

   A **comp boundary** is a position where two logical intervals of different take numbers meet (C.7, read
   through this partition); the edge of an unsupported region is not a comp boundary and gets no mark. This is
   the virtually lifted ownership of A.3 and E.2. Execution of every comp command and section click, the hover
   outline, the swipe ghost, lane drawing, lane hit-testing and the take cache's boundaries (F.6) all read this
   one planner; none reads a clip's drawn extent or the "on the active playlist" flag to decide who plays where.
   The planner's output is kept in the take cache under its existing key (the engine revision and the
   document's identity, F.6); undo and redo advance the revision, so no new cache design is needed.

   **What an unsupported region means.** It is drawn as it plays today: in the lane of take n, a take-n clip on
   the active playlist is drawn at full strength over the region (it plays there, summed with the others) and
   any other take-n clip at 35 percent. It is not clickable as a section (S.2.2 gives the hover). A comp
   command (`takes.comp`, `takes.comp_boundary`, `takes.comp_crossfade`, `takes.set_active {at}`) whose
   affected range meets an unsupported region, touching counts, is refused whole with "{track} has takes that
   overlap in that range" and changes nothing (S.2.5's step 5). The affected range is the requested range of
   `takes.comp`, the section of a section click, for a boundary move the span from the boundary to its
   destination, for a boundary removal the right segment it extends over, and for `takes.comp_crossfade` the
   boundary's requested fade window. A fade laid or laid back next to a region stays out of it through D.2's
   segment bound: the region ends the adjacent logical segment. A recording pass whose untrimmed range meets one on an audio destination
   is refused whole and kept (S.11.2 until 2.5, then 2.5's preflight). A whole-clip `takes.set_active` and the
   lane label click are not comp commands: they keep A.4 and C.3, and refuse with C.3's text only when their
   exchange must alter an overlap. Flatten and Delete Take are unchanged. Reason: the region's ownership is not
   a choice between two takes, so any rule that assigned it would claim an answer the data does not hold; a
   general solver for layered edits is out of scope. The user resolves the overlap by editing it (or by
   Flatten) and then comps.

   Worked examples (lengths in samples, every clip on the active playlist of one stack, audio unless stated):
   - A `[0, 100)` and B `[20, 30)`, no matching fades: the planner returns A `[0, 20)`, unsupported `[20, 30)`,
     A `[30, 100)`, and no comp boundary. With take C's clip `[0, 100)` on another playlist, a click in take C's
     lane at 50 has the section `[0, 100)`, which meets the region, so it sends nothing and
     `takes.set_active {at: 50}` is refused; a recording over `[50, 60)` does not meet the region and places (S.12 permitting); one over
     `[25, 28)` or `[30, 40)` (touching) is refused and kept.
   - A `[0, 100)`, B `[20, 90)`, C `[30, 40)`: the intersections `[20, 90)` and `[30, 40)` share samples, so the
     planner returns A `[0, 20)`, unsupported `[20, 90)`, A `[90, 100)`. A recording over `[60, 70)` meets the
     region and is refused and kept; no boundary is invented at 35 or 55.
   - MIDI takes 1 `[0, 100)` and 2 `[40, 60)`: unsupported `[40, 60)`; a swipe of take 3 over `[50, 80)` is
     refused.
   - A `[0, 60)` and B `[40, 100)` with a recognized 20-sample crossfade centered on J = 50, and take C's clip
     `[45, 55)` on the active playlist inside that window: no recognized crossfade remains; the planner returns
     A `[0, 40)`, unsupported `[40, 60)`, B `[60, 100)`.
2. **Lane drawing and hit-testing.** In the lane of take n, a take-n clip is drawn at full strength exactly
   over the logical intervals where the planner says take n plays and, when it is on the active playlist, over
   the unsupported regions it covers (S.2.1), and at 35 percent everywhere else, including an active clip's
   crossfade extension past its logical interval. For a pointer at position p in
   that lane, the first rule that applies decides:
   - p lies in an unsupported overlap region (S.2.1): no command, no outline; hover "Takes overlap here, so
     this range cannot be comped";
   - the planner says take n plays at p: no command; hover "Take {n} plays here";
   - a take-n clip not on the active playlist has a stored range containing p: that clip is the candidate c
     (where several do, the one with the latest start, then the lowest clip id); hover "Play take {n} here"
     with the section outline of S.2.3, or, when that section meets an unsupported region (touching counts),
     no outline, no command and the hover "Takes overlap in this section, so it cannot be comped";
   - otherwise (p lies only on an active take-n clip's crossfade extension, with no other take-n material
     there): no command, no outline, no hover text.
   So a click in the outgoing handle of take A past J chooses A's remainder clip from J, and a click in the
   incoming handle of take B before J chooses B's earlier clip up to J, because logically the other take
   plays there.
3. **The section.** For candidate c with stored range `[cs, ce)` and the click at p: L is the last comp
   boundary of c's stack at or before p, R the first after p. The section is `[max(cs, L), min(ce, R))`; with
   no boundary on one side, that side is c's own edge; with none on either side, the section is the whole of
   c, which is today's behavior. A click exactly at a boundary J chooses the section to its right. Boundaries
   of other stacks are not considered. Gaps and the edges of unsupported regions are not boundaries, so a
   section can span gaps and, across a gap, material of other takes; a section that meets an unsupported
   region is refused (S.2.1):
   - A plays `[0, 4)`, nothing `[4, 6)`, B `[6, 10)`; take C's lane clip spans `[0, 10)`. A click at 2 gives the
     section `[0, 10)`: C plays over all of it, filling the gap and replacing both A and B, and the changed
     range is `[0, 10)` (where nothing played and C now plays counts as changed).
   - A plays `[0, 4)`, C `[5, 6)`, B `[7, 10)`, gaps between; take C's lane clip spans `[0, 10)`. A click at 2
     gives the section `[0, 10)` and the changed ranges `[0, 5)` and `[6, 10)`: two disjoint ranges.
     (Take C here has material on two playlists over `[5, 6)`, as hand edits can leave it.)
4. **Section endpoints are kept.** A click selects exactly its section: D.2's minimum, outward absorption and
   isolated-segment rejection do not apply. An existing short section can be chosen, and a remainder left
   between c's edge and L or R keeps the take that played there, however short. Only fades may come out
   shorter, under D.2's fade bounds and C.4's handle bounds, independently of the section.
5. **The command.** `takes.set_active {track, clip, at?}` gains `at`: with it, clip c's take plays over the
   section containing `at`; without it, over the whole clip as today. Refusal "at must lie inside the clip"
   when `at` is outside `[c.start, c.end)`, then S.2.1's "{track} has takes that overlap in that range" when the
   section meets an unsupported region, both before any change. The engine computes the section with the planner; the UI calls
   the same pure function on its cached data for the outline, so outline and command cannot disagree. The
   click runs A.3's transaction with the creation of new crossfades disabled (C.1, E.4), in five steps:
   1. reversibly lift every recognized comp crossfade whose window meets the section (handle extensions and
      inner fades; C.3);
   2. exchange the logical material over the changed ranges and rejoin by decision 3's rule (A.1, A.3);
   3. for each lifted junction whose position is still a comp boundary, lay back its previous length, shape
      and curvature as the request, subject to C.3's reversibility, C.4's handle and mapping bounds (the take
      now beside it may have shorter handles) and D.2's fade bounds; "its own length" is a request, not a
      promise, and the actual length is reported (S.10);
   4. a lifted junction whose position is no longer a comp boundary (the neighbor is now take n, or a gap)
      gets no crossfade;
   5. if any step cannot preserve complete clip processing (A.8, C.3), refuse the whole command with that
      rule's text and change nothing: document, clip-id allocator, revision and history stay as they were.
   A new junction the click makes at c's edge is hard. Label "Choose Take"; a successful click is one undo
   step and a true no-op none. The same five steps are how every comp command lifts and lays back; the
   commands differ only in their requests (S.10) and in whether new junctions get crossfades (C.1).
6. **Reply and status.** The reply is today's `{moved, take}` plus `changed`, `segments` (A.2's changed
   ranges, possibly several and disjoint), `start` and `end` (the section) and `edges` (S.10). The status is
   F.1's one-range or several-ranges text built from `segments`, then S.10's edge suffix; "No comp change"
   when `segments` is empty and nothing else changed. A modifier held during the click changes nothing
   **(choice)**; Shift stays the snap bypass of drags only.
7. **Composition.** The lane label click (take n plays in every stack it has material in) is unchanged and
   still a whole-take choice. **Use Take {n} for Selection** ignores sections: it comps exactly the time
   selection, as a swipe over that range does, under D.2. A swipe is the way to choose a range other than a
   section; a click is the way to swap the take of one section.
8. **Supersedes** decision 6's "A click on a lane's clip makes its take play there" (it now plays over the
   section under the pointer); F.1's "the click of decision 6 is unchanged"; F.3's "Highlight and dim stay as
   decision 6 draws them" (they follow the planner, S.2.2); and E.4's first sentence for slice 3, which
   becomes: "A clicked-clip choice uses the section rule of S.2 on the lead and the same range on every
   participating member." Reason: after a few swipes one dimmed clip spans several sections, and a click that
   switches all of them throws away comp work the user did not point at.

### S.3 The crossfade default and its two levels (by delegation)

1. **Default.** A comp boundary that `takes.comp` creates (a swipe, Use Take {n} for Selection) gets the
   session's comp crossfade, default 10 ms Equal Power, as C.2 says.
2. **Two levels, no lane level.** The crossfade is set per boundary and per session. Per boundary: the
   boundary menu's lengths and **Remove Crossfade**, which run `takes.comp_crossfade` (C.6, S.8.4). Per
   session: the **Comp crossfade** row of Session Settings (S.8.1), which sets the session's value for
   boundaries made after the change on every track. The lane menu's entry is a shortcut to that same session
   setting and says so: it is labeled **Session Comp Crossfade** and its hover reads "Sets the session's comp
   crossfade for boundaries made after the change, on every track. Existing crossfades stay as they are."
   There is no per-lane or per-track crossfade setting; this record departs from the input's per-lane level
   (delegated; listed below). Reason: a per-lane value is new stored state on a lane that is only a view of a
   take number, and the two existing levels already reach every boundary.
3. **The tension, recorded.** The project rule is that transit makes no audible change the user did not
   apply. Section C's exception stays: a hard cut between two takes of one performance steps the waveform at
   the cut, which is heard as a click on most sustained material, so a hard cut is itself an audible artifact
   the user did not ask for; the user who swipes has asked for the transition; and the exception is bounded
   (only junctions `takes.comp` creates, never a click, a whole-take choice, a recording or a boundary
   command: S.3.5), visible (S.4), named in the status line (S.10), undone with the gesture, and one menu row
   from Off. The default is the maintainer's to flip to Off; doing so changes one constant and no other rule.
4. **A swipe edge at an existing junction keeps that junction's kind.** A new swipe edge, or any changed-range
   end, that lands at the exact position of a comp boundary that existed before the command reuses that
   junction, even when the take numbers on either side change: a hard junction stays hard, and a crossfaded
   one keeps its length request, shape and curvature (S.2.5's steps 3 and 4 apply). Only a position that was
   no comp boundary before the command is a **created** junction. **Supersedes** C.5's "a junction the comp
   command created gets the setting's" by this definition of created; C.5's other clauses stay.
5. **A moved boundary keeps its kind (choice).** A boundary drag never creates a crossfade, nor does a
   Remove Boundary that stops at a gap and so moves the boundary (D.4): a crossfaded boundary keeps its length
   request, shape and curvature wherever it lands (laid back under D.2's bounds and reported with origin
   `moved` and its previous overlap as `requested`, S.10.2), and a hard boundary stays hard. A restored crossfade that its bounds shortened to zero is hard from then on, and moving it later keeps
   it hard (no provenance is stored). **Supersedes** D.3's "a moved hard boundary uses the current
   automatic-crossfade setting" and removes `takes.comp_boundary` and "a boundary drag" from C.1's list of
   commands that create crossfades, leaving `takes.comp`, the lane swipe and Use Take {n} for Selection.
   Reason: a boundary the user set to Off would otherwise get a crossfade back when moved, and the data cannot
   tell a hard boundary the user chose from one with no handle.

### S.4 Boundary marks: crossfaded and hard look different at every zoom (by delegation)

A 10 ms crossfade is under one point wide at the default zoom, so the mark carries the difference, not the
fade. Marks are drawn from the take cache's boundaries (F.6), which come from the planner (S.2.1).

1. **Two installments.** Installment 2.3 draws the marks, noninteractive: tab and line only, no hit area, no
   hover, no cursor, no input taken, so every lane and clip gesture under them works as without them.
   Installment 2.4 adds the hit area, tooltip, cursor, drag and menus.
2. **Geometry.** Let the main row's clip rectangle at J (as `draw_clip` places the clips there) span
   `[top, bottom]`. The tab is centered on J, snapped to whole pixels at every scale, 10 points wide and
   `min(14, bottom − top)` points tall from `top`; the main-row line is 2 points wide from the tab's foot to
   `bottom`, drawn only when that length is positive; in every open lane a 1-point line at 30 percent alpha
   runs the lane's height and is paint only, never a hit target. At Micro the clip rectangle is 14 points, so
   the tab fills it and no main-row line is drawn. Every rectangle is built as a minimum and a maximum with the
   maximum never below the minimum, and is intersected with the timeline and the row; an empty intersection
   paints nothing and hits nothing. Alpha is 60 percent at rest and 100 percent on hover and during a drag
   (2.4), for the tab and the main-row line together. No new token.

   | | Tab | Line |
   |---|---|---|
   | **Crossfaded** (overlap > 0) | filled `selection.outline`, radius 2, with an X cut into it: two 1-point strokes in `bg.window` between the points (J − 3, top + 4) and (J + 3, top + 10), and (J − 3, top + 10) and (J + 3, top + 4), each end clamped into the tab | solid `selection.outline` |
   | **Hard** (no overlap; every MIDI boundary) | hollow: a 1.5-point inside stroke of `selection.outline`, radius 2, no fill | solid `selection.outline` |

   At Micro the X keeps its two strokes inside the 14-point tab. The X repeats the crossfade X every overlap
   already draws (`fades.rs`, `draw_cross`), which still draws under the mark at its true width once a zoom
   makes it wider than 2 points. `bg.window` contrasts with `selection.outline` in both themes.
3. **Low zoom.** Tabs of boundaries closer than 10 points overlap. They paint in increasing J, so the later
   tab is on top. Each boundary's layout record carries its tab rectangle and the width of it left visible by
   later tabs; a tab with at least 3 visible points shows its kind. Zooming in separates them.
4. **Hit area (2.4).** The tab plus a strip 6 points wide centered on J over `[top, bottom]` of the main row,
   intersected with the timeline; never in a lane. Where two boundaries' hit areas overlap, the boundary whose
   J is nearest the pointer's x wins, and on a tie the later one (the one painted on top). Inside its hit
   area a boundary wins over clip movement, clip edge trims and the two clips' inner fade handles (F.8 named
   clip movement only). Lanes have no clip trims, so nothing in a lane competes. Trimming a comp piece's edge
   at a boundary is done by moving the boundary (D.3); a one-sided trim there (leaving a gap or an overlap) is
   deferred: it is a later task line on the slice 2 tracking issue, and Flatten is not offered as its route.
5. **Tooltip (2.4).** Line 1 is F.4's "Comp boundary: take {a} | take {b}. Drag to move; right-click for
   options". Line 2: `Crossfade {len}, {shape}` (shape as `FadeShape::label` prints it, for example "Equal
   Power") on a crossfaded boundary, `No crossfade (hard cut)` on a hard audio boundary, no second line on
   MIDI.
6. **Cursor (2.4, choice):** the horizontal resize cursor over the hit area and during a boundary drag (F.4);
   the default arrow everywhere else in a lane, during a swipe and over the chip.

### S.5 MIDI boundaries (by delegation)

1. **Menu.** The boundary menu on a MIDI track holds only **Remove Boundary**; the crossfade rows and Remove
   Crossfade are left out, not greyed. On a MIDI track's lanes the lane menu leaves out **Session Comp
   Crossfade** **(choice)**: a control that cannot act on this track is not shown; Session Settings keeps the
   session-wide row.
2. **Notes across a boundary** are A.5's rule, unchanged. This record adds no MIDI rule.
3. A MIDI boundary is always drawn hard (S.4); its edges report hard cuts (S.10).

### S.6 The "n takes" chip (by delegation)

One chip per stack, not per playing clip: on the stack's last playing piece (the active clip whose take owns
the stack's last logical interval, S.2.1, or, when an unsupported region ends the stack, the active clip with
the latest stored end, ties to the lower clip id), at its right end, the wide form (64 × 12.5 points, `{n} takes`) when that
piece is at least 72 points wide and the 10-point glyph `[end − 12, end − 2]` otherwise. A chip whose rectangle,
widened by 2 points a side, would meet a boundary tab (a last piece narrower than about 19 points), or whose
rectangle lies outside the timeline (the last piece is scrolled off), is not drawn in that frame **(choice)**.
The T button and the track menu always show or hide the lanes. Chips stay hidden on a main row under 24 points.
**Supersedes** the per-clip chip of `take_lanes.rs` (view behavior, no record text).

### S.7 Drag readouts (by delegation)

A small field near the pointer while a swipe or a boundary drag is in progress, never otherwise:
`surface.inset` fill, 1-point `line.strong` edge, radius 3, height 17, Mono 400 11 in `text`, 5 points of padding
a side, so its width W is the text's width plus 10. Positions use the transport counter's format, trimmed
(`bars_beats`, as the export dialog prints it):

- swipe: `Take {n} · {a} – {b}`, the two snapped edges in time order (the requested range; the ghost shows the
  planned segments), for example `Take 2 · 2. 3. 1. 000 – 4. 2. 1. 000`; with Shift the ticks show the
  unsnapped edge;
- boundary drag (2.4): `Boundary {from} → {to}`, `{to}` being the proposed position after D.3's clamping,
  which is also where the 2-point drag line (F.2) is drawn **(choice)**.

**Placement and containment.** With the pointer at x and the timeline spanning `[left, right]`: the field's
left edge is x + 14 when `x + 14 + W ≤ right`; otherwise x − 14 − W when that is at least `left`; otherwise
(neither side fits) `clamp(x + 14, left, right − W)`, and `left` when W exceeds the timeline's width, where
the field is clipped at `right` (the only case in which its text may be cut, outside the domain of the
truncation gate). Its top is 4 points below the lane's top (the main row's top for a boundary drag), clamped so
the field stays inside the timeline vertically.

### S.8 Session Settings and the lane menu (by delegation)

1. **Session Settings** gains a section **Takes** under Automation with one row: the label **Comp crossfade**,
   a combo box with Off, 5 ms, 10 ms, 20 ms, and the existing fade-shape selector beside it (F.8). A value set
   over the protocol that matches no preset (C.2: integers 0 to 100) is shown in the face and as one more
   checked row at the end of the list, `{x} ms`; choosing it sends nothing. There is no typed field
   **(choice)**. The shape selector stays enabled while Off **(choice)**: the shape is stored and applies when a
   length is chosen again. Under the row in `text.faint` 11: "A swipe blends the two takes over this length at
   each edge it makes. Off makes hard cuts. Saved with the session."
2. **The lane menu** on an audio track, in this order: Flatten Takes, Delete Take {n}, a separator, Use Take {n}
   for Selection, **Session Comp Crossfade** ▸ with Off, 5 ms, 10 ms, 20 ms (and the custom row as above), the
   session's current value checked, hover as in S.3.2. The popup is wide enough for `Use Take 9999 for
   Selection` and `Session Comp Crossfade` at Sans 12 with no truncation (it is 150 points today).
3. **Commands and strings.** The Session Settings row and the lane menu shortcut both run `setup.session
   {comp_crossfade_ms}` or `{comp_crossfade_shape}`, one undo step labeled "Session"; status `Comp crossfade
   for new boundaries: {len}, {shape}` or `Comp crossfade for new boundaries: Off` **(choice)**. **Supersedes**
   C.2's lane menu label "Comp Crossfade", which becomes "Session Comp Crossfade"; the Undo History label of
   the boundary commands stays "Comp Crossfade".
4. **Boundary menu (2.4)** on an audio boundary (F.4's rows): Crossfade 5 ms, Crossfade 10 ms, Crossfade 20 ms,
   the actual length checked, a separator, Remove Crossfade, Remove Boundary. A length that matches no preset
   adds a checked row `Crossfade {len}` after the presets; choosing it sends nothing. A preset matches when its
   laid length at the session rate (`2 × floor(floor(ms × rate / 1000) / 2)` samples) equals the actual
   overlap. On a hard boundary no row is checked and Remove Crossfade is disabled with the hover "This boundary
   has no crossfade" **(choice)**.

### S.9 Order of work: slice 2 in five installments (by delegation)

Each installment builds, lands independently and adds no surface a later one replaces; each updates the
control protocol, the user guide and help in the same landing (F.9). "Nothing in the app" does not mean
invisible: 2.1 and 2.2 change `takes.set_active`, the shared activation primitive and what the protocol can
put in a document, so existing lanes, playlist selection, recording and Flatten meet those results at once;
S.11 and S.12 protect recordings from 2.1 on.

**Prerequisites of 2.1** (not only of 2.5), each landed first with its own tests:
1. placement onto a frozen track refused for the whole pass, including a MIDI overdub merge;
2. crash recovery preserving the earlier takes it covers, as live placement does;
3. a complete refusal boundary: notices, counters and internal journal entries of the attempt rolled back
   with the document (part 1 of a refusal, below);
4. durable ownership of a refused pass: a refused pass has a durable, discoverable, retryable owner from the
   refusal until a retry places it or the user discards it, which survives another recording, a save, a close
   and a restart, and which every later launch offers; when retention fails, the failure is reported and the
   pass stays owned by the running session, which keeps trying to retain it, until retention succeeds; an
   unreadable journal is never deleted; nothing is reported as retained for recovery that is not. Its tests
   include `a_retention_failure_then_restart_offers_the_pass_once` (a first retention fails and is reported, a
   later one succeeds, and the next launch offers the pass exactly once).

S.11 and S.12 refuse passes from 2.1 on, so these four come first. **Prerequisite of 2.5** in addition: source
identity that survives repeated recovery of a converted take. Linking each to its issue is a dispatch
prerequisite of the installment that needs it, and that installment's result note names their landed commits.

**A refused pass, in two parts.** Every refusal of a recording pass in this record (S.2.1, S.11, S.12, 2.5's
contract) is these two parts, in this order, and tests assert them separately:
1. **Rollback of the attempted placement.** Everything the attempt changed is undone: the document's tracks,
   playlists, clips, take numbers and settings, the clip-id allocator, and the attempt's notices, counters and
   internal journal entries are as they were before the attempt, and no placement step is in the history.
   Nothing of either media kind is placed.
2. **Publication of the retained pass.** Then, as the pass's one "Record" history entry, the pass's take files
   are added as sources and listed as unplaced with the reason, its MIDI journal is listed, and the pass is
   handed to its durable owner (prerequisite 4) and offered for retry. That entry adds these and nothing else;
   the status line says "Recording kept but not placed: {reason}" (A.4).

| # | Work | What the user sees | Tests (new names in bold) |
|---|---|---|---|
| 2.1 | Engine comp model and boundary math: the planner with its unsupported overlap regions and C.3's recognition test, including the pure lift and lay functions its identity check uses (S.2.1; 2.2 is the first to change documents with them); `takes.comp`, `takes.comp_boundary` (move and remove) and `takes.set_active {at}` (S.2) with the shared contract (A.2), the atomic plan (A.3), MIDI partition (A.5), clipping, minimum and absorption (A.6, D.2), boundary move and removal (D.3, D.4), pre-count positions (D.6), preservation (A.8); `edges` in every reply (S.10; in 2.1 every edge is hard with `requested` 0 and `limit` null, and 2.2 fills in requests); `CompCrossfade`, its load repair and `setup.session` fields (C.2). Every junction is hard in 2.1; an existing overlap the plan must alter refuses (C.3's edited-overlap rule), and a command touching an unsupported region refuses (S.2.1). The interim recording refusal and the activation-caller audit (S.11); recording preservation before destructive placement (S.12). | Nothing in the app's controls. Over the protocol: comping with hard junctions, one undo step per command; the protocol page says crossfades arrive with 2.2. A recording pass is refused and kept, where today it places, when on an audio destination it meets a comp crossfade or takes that overlap (from a session loaded from another build or a hand edit, S.11), or on any destination it covers any part of a locked clip or, on audio, crosses the edge of a clip fade (S.12). | `a_swipe_plays_the_take_exactly_over_the_range_and_conserves_material`, `swiping_the_old_take_back_rejoins_one_clip_with_whole_notes_and_fades`, `a_boundary_moved_and_moved_back_restores_the_take_material`, `a_swipe_where_the_take_already_plays_leaves_no_undo_step`, `one_comp_command_is_one_undo_step`, `a_short_remainder_is_absorbed_and_a_short_segment_is_dropped`, `a_swipe_is_clipped_to_a_shorter_take`, `a_frozen_track_refuses_every_comp_command_before_any_change`, `comp_works_before_bar_one`, `a_midi_note_across_a_boundary_sounds_in_the_left_piece_and_returns_whole`, `delete_take_refuses_a_partly_comped_take`, `the_comp_crossfade_setting_round_trips_and_the_default_writes_nothing`, `setup_session_refuses_an_out_of_range_comp_crossfade`, `more_than_one_track_is_refused_until_group_comping`, `manual_asymmetric_crossfade_is_preserved_or_refused_without_change`, `comp_cut_through_existing_fade_preserves_render_or_refuses`, `comp_preserves_loop_phase_and_stretched_source_mapping`, `comp_does_not_expose_duplicate_playlist_copies_as_takes`, `unchanged_unnumbered_comp_does_not_materialize_or_allocate`, `batch_activation_does_not_invalidate_pending_piece_ids`, `one_sample_boundary_move_is_not_dropped_as_a_short_swipe`, `remove_boundary_stops_at_the_first_source_gap`, `comp_conserves_source_intervals_notes_and_controllers_not_only_lengths`, `comp_undo_redo_restores_exact_snapshots`, `midi_boundary_orders_note_off_and_pedal_release_before_right_events`, `midi_boundary_preserves_pitch_bend_and_program_stream_semantics`, `looped_midi_and_negative_pickups_keep_their_existing_mapping`, **`set_active_at_chooses_the_comp_section_under_the_position`**, **`set_active_at_with_no_boundary_chooses_the_whole_clip`**, **`set_active_at_outside_the_clip_is_refused`**, **`set_active_at_a_boundary_chooses_the_section_to_its_right`**, **`set_active_at_with_a_boundary_on_one_side_uses_the_clip_edge_on_the_other`**, **`a_section_across_gaps_reports_its_changed_ranges`** (both S.2.3 examples), **`a_section_click_keeps_an_existing_short_section_and_a_short_remainder`**, **`a_section_click_on_fragmented_take_material_changes_only_the_clicked_clip_range`**, **`a_refused_comp_leaves_allocator_revision_and_history_unchanged`**, **`the_planner_splits_a_recognized_crossfade_at_its_midpoint`**, **`the_planner_keeps_a_nested_clip_as_an_unsupported_region`** (S.2.1's first example), **`the_planner_keeps_three_overlapping_takes_as_one_unsupported_region`** (the second example, with the pass over `[60, 70)` refused and kept), **`the_planner_treats_every_midi_overlap_between_takes_as_unsupported`**, **`a_clip_inside_a_crossfade_window_makes_it_unsupported`** (the fourth example), **`the_planner_leaves_no_covered_position_unowned`** (every covered position in exactly one interval or region, over generated stacks), **`comp_commands_and_section_clicks_touching_overlapping_takes_are_refused_whole`**, **`a_pass_outside_a_nested_overlap_places`** (the first example's `[50, 60)`), **`comp_replies_list_every_changed_range_edge_in_time_order`**, **`a_pass_meeting_a_comp_crossfade_is_refused_whole_and_kept`** (live Stop, crash recovery, retained-pass retry, punch, cycle; audio with MIDI in the same pass), **`a_pass_meeting_overlapping_takes_is_refused_whole_and_kept`** (the same paths), **`a_pass_over_hard_comp_boundaries_places_and_keeps_every_take`** (live and recovery), **`a_loaded_session_with_comp_crossfades_refuses_a_pass_over_them`**, **`settlement_refusals_propagate_from_every_activation_caller`** (audio, MIDI, Slice to MIDI), **`a_pass_through_part_of_a_fade_is_refused_before_any_placement`** (S.12's example), **`a_pass_covering_a_whole_fade_window_or_touching_one_places`**, **`a_pass_over_a_locked_clip_is_refused_on_every_path`** (live Stop, crash recovery, retained-pass retry, punch, cycle, MIDI replacement, MIDI overdub merge) |
| 2.2 | Engine crossfades: lift and lay applied to documents (C.3 to C.5; recognition and the pure lift and lay functions landed in 2.1), creation reversibility and omission (C.3), fade bounds (C.4, D.2), `takes.comp_crossfade` (C.6), edge results with lengths, shapes and limits (S.10), reused junctions (S.3.4), a moved boundary keeps its kind (S.3.5), the section click's five steps over crossfades (S.2.5), `takes.set_active` lifting and laying back (A.4's first paragraph), Flatten over crossfades (A.7). | Nothing in the app's controls. Over the protocol: swipes make crossfades at created junctions. Existing take clicks lay back surviving crossfades; Flatten keeps them as ordinary crossfades. | `removing_a_boundary_leaves_no_fade_inside_a_take`, `laying_and_lifting_a_comp_crossfade_is_the_identity`, `no_comp_crossfade_next_to_a_looped_or_stretched_clip`, `a_comp_crossfade_is_shortened_symmetrically_to_the_handles`, `comp_crossfade_render_passes_the_discontinuity_probe_and_a_hard_cut_fails`, **`choosing_a_take_after_a_comp_leaves_no_fade_inside_a_take`** (the choosing half of `choosing_a_take_and_recording_after_a_comp_leave_no_fade_inside_a_take`), `flatten_keeps_what_the_comp_sounded_like`, `unequal_inner_fade_shapes_are_not_normalized_by_comping`, `crossfade_round_trip_preserves_complete_clips_after_save_reload`, `crossfade_handles_preserve_gain_points_sync_points_and_outer_fades`, `boundary_fade_resize_cannot_overlap_neighboring_fades`, `flatten_render_matches_before_and_after_with_short_handles`, `new_crossfade_lay_then_persisted_lift_restores_logical_clips`, `unrepresentable_automatic_fade_is_omitted_without_resetting_processing`, **`comp_crossfade_render_matches_the_fade_law_reference`**, **`a_moved_boundary_keeps_its_crossfade_or_its_hard_cut`**, **`a_moved_crossfade_reports_its_previous_request_wherever_it_lands`**, **`comp_replies_report_every_new_and_restored_edge`**, **`a_click_in_either_crossfade_handle_chooses_by_logical_ownership`**, **`a_section_replacement_lays_back_a_surviving_crossfade_within_the_new_takes_handles`**, **`a_swipe_edge_on_an_existing_hard_junction_keeps_it_hard`**, **`a_restored_crossfade_shortened_to_zero_stays_hard_when_moved`**, **`tied_bounds_report_the_first_limit_in_precedence`**, **`off_reports_new_hard_edges_and_restored_crossfades_each_by_position`**, **`differing_effective_source_mappings_get_no_automatic_crossfade`**; `a_frozen_track_refuses_…` and `more_than_one_track_…` extended to `takes.comp_crossfade` |
| 2.3 | The swipe: lane `click_and_drag` surface, ghost and readout (F.1, F.2, S.7), the section click with planner-driven drawing, hit-testing and hover outline (S.2), Use Take {n} for Selection (F.5), the take cache's boundaries (F.6), 44-point lanes (S.1), the noninteractive boundary marks (S.4.1 to S.4.3), the lane menu's Session Comp Crossfade and the Session Settings row (S.8), every status string with the edge suffix (S.10), help for the comp crossfade setting (F.7). | Swipe comping on audio and MIDI lanes with crossfades at created edges, each edge named in the status line; a click swaps one section; crossfaded and hard boundaries told apart at a glance; the session setting one menu row away. Boundaries cannot be dragged yet and nothing on them invites a drag. | `a_lane_drag_runs_one_comp_with_the_snapped_range`, `shift_drag_comps_without_snapping`, `the_ghost_changes_nothing_until_release`, `stale_or_cancelled_swipe_commits_nothing`, `use_take_for_selection_comps_the_time_selection_and_is_disabled_without_one`, `the_take_cache_recomputes_no_boundaries_without_an_edit`, **`the_take_cache_boundaries_follow_undo_and_redo`**, **`an_overlap_region_is_drawn_as_it_plays_and_takes_no_section_click`**, **`a_lane_click_switches_only_the_comp_section_under_the_pointer`** (replaces `a_lane_click_still_chooses_the_whole_clip`), **`a_lane_click_with_no_comp_chooses_the_whole_clip`**, **`the_section_hover_outlines_what_a_click_switches`**, **`lane_drawing_and_hits_follow_logical_ownership_not_drawn_extents`**, **`a_swipe_over_a_gap_ghosts_only_covered_segments`**, **`the_swipe_readout_prints_transport_positions`**, **`the_swipe_readout_stays_inside_a_narrow_timeline`**, **`comp_status_names_every_edge_by_one_rule`** (includes a positive overlap under 0.1 ms), **`the_session_comp_crossfade_menu_and_session_row_set_the_setting`**, **`comp_crossfade_controls_are_absent_on_midi_lanes`**, **`take_lanes_are_44_points_from_micro_to_medium_and_draw_content`** (new-track Small, Medium, Micro), **`crossfaded_and_hard_boundaries_draw_different_tabs_at_every_zoom`**, **`boundary_marks_take_no_input`**, **`recording_over_a_comp_crossfade_is_refused_from_the_app_and_the_protocol`**, **`swipe_layout_holds_at_three_scales`** |
| 2.4 | Boundaries: hit area and priority, tooltip, cursor, drag with line and readout, the boundary menu (audio, hard, custom length, MIDI), the chip once per stack (S.4.4 to S.4.6, S.6, S.8.4), help for the boundary handle (F.7). | Boundaries can be dragged, adjusted and removed; the chip no longer sits under a tab. | `the_boundary_handle_drags_and_its_menu_removes`, **`the_boundary_menu_checks_the_actual_length_and_shows_a_custom_one`**, **`a_midi_boundary_menu_has_only_remove_boundary`**, **`the_boundary_drag_readout_shows_the_clamped_position`**, **`a_boundary_drag_is_one_undo_step`**, **`the_boundary_handle_wins_over_clip_move_trim_and_fade_handles`**, **`overlapping_tabs_paint_in_time_order_and_hit_the_nearest_boundary`**, **`boundary_hit_areas_at_micro_fit_the_clip_rect_and_never_invert`**, **`boundary_hit_areas_never_reach_a_lane`**, **`the_take_chip_never_touches_a_boundary_tab`**, **`the_take_chip_is_not_drawn_for_an_offscreen_last_piece`**, **`the_boundary_readout_falls_back_when_neither_side_fits`** |
| 2.5 | Recording over a comp, after all the placement fixes above, under the contract below; the interim refusal of S.11 over recognized comp crossfades is removed in the same landing (the refusal over unsupported regions, S.2.1, and S.12 stay). | Recording over a comp keeps its surviving crossfades or refuses the pass with "Recording kept but not placed: {reason}", the pass kept for retry. | `recording_over_comp_lifts_before_duplicate_and_placement`, `refused_midi_placement_keeps_a_discoverable_unplaced_journal`, **`recording_after_a_comp_leaves_no_fade_inside_a_take`** (the recording half), **`crash_recovery_over_a_comp_keeps_earlier_takes_and_lifts_crossfades`**, **`a_comp_preflight_refusal_keeps_the_pass_durably_for_retry`**, **`live_recovery_and_retry_place_a_pass_over_a_comp_identically`**, **`a_failure_at_any_stage_of_a_pass_over_a_comp_rolls_back_whole`** (failure injected at each stage), **`a_mixed_audio_midi_pass_refused_by_one_side_places_neither`**, **`undo_and_redo_across_recording_over_a_comp_restore_exact_snapshots`**, **`a_converted_source_keeps_its_identity_across_recovery_over_a_comp`**, **`recording_across_one_or_both_crossfade_edges_keeps_only_surviving_junctions`**, **`the_old_playlist_copy_never_becomes_a_take_after_recording_over_a_comp`**, **`punch_and_cycle_passes_over_a_comp_follow_the_same_contract`** |

**2.5's contract.** A recording pass over a comp is one transaction:

1. **Boundary.** Preparation and numbering (B.2 to B.5) for both media kinds, then a preflight over every
   destination track (frozen tracks, copyable playlists, the planner's partition and its unsupported regions on
   audio destinations (S.2.1), recognition of every comp crossfade the pass's untrimmed range meets, the planned
   lifts, S.12's checks over the lifted clips, and A.3's copy rule), then lifting, playlist duplication,
   placement, settlement, laying back and validation, published once as the pass's one "Record" step (crash
   recovery's punch trim stays its own step after it, as today). A refusal at any stage, from either media
   kind, is a refusal in the two parts of S.9: the attempted placement is rolled back, then the retained pass is
   published; nothing of either kind is placed.
2. **Paths.** Live Stop, crash recovery (audio and MIDI from one prepared result, B.5), the retry of a retained
   pass, punch (the range before any trim is what is preflighted and lifted) and cycle (every lap's piece is
   in the one pass) all run this same transaction and give the same result for the same pass and session.
3. **Junctions.** A comp crossfade whose window the pass's range does not meet is left byte for byte. One the
   range meets is lifted before duplication and placement (A.4). After settlement, a lifted junction whose
   position is still a comp boundary on the active playlist regains its previous length, shape and curvature
   as the request, under C.3, C.4 and D.2 (a recording has no handle before its start, so a junction beside
   the new take is usually laid back at zero and reported hard); one whose position is no longer a boundary
   gets none. Junctions the recording creates are hard (C.5).
4. **Alternate playlists hold logical material.** Material that leaves the active playlist (to the duplicate
   or to the new take's playlist) is the lifted logical clip, with no crossfade extension and the inner fades
   lifting gives back, so no alternate playlist holds half a crossfade. After the pass, no clip that was a
   copy of an active clip becomes a take only because it differs from its active copy by a crossfade laid
   back on the active playlist; a plan that cannot keep A.3's copy rule refuses with its text.
5. **Refusals propagate.** Every activation and preflight refusal reaches the pass (S.11.3); no caller ignores
   one.
6. **Outcomes.** Each media kind reports placed, empty or refused (A.4, B.5). A refused pass is published as
   part 2 of a refusal and owned as S.9's prerequisite 4 requires (landed before 2.1). A retry that places the
   pass removes its listing in the same transaction, and retrying never places it twice or adds a second source
   (`kept_source`).
7. **Undo and redo.** Undo of the "Record" step restores the exact comp that was there before the pass,
   crossfades included (snapshot equality, A.8); a further undo reverses the comp before it; redo restores both
   in order, with no duplicated and no lost source.

**Supersedes** the slice 2 row of the Implementation table as the order of work: its work and its test list
are the union of the five installments above, with `choosing_a_take_and_recording_after_a_comp_leave_no_fade_inside_a_take`
split in two and `a_lane_click_still_chooses_the_whole_clip` replaced.

### S.10 Edge results and the status line (by delegation)

1. **One format.** `takes.comp`, `takes.comp_boundary`, `takes.comp_crossfade` and `takes.set_active` (with or
   without `at`) return `edges`, a list in increasing position. An edge is listed for every position that is a
   comp boundary after the command (S.2.1) and is an end of a changed range (a logical interval whose take
   changed, which `takes.comp` and `takes.set_active` report as `segments`), or is the junction a
   boundary command addressed (moved to, stopped at, or whose crossfade changed); each position once. A no-op
   (`changed: false`) returns `edges: []`, and so does a changed result with no comp boundary at any end of its
   changed ranges (each end meets a gap, a clip end or the same take).
2. **Fields.** `{at, origin, requested, samples, shape, limit}`:
   - `at`: the junction J in samples.
   - `origin`: `"moved"` for the boundary a boundary command moved (a drag, or a Remove Boundary that stopped
     short, D.4 and S.3.5), wherever it lands; otherwise `"restored"` when a comp boundary existed at exactly this
     position before the command, whatever the take numbers beside it now (S.3.4); otherwise `"new"`.
   - `requested`: the overlap asked for, in samples, before bounds: for a moved edge, the moved boundary's
     overlap before the command (0 when it was hard), with its shape and curvature; for a restored edge, its
     overlap before the command (0 when it was hard), except the junction `takes.comp_crossfade` addresses, whose
     request is the command's `ms` laid as `2 × floor(floor(ms × rate / 1000) / 2)`; for a new edge of
     `takes.comp` on an audio track, the session setting laid the same way (0 when Off); for every other new edge
     (a click, a whole-clip choice, any MIDI track), 0. The request is whole samples and even.
     **Odd-sample rounding** (C.4's note): a sample lost to flooring the request to an even count is reported
     only through `requested`, `samples` and the printed length, never as a `limit` or a reason; this replaces
     C.4's "Odd-sample rounding is reported as rounding, not as missing source audio" for comp replies and
     statuses.
   - `samples`: the overlap laid, even, with `0 <= samples <= requested`. Samples are authoritative; every duration printed
     from them is derived. The edge is crossfaded when `samples` > 0 and hard otherwise.
   - `shape`: the fade shape id when `samples` > 0, else null.
   - `limit`: null, except `off` for a new edge of `takes.comp` on an audio track while the setting is Off, and,
     when `samples` < `requested`, the bound that set the length. When several bounds give the same final
     length, the first in this order is named: `clip_mapping`, `clip_processing`, `session_start`,
     `source_handle`, `neighboring_fade`, `segment_length`.
   C.6's reply keeps `samples` and `shortened`, which equal its addressed edge's `samples` and `limit != null`.
   In a group (slice 3) the edges describe the audio members, whose lengths E.3 keeps identical, or the lead
   when no member is audio.
3. **One status rule.** Every comp status is its lead text, then one phrase per edge, each after "; ":
   `{len} {shape} crossfade at {pos}` when `samples` > 0, `hard cut at {pos}` otherwise, followed by
   ` ({reason})` when `limit` is not null. When every edge's phrase is the same apart from `{pos}`, one phrase
   is printed with "at each edge" (two or more edges) or "at the edge" (one) in place of "at {pos}"; otherwise
   at most three phrases in time order, then `; and {k} more edges`. After the edges comes E.2's skipped
   suffix. Lead texts: F.1's one-range or several-ranges text for `takes.comp` and a click (from `segments`),
   "No comp change" for a no-op of either (no edges follow); F.4's "Comp boundary moved to {pos} on {target}",
   "Comp boundary moved to {pos} on {target}; take {n} ends there", "Comp boundary removed on {target}" and
   "No comp boundary change" for boundary moves and removal; "Comp crossfade changed on {target}" and "No comp
   crossfade change" for `takes.comp_crossfade`.
   **This is what "named after every comp" means:** every changed comp names the processing at each comp
   boundary at the ends of what changed, new, restored or moved, changed or not; a no-op says "No comp change"; a
   change that leaves no comp boundary at its ends names none.
4. **Reasons.** `off` "the session's comp crossfade is Off"; `source_handle` "the take has no more audio past its edge";
   `segment_length` "a neighboring section is short"; `neighboring_fade` "a neighboring fade is in the way";
   `session_start` "the session starts there"; `clip_processing` "existing clip processing is preserved"
   (C.3); `clip_mapping` "this clip mapping takes no automatic crossfade" (C.4).
5. **`{len}`** **(choice)** is `samples × 1000 / rate` ms, rounded half away from zero to 0.1 ms and printed
   without a trailing ".0" (`10 ms`, `4.7 ms`); a positive overlap that would print as 0 prints `<0.1 ms`, so a
   positive fade never reads as "0 ms" or as Off. A hard edge prints no length. The same format serves every
   comp crossfade string of this record (tooltip, menus, Session Settings, statuses). `{shape}` is
   `FadeShape::label`.
6. **Examples.** A swipe of take 2 from bar 3 to bar 5 with the default: "Take 2 plays from 3. 1. 1. 000 to
   5. 1. 1. 000 on Vox; 10 ms Equal Power crossfade at each edge". The same where take 2's source ends 2.35 ms
   after bar 5: "…; 10 ms Equal Power crossfade at 3. 1. 1. 000; 4.7 ms Equal Power crossfade at 5. 1. 1. 000
   (the take has no more audio past its edge)". With Off, where the swipe ends on an existing crossfaded
   junction: "…; hard cut at 3. 1. 1. 000 (the session's comp crossfade is Off); 10 ms Equal Power crossfade at
   5. 1. 1. 000".
7. **Supersedes** round 1's suffix forms; C.4's sentence on reporting odd-sample rounding (S.10.2); C.4's standalone text "No automatic crossfade for this clip mapping"
   and C.3's "No automatic crossfade at {position}: existing clip processing is preserved", which become edge
   phrases with the reasons above; and F.4's statuses "Comp crossfade {x} ms on {…}" and "Comp crossfade
   removed on {…}", which become "Comp crossfade changed on {target}" with the edge phrase.

### S.11 Recordings are protected while slice 2 lands in parts (by delegation)

From installment 2.1 until 2.5 lands:

1. **Prerequisites.** The four placement fixes named as prerequisites of 2.1 in S.9 have landed: recording
   over hard-boundary comps and over non-comp material then places as live placement does, keeping every
   earlier take, in live Stop and in crash recovery alike, and a refused pass has a durable owner.
2. **The interim refusal.** A recording pass is refused whole and kept when, on any audio destination track,
   its untrimmed range meets a recognized comp crossfade or an unsupported overlap region (S.2.1).
   Definitions: the untrimmed range is the union of the pass's pieces on that track before any punch trim,
   every lap of a cycle pass included (gaps between pieces stay gaps); a recognized comp crossfade's extent is
   its closed overlap `[start, end]` and an unsupported region's is `[s, e]`; "meets" means the range
   intersects or touches that closed extent. Because the planner drops nothing, every position where two
   active clips of different take numbers (explicit or derived) intersect inside a stack lies in a recognized
   crossfade or an unsupported region, so the predicate is exactly: the untrimmed range meets, on an audio
   destination, the closed intersection of two active clips of different take numbers in one stack. The check
   runs in `place_core`'s pre-commit check (with numbering and destination validation), before any number is
   materialized, any playlist is duplicated or any clip is placed, so it covers live Stop, crash recovery, the
   retry of a retained pass, punch and cycle, and every session alike, whether its comps were made through the
   protocol or it was loaded from another build. A refusal is a refusal in the two parts of S.9, with the reason
   "{track} has a comp crossfade where this pass recorded" for a recognized crossfade and "{track} has takes
   that overlap where this pass recorded" for an unsupported region (when the range meets both on one track,
   the earlier in time names it). The pass stays on offer; a retry after the overlap is removed or the takes
   are flattened places it, and after 2.5 a retry over a recognized crossfade places it under 2.5's contract.
   The refusal is a comp-preflight refusal in A.4's sense, so A.4's and A.7's preservation guarantees hold
   throughout. Overlaps between clips of one take, or of clips that are not in a stack, are not comp
   crossfades or unsupported regions; S.12 decides whether a pass across them places. MIDI destinations are not
   checked here: a MIDI clip carries no crossfade, and the material a MIDI pass replaces stays whole on the
   playlist the pass keeps (S.12 still applies).
3. **The activation-caller audit (2.1 work).** `settle_new_takes` returns the activation's refusal instead of
   discarding it (`takes.rs:284`), and every caller turns it into a refusal of the whole operation, rolled back
   to its check point: audio placement (`io/recording.rs:763`, inside `place_audio`, whose error `place_core`
   already rolls back), MIDI placement (`midi_take.rs:508`, inside `commit`, likewise) and Slice to MIDI
   (`cmd/slice_to_midi.rs:332`, which refuses the command with the reason). `takes::set_active`, the load
   migration and `takes.set_active {clip}` already propagate; the audit confirms each with a test. No caller
   may ignore an activation result. The audit is necessary but not sufficient: settlement runs after the first
   new clip has overwritten the original material (Context), so it cannot see what that clip replaced. The
   checks that protect the original material run before placement (S.11.2, S.12).
4. **Why this is safe and the next rule if it is not.** Read from the code (not measured): the check needs only
   the pre-placement session and the staged pieces, both present at `place_core`'s check point, and the
   refused-pass path it uses is the one slice 1 already tests. The rule weakens no preservation guarantee: a
   pass it does not refuse meets no intersection of different takes' active clips on an audio destination, so
   it lifts, cuts or overwrites no comp crossfade and no unsupported region; S.12 covers locks and fades; and a
   pass it refuses is kept whole. If 2.1's builder finds an audio placement path that bypasses `place_core`,
   that path refuses every pass on a track whose stacks hold any comp boundary or unsupported region, until
   2.5.

**Supersedes** round 1's "Between 2.3 and 2.5 (known limit)" paragraph: no build places a recording over a
comp crossfade before 2.5. From 2.5 the refusal over recognized comp crossfades is replaced by 2.5's contract;
the refusal over unsupported regions stays (S.2.1).

### S.12 A recording never silently alters the material it records over (by delegation)

From installment 2.1 on, permanently:

1. **The check.** Before any placement step changes the session (before derived numbers are materialized, a
   playlist is duplicated, `place_clip` overwrites, a MIDI clip is merged into or settlement exchanges
   anything), placement checks, on each destination track, the original material the pass would
   overwrite or change: the clips of the pre-placement session's active playlist that the pass's untrimmed
   range (S.11.2) intersects, and, for a MIDI overdub, the clip it merges into. It runs in `place_core`'s
   pre-commit check with S.11's, not at settlement (S.11.3 says why settlement is too late). The pass is refused
   whole and kept (a refusal in the two parts of S.9) when:
   - **a lock:** any of those clips is edit-locked or time-locked (A.8), on any destination, audio or MIDI,
     including the destination of a MIDI overdub merge; reason "{track} has a locked clip where this pass
     recorded";
   - **a fade cut:** on an audio destination, a fade of nonzero length (fade in or fade out) of one of those
     clips has samples both inside and outside the untrimmed range, so the piece kept outside the range would
     lose or change its part of the fade (`split_clip` resets inner fades and trims clamp fades); reason
     "{track} has a clip fade across an edge of this pass".
2. **Scope of "processing".** Only fades count, because they are the processing a cut cannot carry into the
   kept piece. Static gain, gain envelopes (the split keeps the gain at the cut), stretch, effective source
   mapping and loop phase pass through the existing split contract unchanged (A.8) and refuse nothing. A fade
   window wholly inside the range goes with the replaced material and refuses nothing; a fade window that only
   touches the range has no sample inside it and refuses nothing. Sync points, names and other clip data inside
   the replaced range stay with the original clip on the playlist the pass keeps. MIDI clips carry no fade, and
   a MIDI cut is A.5's tick partition with the original kept whole on that playlist, so on MIDI only locks
   count.
3. **Paths.** The same check, with the same untrimmed range, on live Stop, crash recovery, the retry of a
   retained pass, punch (the range before the punch trim), cycle (every lap), MIDI replacement and MIDI overdub
   merge. Slice to MIDI is a command, not a pass; its refusals are S.11.3's.
4. **Order.** After numbering and the existing destination checks (the frozen-track refusal among them, S.9),
   destinations in session order; on one destination the first that applies of: a locked clip;
   S.11.2's overlap reasons (takes that overlap, or until 2.5 a comp crossfade, the earlier in time when both
   apply); a clip fade.
5. **From 2.5** the check reads the clips as 2.5's preflight lifts them: the inner fades of a recognized comp
   crossfade that the pass meets are lifted and laid back by 2.5's contract, so they are not counted; every
   other fade is.
6. **Example** (the test `a_pass_through_part_of_a_fade_is_refused_before_any_placement`): takes 1 and 2 meet at a
   hard comp boundary at 100; the take-2 clip `[100, 300)` has a fade out over `[260, 300)`. A pass over
   `[280, 400)` would cut that clip at 280 and reset the kept piece's fade out, so it is refused with
   "Recording kept but not placed: {track} has a clip fade across an edge of this pass"; after the refusal the
   track has as many playlists as before and the clip still ends with its whole fade. A pass over `[250, 400)`
   (the fade window wholly inside) or `[300, 400)` (touching) places.

**Delegated:** this refuses some recordings that place today (over a locked clip, or through part of a fade).
Reason: takes and their processing are never silently altered; a refused pass is kept and can be retried after
the user moves, unlocks or edits the clip. Alternative: place as today, resetting the kept piece's fade (the
original stays whole on the playlist the pass keeps) and ignoring locks.

### Strings (every one, for the tests)

Positions `{pos}`, `{a}`, `{b}` are the transport counter's trimmed form (S.7) in status lines and readouts;
lane labels keep bar and beat (`takes/labels.rs`). `{len}` and `{shape}` are S.10.5's. Unchanged strings of
decision 6 and #317 (lane labels, `{name} · take {n}`, `{n} takes`, "Show the take lanes", "Hide the take
lanes", "Take {n} plays here", "Play take {n} here", Flatten Takes, Delete Take {n} and its disabled hover)
stay.

| Where | String |
|---|---|
| Swipe, Use Take for Selection, click | F.1's "Take {n} plays from {a} to {b} on {target}", "Take {n} now plays in {count} changed ranges on {target}: {a1} to {b1}; …", "; and {remaining} more", "No comp change"; then S.10's edge phrases; then E.2's "; skipped {names}: no takes there" |
| Edge phrases | `; {len} {shape} crossfade at {pos}`, `; hard cut at {pos}`, either with ` ({reason})`; "at each edge" and "at the edge" in place of "at {pos}"; `; and {k} more edges` |
| Reasons | "the session's comp crossfade is Off", "the take has no more audio past its edge", "a neighboring section is short", "a neighboring fade is in the way", "the session starts there", "existing clip processing is preserved", "this clip mapping takes no automatic crossfade" |
| Readouts | `Take {n} · {a} – {b}`, `Boundary {from} → {to}` |
| Boundary tooltip | "Comp boundary: take {a} \| take {b}. Drag to move; right-click for options"; `Crossfade {len}, {shape}`; `No crossfade (hard cut)` |
| Boundary menu | Crossfade 5 ms, Crossfade 10 ms, Crossfade 20 ms, `Crossfade {len}` (custom), Remove Crossfade (disabled hover "This boundary has no crossfade"), Remove Boundary |
| Boundary statuses | F.4's "Comp boundary moved to {pos} on {target}", "Comp boundary moved to {pos} on {target}; take {n} ends there", "Comp boundary removed on {target}", "No comp boundary change"; "Comp crossfade changed on {target}", "No comp crossfade change"; each with S.10's edge phrases |
| Lane menu | Use Take {n} for Selection (disabled hover "Make a time selection first"); Session Comp Crossfade (hover "Sets the session's comp crossfade for boundaries made after the change, on every track. Existing crossfades stay as they are.") with Off, 5 ms, 10 ms, 20 ms, `{x} ms` |
| Session Settings | section "Takes", row "Comp crossfade", the hint "A swipe blends the two takes over this length at each edge it makes. Off makes hard cuts. Saved with the session." |
| Setting statuses | `Comp crossfade for new boundaries: {len}, {shape}`, `Comp crossfade for new boundaries: Off` |
| Recording | "Recording kept but not placed: {reason}" (A.4) with the reasons "{track} has a comp crossfade where this pass recorded" (S.11, until 2.5), "{track} has takes that overlap where this pass recorded" (S.11, then S.2.1 and 2.5), "{track} has a locked clip where this pass recorded" and "{track} has a clip fade across an edge of this pass" (S.12) |
| Lane hovers | "Takes overlap here, so this range cannot be comped", "Takes overlap in this section, so it cannot be comped" (S.2.2) |
| Refusals | A.2, C.3, C.6, D.3 as written; S.2's "at must lie inside the clip" and "{track} has takes that overlap in that range" |
| Undo History labels | Comp Take (swipe, Use Take for Selection), Choose Take (click, label click), Move Comp Boundary, Remove Comp Boundary, Comp Crossfade (boundary menu lengths and Remove Crossfade), Session (the setting) |

### Gestures not covered above

- **A swipe over a gap no take covers**: the ghost draws only the planned segments (A.6, F.8), the readout
  shows the requested range, the status counts changed ranges. A swipe whose range holds no material of take n
  is sent and refused with A.2's "{track} has no take {n} in that range"; one that minimum filtering empties
  says "No comp change".
- **A second swipe over an existing comp** is one `takes.comp` (A.3): boundaries inside the range disappear
  with their crossfades; a changed-range end at an existing junction position reuses it with its kind (S.3.4);
  every created junction gets the session's crossfade under C.4's bounds; the status names each edge (S.10).
- **A swipe or boundary drag over takes that overlap** (an unsupported region, S.2.1): the ghost draws no
  segments, and the release sends the command, which refuses with "{track} has takes that overlap in that
  range".
- **Escape, capture loss and document change** cancel a swipe or a boundary drag without a command (F.8).

### Gates for every installment

Every installment lands through the full landing gates of the contributing guide (the full workspace test and
the Linux gate on the landed stack) and ADR 0009's refutation review; no installment is exempt. Installments
2.1, 2.2 and 2.5 change the shared take primitive, so their builders also run the full workspace test before
review, not only the landing. Tests are device-free (sessions built in tests, offline renders, layout records).
Every user-facing string of the installment is asserted verbatim. Every gesture asserts exactly one undo step,
or none for a no-op. Crossfade audio is checked in process against a reference computed from `fade_law` for
Equal Power and Linear at 48 kHz and 44.1 kHz, and a hard cut against the unfaded take pieces, within 1e-6 (no
pinned hash).

**The truncation gate.** UI layout tests run at 1.0, 1.5 and 2.0 pixels per point and assert that no text is
truncated within this domain: drag readouts, lane menu and boundary menu rows, the boundary tooltip, the chip
and the Session Settings row and hint; take numbers 1 to 9999; positions from bar −99 to bar 9999 with the
widest beat, sixteenth and tick values; a timeline at least as wide as the readout plus 2 points; track heights
Micro to Extreme. Outside it, S.7's fallback applies and the test asserts the fallback instead. The status line
is outside the domain: its text is asserted verbatim from the formatter, not from rendering. The tests also
assert that the readout stays inside the timeline and that no chip meets a tab.

What the new tests assert, where the name does not say it:

- `a_lane_click_switches_only_the_comp_section_under_the_pointer`: four full takes, a comp of takes 4, 2, 4,
  3; a click on take 3's dimmed clip inside take 2's section switches exactly that section, the boundaries at
  its ends stay with their crossfade lengths where handles allow, and the other sections are unchanged.
- `a_click_in_either_crossfade_handle_chooses_by_logical_ownership`: takes A | B crossfaded at J with h > 0;
  in A's lane a click in `[J, J + h)` chooses A's remainder from J; in B's lane a click in `[J − h, J)` chooses
  B's earlier clip up to J; a click on A's lane in `[J − h, J)` sends nothing.
- `lane_drawing_and_hits_follow_logical_ownership_not_drawn_extents`: the layout records full-strength
  rectangles exactly over the planner's intervals (and over unsupported regions for clips on the active
  playlist) and dimmed ones over each crossfade extension.
- `comp_crossfade_render_matches_the_fade_law_reference`: the offline render over each crossfade window equals
  `out × F_out(t) + in × F_in(t)` from `fade_law` sample by sample within 1e-6; Off renders the left piece up to
  J and the right piece from J exactly.
- `crossfaded_and_hard_boundaries_draw_different_tabs_at_every_zoom`: at the minimum, default and maximum
  zoom, all three scales and heights Micro, Small and Medium, the layout records a filled tab with its X for
  each crossfaded boundary and a hollow tab for each hard one, the same size, and each tab with at least 3
  visible points records its kind (a geometric visibility check, not only the record's kind field).
- `overlapping_tabs_paint_in_time_order_and_hit_the_nearest_boundary`: three boundaries within 10 points;
  paint order, visible widths and the winner at every pointer x, including the tie.
- `the_take_chip_never_touches_a_boundary_tab`: comps with last pieces from 4 to 200 points wide; no chip
  rectangle widened by 2 points meets a tab.
- `a_pass_meeting_a_comp_crossfade_is_refused_whole_and_kept` (and `a_pass_meeting_overlapping_takes_…`,
  `a_pass_over_a_locked_clip_…`, `a_pass_through_part_of_a_fade_…`): for each path, both parts of S.9's
  refusal, asserted separately. Rollback: every track's playlists, clips and take numbers, the settings and the
  clip-id allocator equal the pre-pass values, and the attempt's notices, counters and journal entries are
  gone. Publication: the history grew by exactly one "Record" entry; the document differs from the pre-pass
  document only by the pass's new sources and unplaced listings (its take files with the reason, and the MIDI
  journal of the same pass); the pass is on offer for retry. For the first two tests only (a recognized
  comp crossfade and an unsupported overlap region, S.11), a pass touching the extent at one end only is
  refused too. The locked-clip and partial-fade tests follow S.12 instead: a lock refuses only when the pass
  intersects the locked clip, and a pass that covers a whole fade window or only touches one places
  (`a_pass_covering_a_whole_fade_window_or_touching_one_places`).
- `the_planner_leaves_no_covered_position_unowned`: over generated stacks of audio and MIDI clips (nested,
  chained, three-way, crossfaded with matching and mismatched fades), the logical intervals and unsupported
  regions are disjoint, sorted, and their union equals the union of the active clips' ranges; every comp
  boundary is a meeting of two logical intervals of different takes; no comp boundary lies on a region's edge.
- `the_take_cache_boundaries_follow_undo_and_redo`: a swipe, then undo, then redo; after each, the cached
  boundaries equal a fresh planner run on the document, and a frame with no edit between them recomputes
  nothing. The cache key stays the engine revision and the document's identity.
- `a_moved_crossfade_reports_its_previous_request_wherever_it_lands`: a 480-sample crossfade at J moved to an
  unoccupied J′ with enough handle reports `origin: "moved"`, `requested` 480, `samples` 480 and its shape; with
  a short handle at J′, `samples` below 480 with `limit` `source_handle`.

### Maintainer's hands-on checklist

1. On a new track (Small) and at Micro, the 44-point lane waveforms are large enough to judge a take; a Micro
   track with lanes open reads acceptably.
2. A swipe feels immediate; the readout is readable at 150 percent and does not hide what you are swiping.
3. On real vocal or guitar takes, a swipe edge with the 10 ms Equal Power default against the same edge with
   Off: which you would rather hear by default.
4. At normal zoom you can tell a crossfaded boundary from a hard one without hovering.
5. A click on a dimmed piece swaps only the section you pointed at, and the hover outline told you so first.
6. The "n takes" chip is where you look for it and never under a boundary tab.

### New design-language entries (added in the installment that draws them)

F.2 names its colors `accent` and its sizes in px: `accent` is the `signal` token and egui's units are points
(Context), so the entries below restate F.2 in the design language's names with no change of color or size.

- **Comp ghost** (2.3): lane fill `signal` at 25 percent over the planned segments, the main row outlined
  1 point `signal`; the same outline alone is the section-hover outline.
- **Drag readout** (2.3): S.7's inset field and its placement.
- **Take lanes** (2.3): at least 44 points, always drawing waveforms or notes (S.1).
- **Comp boundary mark** (2.3): S.4's line, filled-with-X tab (crossfaded) and hollow tab (hard), alphas, Micro
  and low-zoom geometry; (2.4) its hit area and the 2-point `signal` drag line.
- **Take chip** (2.4): one per stack at the last playing piece's right end, hidden where it would meet a tab or
  is off screen.

### Delegated decisions (the maintainer may overturn any)

- S.1: take lanes are `clamp(22 × H / 46, 44, 220)`: 44 points from Micro to Medium. Alternative: keep 22 at
  Small and below, with names only and no waveform.
- S.2: a lane click switches the comp section under the pointer; with no comp, the whole clip. Takes that
  overlap other than in a recognized comp crossfade are an unsupported region: drawn as they play, never
  assigned, and every comp command, section click and audio recording touching one is refused. Alternative: a
  general ownership rule for layered overlaps (not taken: it adds complexity without safe semantics).
- S.3: the 10 ms Equal Power default stays; the crossfade is set per boundary and per session, and the lane
  menu's entry is a labeled shortcut to the session setting. Alternatives: Off by default; a per-lane setting
  (new stored state).
- S.4: crossfaded and hard boundaries differ by a filled tab with an X against a hollow tab, drawn from 2.3.
- S.5: MIDI boundary menus leave the crossfade rows out; A.5's note rule unchanged.
- S.6: one chip per stack at its right end.
- S.7: position readouts during swipes and boundary drags.
- S.8: the Session Settings length is a preset list plus a shown custom value; no typed field.
- S.9: five installments; four placement fixes (durable refused-pass ownership among them) before 2.1, all
  five before 2.5; no release before 2.5.
- S.10: one edge-result format and one status rule for every comp command; a moved boundary keeps its request.
- S.11: recording over a comp crossfade is refused and kept until 2.5; over takes that overlap, always.
- S.12: a recording over a locked clip or through part of a clip fade is refused and kept, where today it
  places. Alternative: place as today.

### Choices for the judging round (sources silent)

Round 1's rulings are given in brackets.

1. `takes.set_active {at}` as the click's command, computed in the engine by the planner (S.2.5) [accepted;
   semantics completed in S.2].
2. Modifiers do nothing on a click (S.2.6) [accepted].
3. The edge-phrase forms, reason phrases, limit precedence and `{len}` format (S.10) [changed: one format].
4. A moved boundary keeps its kind (S.3.5) [accepted; zero restoration and reused junctions added].
5. Mark geometry, `bg.window` for the X, the hit area and its priority over trims and fade handles, overlap
   paint order and nearest-boundary hit priority (S.4) [priority accepted; the trim claim removed].
6. The cursor shapes (S.4.6) [accepted].
7. Session Comp Crossfade left out of MIDI lane menus (S.5.1) [accepted].
8. Hiding a chip that would meet a tab or is off screen (S.6) [accepted].
9. The readout's position, flip and fallback, and the clamped position in the boundary readout and drag line
   (S.7) [changed: containment added].
10. No typed custom length; shape selector enabled while Off; the setting statuses (S.8) [accepted].
11. Remove Crossfade disabled on a hard boundary with its hover (S.8.4); custom rows that send nothing
    [accepted].
12. No tagged release of slice 2 before 2.5 [accepted]; the interim refusal of S.11 replaces the known limit
    [changed].
13. The interim refusal's reach: any overlap between active clips of different takes in a stack, touching
    counts, before the punch trim (S.11.2) [accepted; restated over recognized crossfades and unsupported
    regions].
14. How the planner reads C.3's "exactly two adjacent clips": no third active clip of the stack shares a
    sample with the overlap (S.2.1).
15. The affected range of each comp command for the unsupported-region refusal, and the lane hovers (S.2.1,
    S.2.2).
16. S.12's scope: fades and locks count; gain, envelopes, stretch, mapping and loop phase do not; MIDI counts
    locks only.

### Round 1 responses

- **M1, lane height:** corrected in Context and S.1 (new tracks are Small); the minimum is raised to 44 by the
  coordinator's ruling, superseding ADR 0044 decision 6's take-lane clamp; the 36-point form is dropped;
  checklist item 1 and the design-language entry changed.
- **M2, per-lane Off:** S.3.2: two levels; the lane entry is relabeled as the session setting's shortcut.
- **M3, section click:** S.2.1 (one planner), S.2.2 (drawing, hit-testing, handles), S.2.3 (fallbacks, exact
  J, gap examples), S.2.4 (endpoints kept), S.2.5 (five steps, atomic refusal), S.2.6 (truthful ranges).
- **M4, edge results:** S.10 (format, precedence, rounding, `<0.1 ms`, what is named), S.3.4 (reused
  junctions, C.5's "created").
- **M5, interim safety:** S.9 (prerequisites of 2.1), S.11 (refusal, audit, safety argument).
- **M6, marks in 2.3:** S.4.1 to S.4.3 (noninteractive marks in 2.3, Micro and low-zoom geometry), S.7
  (containment), design-language note on F.2.
- **M7, 2.5:** S.9's contract and test list.
- Trims: S.4.4. Gates: "Gates for every installment".

### Round 2 responses

- **M1, nested and multi-clip overlaps:** S.2.1 now returns logical comp intervals and unsupported overlap
  regions and drops nothing; the empty-or-inverted drop rule is removed; S.2.2, S.2.3, S.2.5 and S.6 read the
  regions; the four worked examples (both counterexamples, MIDI, a clip inside a crossfade window) are 2.1 tests;
  S.11.2's predicate is restated and its equivalence holds by construction.
- **M2, moved crossfades:** S.10.2 adds origin `moved`, whose request is the boundary's previous overlap,
  shape and curvature wherever it lands; `0 <= samples <= requested` holds; odd-sample rounding is stated.
- **M3, durable ownership:** moved to S.9's prerequisites of 2.1 (item 4), described by behavior; 2.5 refers to
  it.
- **M4, preservation before placement:** new S.12 (locks and fade cuts, checked at `place_core` before any
  placement step, every path), S.11.3 says the caller audit is necessary but not sufficient, the judging
  round's example is a 2.1 test, and the refusals are delegated.
- **M5, refusal assertions:** S.9 defines a refusal in two parts (rollback, then publication); S.11, S.12 and
  2.5's contract use it; the test description is rewritten.
- Notes: "lands independently"; `the_take_cache_boundaries_follow_undo_and_redo`; the ADR 0044 pointer stays an
  open point.

### Open points

1. **ADR 0044 needs a pointer.** S.1 supersedes a sentence and a gate line of ADR 0044; that record should
   carry an "Amended by ADR 0039 (2026-12-07)" note when this amendment is accepted (a follow-up edit to ADR
   0044, not part of this amendment).
2. **The placement fixes have no issue numbers in this record.** The four prerequisites of 2.1 and the one of
   2.5 need to be filed or linked before 2.1 is dispatched.
3. **One-sided trims at a boundary** are deferred (S.4.4) and need their task line on the tracking issue.
4. **Settlement refusals left after the pre-checks.** Inferred from the rules, not checked against the code:
   after S.11's and S.12's checks, settlement should refuse no audio pass; on MIDI, a cycle pass whose later
   laps' exchanges must alter takes that overlap could still be refused there. 2.1's builder lists every refusal
   settlement can still return; each is kept whole through S.11.3.
5. **S.12 changes recording behavior today's users meet** (locked clips, fades cut by a pass); the user guide
   section on recording says so in 2.1's landing.

## Amendment 2026-12-08: durable ownership of a refused recording pass

**Status:** Proposed 2026-12-08, not yet judged. It settles prerequisite 4 of installment 2.1 (S.9: "durable
ownership of a refused pass") and the follow-up lines of the tracking issue (#25) that a read-only review of the
recording and recovery code tied to it: a retention that fails or has no autosave folder, retention file work on
the UI thread, recovery offers told apart only by session name and time, the original and the owned journal
listed twice, a converted take read again on every recovery, unusable MIDI journals, and the kept folder's track
order. Two changes are treated as landed before it and are not redone here: (1) crash recovery never deletes a
MIDI journal it cannot use and keeps such a pass whole and unplaced with the reason, and a refused pass that
could not be stored says so and where its files are; (2) crash recovery keeps the earlier takes it records over,
a frozen track refuses placement whole, and a refusal rolls back its notices, counters and internal journal
entries. This amendment adds no storage reclamation, no salvage editor and no migration (alpha). It builds on
the Kept Recordings design that A.4's retry follows (Transport > Kept Recordings on #25: installments 1 to 3
landed, installment 4 brings its text into this record); where a rule below changes that design it says
**Supersedes**. Decisions O.1 to O.8 are made on the maintainer's behalf by delegation and listed at the end;
choices this record made where every source was silent are marked **(choice)** and listed for the judging round.
Facts about the code were read at `main` e16a0225; paths are under `crates/`.

### Context: what the code does today

- **Live Stop retains on the UI thread.** After a refusal, `retain_refused` (`ui-studio/src/host/autosave.rs:73`)
  calls `autosave::retain` (`engine/src/autosave.rs:643`) in the frame: a new folder, the journal copied and
  synced (`own_journal`, `:675`), the snapshot with copies of its in-memory audio (`Autosave::write`, `:226`),
  then the plan. A failure removes the folder and is appended to the status line once; nothing keeps the pass
  or tries again. Without an autosave folder it returns at `:83` and nothing is stored.
- **The live path has no pass identity.** Stop places with `place_pass` (`ui-studio/src/host/recording.rs:545`),
  which tags nothing. `kept_pass::retain_kept` (`engine/src/kept_pass.rs:165`), which publishes the marker first
  and the manifest last, is not called by the host: the Kept design activates it in its installment 4.
- **Offers are told apart by name.** `leftovers` (`autosave.rs:345`) lists a retained folder as it lists a crash
  autosave, and the launch window shows the session name only (`ui-studio/src/menus.rs`, `recovery`).
- **A take is recognized by its path.** `kept_source` (`engine/src/io/recording.rs:681`) and `unfinished_takes`
  (`autosave.rs:485`, `:495-502`) find a take file the session already holds by comparing canonical source
  paths. An autosave moves a source that is unsaved (a take converted from the input rate) to a copy in its
  folder (`autosave.rs:250-271`), and a save moves it into the session's `Audio Files`, so the source no longer
  names the take file and the next recovery reads the take again as a second source.
- **The journal is listed twice.** `own_journal` makes the retained plan name the folder's copy while the
  document's entry still names the original; `unlist_journal` (`io/recording.rs:487`) removes only the entry with
  the exact path placement used, so recovering a retained pass leaves the original's entry listed.
- **Discard deletes a shared journal.** `discard` (`autosave.rs:685`) deletes the journal a folder's plan names
  whenever transit wrote it, whatever other folder names the same file.
- **Track order is lost.** The manifest keeps audio members in plan order and MIDI tracks by id, with no session
  position; Place on New Tracks makes the audio tracks first (`engine/src/kept_pass_place.rs:213`), and a track
  id that recorded both audio and MIDI refuses only Place on New Tracks (`:237`).

### O.1 One owner from the refusal until the pass is stored (by delegation)

1. **One owner.** From the moment a pass is refused (S.9's part 1, the rollback, is done) until it is stored as a
   kept folder, or the user releases it, exactly one owner holds it: an **owner record** in the running app. Once
   the pass is stored, the kept folder owns it under the Kept design's rules and the record ends. A refused pass
   is never owned twice and never by nobody.
2. **What the record holds.** An immutable retention request, made at the refusal, and a state:
   - the pass identity (O.4);
   - the snapshot: the document right after the refusal's "Record" step, as the shared immutable session the
     autosave already takes (it shares the converted audio already in memory), and the session file it was opened
     from, if any;
   - the plan: the pass's recording plan with its identity, its take files at the paths they were recorded to,
     its end, `midi_placed` false, and its journal at the path it was written to;
   - what the refusal listed (`KeptPass`: each member's source or unreadable entry, and the journal entry);
   - where held notes end (`midi_stop`), the pass end, the refusal time (`kept_at`, from the app's clock, injected
     in tests) and the refusal's reason;
   - the journal's standing (O.5): written and closed by this app's own journal writer (live Stop), accepted by
     recovery's trusted-journal check (crash recovery), or unavailable with the reason;
   - for a refusal during crash recovery, the crash folder it came from (the Kept design's resume folder).
   States: `Storing` (handed to the job, not finished), `Failed {why}`, `NoFolder` (the app has no autosave
   folder, O.3). Stored, the record ends.
3. **Where it lives.** In memory, in one list on the app, in refusal order, apart from the open document.
   Opening, creating or recovering another session, an undo of the refusal's "Record" step (#705) and any later
   edit leave the record as it is: retention stores the refusal's snapshot, never the current document. On disk,
   until the pass is stored, the record's material is the take files and the journal where they were recorded.
   The record itself is not written to disk (O.2.7 says what a crash leaves).
4. **Nothing deletes what an owner names.** While a record holds a pass, no code deletes, truncates, moves or
   rewrites its take files or its journal:
   - no code deletes a take file, and none may;
   - the refusal path closes the journal of a refused MIDI side without deleting it (`recording.rs:566-571`,
     unchanged; a journal whose MIDI side was empty holds no record and is discarded as today), and the
     placed-journal handoff (`hold_journal`) never receives a refused pass's journal;
   - `autosave::discard`, and the discard after a successful recovery, delete a journal outside their own folder
     only when no owner record names it and no other folder under the autosave root names the same file in its
     plan. **Supersedes** `discard`'s rule "and the MIDI journal it names if it is one transit wrote";
   - removing an unplaced entry from a document never deletes a file.
5. **Release.** A record ends only when the pass is stored (O.2.3), when the user chooses Quit Anyway (O.2.7),
   or, for a `NoFolder` record, when a save keeps the pass whole (O.3). Nothing else releases it: not a failed
   attempt, not a session switch, not Don't Save.

Reason: the retry state of a refused pass lived only in the frame that tried to store it once; a disk or
permission failure, then another recording, a close or a crash, could leave the take files on disk with no plan,
no offer and nothing trying again. Alternative: keep the pass owned by the open document (its tagged unplaced
entries) and store it on save; not taken, because an undo of the "Record" step or Don't Save removes those
entries (#705), and the launch cannot offer what only a document holds.

### O.2 Retention is a job (by delegation)

1. **Off the UI thread.** The refusal makes the record and hands its request to the autosave writer thread, the
   one that already writes snapshots and audio copies off the UI thread, also while recording **(choice)**. The UI
   thread does no file work for retention. The writer runs requests one at a time, in refusal order, between
   autosave writes, and a request it has taken is finished before the writer stops.
2. **What the job does.** `kept_pass::retain_kept` with the request, in the Kept design's publication order,
   unchanged: the folder created exclusively, the identity's collision check, `kept-pass` written and synced, the
   journal copied and synced (only when its standing allows, O.5.4), the snapshot with copies of its in-memory
   audio and the plan, the owned copy read back, `kept.json` written last and atomically. A failure removes the
   new folder and touches nothing else. **Idempotence:** when the kept index already holds exactly one complete
   folder for the pass, the job writes nothing and reports that folder (the Kept design's rule for a repeated
   recovery, now for every job).
3. **Durable completion.** The job's result, the folder or the error, comes back through a result list that the
   UI thread drains once a frame; only then does the record change. The pass is stored when the manifest's atomic
   write has returned. Nothing says it is stored, adds it to the kept index or enables its Place buttons before
   that.
4. **What the user sees.**
   - At the refusal: A.4's message "Recording kept but not placed: {reason}." While a record is `Storing`, the
     status line's state text (shown when no message is) is "Storing a kept recording for crash recovery…".
   - Stored at the first attempt: if the line still shows the refusal's message, the message is said again with
     the Kept design's suffix " Open Transport > Kept Recordings to try placing it."; otherwise nothing more is
     said (the window lists the pass).
   - A failed attempt: "It could not be stored for crash recovery (its recovery folder could not be written:
     {error}); its files are still on disk in {folders}. Save the session to try again." (the not-stored text
     landed before this, with the last sentence added). While any record is `Failed` or `NoFolder`, the state
     text is "A kept recording is not stored for crash recovery. Save the session to try again." (with two or
     more: "Kept recordings are not stored for crash recovery. Save the session to try again."; for `NoFolder`,
     O.3). A retry that fails with the same error says nothing new; a different error is said.
   - Stored after a failure was said: "The kept recording is now stored for crash recovery. Open Transport >
     Kept Recordings to try placing it."
5. **Retries.** No timers and no backoff. A `Failed` record runs its same request again, once per event, when:
   (a) the user saves any session successfully, with Save or Save As: the explicit retry the message names;
   (b) the autosave writer lands a write after it reported a failure since the record's last attempt (the disk
   takes writes again); (c) the user chooses Try Again in the quit question (7); (d) the user chooses Store Again
   on the pass's row in Kept Recordings **(choice)**. A landed autosave write alone, with no autosave failure in
   between, is not an event: a failure that is not the disk's (a collision, an unreadable journal copy) is not
   retried in a loop.
6. **The window and the menu.** Kept Recordings lists, after the passes of the open document, every record of
   the running app that is not stored, with its state (O.7) and its Place buttons disabled; a pass is offered
   only once stored, under the Kept design's conditions. The Transport menu row counts offered passes only.
7. **Session switch, close, quit and crash.**
   - Creating, opening, recovering or closing a session, Don't Save in the save question, another recording:
     records stay and their jobs run; the state text stays.
   - Quit, by every path (the menu, the main window's close button, the system's request): after the save
     question, the quit waits until the writer has finished every request it was handed (a forced handshake, as
     the quit order already flushes the autosave). If a record is then `Failed` or `NoFolder`, the quit asks with
     the app's modal: question "Quit without storing the kept recording?" (two or more: "Quit without storing the
     kept recordings?"), detail O.7's; Try Again (the default, Enter) retries and asks again when it fails,
     Cancel (Escape) returns to the app, Quit Anyway releases the records and quits.
   - A crash ends the records with the process. What the next launch finds:

| At the end of the run | The next launch |
|---|---|
| Stored | The kept folder: one row in the launch window, and the pass in Kept Recordings once a session that holds it is open (the Kept design), by pass identity |
| `Storing` at an orderly quit | The quit waited for it: as Stored, or as `Failed` below |
| `Failed` or `NoFolder`, then Quit Anyway | No offer. The take files and the journal stay where they were recorded; a saved session lists them as unplaced takes |
| A crash while `Storing` or `Failed` | No offer of the pass (**known limit**, open point 1). The files stay. The session's own autosave, if one landed after the refusal, recovers with them listed as unplaced takes. A crash part way through publication leaves either a folder holding only its lock, which the launch removes as today, or an interrupted retention (marker without manifest), listed as unavailable and never cleaned up (the Kept design) |

Reason: retention copies the journal, writes a snapshot and copies converted audio, which a slow drive or a long
take turns into a stalled interface; the request is made immutable so a worker can own it while the document
moves on. Alternative: a thread of its own for retention; not taken, because the autosave writer already
serializes the app's recovery writes off the UI thread, runs while recording and is waited for at quit.

### O.3 No autosave folder (by delegation)

1. **The record stays.** When the app has no autosave folder (no configuration folder), the record is
   `NoFolder` and no job runs. The pass is never said to be stored.
2. **What the user sees.** "It could not be stored for crash recovery (there is no autosave folder); its files are
   still on disk in {folders}. Save the session to keep it." State text: "A kept recording is not stored for
   crash recovery. Save the session to keep it."
3. **A save is the destination.** When a save writes a document that lists the pass whole (an entry tagged with
   the pass for every member and one for its journal), the save brings the journal into the saved session's
   `Audio Files` as it brings a take (copied and synced; the original stays), the journal entry follows the copy
   as an entry follows its source today, the record ends, and the status says "The kept recording is saved with
   “{session}”." The take audio follows the save's existing rules (audio in memory or outside the session folder
   is written or brought into `Audio Files`). A save of a document that does not list the pass whole (its
   "Record" step undone, another session) leaves the record. **(choice)**: the save dialog is the only
   destination; there is no folder picker.
4. **A `Failed` record and a save.** The same save brings the journal in the same way, so the saved session holds
   the pass whole, and it is a retry event (O.2.5); the record stays until the pass is stored, because only a
   stored pass is offered at launch.
5. **A temporary autosave folder** (a run without preferences) counts as an autosave folder; what it stores does
   not outlive the run **(choice)**.

### O.4 Identity (by delegation)

1. **The plan carries the pass identity.** The host mints it (`kept_pass::mint`, 128 random bits) when it begins
   a pass, before capture, and every plan of that pass carries it: the plan autosaved while it records and the
   plan Stop falls back to when there was none (`Recording.pass`, optional, written only when set). Passes split
   by a locate within one Record operation are separate passes with separate identities. A pass whose identity
   cannot be minted does not start: "Recording could not start: {error}" **(choice)**. B.5's "no new persisted
   recording or journal field is required" concerns numbering and stays true.
2. **Every refusal tags with it.** Live Stop, crash recovery (B.5's coordinator), the keep-whole path for an
   unusable journal, and every retry refuse with the plan's identity (`place_pass_as`). Recovery's identity is
   the crash folder's `recovered-pass` when it has one, else its plan's, else a new one written as its
   `recovered-pass` before anything is tagged; a later recovery of the folder therefore reuses it. **Supersedes**
   in the Kept design: "live Stop gets a fresh one" (it gets the plan's) and recovery's "else a fresh one" (the
   plan's comes first).
3. **Members by index, not by path.** A tagged audio entry also carries `member`, the index of its take in the
   plan's `takes`. Placement and recovery resolve take i of a plan with identity P to the entry tagged P with
   member i, and reuse the source it names when its audio is loaded (no file is read and no second source is
   added). This replaces the canonical-path comparison in `kept_source` and in `unfinished_takes`'s set of
   unplaced sources for tagged entries; untagged entries from older builds keep today's path rule. A converted
   take therefore keeps one source through any number of refusals, autosaves, saves and recoveries, whatever
   the input and session rates.
4. **One listing per pass.** A refusal of pass P first removes every entry tagged P, then lists the pass: one
   entry per member and one journal entry, the journal entry naming the journal the attempt read (the original at
   live Stop, the crash folder's at recovery, the folder's own copy in a retry from a kept folder) **(choice)**.
   A placement of P removes every entry tagged P, by tag; `unlist_journal`'s path match stays only for untagged
   entries. The original journal and the owned copy are never both listed.
5. **Offers by identity and state.** `Leftover` gains its plan's identity; the launch window and Kept Recordings
   name a pass by identity and state (O.7), not by session name and time. A crash folder of the recording and the
   kept folder of its refusal may both name one pass: they are two rows, each labeled with its kind, and
   recovering the crash folder places or refuses the pass under its identity, never a new one.
6. **Removing an entry never deletes a file** (O.1.4); a folder's discard deletes another offer's journal never.

### O.5 Unusable MIDI journals (by delegation)

1. **Two meanings.** "No MIDI was recorded": the plan names no journal, or its journal holds the header and no
   record (the writer writes the header when the pass latches). "Expected MIDI is unavailable": the plan names a
   journal that is missing; untrusted (not a journal file name, not a regular file, or not in a folder transit
   records into or the kept folder itself); cannot be opened; or cannot be read (its header or a complete record
   is malformed). A journal whose last record is cut off is the crash case, not unavailable: crash recovery reads
   its complete records, as it takes the audio a take file holds, and says so: "Its MIDI journal was cut off by
   the crash; {n} MIDI events were recovered." (`{n}` the complete records read; "1 MIDI event was").
2. **A plan names a journal only once it exists.** The journal writer writes and syncs its header when the pass
   latches (landed before this, now synced at once rather than at the first timed flush), and only then does the
   recording plan the host autosaves name the journal. A crash during the count-in, before the latch, therefore
   leaves a plan that names no journal: no MIDI was recorded, and nothing is offered as missing. A plan that names
   a journal whose file is missing, or holds zero bytes, means MIDI was lost after the latch: expected MIDI is
   unavailable (a zero-byte journal is "could not be read"). Events not yet flushed when a crash comes are lost as
   a cut-off tail is; a header-only journal is "no MIDI was recorded".
3. **The default.** Expected MIDI that is unavailable keeps the pass whole and unplaced, with the reasons that
   landed before this ("its MIDI journal is missing ({path})", "its MIDI journal was not used ({error})", "its
   MIDI journal could not be opened ({path}: {error})", "its MIDI journal could not be read ({error})"), and the
   journal is never deleted or changed.
4. **Retention never reads an untrusted path.** The request's journal standing decides: written by this app's
   writer, or accepted by recovery's trusted-journal check, it is copied; unavailable, it is neither read nor
   copied, the manifest records `midi_unavailable` with the reason (O.6.4), and the pass is listed in Kept
   Recordings with the reason as its state; its audio is in the folder's snapshot. A kept journal that was not
   complete at retention stays unavailable, as the Kept design says.
5. **Partial placement is a later task (O4 in O.8).** Only the user starts it, and only when: (a) the pass is
   stored and unavailable only because of its MIDI (every audio member passes the Kept design's validation);
   (b) **Place Audio Only** places the audio members through the same transaction, numbered from the current
   session, keeps the journal listed with the pass and its reason, and gives the pass a new "placed in part" mark
   so it is never offered whole again and never placed twice; (c) **Place Audio and Readable MIDI** is offered
   only for a journal inside the kept folder whose header is valid and matches the plan (the Kept design's header
   and timing checks) and whose records were lost only at its end; it places the complete records and says how
   many bytes were left out; (d) both say what they leave out before they run and are one undo step; (e) neither
   reads a journal outside the kept folder. Not decided now: it needs a window control and a mark the Kept design
   does not have.

Reason: placing the audio of a pass without its MIDI silently breaks the pass and hides the missing part; the
person who played it decides. Alternative: place what can be placed automatically; not taken for that reason.

### O.6 Manifest additions before the Kept Recordings window ships (by delegation)

1. **One ordered track inventory.** `kept.json` gains `tracks`: every track the pass recorded on, made at
   retention from the snapshot, as `{track, position, name, kind}`: `position` is the track's index in the
   session's track list at the refusal (null when the track was already gone), `name` its name then (empty when
   gone), `kind` `audio` (a member's track) or `midi` (a track of the journal's records). Order: by position;
   tracks without one after, audio in member order, then MIDI by track id.
2. **Place on New Tracks keeps the order.** The new tracks are made in inventory order, as one contiguous group
   before the master tracks (the Kept design), so audio and MIDI tracks interleave as they did. A track deleted
   after retention keeps its inventory place: the order is the refusal's, not the current session's.
   **Supersedes** the Kept design's "audio tracks first".
3. **One track, two kinds, is damage.** A track id that is both `audio` and `midi` (a member's track that also
   has journal records) makes the pass unavailable for Place Again and Place on New Tracks alike, with "The kept
   recording could not be read. Its files were kept." Retention still publishes such a pass (its files are kept);
   validation refuses it. Two tracks with the same name are valid. **Supersedes** the check made only for new
   tracks.
4. **`midi_unavailable`.** The reason expected MIDI is unavailable (O.5.4), absent otherwise; when present,
   `journal` is null and the pass is unavailable.
5. **No reader of an older shape.** No build writes `kept.json` until O3 (O.8), so the manifest changes without
   a reader for its earlier form.

### O.7 Messages (by delegation)

| Where | String |
|---|---|
| Refusal (A.4, unchanged) | "Recording kept but not placed: {reason}." |
| Stored | the refusal's message again with " Open Transport > Kept Recordings to try placing it." (Kept design), only while the line still shows it; after a failure was said: "The kept recording is now stored for crash recovery. Open Transport > Kept Recordings to try placing it." |
| Not stored | "It could not be stored for crash recovery ({why}); its files are still on disk in {folders}." then " Save the session to try again." (`Failed`) or " Save the session to keep it." (`NoFolder`); `{why}` is "its recovery folder could not be written: {error}" or "there is no autosave folder" |
| Saved with the session | "The kept recording is saved with “{session}”." |
| State texts | "Storing a kept recording for crash recovery…"; "A kept recording is not stored for crash recovery. Save the session to try again."; "Kept recordings are not stored for crash recovery. Save the session to try again."; with "Save the session to keep it." in place of the last sentence when every unstored record is `NoFolder` |
| Quit question | question "Quit without storing the kept recording?" / "Quit without storing the kept recordings?"; detail "It could not be stored for crash recovery ({why}). Its files stay on disk in {folders}, but the next launch will not offer it."; buttons Try Again, Cancel, Quit Anyway |
| Recording start | "Recording could not start: {error}" (O.4.1) |
| Unusable journal reasons | as landed (O.5.3); a cut-off journal's recovery note (O.5.1) |
| Kept Recordings row, first line | "Kept {date and time} — {track names} — {reason}" (Kept design); track names in inventory order, more than three as "{a}, {b}, {c} and {k} more" |
| Kept Recordings row, second line | "Pass {first eight digits of the identity} · {state}" with the states "Ready to place", "Storing for crash recovery…", "Not stored for crash recovery: {why}" (with Store Again), "Its MIDI could not be read: {reason}", "The kept recording could not be read. Its files were kept." |
| Launch window row | a crash folder: "{name}" as today; a kept folder: "{name} (recording kept but not placed, {date and time})"; when two rows would read the same, each adds " · pass {first eight digits}" |

`{date and time}` is the local date and time of `kept_at` as `YYYY-MM-DD HH:MM` **(choice)**. `{folders}` is the
landed text's list of the folders the take files and the journal are in. Every string is asserted verbatim.

### O.8 Installments (by delegation)

Each lands on its own with device-free tests: sessions built in tests, injected identities and clock, injected
I/O failures (a root that is a file, a read-only folder, and the retention hooks), no real-time waits (the
writer is driven with its flush handshake), and one recorded negative control per new test (break the guarded
code, see the test fail for the right reason, restore).

| # | Work | What the user sees | Tests (new) | Negative controls |
|---|---|---|---|---|
| O1 | Identity, engine and model: `Recording.pass` minted when a pass begins (the host's one mint point), every refusal path tagging with it, `member` on tagged entries, resolution by identity in placement and recovery (O.4.3), one listing per pass (O.4.4), `Leftover`'s identity, `discard`'s shared-journal rule (O.1.4), the journal named by the plan only once its header is synced, and the cut-off note (O.5.1, O.5.2). | A recording whose identity cannot be minted does not start. Otherwise nothing; a refused pass's entries now carry its identity. | `a_pass_identity_is_minted_with_its_plan_and_autosaved_with_it`, `every_refusal_path_tags_the_pass_with_its_plan_identity` (live Stop, crash recovery, unusable journal, retry), `repeated_recovery_of_a_converted_take_reuses_its_source` (input 44.1 kHz, session 48 kHz: refuse, autosave, recover, refuse, save, recover again: one source each time), `a_converted_take_places_after_repeated_refusals_with_one_source`, `a_refused_pass_is_listed_once_with_one_journal_entry`, `placing_a_pass_removes_every_entry_of_its_identity_and_no_other`, `discarding_an_offer_never_deletes_a_journal_another_offer_names`, `an_untagged_older_entry_keeps_the_path_rule`, `a_crash_folder_without_identity_gets_one_that_recovery_reuses`, `a_crash_during_the_count_in_offers_no_missing_journal`, `a_named_zero_byte_journal_keeps_the_pass_unplaced`, `recovering_a_cut_off_journal_says_how_many_events_it_kept` | the path comparison put back (a second source appears); placement unlisting by path (the original's entry stays); `discard` without the shared-journal check (the other offer's journal is gone); the plan naming the journal before the latch (the count-in test offers a missing journal) |
| O2 | Manifest, engine only (`retain_kept` is still not called by the host): `tracks`, `midi_unavailable`, the two-kinds damage for both targets, retention reading no untrusted journal (O.5.4, O.6). | Nothing. | `the_manifest_lists_every_recorded_track_in_session_order`, `place_on_new_tracks_keeps_interleaved_audio_and_midi_order`, `a_track_gone_at_retention_goes_after_the_others_in_a_fixed_order`, `a_track_with_audio_and_midi_is_damage_for_both_targets`, `retention_never_reads_an_untrusted_journal`, `an_unavailable_journal_is_kept_as_unavailable_not_as_no_midi` | audio-first creation put back (the interleaving test fails); the two-kinds check only for new tracks (Place Again places); an untrusted journal read (the read counter or path guard trips) |
| O3 | Ownership, host: the owner record and list (O.1), retention as a job on the autosave writer with its result list (O.2.1 to O.2.3), messages and state texts (O.2.4, O.7), retry events (O.2.5), the window's record rows and Store Again (O.2.6), the quit question (O.2.7), `NoFolder` and the save as destination (O.3), recovery refusals retained through the job with their crash folder (O.4.2). It is the "live Stop and recovery supply identities and publish kept folders" part of the Kept design's installment 4 and lands in that installment's landing, under its rule that nothing kept is published or reachable before then. | A refused pass is stored without stalling the interface; failures stay on the status line and are retried; Quit asks before leaving an unstored pass; with no autosave folder, a save keeps the pass. | `a_retention_failure_then_restart_offers_the_pass_once` (S.9), `retention_does_no_file_work_on_the_ui_thread`, `nothing_says_stored_before_the_manifest_lands`, `a_failed_retention_keeps_its_owner_through_a_switch_a_save_and_another_recording`, `a_landed_autosave_after_a_failure_retries_once_and_a_plain_landed_write_does_not`, `a_crash_at_each_publication_step_leaves_the_files_and_at_most_one_offer` (after the folder, the marker, the journal copy, the snapshot and plan, the manifest; then the launch scan and `discover` twice), `a_session_switch_during_storing_stores_the_refused_snapshot`, `quit_waits_for_storing_and_asks_for_an_unstored_pass`, `try_again_in_the_quit_question_retries_and_quit_anyway_releases`, `without_an_autosave_folder_a_save_brings_the_journal_and_ends_the_owner`, `a_save_that_does_not_list_the_pass_whole_keeps_the_owner`, `two_refusals_are_stored_in_refusal_order`, `the_original_journal_and_take_files_survive_every_owner_state`, `a_recovery_refusal_is_stored_with_its_crash_folder_identity`, `storing_a_pass_already_stored_writes_nothing_and_offers_it_once`, `an_undone_record_step_does_not_change_what_is_stored` | the record released on failure (the restart test offers nothing); the manifest written before the snapshot (the crash-step test offers an incomplete pass); the job run in the frame (the UI-thread test trips); "stored" said at the refusal (the message test fails); every landed write a retry (the event test counts attempts) |
| O4 | Partial placement (O.5.5). | Place Audio Only and Place Audio and Readable MIDI on a pass whose MIDI is unavailable. | named when it is dispatched | named then |

**Order.** Before 2.1: the two changes landed before this, O1, O2, then O3 with the Kept design's installment 4;
together they are S.9's prerequisite 4 and meet the S.9 test above. O1 is also 2.5's prerequisite (a converted
take's identity across repeated recovery). O4 may land after 2.1, and after the window. O1 and O2 touch disjoint
files (O1: `io/recording.rs`, `autosave.rs`, `model/src/unplaced_take.rs`, the host's pass start; O2:
`kept_pass.rs`, `kept_pass_check.rs`, `kept_pass_place.rs`) and may run in parallel.

**Gates.** Each installment runs the landing gates of the contributing guide; O1 and O3 change the shared
placement and recovery path, so their builders run the full workspace test before review. The tests of O3 that
go through the host's quit and frame paths use the existing device-free host harness; none opens a device.

### Supersedes, and what stays

- S.9, part 2 of a refusal: "the pass is handed to its durable owner (prerequisite 4) and offered for retry"
  becomes "the pass is handed to its owner record (O.1) and offered for retry once it is stored (O.2.3)".
- S.9, prerequisite 4: "keeps trying to retain it" means the retry events of O.2.5, never a timer; "until the
  user discards it" includes Quit Anyway (O.2.7); "survives ... a restart" means an orderly quit and launch, and a
  crash while a pass is being stored or after it failed is O.2.7's known limit; "the running session" is the
  running app, not the open document (O.1.3).
- S.9, prerequisite 4 is met only together with the Kept design's installment 4 (O.8): installment 2.1 waits for
  the Kept Recordings window.
- S.9, prerequisite 4's "which every later launch offers": without an autosave folder no launch can offer
  anything, and a save that holds the pass whole stands in for the offer (O.3).
- The Kept design: who supplies the identity (O.4.2), the order of new tracks (O.6.2), the two-kinds check
  (O.6.3), its manifest (O.6.1, O.6.4), and the kept folder's launch row label (O.7); its other rules stand,
  including that nothing is deleted automatically and the conditional release of a crash folder after a
  recovery's retention.
- `autosave::discard`'s journal rule (O.1.4).
- A.4's "does not enter cleanup that deletes a successfully placed or corrupt journal" becomes "does not enter
  the cleanup that deletes a placed journal; a journal recovery cannot use (missing, untrusted, unopenable,
  unreadable) is never deleted or changed" (O.5.3): no cleanup deletes a corrupt journal any more.
- What stays: A.4's text and string, the two-part refusal of S.9, S.11 and S.12, 2.5's contract, and the
  behavior of the two changes landed before this.

### Delegated decisions (the maintainer may overturn any)

- O.1: one owner record per refused pass in the running app, apart from the open document, released only when
  stored, by Quit Anyway, or (no autosave folder) by a save that keeps the pass whole. Alternative: the open
  document owns the pass and a save stores it.
- O.2: retention runs as a job on the autosave writer, in the Kept design's publication order; retries on events
  (a save, the disk taking autosaves again, Try Again, Store Again), never on a timer; quit waits and then asks
  before leaving an unstored pass. Alternative: retry on a timer; quit without asking.
- O.3: without an autosave folder, a save is the destination and brings the journal into the session folder.
  Alternative: a folder picker.
- O.4: the pass identity is minted when a pass begins and carried by its plan; members are matched by index; one
  listing per pass. Alternative: mint at the refusal and keep matching by path.
- O.5: a pass whose expected MIDI is unavailable stays whole and unplaced; partial placement is a later,
  user-started task with the preconditions above.
- O.6: one ordered track inventory; a track with both audio and MIDI is damage for both targets.
- O.7: the strings, with "stored for crash recovery" as the only words that say a pass is durably kept.
- O.8: S.9's prerequisite 4 lands with the Kept design's installment 4, so the Kept Recordings window comes
  before installment 2.1. Alternative: an interim retention in today's folder format before the window, which
  needs a second folder format, a second way of telling offers apart, and a retry that means restarting the app
  and recovering a snapshot, losing the edits (an unlock, a moved clip) that S.11 and S.12 expect a retry to
  follow.

### Choices for the judging round (sources silent)

1. The autosave writer thread runs retention, not a thread of its own (O.2.1).
2. Store Again on a record's row in Kept Recordings (O.2.5).
3. A pass whose identity cannot be minted does not start, with "Recording could not start: {error}" (O.4.1).
4. The journal entry of a refused pass names the journal the attempt read (O.4.4).
5. The save dialog is the only destination without an autosave folder; no folder picker (O.3.3).
6. A temporary autosave folder counts as one (O.3.5).
7. The date format, the second row line with eight digits of the identity, and the launch row's disambiguation
   (O.7).
8. A failed attempt with the same error says nothing new; only the state text stays (O.2.4).

### Cases the earlier change left open, ruled here

1. **A crash during the count-in** was offered as a pass whose MIDI journal is missing although nothing was
   recorded: ruled by O.5.2 (the plan names the journal only after its header is written at the latch).
2. **A zero-byte journal** (a crash before the first flush): with O.5.2 the header is synced at the latch, so a
   named zero-byte journal is damage and stays "could not be read", unplaced (O.5.3).
3. **A recovered refused pass offered twice** (the crash folder kept for retry, and the recovered session's own
   autosave listing the same takes): the session's autosave is a session row, never an offer of the pass; from
   O3 the refusal is stored as a kept folder for the pass's identity with the crash folder as its resume folder,
   and until the Kept design's conditional release removes the crash folder, its row and the kept folder's name
   the same pass by kind (O.4.5) and recovering either never mints a second identity.
4. **A lasting notice** for a pass that is not stored: the state text of O.2.4, which stays while any record is
   `Failed` or `NoFolder` (it is shown whenever the status line has no message and no transport state), and the
   record's row in Kept Recordings (O.2.6); the status message alone ages out.
5. **Task lines proposed by that change** are covered: explicit partial salvage is O4 (O.5.5); the lasting
   notice is O3; the cut-off journal's note is O1 (O.5.1).

### Open points

1. **A crash while a pass is being stored or after it failed** loses the launch offer (the files stay, and the
   session's autosave may list them). Closing it would need the session's autosave to carry the plan of every
   unstored pass, which the autosave folder format holds for one recording only. Left as a known limit, to be
   reopened if a tester meets it.
2. **An interrupted retention of a live Stop** (a crash between the marker and the manifest) stays unavailable;
   only a crash recovery's retention can resume. Completing a live one would need the request on disk.
3. **Retention during a recording** competes for the disk with the take writer, as autosave writes already do
   (read from the code, not measured). The first measurement of a long converted take stored during a recording
   decides whether a job waits for the recording to end.
4. **One queue for autosaves and retention:** a large retention delays the next autosave write by its own length.
   Not measured.
5. **The maintainer's call on the order:** O.8 puts the Kept Recordings window before swipe installment 2.1.
