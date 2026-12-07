<!-- transit-index
title: Takes and comping: a take stack is clips across a track's playlists that overlap and hold two takes (copies of active clips excluded); `Clip::take` numbers takes; the active take is the one on the active playlist (all the mix renders), and choosing a take moves its clip there and what it replaces to its playlist (`takes.set_active`, one undo step); recording keeps the track's own playlist playing with the newest pass on top and opens the lanes after cycle recording; `takes.flatten`, `takes.delete`, `takes.list`; lanes per take, newest on top (Logic Take Folder, Live 11 Take Lanes); amendment 2026-12-06 (accepted by delegation): swipe comping as the take choice over a range (`takes.comp`), one take number per recording pass, comp crossfades as a recorded exception to "no unasked processing", the edit group comps together, lane audition
-->
# ADR 0039: Takes and comping: take stacks, the active take, take lanes and Flatten

- **Status:** proposed 2026-10-31 (#25 slice 1); amendment 2026-12-06 accepted by delegation after three judging rounds: swipe comping (#25 slice 2); the maintainer may overturn the seven listed product defaults; see the amendment at the end
- **Date:** 2026-10-31
- **Implementation:** #317 landed derived played-span labels in take-lane headers and take numbers in arrangement clip labels. The amendment of 2026-12-06 has four slices, none started.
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
