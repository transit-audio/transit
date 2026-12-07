<!-- transit-index
title: Takes and comping: a take stack is clips across a track's playlists that overlap and hold two takes (copies of active clips excluded); `Clip::take` numbers takes; the active take is the one on the active playlist (all the mix renders), and choosing a take moves its clip there and what it replaces to its playlist (`takes.set_active`, one undo step); recording keeps the track's own playlist playing with the newest pass on top and opens the lanes after cycle recording; `takes.flatten`, `takes.delete`, `takes.list`; lanes per take, newest on top (Logic Take Folder, Live 11 Take Lanes); amendment 2026-12-06 (accepted by delegation): swipe comping as the take choice over a range (`takes.comp`), one take number per recording pass, comp crossfades as a recorded exception to "no unasked processing", the edit group comps together, lane audition; amendment 2026-12-07 (proposed): the swipe comping surface, a lane click switches the comp section under the pointer, crossfaded and hard boundary marks, the crossfade named in the status line, slice 2 in five installments with recording integration after the placement fixes
-->
# ADR 0039: Takes and comping: take stacks, the active take, take lanes and Flatten

- **Status:** proposed 2026-10-31 (#25 slice 1); amendment 2026-12-06 accepted by delegation after three judging rounds: swipe comping (#25 slice 2); the maintainer may overturn the seven listed product defaults; amendment 2026-12-07 proposed, not yet judged: swipe comping surface and slice 2 installments; see the amendments at the end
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

**Status:** Proposed, not yet judged. It specifies what the amendment of 2026-12-06 leaves to the drawing and
the gestures of slice 2, changes four of its rules where a rule below says **Supersedes**, and splits slice 2
into five installments. Nothing here touches slices 1, 3 and 4 except where a rule says so. A static mockup
of slice 2 was shown to the maintainer, who liked it; the decisions below settle what the mockup left open.
Decisions S.1 to S.9 were made on the maintainer's behalf by delegation and are listed at the end for him to
overturn; choices this record made where every source was silent are marked **(choice)** and listed for the
judging round. Facts about the code were read at `main` e16a0225; paths are under `crates/`.

### Context: what the code does today

- **Take lanes already follow the track height.** ADR 0044 decision 6 replaced decision 6's fixed lane
  height: a take lane is `clamp(22 × H / 46, 22, 220)` points for a main row of H points
  (`ui-studio/src/arrange/geometry.rs:51`). The model's default track height is Medium, 88 points
  (`model/src/track.rs:81-106`), so a lane is 42.1 points tall by default; Small (46) gives 22, Mini and
  Micro 22, Large 63.1, Jumbo 105.2, Extreme 210.4. A lane clip is drawn 3 points inside its lane, with a
  14-point name strip (`CLIP_NAME_H`, `theme.rs:299`) and its waveform or notes only when the body under
  the strip is more than 4 points (`arrange/clips.rs`, `draw_clip`). So at Medium the lanes already draw a
  body about 18 points high; at Small and below they draw names only. The mockup's "today: 22 points, no
  waveform" frame is the Small case, not the default.
- **The "n takes" chip** is drawn once per playing clip of a stack (`arrange/take_lanes.rs:51-88`): at the
  clip's right end when the clip is at least 72 points wide, otherwise as a 10-point glyph at its left edge,
  which is where a boundary tab goes after a comp.
- **A lane click** runs `takes.set_active {track, clip}` on the whole clip under the pointer
  (`take_lanes.rs:126-130`, `ui-studio/src/takes.rs:121-127`), undo label "Choose Take"
  (`engine/src/cmd/takes.rs:13-14`), status "Take {n} plays on {track}".
- **Positions.** The transport counter prints `transit_time`'s bar, beat, sixteenth and tick as
  `"{bar:>3}. {beat}. {sixteenth}. {tick:03}"` (`ui-studio/src/transport.rs:192-197`), for example
  `  3. 2. 1. 000`; the export dialog and the Cursor menu line print it trimmed (`finish.rs:1025-1028`,
  `menus.rs:558`). Lane labels keep only bar and beat (`takes/labels.rs`, `lane_label`).
- **Undo** has no label in the Edit menu row ("Undo", `menus.rs:567`); command labels show in Undo History.
  `setup.session`'s label is "Session" (`engine/src/cmd/options.rs:150-152`).
- **Session Settings** has one section today, Automation, with the touch-return slider
  (`ui-studio/src/session_settings.rs`).
- **The recording-placement code** has open defects that comping adds work to: a read-only review of the
  placement and recovery paths at e16a0225 found that crash recovery places audio without
  preserving the material it covers, placement onto a frozen track bypasses the freeze guard, a refused
  placement leaves its notices, counters and internal journal entries behind, a refused pass is not owned
  durably when retention fails, and a converted source loses its identity across repeated recovery.

### S.1 Lane height and the two lane forms (by delegation)

1. **Height.** Take lanes keep ADR 0044 decision 6's rule, unchanged: `clamp(22 × H / 46, 22, 220)`,
   following the track's own height, with no separate handle and no new setting. The user makes lanes taller
   by making the track taller (the existing height gestures, keys and View > Track Height). Reason: the rule
   already gives about the mockup's height (42.1 points at the default Medium against the mockup's 44) and
   scales with every existing size; a fixed height would break ADR 0044's proportional lanes, and a
   user-resizable lane is a new handle and new view state for a gain of two points.
2. **Waveform form** **(choice)**: a lane of 36 points or more draws its clips as the main row does (name
   strip, then the waveform or notes in the body; at 36 the body is 12 points). **Name form**: a lane under 36
   points draws each clip's body fill and name strip only, with no waveform or notes, so a thin sliver of
   waveform never passes for a readable one. Every gesture of this amendment works in both forms.
3. **Supersedes** nothing in ADR 0044; it adds the 36-point form threshold to decision 6 of this record as
   ADR 0044 amended it.

### S.2 A lane click switches the comp section under the pointer (by delegation)

1. **The section.** For a click at position p on a lane clip c of take n, the section is
   `[L, R)` with L = the greater of c's start and the last comp boundary at or before p, and R = the lesser
   of c's end and the first comp boundary after p. A comp boundary is section C.7's junction: two adjacent
   clips of two different take numbers on the active playlist, inside c's stack. Boundaries of other stacks
   and gaps where nothing plays are not boundaries. With no boundary in c's stack (no comp yet), the section
   is the whole clip c, which is today's behavior.
2. **The command.** `takes.set_active {track, clip, at?}` gains `at`: with it, clip c's take plays over the
   section containing `at`; without it, over the whole clip as today. Refusal "at must lie inside the clip"
   when `at` is outside `[c.start, c.end)`. The section is computed in the engine from the document, by one
   pure function the UI also calls on its cached boundaries for the hover outline, so the outline and the
   command cannot disagree. It runs section A.3's transaction with the creation of new crossfades disabled
   (C.1, E.4): an existing comp crossfade at L or R whose junction survives is lifted and laid back with its
   own length and shape (C.5); a junction that disappears (the neighbor is take n) loses its crossfade with
   it. Label "Choose Take", one undo step; a no-op leaves none. Reply as today plus `start`, `end` (the
   section used) and `edges` (S.3.4).
3. **The lane.** The click sends `at` = the pointer's sample (unsnapped; a click places no edge). A modifier
   held during the click changes nothing **(choice)**. A click on a full-strength piece (take n already
   plays there) sends nothing, as today. Hovering a dimmed piece outlines the section on the main row with
   the comp ghost's outline (1 point `signal`, F.2) and no lane fill; the hover text stays "Play take {n}
   here".
4. **Status** **(choice)**: "Take {n} plays from {a} to {b} on {target}" (F.1's one-range form) with S.3's
   crossfade suffix; "No comp change" when nothing changed.
5. **Composition.** The lane label click (take n plays in every stack it has material in) is unchanged and
   still a whole-take choice. **Use Take {n} for Selection** ignores sections: it comps exactly the time
   selection, as a swipe over that range does, with crossfades at the new boundaries. A swipe is the way to
   choose a range other than a section; a click is the way to swap the take of one section.
6. **Supersedes** decision 6's "A click on a lane's clip makes its take play there" (it now plays over the
   comp section under the pointer); F.1's "the click of decision 6 is unchanged"; and E.4's first sentence
   for slice 3, which becomes: "A clicked-clip choice uses the section rule of S.2 on the lead and the same
   range on every participating member." Reason: after a few swipes one dimmed clip spans several sections,
   and a click that switches all of them throws away comp work the user did not point at; the section under
   the pointer is what other DAWs' take lanes switch.

### S.3 The crossfade default, its controls and the status line (by delegation)

1. **Default.** A comp boundary that a swipe or Use Take {n} for Selection creates gets the session's comp
   crossfade, default 10 ms Equal Power, as C.2 says. Off is reachable at three levels: per boundary
   (**Remove Crossfade** in the boundary menu, S.4), per session from the lane menu (**Comp Crossfade** >
   **Off**, S.8) and in Session Settings (S.8).
2. **The tension, recorded.** The project rule is that transit makes no audible change the user did not
   apply. Section C's exception stays, for three reasons: a hard cut between two takes of one performance
   steps the waveform at the cut, which is heard as a click on most sustained material, so a hard cut is
   itself an audible artifact the user did not ask for; the user who swipes has asked for the transition, and
   a short blend is the transition without a defect; and the exception is bounded (only junctions a comp
   command creates, never a click, a whole-take choice, a recording or a boundary move: S.3.5), visible (S.4),
   named in the status line every time (S.3.3), undone with the gesture, and one menu row from Off. The
   default is the maintainer's to flip to Off; doing so changes one constant and no other rule.
3. **Never silent.** After every `takes.comp` (swipe, Use Take {n} for Selection) and every lane click, the
   status line is F.1's text, then the crossfade suffix built from the reply's `edges` (S.3.4), then E.2's
   skipped suffix. The first two forms below occur only after `takes.comp`; after a click only the entry
   forms can occur, for a laid-back crossfade that was shortened:
   - every new junction on an audio track got exactly the session length and no laid-back crossfade
     changed: `; {len} crossfade at each edge`
     (two or more new junctions) or `; {len} crossfade at the edge` (one);
   - the session setting is Off and the command made at least one new audio junction:
     `; no crossfade: Comp Crossfade is Off`;
   - otherwise, one entry per new junction and per laid-back crossfade whose length changed, in time order, at
     most three, then `; and {k} more`: `; {len} crossfade at {pos}` (full length),
     `; {len} crossfade at {pos}: {reason}` (shortened) or `; no automatic crossfade at {pos}: {reason}`
     (shortened to nothing);
   - nothing on a MIDI track, and nothing when no junction was made or changed.
   `{reason}` is one of: "the take has no more audio past its edge" (source handle), "a neighboring section
   is short" (segment length), "a neighboring fade is in the way" (neighboring fade), "the session starts
   there" (session start), "existing clip processing is preserved" (C.3), "this clip mapping takes no
   automatic crossfade" (C.4's looped and non-unit mappings). The odd-sample rounding of C.4 is not a
   shortening and has no reason. `{len}` **(choice)** is the actual overlap, `samples / rate × 1000` ms
   rounded to 0.1 ms and printed without a trailing ".0" (`10 ms`, `4.7 ms`); the same format is used by
   every comp crossfade string of this record (tooltip, menus, Session Settings, C.6's statuses).
   **Supersedes** C.4's standalone text "No automatic crossfade for this clip mapping", which becomes the
   suffix entry above; C.3's "No automatic crossfade at {position}: existing clip processing is preserved"
   is kept as the suffix entry with a lowercase first word.
4. **Reply data.** `takes.comp`, `takes.comp_boundary` and `takes.set_active` replies gain
   `edges: [{at, samples, requested, reason}]`: one per new junction of `takes.comp`, and one per lifted
   crossfade, of any of the three commands, laid back at a different length. A junction made by
   `takes.set_active` or by a boundary command requests no crossfade and is not listed: `samples` the overlap laid (0 for none), `requested` the setting's `2 × floor(L / 2)` (or
   the lifted length), `reason` null or one of `source_handle`, `segment_length`, `neighboring_fade`,
   `session_start`, `clip_processing`, `clip_mapping`, `off`. The status line is built from `edges` only.
5. **A moved boundary keeps its kind (choice).** A boundary drag never creates a crossfade, nor does a
   Remove Boundary that stops at a gap and so moves the boundary (D.4): a crossfaded
   boundary keeps its length, shape and curvature (shortened only by D.2's bounds, reported by the suffix of
   S.7), and a hard boundary stays hard. **Supersedes** D.3's "a moved hard boundary uses the current
   automatic-crossfade setting" and removes `takes.comp_boundary` and "a boundary drag" from C.1's list of
   commands that create crossfades, leaving `takes.comp`, the lane swipe and Use Take {n} for Selection. Reason: a boundary the user set to Off would otherwise get a crossfade back when moved, and
   the data cannot tell a hard boundary the user chose from one with no handle; keeping it hard is the
   choice that adds no processing.

### S.4 Boundary marks: crossfaded and hard look different at every zoom (by delegation)

A 10 ms crossfade is under one point wide at the default zoom, so the mark carries the difference, not the
fade. Both marks sit on the main row at the junction J, snapped to whole pixels at every scale; the tab is
`CLIP_NAME_H` (14) tall at the top of the clip strip and 10 points wide, centered on J; the line is 2 points
wide from the tab's foot to the row's bottom inset, and 1 point at 30 percent through every open lane (F.4).
Alpha is 60 percent at rest and 100 percent on hover and during a drag, for the tab and the main-row line
together. No new token; no color carries meaning beyond what F.4 already uses.

| | Tab | Line |
|---|---|---|
| **Crossfaded** (overlap > 0) | filled `selection.outline`, radius 2, with an X cut into it: two 1-point strokes in `bg.window` from (J − 3, top + 4) to (J + 3, top + 10) and from (J − 3, top + 10) to (J + 3, top + 4) | solid `selection.outline` |
| **Hard** (no overlap; every MIDI boundary) | hollow: a 1.5-point inside stroke of `selection.outline`, radius 2, no fill | solid `selection.outline` |

The X repeats the crossfade X every overlap already draws (`fades.rs`, `draw_cross`), which still draws under
the mark at its true width once a zoom makes it wider than 2 points. `bg.window` is chosen for the cut because
it contrasts with `selection.outline` in both themes. **Hit area (choice):** the tab plus a strip 6 points
wide centered on J down the main row; inside it the boundary wins over clip movement, clip edge trims and the
two clips' inner fade handles (F.8 named clip movement only). A one-sided trim at a boundary is therefore made
from a lane or after Flatten (open point 2).

**Tooltip.** Line 1 is F.4's "Comp boundary: take {a} | take {b}. Drag to move; right-click for options".
Line 2: `Crossfade {len}, {shape}` (shape as `FadeShape::label` prints it, for example "Equal Power") on a
crossfaded boundary, `No crossfade (hard cut)` on a hard audio boundary, no second line on MIDI.

**Cursor (choice):** the horizontal resize cursor over the hit area and during a boundary drag (F.4); the
default arrow everywhere else in a lane, during a swipe and over the chip.

### S.5 MIDI boundaries (by delegation)

1. **Menu.** The boundary menu on a MIDI track holds only **Remove Boundary**; the crossfade rows and Remove
   Crossfade are left out, not greyed. On a MIDI track's lanes the lane menu leaves out **Comp Crossfade**
   **(choice)**, by the same reason: a control that cannot act on this track is not shown.
2. **Notes across a boundary** are A.5's rule, unchanged: on unlooped MIDI a note belongs to the piece its
   start lies in, keeps its stored length, and is cut no later than the left piece's end; a right-take note
   whose attack was cut away is not retriggered; looped MIDI keeps its loop rules. This record adds no MIDI
   rule.
3. A MIDI boundary is always drawn hard (S.4) and never gets a status suffix (S.3.3).

### S.6 The "n takes" chip (by delegation)

One chip per stack, not per playing clip: on the stack's last playing clip (the active clip with the greatest
end inside the stack), at its right end, the wide form (64 × 12.5 points, `{n} takes`) when that clip is at
least 72 points wide and the 10-point glyph `[end − 12, end − 2]` otherwise. A comp boundary is interior to a
stack, so no boundary lies at that end; a chip whose rectangle, widened by 2 points a side, would still meet a
boundary tab (a last piece narrower than about 19 points) is not drawn in that frame **(choice)**. The T
button and the track menu always show or hide the lanes. The existing rule that hides chips on a main row under
24 points stays. **Supersedes** the per-clip chip of `take_lanes.rs` (view behavior, no record text).

### S.7 Drag readouts (by delegation)

A small field near the pointer while a swipe or a boundary drag is in progress, never otherwise:
`surface.inset` fill, 1-point `line.strong` edge, radius 3, height 17, Mono 400 11 in `text`, 5 points of
padding a side; its top-left 14 points right of the pointer and 4 points below the lane's top (the main row's
top for a boundary drag), flipped to end 14 points left of the pointer when it would cross the timeline's right
edge **(choice)**. Positions use the transport counter's format, trimmed (`bars_beats`, as the export dialog
prints it):

- swipe: `Take {n} · {a} – {b}`, the two snapped edges in time order (the requested range; the ghost shows the
  planned segments), for example `Take 2 · 2. 3. 1. 000 – 4. 2. 1. 000`; with Shift the ticks show the
  unsnapped edge;
- boundary drag: `Boundary {from} → {to}`, `{to}` being the proposed position after D.3's clamping, which is
  also where the 2-point drag line (F.2) is drawn **(choice)**.

Status after a boundary move: "Comp boundary moved to {pos} on {target}" (F.4) followed by S.3.3's entries
for a crossfade the move shortened.

### S.8 Session Settings and the lane menu (by delegation)

1. **Session Settings** gains a section **Takes** under Automation with one row: the label **Comp crossfade**,
   a combo box with Off, 5 ms, 10 ms, 20 ms, and the existing fade-shape selector beside it (F.8). A value set
   over the protocol that matches no preset (C.2: integers 0 to 100) is shown in the face and as one more
   checked row at the end of the list, `{x} ms`; choosing it sends nothing. There is no typed field
   **(choice)**: the protocol's range stays reachable over the protocol, as C.2 says. The shape selector stays
   enabled while Off **(choice)**: the shape is stored and applies when a length is chosen again. Under the row
   in `text.faint` 11: "A swipe blends the two takes over this length at each edge it makes. Off makes hard
   cuts. Saved with the session."
2. **The lane menu** on an audio track, in this order: Flatten Takes, Delete Take {n}, a separator, Use Take {n}
   for Selection, Comp Crossfade ▸ with Off, 5 ms, 10 ms, 20 ms (and the custom row as above), the current one
   checked. The Comp Crossfade row's hover: "Applies to boundaries made after the change. Existing crossfades
   stay as they are." The popup is wide enough for `Use Take 9999 for Selection` at Sans 12 with no truncation
   (it is 150 points today).
3. **Commands and strings.** Both run `setup.session {comp_crossfade_ms}` or `{comp_crossfade_shape}`, one
   undo step labeled "Session"; status `Comp crossfade for new boundaries: {len}, {shape}` or
   `Comp crossfade for new boundaries: Off` **(choice)**.
4. **Boundary menu** on an audio boundary (F.4's rows): Crossfade 5 ms, Crossfade 10 ms, Crossfade 20 ms, the
   actual length checked, a separator, Remove Crossfade, Remove Boundary. A length that matches no preset adds
   a checked row `Crossfade {len}` after the presets; choosing it sends nothing. A preset matches when its laid
   length at the session rate (`2 × floor(floor(ms × rate / 1000) / 2)` samples) equals the actual overlap.
   On a hard boundary no row is checked and Remove Crossfade is disabled with the hover "This boundary has no
   crossfade" **(choice)**.

### S.9 Order of work: slice 2 in five installments (by delegation)

Recording placement is changed by slice 2 (A.4: crossfades are lifted before a pass is placed, and a
comp-preflight refusal keeps the pass for retry). That part lands only after the placement fixes the review
named, in this order of need: placement onto a frozen track refused for the whole pass (including a MIDI
overdub merge); crash recovery preserving the earlier takes it covers, as live placement does; a complete
refusal boundary (notices, counters and internal journal entries rolled back with the document); durable
ownership of a refused pass until its retention succeeds, with an unreadable journal never deleted; and source
identity that survives recovery of a converted take. Comp planning, boundary math, the crossfade engine and the
whole UI do not depend on them and may land first. Each installment builds, ships alone and adds no surface a
later one replaces; each updates the control protocol, the user guide and help in the same landing (F.9).
Installments 1 and 2 change the shared take primitive (`activate_clip`) and run the full workspace test.

| # | Work | What the user sees | Tests (new names in bold) |
|---|---|---|---|
| 2.1 | Engine comp model and boundary math: `takes.comp`, `takes.comp_boundary` (move and remove) and `takes.set_active {at}` (S.2) with the shared contract (A.2), the atomic plan (A.3), MIDI partition (A.5), clipping, minimum and absorption (A.6, D.2), boundary move and removal (D.3, D.4), pre-count positions (D.6), preservation (A.8); `CompCrossfade`, its load repair and `setup.session` fields (C.2). Every junction is hard in 2.1; an existing overlap the plan must alter refuses (C.3's edited-overlap rule). | Nothing in the app. Over the protocol: comping with hard junctions, one undo step per command; the protocol page says crossfades arrive with 2.2. | `a_swipe_plays_the_take_exactly_over_the_range_and_conserves_material`, `swiping_the_old_take_back_rejoins_one_clip_with_whole_notes_and_fades`, `a_boundary_moved_and_moved_back_restores_the_take_material`, `a_swipe_where_the_take_already_plays_leaves_no_undo_step`, `one_comp_command_is_one_undo_step`, `a_short_remainder_is_absorbed_and_a_short_segment_is_dropped`, `a_swipe_is_clipped_to_a_shorter_take`, `a_frozen_track_refuses_every_comp_command_before_any_change`, `comp_works_before_bar_one`, `a_midi_note_across_a_boundary_sounds_in_the_left_piece_and_returns_whole`, `delete_take_refuses_a_partly_comped_take`, `the_comp_crossfade_setting_round_trips_and_the_default_writes_nothing`, `setup_session_refuses_an_out_of_range_comp_crossfade`, `more_than_one_track_is_refused_until_group_comping`, `manual_asymmetric_crossfade_is_preserved_or_refused_without_change`, `comp_cut_through_existing_fade_preserves_render_or_refuses`, `comp_preserves_loop_phase_and_stretched_source_mapping`, `comp_does_not_expose_duplicate_playlist_copies_as_takes`, `unchanged_unnumbered_comp_does_not_materialize_or_allocate`, `batch_activation_does_not_invalidate_pending_piece_ids`, `one_sample_boundary_move_is_not_dropped_as_a_short_swipe`, `remove_boundary_stops_at_the_first_source_gap`, `comp_conserves_source_intervals_notes_and_controllers_not_only_lengths`, `comp_undo_redo_restores_exact_snapshots`, `midi_boundary_orders_note_off_and_pedal_release_before_right_events`, `midi_boundary_preserves_pitch_bend_and_program_stream_semantics`, `looped_midi_and_negative_pickups_keep_their_existing_mapping`, **`set_active_at_chooses_the_comp_section_under_the_position`**, **`set_active_at_with_no_boundary_chooses_the_whole_clip`**, **`set_active_at_outside_the_clip_is_refused`** |
| 2.2 | Engine crossfades: recognition, lift and lay (C.3 to C.5), creation reversibility and omission (C.3), fade bounds (C.4, D.2), `takes.comp_crossfade` (C.6), `edges` in every reply (S.3.4), a moved boundary keeps its kind (S.3.5), `takes.set_active` lifting and laying back (A.4's first paragraph), Flatten over crossfades (A.7). | Nothing in the app. Over the protocol: swipes make crossfades at new junctions. | `removing_a_boundary_leaves_no_fade_inside_a_take`, `laying_and_lifting_a_comp_crossfade_is_the_identity`, `no_comp_crossfade_next_to_a_looped_or_stretched_clip`, `a_comp_crossfade_is_shortened_symmetrically_to_the_handles`, `comp_crossfade_render_passes_the_discontinuity_probe_and_a_hard_cut_fails`, **`choosing_a_take_after_a_comp_leaves_no_fade_inside_a_take`** (the choosing half of `choosing_a_take_and_recording_after_a_comp_leave_no_fade_inside_a_take`), `flatten_keeps_what_the_comp_sounded_like`, `unequal_inner_fade_shapes_are_not_normalized_by_comping`, `crossfade_round_trip_preserves_complete_clips_after_save_reload`, `crossfade_handles_preserve_gain_points_sync_points_and_outer_fades`, `boundary_fade_resize_cannot_overlap_neighboring_fades`, `flatten_render_matches_before_and_after_with_short_handles`, `new_crossfade_lay_then_persisted_lift_restores_logical_clips`, `unrepresentable_automatic_fade_is_omitted_without_resetting_processing`, **`comp_crossfade_render_matches_the_fade_law_reference`**, **`a_moved_boundary_keeps_its_crossfade_or_its_hard_cut`**, **`comp_replies_report_every_new_and_shortened_edge`**; `a_frozen_track_refuses_…` and `more_than_one_track_…` extended to `takes.comp_crossfade` |
| 2.3 | The swipe: lane `click_and_drag` surface, ghost and readout (F.1, F.2, S.7), the section click and its hover outline (S.2), Use Take {n} for Selection (F.5), the take cache's boundaries (F.6), the lane forms (S.1), the lane menu's Comp Crossfade submenu and the Session Settings row (S.8), every status string with the crossfade suffix (S.3.3), help for the comp crossfade setting (F.7). | Swipe comping on audio and MIDI lanes with crossfades at new edges, named in the status line every time; a click swaps one section; Off one menu row away. The crossfade is visible as today's 2-point sliver; boundaries have no handle yet, so nothing invites a drag that does not exist. | `a_lane_drag_runs_one_comp_with_the_snapped_range`, `shift_drag_comps_without_snapping`, `the_ghost_changes_nothing_until_release`, `stale_or_cancelled_swipe_commits_nothing`, `use_take_for_selection_comps_the_time_selection_and_is_disabled_without_one`, `the_take_cache_recomputes_no_boundaries_without_an_edit`, **`a_lane_click_switches_only_the_comp_section_under_the_pointer`** (replaces `a_lane_click_still_chooses_the_whole_clip`), **`a_lane_click_with_no_comp_chooses_the_whole_clip`**, **`the_section_hover_outlines_what_a_click_switches`**, **`a_swipe_over_a_gap_ghosts_only_covered_segments`**, **`the_swipe_readout_prints_transport_positions`**, **`comp_status_names_the_crossfade_after_every_swipe`**, **`the_comp_crossfade_menu_and_session_row_set_the_setting`**, **`comp_crossfade_controls_are_absent_on_midi_lanes`**, **`take_lanes_draw_content_from_36_points_and_names_below`**, **`swipe_layout_holds_at_three_scales`** |
| 2.4 | Boundaries: handles with the crossfaded and hard marks, hit area and priority, tooltip, drag with line and readout, the boundary menu (audio, hard, custom length, MIDI), the chip once per stack (S.4 to S.6, S.8.4), help for the boundary handle (F.7). | Boundaries can be seen, told apart, dragged, adjusted and removed; the chip no longer sits under a tab. | `the_boundary_handle_drags_and_its_menu_removes`, **`crossfaded_and_hard_boundaries_draw_different_tabs_at_every_zoom`**, **`the_boundary_menu_checks_the_actual_length_and_shows_a_custom_one`**, **`a_midi_boundary_menu_has_only_remove_boundary`**, **`the_boundary_drag_readout_shows_the_clamped_position`**, **`a_boundary_drag_is_one_undo_step`**, **`the_boundary_handle_wins_over_clip_move_trim_and_fade_handles`**, **`the_take_chip_never_touches_a_boundary_tab`** |
| 2.5 | Recording over a comp (after the placement fixes above): A.4's second paragraph: crossfade preflight and lifting before a pass duplicates or replaces playlist material, comp-preflight refusals as recoverable placement refusals, MIDI placed, empty and refused outcomes. | Recording over a comp keeps its crossfades whole or refuses the pass with "Recording kept but not placed: {reason}", the pass kept for retry. | `recording_over_comp_lifts_before_duplicate_and_placement`, `refused_midi_placement_keeps_a_discoverable_unplaced_journal`, **`recording_after_a_comp_leaves_no_fade_inside_a_take`** (the recording half), **`crash_recovery_over_a_comp_keeps_earlier_takes_and_lifts_crossfades`**, **`a_comp_preflight_refusal_keeps_the_pass_durably_for_retry`** |

**Between 2.3 and 2.5 (known limit).** Development builds may carry swipe comping before 2.5. Until 2.5
lands, recording over a comp treats its crossfades as the existing placement treats any hand-made crossfade
(hypothesis from reading, not measured: the covered overlap is cut by the new take's placement). The user
guide says so while it holds, and slice 2 is not part of a tagged release until 2.5 has landed.

**Supersedes** the slice 2 row of the Implementation table as the order of work: its work and its test list
are the union of the five installments above, with `choosing_a_take_and_recording_after_a_comp_leave_no_fade_inside_a_take`
split in two and `a_lane_click_still_chooses_the_whole_clip` replaced.

### Strings (every one, for the tests)

Positions `{pos}`, `{a}`, `{b}` are the transport counter's trimmed form (S.7) in status lines and readouts;
lane labels keep bar and beat (`takes/labels.rs`). `{len}` is S.3.3's format. Unchanged strings of decision 6
and #317 (lane labels, `{name} · take {n}`, `{n} takes`, "Show the take lanes", "Hide the take lanes",
"Take {n} plays here", "Play take {n} here", Flatten Takes, Delete Take {n} and its disabled hover) stay.

| Where | String |
|---|---|
| Swipe, Use Take for Selection, click | F.1's "Take {n} plays from {a} to {b} on {target}", "Take {n} now plays in {count} changed ranges on {target}: {a1} to {b1}; …", "; and {remaining} more", "No comp change"; then S.3.3's suffix; then E.2's "; skipped {names}: no takes there" |
| Crossfade suffix | `; {len} crossfade at each edge`, `; {len} crossfade at the edge`, `; no crossfade: Comp Crossfade is Off`, `; {len} crossfade at {pos}`, `; {len} crossfade at {pos}: {reason}`, `; no automatic crossfade at {pos}: {reason}`, `; and {k} more` |
| Reasons | "the take has no more audio past its edge", "a neighboring section is short", "a neighboring fade is in the way", "the session starts there", "existing clip processing is preserved", "this clip mapping takes no automatic crossfade" |
| Readouts | `Take {n} · {a} – {b}`, `Boundary {from} → {to}` |
| Boundary tooltip | "Comp boundary: take {a} \| take {b}. Drag to move; right-click for options"; `Crossfade {len}, {shape}`; `No crossfade (hard cut)` |
| Boundary menu | Crossfade 5 ms, Crossfade 10 ms, Crossfade 20 ms, `Crossfade {len}` (custom), Remove Crossfade (disabled hover "This boundary has no crossfade"), Remove Boundary |
| Boundary statuses | F.4's "Comp boundary moved to {pos} on {target}", "Comp boundary moved to {pos} on {target}; take {n} ends there", "Comp boundary removed on {target}", "No comp boundary change", "Comp crossfade {len} on {target}", "Comp crossfade removed on {target}" |
| Lane menu | Use Take {n} for Selection (disabled hover "Make a time selection first"); Comp Crossfade (hover "Applies to boundaries made after the change. Existing crossfades stay as they are.") with Off, 5 ms, 10 ms, 20 ms, `{x} ms` |
| Session Settings | section "Takes", row "Comp crossfade", the hint "A swipe blends the two takes over this length at each edge it makes. Off makes hard cuts. Saved with the session." |
| Setting statuses | `Comp crossfade for new boundaries: {len}, {shape}`, `Comp crossfade for new boundaries: Off` |
| Refusals | A.2, C.3, C.6, D.3 as written; S.2's "at must lie inside the clip" |
| Undo History labels | Comp Take (swipe, Use Take for Selection), Choose Take (click, label click), Move Comp Boundary, Remove Comp Boundary, Comp Crossfade (boundary menu lengths and Remove Crossfade), Session (the setting) |

### Gestures not covered above

- **A swipe over a gap no take covers**: the ghost draws only the planned segments (A.6, F.8), the readout
  shows the requested range, the status counts changed ranges. A swipe whose range holds no material of take n
  is sent and refused with A.2's "{track} has no take {n} in that range"; one that minimum filtering empties
  says "No comp change".
- **A second swipe over an existing comp** is one `takes.comp` (A.3): boundaries inside the range disappear
  with their crossfades; a new edge that lands on an existing junction keeps that junction's crossfade, laid
  back with its own length (C.5); every other new edge gets the session's (C.4); the suffix names them.
- **Escape, capture loss and document change** cancel a swipe or a boundary drag without a command (F.8).

### Gates for every installment

Device-free tests only (sessions built in tests, offline renders, layout records). Every user-facing string of
the installment is asserted verbatim. UI layout tests run at 1.0, 1.5 and 2.0 pixels per point and assert that
no text is truncated, the readout stays inside the timeline, and the chip and tabs do not meet. Every gesture
asserts exactly one undo step, or none for a no-op. Crossfade audio is checked in process against a reference
computed from `fade_law` for Equal Power and Linear at 48 kHz and 44.1 kHz, and a hard cut against the
unfaded take pieces, within 1e-6 (no pinned hash). Installments 2.1 and 2.2 run the full workspace test.

What the new tests assert, where the name does not say it:

- `a_lane_click_switches_only_the_comp_section_under_the_pointer`: four full takes, a comp of takes 4, 2, 4,
  3; a click on take 3's dimmed clip inside take 2's section switches exactly that section, the boundaries at
  its ends stay with their crossfade lengths, and the other sections are unchanged.
- `comp_crossfade_render_matches_the_fade_law_reference`: the offline render over each crossfade window equals
  `out × F_out(t) + in × F_in(t)` from `fade_law` sample by sample within 1e-6; Off renders the left piece up to
  J and the right piece from J exactly.
- `crossfaded_and_hard_boundaries_draw_different_tabs_at_every_zoom`: at the minimum, default and maximum
  zoom and all three scales, the layout records a filled tab with its X for each crossfaded boundary and a
  hollow tab for each hard one, at the same size.
- `the_take_chip_never_touches_a_boundary_tab`: comps with last pieces from 4 to 200 points wide; no chip
  rectangle widened by 2 points meets a tab.

### Maintainer's hands-on checklist

1. At the default track height, the lane waveforms are large enough to judge a take; at Small the names-only
   lanes read cleanly.
2. A swipe feels immediate; the readout is readable at 150 percent and does not hide what you are swiping.
3. On real vocal or guitar takes, a swipe edge with the 10 ms Equal Power default against the same edge with
   Off: which you would rather hear by default.
4. At normal zoom you can tell a crossfaded boundary from a hard one without hovering.
5. A click on a dimmed piece swaps only the section you pointed at, and the hover outline told you so first.
6. The "n takes" chip is where you look for it and never under a boundary tab.

### New design-language entries (added in the installment that draws them)

- **Comp ghost** (2.3): lane fill `signal` at 25 percent over the planned segments, the main row outlined
  1 point `signal`; the same outline alone is the section-hover outline.
- **Drag readout** (2.3): S.7's inset field.
- **Take lane forms** (2.3): waveform form from 36 points, name form below.
- **Comp boundary** (2.4): S.4's line, filled-with-X tab (crossfaded) and hollow tab (hard), hit area,
  alphas; the 2-point `signal` drag line.
- **Take chip** (2.4): one per stack at the last playing piece's right end, hidden where it would meet a tab.

### Delegated decisions (the maintainer may overturn any)

- S.1: lanes keep ADR 0044's proportional height (42.1 points at Medium), names only under 36 points.
  Alternative: `clamp(H / 2, 22, 220)`, which gives the mockup's 44 at Medium.
- S.2: a lane click switches the comp section under the pointer; with no comp, the whole clip.
- S.3: the 10 ms Equal Power default stays, Off at three levels, named in the status line after every swipe.
  Alternative: Off by default.
- S.4: crossfaded and hard boundaries differ by a filled tab with an X against a hollow tab.
- S.5: MIDI boundary menus leave the crossfade rows out; A.5's note rule unchanged.
- S.6: one chip per stack at its right end.
- S.7: position readouts during swipes and boundary drags.
- S.8: the Session Settings length is the lane menu's preset list plus a shown custom value; no typed field.
- S.9: five installments; recording integration after the placement fixes; no release before 2.5.

### Choices for the judging round (sources silent)

1. The 36-point threshold for the waveform form (S.1.2).
2. `takes.set_active {at}` as the click's command, computed in the engine, and the click status in F.1's form (S.2).
3. Modifiers do nothing on a click (S.2.3).
4. The crossfade suffix forms, the reason phrases and the `{len}` format (S.3.3); `edges` in three replies (S.3.4).
5. A moved boundary keeps its kind, superseding D.3's last clause and narrowing C.1 (S.3.5).
6. Mark geometry, `bg.window` for the X, the hit area and its priority over trims and fade handles (S.4).
7. The cursor shapes (S.4).
8. Comp Crossfade left out of MIDI lane menus (S.5.1).
9. Hiding a chip that would meet a tab (S.6).
10. The readout's position and flip, and the clamped position in the boundary readout and drag line (S.7).
11. No typed custom length; shape selector enabled while Off; the setting statuses (S.8).
12. Remove Crossfade disabled on a hard boundary with its hover (S.8.4); custom rows that send nothing.
13. No tagged release of slice 2 before 2.5, and the known limit in between (S.9).

### Open points

1. **Lane height.** The maintainer saw 44-point lanes under a 60-point main row; the default gives 42.1 under
   88. Whether that reads the same in the app is checklist item 1; the H / 2 alternative is one formula.
2. **One-sided trims at a boundary.** With the handle winning its hit area, trimming one comp piece's edge at a
   boundary (leaving a gap or an overlap) is not reachable from the main row. This record assumes nobody wants
   that in a comp; a judging round may disagree.
3. **Recording before 2.5.** What the existing placement does to a comp crossfade it records over is inferred
   from reading the code, not measured; 2.5's first test should pin it before the fix.
4. **The placement fixes have no issue numbers in this record.** They need to be filed or linked before
   installment 2.5 is dispatched, and 2.5's note should name their landed commits.
