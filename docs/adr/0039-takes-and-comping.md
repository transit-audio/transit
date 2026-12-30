<!-- transit-index
title: Takes and comping: a take stack is clips across a track's playlists that overlap and hold two takes (copies of active clips excluded); `Clip::take` numbers takes; the active take is the one on the active playlist (all the mix renders), and choosing a take moves its clip there and what it replaces to its playlist (`takes.set_active`, one undo step); recording keeps the track's own playlist playing with the newest pass on top and opens the lanes after cycle recording; `takes.flatten`, `takes.delete`, `takes.list`; lanes per take, newest on top (Logic Take Folder, Live 11 Take Lanes); amendment 2026-12-06 (accepted by delegation): swipe comping as the take choice over a range (`takes.comp`), one take number per recording pass, comp crossfades as a recorded exception to "no unasked processing", the edit group comps together, lane audition; amendment 2026-12-07 (accepted by delegation): the swipe comping surface, take lanes at least 44 points, a lane click switches the comp section under the pointer through one logical-partition planner, crossfaded and hard boundary marks, one edge-result format named in the status line, slice 2 in five installments, recording over a comp crossfade refused and kept until the recording integration; amendment 2026-12-08 (accepted by delegation): durable ownership of a refused recording pass, a pass description written beside the take files and found through one registry of unstored passes, one owner until it is stored or discarded, one transit per settings folder under an instance lock, cleanup that looks in what it removes and is serialized with publication, retention as its own job off the UI thread with retries on events and a quit question, a storage check apart from placement readiness, a found pass stored only from its origin session or a document that lists it, no settings folder in use keeps the pass owned, captured MIDI rebuilt on the writer thread when its journal fails and known incomplete when the rebuild was never committed, the pass identity in a new `pass_id` plan field and members matched by original index, one listing per pass, a refused retry of a kept pass changes nothing, trusted and complete journals told apart, the kept manifest's ordered track inventory
-->
# ADR 0039: Takes and comping: take stacks, the active take, take lanes and Flatten

- **Status:** proposed 2026-10-31 (#25 slice 1); amendment 2026-12-06 accepted by delegation after three judging rounds: swipe comping (#25 slice 2); the maintainer may overturn the seven listed product defaults; amendment 2026-12-07 accepted by delegation after four judging rounds: swipe comping surface and slice 2 installments; the maintainer may overturn the listed delegated decisions; amendment 2026-12-08 accepted by delegation after seven judging rounds: durable ownership of a refused recording pass; amendment 2026-12-28 accepted by the maintainer on 2026-12-30 after two judging rounds: an interrupted recording over a followed clock (#940); see the amendments at the end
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

**Status:** Accepted by delegation 2026-12-08 after seven judging rounds; the maintainer may overturn the listed delegated decisions. It settles prerequisite 4
of installment 2.1 (S.9: "durable ownership of a refused pass") and the follow-up lines of the tracking issue
(#25) that a read-only review of the recording and recovery code tied to it: a retention that fails or has no
autosave folder, retention file work on the UI thread, recovery offers told apart only by session name and time,
the original and the owned journal listed twice, a converted take read again on every recovery, unusable MIDI
journals, and the kept folder's track order. Two changes are treated as landed before it and are not redone
here: (1) crash recovery never deletes a MIDI journal it cannot use and keeps such a pass whole and unplaced with
the reason, the journal writer writes its header and hands it to the operating system at the latch (flushed,
not synced), and a refused pass that
could not be stored says so and where its files are; (2) crash recovery keeps the earlier takes it records over,
a frozen track refuses placement whole, and a refusal rolls back its notices, counters and internal journal
entries. This amendment adds no storage reclamation, no salvage editor and no migration (alpha). It builds on
the Kept Recordings design that A.4's retry follows (Transport > Kept Recordings on #25: installments 1 to 3
landed, installment 4 brings its text into this record); where a rule below changes that design it says
**Supersedes**. Decisions O.1 to O.9 are made on the maintainer's behalf by delegation and listed at the end;
choices this record made where every source was silent are marked **(choice)** and listed for the judging round.
Facts about the code were read at `main` e16a0225 (the two changes above as their result notes describe them);
paths are under `crates/` unless they start with `apps/`.

### Context: what the code does today

- **Live Stop retains on the UI thread.** After a refusal, `retain_refused` (`ui-studio/src/host/autosave.rs:73`)
  calls `autosave::retain` (`engine/src/autosave.rs:643`) in the frame: a new folder, the journal copied and
  synced (`own_journal`, `:675`), the snapshot with copies of its in-memory audio (`Autosave::write`, `:226`),
  then the plan. A failure removes the folder and is reported once; nothing keeps the pass or tries again.
  Without an autosave folder nothing is stored.
- **Where a pass's files are.** Every take file of a pass and its MIDI journal are written into one folder, the
  pass's **recording folder**: the `Audio Files` folder beside the session file when the session is saved, else
  `{autosave root}/{session name}/Audio Files`, else, with no autosave root, `Audio Files` in the system's
  temporary folder (`engine/src/io/recording.rs:24-27`, `ui-studio/src/host/recording.rs:283-287` and `:326`).
  The recorder and the journal writer create it. The unsaved recording folder under the autosave root holds no
  lock file, so `leftovers` never removes it (`autosave.rs:356`).
- **The settings folder.** The app's settings folder (`config::config_dir`, `apps/transit/src/config.rs:41`)
  holds `ui.json`, the autosave root `Autosave` and `logs`. A run without preferences (`TRANSIT_NO_PREFS`, test
  runs) reads and writes none of its preferences, autosaves or logs there (`apps/transit/src/main.rs:218-222`),
  though a `--control` run without preferences still writes the default `control-token` path today, since that
  path's resolution does not consult `TRANSIT_NO_PREFS` (not changed here); an empty `TRANSIT_CONFIG_DIR` means no
  settings folder at all.
- **The temporary autosave root is deleted.** A run without preferences uses a fresh folder in the system's
  temporary folder as its autosave root, and its owner's destructor removes it recursively at shutdown
  (`apps/transit/src/config.rs:352-376`, `apps/transit/src/main.rs:538-545`), with any unsaved recording folder
  inside it. No later run looks there.
- **Saves copy media.** A save that names a take file in another folder copies it into the session's folder
  and retargets the source (`engine/src/io/save_media.rs`, #573); Save Session Copy In writes a copy without
  retargeting the open session (`engine/src/io/session.rs:85`). Neither touches any other file of the pass.
- **A session has no identity.** `Session` (`model/src/session.rs:362`) has a name, a folder and a rate, but no
  field that tells one document from another.
- **The live path has no pass identity.** Stop places with `place_pass` (`ui-studio/src/host/recording.rs:545`),
  which tags nothing. `kept_pass::retain_kept` (`engine/src/kept_pass.rs:165`), which publishes the marker first
  and the manifest last, is not called by the host: the Kept design activates it in its installment 4.
- **`Recording.pass` is the loop length.** The plan's `pass: Option<Samples>` (`engine/src/io/recording.rs:79`)
  is the loop length takes split into; it cannot carry an identity.
- **The kept manifest and its checks.** `kept.json` records a byte length for the journal copy only, and each
  member's track, file name and outcome (`kept_pass.rs:60-120`). `check::validate`
  (`engine/src/kept_pass_check.rs:171`) needs a document: it refuses a rate other than the document's, a cut-off
  journal and audio the document cannot place.
- **The writer is not a queue.** The autosave writer (`autosave.rs:42-183`) keeps one pending snapshot and lets a
  newer `Write` replace it; `Close(false)` drops the pending write and deletes the session's folder; `Flush`
  writes what is pending and returns the latest result; `landed(ticket)` is true for any newer landed write.
- **Durability of the writes.** `write_synced` syncs a file; `write_atomically` syncs a temporary file and renames
  it over the target without syncing the folder (`autosave.rs:697-709`). The journal writer hands its lines to
  the operating system every 250 ms (`midi_journal.rs:25`, `:211`), and its header at the latch (the change
  landed before this), and never syncs them.
- **More than one transit.** Nothing stops a second transit process from running against the same settings
  folder: the app has no single-instance guard (`apps/transit/src/`). The one cross-process lock the code has is
  the autosave folder's: a file named `lock` in the folder, opened and locked with the standard library's
  exclusive advisory file lock (`File::try_lock`, which never waits and reports `TryLockError::WouldBlock` when
  another handle holds the lock and `TryLockError::Error` for any other failure), held while the session is
  open, released with `unlock` and by the operating system when the process ends, crash included; `leftovers`
  skips a folder whose lock another process holds (`autosave.rs:190-221`, `:318-323`, `:352-355`). A kept folder
  holds no lock: `retain_kept` creates it exclusively and publishes `kept-pass` first and `kept.json` last
  (`kept_pass.rs:165`).
- **Startup.** `main` (`apps/transit/src/main.rs:426`) first answers a plug-in scan child and the command-line
  modes that exit at once (help, version, `--report`, a usage error), before any window, device or log file;
  then it installs the logger, runs the one-time legacy settings-folder migration (`config.rs`), attaches the
  log file in the settings folder, reads the preferences, makes the autosave root and opens the window. A
  message box without a window already exists (`say`, `main.rs:413`, `rfd::MessageDialog`).
- **Which thread deletes.** The launch's `leftovers` runs in the app creator and the user's Discard of a launch
  offer and the journal writer's discard run on the UI thread (`main.rs:593`, `host/autosave.rs:201`,
  `host/recording.rs:487`, `:581`); `Autosave::discard` on `Close(false)` and the replacement of old audio copies
  run on the autosave writer thread (`autosave.rs:153`, `:288`); the temporary root's destructor runs on the
  main thread after the app has shut down.
- **Templates and Save As.** Save As Template writes a clone of the session without clips or kept-pass listings
  (`template_session`, `engine/src/io/session.rs:46`); Save As writes the session and then retargets the open
  document (`engine/src/cmd/file.rs`, `io/session.rs`).
- **Captured MIDI outlives a journal failure.** A journal error is reported once and the pass keeps recording
  (`ui-studio/src/host/recording.rs:311-318`); the writer then writes nothing more, but every captured event is
  still in the MIDI take Stop collects (`:482`, `:535`).
- **The journal reader conflates three cases.** `midi_journal::read` sets `truncated` for a read error, a
  malformed record anywhere and a record cut off at the end alike (`midi_journal.rs:240-265`).
- **Offers are told apart by name.** `leftovers` (`autosave.rs:345`) lists a retained folder as it lists a crash
  autosave, and the launch window shows the session name only.
- **A take is recognized by its path.** `kept_source` (`engine/src/io/recording.rs:681`) and `unfinished_takes`
  (`autosave.rs:485`) find a take file the session already holds by comparing canonical source paths; an
  autosave or a save moves an unsaved (converted) source to a copy, so the next recovery reads the take again as
  a second source.
- **The journal is listed twice.** `own_journal` makes the retained plan name the folder's copy while the
  document's entry still names the original; `unlist_journal` (`io/recording.rs:487`) removes only the entry
  with the exact path placement used.
- **Deletion paths.** `Autosave::discard` (`autosave.rs:301`, run by `Close(false)` and by a failed retention),
  the replacement of an autosave folder's old audio copies (`:287-289`), `leftovers`' removal of empty and
  outdated folders (`:373`), `journal_pass`'s removal of a placed journal (`:618`), `autosave::discard` (`:685`,
  the user's Discard and the release after a recovery), the journal writer's `discard` and the placed-journal
  handoff (`ui-studio/src/host/recording.rs:487`, `:579-581`, `host/autosave.rs`), and the temporary root's
  destructor. `discard` deletes the journal a folder's plan names whenever transit wrote it.
- **The kept-pass transaction changes nothing on refusal.** `kept_pass::place::place`
  (`engine/src/kept_pass_place.rs:83`) rolls a refused retry back whole: document, history, notices, counters,
  command journal; it lists nothing and adds no step.
- **Track order is lost.** The manifest keeps audio members in plan order and MIDI tracks by id; Place on New
  Tracks makes the audio tracks first (`kept_pass_place.rs:213`), and a track that recorded both audio and MIDI
  refuses only Place on New Tracks (`:237`).

### O.1 One owner: the description, the registry and the record (by delegation)

1. **One owner.** From the moment a pass is refused until it is stored as a kept folder (O.2.5), or the user
   discards it (O.1.9), exactly one owner holds it: its **pass description** on disk, found through the
   **registry** (O.1.3), with an **owner record** in the running app as its cache. Once the pass is stored, the
   kept folder owns it under the Kept design's rules, the registry entry and the description are removed and the
   record ends. A refused pass is never owned twice and never by nobody, within the one transit that uses a
   settings folder (O.1.10). A discarded pass has no owner; a description kept as discarded (O.1.9) owns
   nothing and is only the record of its MIDI standing.
2. **The pass description.** At the initial refusal of a pass (live Stop, crash recovery, the keep-whole path for
   an unusable journal; not a refused retry of a kept pass, O.4.2), right after S.9's part 2 has published the
   pass in the document, the UI thread writes the description with `write_atomically`, under the owner guard
   (O.1.8, O.2.1).
   - **Where.** In the pass's recording folder (Context), as `pass-{identity}.json` (the identity's 32
     hexadecimal digits) **(choice)**; for a pass refused by crash recovery, in the folder its plan's take files
     are in, or, with no take file, in the folder of its journal when that journal is trusted (O.5.1), else in its
     crash folder. The description stays where it was written: no save, Save As, first save, rename or relocation
     of the session moves, copies or removes it, and none of them breaks finding it, because the registry holds its
     path.
   - **Three kinds of field.** (a) **Identity:** the pass identity, also in the file name. (b) **Material:** the
     paths of the pass's take files (the plan's `takes`, at their original paths in their original order, so
     member i is `takes[i]`), its journal as its standing names it (O.5.1), after a reconstruction the partial
     journal as well (O.2.3), and, for a crash recovery refusal, its crash folder (the Kept design's resume
     folder). Each material path must lie in the description's own folder, or, for a recovery refusal, be the
     crash folder or inside it, where the crash folder is a direct child of the autosave root whose
     `recovered-pass` names the identity (a recovery refusal writes it, synced, before its description when the
     folder holds none, as `kept_pass` does); containment is checked on canonical paths (of the file's folder for
     a file that does not exist). Only material paths are ever read or copied. (c) **Provenance:** the session file
     the pass was recorded in (none for an unsaved session), that session's identity (O.4.6) and name, and the path
     of a journal whose standing is unavailable. Provenance is information: it may name any place, and nothing
     reads a file through it.
   - **The record of the refusal.** The plan's other fields (O.4: `pass_id`, the start, end, punch, cycle,
     count-in and rate, `midi_placed` false); where held notes end (`midi_stop`); the refusal time (`kept_at`, the
     app's clock, injected in tests) and reason; what the refusal listed (for each member its outcome, source
     frames, channels and sample rate, or unresolved or absent, as `kept_pass::members` reads it, and the journal entry); the
     journal's standing (O.5.1); the session rate; the track inventory (O.6.1) with each member track's channel
     format.
   - **Discarded.** `discarded`, absent in every description except one O.1.9 rewrites at a Discard of a pass
     whose MIDI is known incomplete, where it is true. Such a **discarded description** keeps every other field
     as it was (the identity, the material paths with the journal paths, the pending standing) and is read only
     by O.5.7's first step and by cleanup's on-disk check (O.1.8).
   - **Damaged.** A description is used only when it is a regular file of at most 16 MiB whose name and content
     name the same identity, it parses, it is consistent (its listing has one outcome per take of its plan, and
     its journal standing is "no MIDI" exactly when its plan names no journal), and every material path passes
     containment. Any other description is damaged (O.1.4).
3. **The registry.** The app keeps one registry of unstored passes, `unstored-passes.json` in its settings folder
   (Context; tests inject the folder) **(choice)**: one entry per described pass, its full identity and the
   absolute path of its description. It is the only index of what the launch offers (O.1.6); no deletion
   relies on it (O.1.8).
   - **Changes in one process.** Only one transit uses a settings folder (O.1.10), so the registry has one
     writer. The app reads it once at launch and keeps the list in memory. A change (add an entry if its
     identity has none, remove the entry of one identity) is applied to a copy of that list, which is written
     whole with `write_atomically` under the owner guard (O.1.8); the copy becomes the list only when the write
     returned, so a failed write leaves both the list and the file as they were.
   - **When.** The UI thread adds the entry right after the description; an entry is removed only together with
     its description, the entry first (O.2.6, O.1.9), or right after its description was rewritten as discarded
     (O.1.9), so an entry outlives its description only when something outside transit removed the description,
     and names a discarded description only when a crash or a failed removal came between the rewrite and the
     entry's removal.
   - **Unreadable.** A registry that cannot be read (an error, more than 16 MiB, or it does not parse) is left as
     it is and never overwritten in that run (the log names it); every entry that run would write fails as O.1.7
     says, and that run's launch does no cleanup (O.1.6). The cost of a registry write grows with the number of
     unstored passes, since the registry is rewritten whole; it is measured (open point 2), not assumed small.
   - A run with no settings folder in use keeps no registry (O.3).
4. **The owner record** caches the description: its path, the identity, what the description says, whether the
   description has been written (a record made from a description found on disk has), an immutable retention
   request when the record was made at a refusal in this run (the snapshot, the document right after the
   refusal's "Record" step, as the shared immutable session the autosave takes), the captured MIDI events while
   O.2.3 needs them, and a state: `Storing`; `Failed {why}`; `NoFolder {why}` (O.3); `Damaged`, a description
   found damaged or in a collision (O.1.5); `Missing`, a registry entry whose description is not there, or a
   description that was written and is no longer at its path (removed outside transit), never a record that holds
   captured events not yet committed (O.2.8). A record made from a
   description found on disk holds no snapshot. Records live in one list on the app,
   in refusal order, apart from the open document: opening, creating, recovering or closing a session, an undo of
   the "Record" step (#705), another recording, a placement of the pass by any route, and any later edit leave
   them as they are.
5. **Hygiene and collisions.** Records are looked up by the full identity. A second refusal of a pass that already
   has a record (a crash folder recovered again, a description found again) reuses that record: its request is
   never replaced, a job is never queued for it while it is `Storing`, and no second description is written. Two
   different passes have two records. Two descriptions at different paths that name one identity are one pass
   when their bytes are equal (the registered one is used; the other is neither registered nor removed); when
   their bytes differ, both records are `Damaged`, the log names both paths, neither authorizes reading or
   deleting the other's material, and Discard of one removes only that description (the other is read again at
   once). A discarded description (O.1.9) takes no part in any of this: it is never a record (except the
   cleanup-only record O.1.9 keeps, in this run, when its entry's removal fails), never registered and never
   compared. A refusal of a pass whose record is cleanup-only reuses that record as above and changes nothing:
   no description is written and the record stays cleanup-only until its Discard cleanup ends it. A refusal of
   a pass that has no record but a discarded description (a crash folder
   recovered after the Discard) makes a new record and writes a new description as O.1.2 says, which replaces the
   discarded one when it is at the same path; the new description copies the discarded one's pending standing,
   so the pass's MIDI stays known incomplete (O.2.3).
6. **Finding descriptions.** The registry is the only list of unstored passes the launch offers; no other folder
   is searched for offers.
   - **At launch**, after the instance lock (O.1.10) and before the scan for leftover autosaves and any cleanup it
     does, the app reads the registry. If it cannot be read, that launch removes nothing at all (no `leftovers`
     removal, no other launch-time cleanup) and says once "transit could not read its list of kept recordings, so
     it removed no old recovery files this time. ({path}: {error})" (O.7). For each entry: a description that is
     not there gives a `Missing` record; a damaged one gives a `Damaged` record; a discarded one has its entry
     removed (finishing a Discard that a crash or a failed removal interrupted, O.1.9) and gives no record; for a
     valid one, when the kept
     folders under the autosave root hold exactly one complete folder for the identity and it passes the storage
     check (O.2.5), the pass is stored: its entry, then its description are removed and no record is made; when
     that folder fails the check, a record is made in state `Failed` with "its kept folder could not be read";
     otherwise a record is made in state `Failed` with "it was not stored before transit last stopped".
   - **When a session is opened or recovered**, the app lists the regular files named `pass-*.json` directly in
     that session's recording folder, and for a recovery also in the crash folder (one folder each, no
     recursion). A discarded description is skipped (never registered, never a record). Each other whose identity
     has no record is registered (in a run with a registry) and treated as at launch; one whose identity has a
     record at another path is compared as O.1.5 says. This finds a description
     whose registry entry was never written (O.10) or that a run without a registry wrote (O.3). Until then such
     a description is protected from cleanup by O.1.8's check, not by being found.
7. **When the description or its entry cannot be written.** The record is made all the same, in state
   `Failed {why}` with "its description could not be written: {error}" or "its registry entry could not be
   written: {error}", holding the snapshot and, when its journal had failed, the captured events. The MIDI stage
   is not held back by this: when the journal had failed it is submitted at once and writes the description
   itself after the journal (O.2.3). Every attempt (O.2.8) first writes the description (if not yet durable) and
   the entry again, and runs retention only once both are durable. A description this record has never written
   successfully is written by the next attempt; it is never taken as removed: only a description that was
   written, or found on disk, and is later not at its path makes the record `Missing` (O.1.4), and only a record
   that holds no captured events not yet committed (O.2.8). Until the
   description is written the pass exists only in memory and in its take files and journals, and a crash loses
   what never reached the disk.
8. **Nothing deletes what an owner may name.** Cleanup never relies on a description having been found. Every
   deletion path the Context lists, and the removals this amendment adds (O.2.4), checks the place it is about
   to remove, on disk, immediately before removing it:
   - **A folder removed recursively** is first searched, through its whole tree, for regular files named
     `pass-*.json`. If one is present, registered or not, readable or not, nothing of that folder is removed.
   - **A crash folder** (a folder whose `recovered-pass` names a pass P), removed itself or inside a folder being
     removed, is removed only when no `pass-{P}.json` exists in any folder O.1.2 could have written P's
     description to (the folder of the take files its plan names, the folder of its journal, the crash folder
     itself); when its `recovered-pass` or its plan cannot be read, it is not removed. The Kept design's
     conditional release passes this check once the pass is stored, because storing removes the description. A
     discarded description (O.1.9) protects what it names, like any description: every folder and file rule here
     counts it, except that it keeps a crash folder only when it names that crash folder or a file in it as
     material, so the launch-window Discard of a discarded pass's crash folder can still run (O.5.7 then finds the
     discarded description in its own folder). Two decided limitations follow, accepted in judging round 6: a
     pass discarded a second time after a recovery, whose recovery description named the crash folder as
     material, keeps that crash folder and its launch row for good ("its files belong to a kept recording"); and
     a discarded description that lies inside the crash folder keeps that whole folder by the recursive rule
     above. Both keep evidence and cost only storage, which this amendment does not reclaim.
   - **A single file removed** (a journal, an old audio copy) is not removed when a `pass-*.json` in its own
     folder names it as material or cannot be read, or when it lies inside a crash folder that the rule above
     keeps.
   - **This run's records** are checked as well, for a pass whose description was never written (O.1.7): no
     path removes a folder holding a file such a record names.
   - **An incomplete check holds.** A search or a metadata read that fails part way (an error, a folder that
     cannot be listed) stops the removal, as a found description does.
   - **The owner guard.** Deletions run on three threads and descriptions and registry changes on two (Context;
     O.2.1, O.2.3), so the app has one in-process lock, the **owner guard**, held by: each deletion path from the
     start of its check to the end of its removal; every write, rewrite and removal of a description; and every
     registry write (O.1.3). It is held for nothing else (no journal write, no retention copy), never while
     waiting for another thread, and never across a job's other steps. So of a check-and-removal and a first
     publication that name one place, one runs wholly before the other: a removal after the publication finds
     the description and removes nothing; a publication after a removal describes what is still on disk (a crash
     folder already removed is not named as material). No other process takes part (O.1.10). A Stop may wait for
     the whole of a recursive search and removal already running under the guard, slow file system included; no
     bound on that wait is claimed, and open point 2 measures the actual stall.
   When the check stops a removal, that path removes nothing of that folder or file and logs why; a removal the
   user asked for (Discard of a launch-window offer) that is stopped, or fails part way, keeps its row and says
   "It could not be discarded: {reason}." ("its files belong to a kept recording", or the error), never that it
   was discarded. Because the material of a description lies in its own folder or in its crash folder (O.1.2),
   these local checks cover every description, registered or not. In particular:
   - no code deletes a take file, and none may; the refusal path closes the journal of a refused MIDI side
     without deleting it, and the placed-journal handoff never receives a refused pass's journal;
   - `autosave::discard` and the release after a recovery delete a journal outside their own folder only when the
     check above allows it and no other folder under the autosave root names it in its plan (**Supersedes**
     `discard`'s rule "and the MIDI journal it names if it is one transit wrote");
   - the temporary root's destructor leaves the root on disk when the check stops it, and logs where;
   - removing an unplaced entry from a document never deletes a file.

   **What is never altered automatically** is the original recorded material: the take files, the original
   journal and, after a reconstruction, the partial journal; no code truncates, moves, rewrites or deletes them
   while a description names them. Explicitly permitted: the user's ordinary saves of any session, the session
   file the pass was recorded in included (a save copies media as today and leaves the material where it is);
   rewriting the description (O.2.3, and as discarded, O.1.9); and rewriting the reconstruction output, the
   complete journal under the name chosen at Stop, while the description still says "reconstruction pending" (a
   retry of the MIDI stage). The only removals of owner files are a description's and its entry once its pass is
   stored (O.2.6, O.1.6) and the user's Discard (O.1.9). No description is ever removed automatically otherwise,
   damaged or not. A discarded description is never removed: this amendment defines no action that removes the
   recorded material it is evidence for, so it stays (a small file, the size of the description it was), unless a new refusal of its
   pass replaces it (O.1.5).
9. **Discard.** Each unstored record's row in Kept Recordings has Discard. It is disabled while the record is
   `Storing`, and enabled again when the job finishes, stored or not. It is also disabled while the record holds
   captured MIDI events that are not yet committed to a complete journal (a failed MIDI stage, O.2.3), with the
   row text "Its MIDI is only in memory. Choose Store Again to write it to disk." **(choice)**: Store Again
   (O.2.9) retries the MIDI stage, and the quit question that says the MIDI would be lost (O.2.11) is the only
   way to give those events up. No pass stays undiscardable: once the stage commits, or the next run reads the
   pass as known incomplete (O.2.3), Discard is enabled. Disabled rather than asked, so that one question (the
   quit question) owns that loss. Otherwise Discard
   asks "Stop keeping this recording for crash recovery?" with the detail "Its take files and MIDI journal stay
   on disk in {folders}. transit will not offer it from this description again." (Stop Keeping; Cancel, the
   default, Escape). Stop Keeping does one of three things, and ends the record; take files and journals are
   untouched **(choice)**:
   - **Known-incomplete MIDI.** When the description's standing is "reconstruction pending" (with Discard
     enabled, no run holds the events, so the MIDI is known incomplete, O.2.3), the description is not removed:
     it is rewritten in place (same file, same name, `write_atomically`, under the owner guard) as a **discarded
     description**, `discarded` set and every other field kept (O.1.2), and only then is its registry entry, if
     it has one, removed. A discarded description is never offered, never listed, never a record and never
     retained, with one explicit exception, the cleanup-only record below, which is listed only to finish its
     Discard and is never retained either; it exists only so that O.5.7's first step still finds it, and every
     reader that meets it treats the pass's MIDI as known incomplete, whatever journal path it was given. Cleanup's on-disk check counts it
     (O.1.8); it is never removed (O.1.8).
   - **Any other standing** (complete, cut off, unavailable for another reason, no MIDI), and a `Damaged`
     description: the registry entry, if it has one, is removed, then the description.
   - **A `Missing` record** (no events held, O.2.8): its registry entry only, if it has one; the description
     check does not stop this Discard.

   A removal or rewrite that fails keeps the record and is said: when nothing has changed yet (the entry, or for
   known-incomplete MIDI the rewrite, failed first) the row says "It could not be discarded: {error}."; when the
   entry was removed and the description could not be, the row says "It could not be discarded: {error}. Its
   description stays at {path}."; when the description was rewritten as discarded and the entry could not be
   removed, the row says "It could not be discarded: {error}.". Discard stays enabled to try again, and the
   record is never ended on a failed removal. A failed rewrite is repeated unchanged by the next Discard.
   - **The cleanup-only record.** Once the discarded rewrite has committed, the surviving record is a
     **cleanup-only record**: it drops its retention request (the snapshot) at once, and the only thing it
     permits is a retry of the Discard cleanup, which removes its registry entry only (no rewrite, no
     description check, O.2.8) and, when that succeeds, ends the record. It is excluded from every retention
     attempt: from the automatic retries of O.2.8 (a successful save, an autosave write that lands after a
     failure), from Store Again (disabled, O.2.9), and from the quit question and its Try Again route (O.2.11);
     no job is ever submitted for it and its discarded description is never rewritten again or removed. It
     counts for no state text (O.2.7); its row shows the Discard failure and Discard. It never holds captured
     events (Discard is disabled while it would). A crash or quit ends it with the process, and the next launch
     removes the entry it leaves, making no record (O.1.6).

   The promise is that narrow: a crash folder that still holds the pass is still offered in the launch window,
   and recovering it once the record has ended refuses the pass again under the same identity, which writes a
   new description (O.1.2, O.1.5; after a known-incomplete Discard it keeps the pending standing); a kept folder
   that already names the pass means it was stored, and it is offered as the Kept design says. A `Damaged`
   description's standing cannot be read, so its Discard removes it: if it was a pending one, a later recovery of
   a surviving crash folder reads the pass's MIDI by O.5.7's later steps (a damaged description already makes
   the MIDI unavailable while it exists). This is a decided limitation, accepted in judging round 6: Discard
   gives up the unreadable description and never asserts that the surviving MIDI is complete.
10. **One transit per settings folder (a delegated product decision).** Only one transit process uses a settings
    folder at a time.
    - **The instance lock.** A run that uses a settings folder (preferences on and a settings folder named) takes
      the **instance lock** at startup: the file `transit.lock` in the settings folder **(choice)**, created when
      missing and never removed, locked with the autosave folder's primitive in its form that never waits
      (`File::try_lock`), and held by `main` until the process ends. It is taken after the legacy folder
      migration (which renames the folder the lock file lives in) and before the log file is attached, the
      preferences are read or anything else in the settings folder is touched (Context, Startup). A plug-in scan
      child and the command-line modes that exit at once take none (`--report` reads the settings folder and its
      logs and writes only its report output, as today); child processes do
      not inherit the file (the standard library's default). The operating system releases the lock when the
      process ends, crash included, so the next launch takes it; no process id, heartbeat or age is consulted.
    - **Held: a second launch.** When `try_lock` reports `WouldBlock`, the launch starts no window, audio or MIDI
      device or plug-in scan, reads no registry and touches no pass or other file in the settings folder. It
      says "transit is already running. Switch to its window to keep working." (with a session named on its
      command line, followed by " {file} was not opened.") and exits with status 1 **(choice)**, by the existing
      control-launch console convention (`graphics_fallback::Channel`, `say`): a launch with `--control` or one
      started from a console prints the text to standard error and exits without a message box, so a scripted
      launch returns its status at once; any other launch shows the text in a message box and exits when it is
      dismissed. That it touches nothing holds once the legacy folder migration is behind it: two first launches
      can both enter that migration before either takes the lock, a race that exists today and is outside this
      promise. Bringing the running window forward or handing it the file is a later nicety: it needs a channel
      between the two processes on each platform, which the app does not have.
    - **Not taken for another reason.** Any other result (the folder or the file cannot be created or opened, the
      file system refuses the lock, any `TryLockError::Error`) is never taken as another running transit. The run
      continues with its preferences and autosave as today, but for this amendment it is a run with no settings
      folder in use (O.3): no registry, no launch-time cleanup, its passes `NoFolder` with "the settings folder
      could not be locked", and it says once "transit could not lock its settings folder, so it keeps no list of
      kept recordings and removed no old recovery files this run. ({path}: {error})" (O.7). Several such runs
      may overlap; none performs launch-time cleanup (an explicit Discard of a launch-window offer and the
      deletion of a session's own autosave folder still run there, each with O.1.8's check), and they share
      nothing this amendment writes but recording folders (next bullet).
    - **Runs that use no settings folder** by contract (preferences off, an empty `TRANSIT_CONFIG_DIR`) take no
      lock and may run beside a normal run. A test that injects a settings folder takes the lock in that folder.
    - **What stays uncoordinated.** Runs with different settings folders that use one recording folder (two
      user accounts or two `TRANSIT_CONFIG_DIR` values opening one saved session, or a run without a settings
      folder beside a normal one). Each may find the same description (O.1.6) and store the pass into its own
      autosave root; one may remove the description while the other's record then becomes `Missing`; one may
      read as known incomplete a pending description whose events the other still holds. The material stays
      protected: no code deletes a take file or a journal a description names, and every deletion checks on disk
      first (O.1.8). Not guaranteed: one owner per pass, one stored copy, or that one run sees the other's
      committed reconstruction before it stores. A settings folder synced between machines, or a share that does
      not honor the lock, is outside the guarantee.

Reason: the retry state of a refused pass lived only in the frame that tried to store it once; a disk failure,
then another recording, a close or a crash, could leave the take files on disk with no plan, no offer and
nothing trying again. A record in memory alone loses the pass's timing, membership and retry plan at a crash;
the description beside the take files keeps them where the files are, and one registry in the settings folder
finds it wherever the session went afterwards, without scanning. Alternatives: keep the pass owned by the open
document (its tagged unplaced entries) and store it on save, not taken, because an undo of the "Record" step or
Don't Save removes those entries (#705); the description itself in the autosave root, not taken, because that
root is what fails or does not exist in the cases this record is for; searching every place a description could
be (round 2), not taken, because saves, renames and the temporary root put it where no search looked. Cleanup
looks in what it removes instead of trusting the registry, because a crash between a description and its entry,
or an unreadable registry, would otherwise let cleanup delete an owned pass. One transit per settings folder:
the two DAWs the project follows are single-instance applications, and a second instance would also contend for
the audio and MIDI devices; with one process, the registry, the descriptions and cleanup are ordered by one
in-process guard. The instance lock reuses the autosave folder's primitive, whose release by the operating
system already tells a live session from a crashed one. Alternative not taken: let several transit processes
share a settings folder, with registry transactions under a cross-process registry lock and a lock file per
pass (round 4's design). Three judging rounds each found new interleaving defects in it (a lost registry update,
a pass lock file unlinked while another process held it open, cleanup racing another process's publication, a
lock error read as another window), and a hung second window holding the registry lock could freeze the first
window's Stop.

### O.2 Retention is a job (by delegation)

1. **What the UI thread does at the refusal.** The publication (S.9's part 2), then, under the owner guard
   (O.1.8), the description and the registry change (O.1.3), and nothing else of the pass: no journal, no take
   file, no kept folder. The description and the registry are synced files (`write_atomically`), and the registry
   is rewritten whole, so its cost grows with the number of unstored passes; a slow drive delays the Stop by these
   writes, which is accepted and measured (open point 2). Then the record is made and its
   first job is submitted (O.2.2).
2. **The job.** A record hands its work to the autosave writer thread, the one that already writes snapshots off
   the UI thread, also while recording **(choice)**; a run that has no autosave writer yet (no autosave root)
   starts it for this. Retention is its own job kind, `Retain(request, attempt)`, and runs its steps in order,
   each only when it applies: (1) the MIDI stage (O.2.3), whenever the description's journal standing is
   "reconstruction pending" and the record holds the events, in every run, whatever the registry, the autosave
   root or the preferences; (2) the description and the registry entry written again when they are not yet
   durable (O.1.7); (3) retention (O.2.4), only for a record holding a snapshot, with a durable description and
   entry and a durable autosave root (not `NoFolder`, O.3). A record for which no step applies submits no job.
   The job is never coalesced with a snapshot write or with another retention, runs in submission order between
   snapshot writes, and is finished before the writer stops. Its result goes to a result list that names the
   identity and the attempt; it never stores into the snapshot ticket that `landed` reads, so a retention never makes an ordinary autosave count as landed (a placed journal is
   released only by its own snapshot landing). `Close` affects only the session's own autosave folder and pending
   snapshot, never a retention job or a retained folder.
3. **The MIDI stage: the job's first step.** When the description's journal standing is "reconstruction pending"
   (the live writer failed, O.5.1), the job writes the complete journal from the record's captured events (the
   header the writer wrote or would have written, every record and every overrun mark) with `write_synced`, into
   the pass's recording folder under the name chosen at Stop, then rewrites the description with
   `write_atomically` so that its standing names that journal as complete and the partial journal stays among its
   material paths (the **commit**). This runs whether or not the registry entry was written, whether or not an
   autosave root exists, and in runs without preferences. When the description itself was never written (O.1.7),
   or was written and is no longer at its path (O.2.8), the stage still writes the journal and then writes a fresh
   description from the record, already naming the journal as complete;
   if that write fails, the journal stays written and the next attempt writes the description again (the journal
   is rewritten only while the standing is pending, O.1.8). Only after the commit does any later step run. The
   record keeps the events until the commit has returned; if a write fails, the job ends with "its MIDI journal
   could not be written: {error}" (or the description's error) as the record's why (`Failed`, or `NoFolder` in a
   run without a settings folder), the record keeps the events, and the next attempt starts here again. Any other
   standing has no stage.
   - **Known incomplete.** A description whose standing is still "reconstruction pending" when read by a run
     whose records do not hold the events (the run that held them ended before the commit; no other transit
     uses the settings folder, O.1.10) proves that the live writer failed and that the complete journal was
     never committed. Its MIDI is **known incomplete**, whatever the partial journal looks like (a newline-terminated prefix that reads as
     complete, a header with no record, a cut-off line, nothing at all): it is never read as complete and never as
     "no MIDI was recorded". The pass is stored and offered as unavailable with the reason "its MIDI was not fully
     saved before transit stopped" (O.5.5); its readable prefix is left to the later, explicit salvage task (O4).
   - **The uncommitted output.** A file under the chosen name that the description has not committed may be
     part-written. Every reader of the pass's MIDI resolves it as O.5.7 says, so none uses it as complete. It is
     never deleted while the description names it (O.1.8).
4. **Retention.** `kept_pass::retain_kept` in the Kept design's publication order, unchanged: the folder created
   exclusively, the identity's collision check, `kept-pass` written and synced, the journal copied and synced
   (only when its standing allows, O.5.5), the snapshot with copies of its in-memory audio and the plan,
   `kept.json` written last with `write_atomically`. The plan (with `pass_id` set to the identity) and the journal
   come from the description as it stands after the MIDI stage; the sources and tracks come from the request's
   snapshot. A failure removes the new folder and touches nothing else. Two cases first:
   - **Already stored.** When the kept folders hold exactly one complete folder for the identity and it passes the
     storage check, the job writes nothing and reports it stored. A complete folder that fails the storage check
     ends the job `Failed` with "its kept folder could not be read" and is left as it is (decided: a complete
     kept folder is never deleted automatically; a "set this damaged copy aside and store again" action is later
     task O6, O.8).
   - **Interrupted.** When the only folders for the identity are interrupted retentions (a marker without its
     manifest), and every take file and the journal its standing names are present, the job removes them (they
     hold only copies of material the description names) and retains anew. Only a job does this; a pass has at
     most one job at a time (O.1.5) and only one transit uses the autosave root (O.1.10), so a kept folder still
     being published is never taken for interrupted. **Supersedes** the Kept design's "an interrupted retention
     is never cleaned up" for folders of a pass whose description a job is retaining; any other interrupted
     folder stays as that design says.
5. **The storage check.** A kept folder stores a pass when, with no document involved, it is whole and it
   preserves what the description says:
   - **Whole.** `kept-pass` names the identity; `kept.json` parses and names it; the folder's plan parses, its
     `pass_id` is the identity, and its takes are the manifest's members one for one (track and file name, as
     `validate` compares them); a journal the manifest names is a regular file in the folder with the manifest's
     `journal_len` bytes.
   - **Stored audio covers its extent.** For each member kept as a source, the folder's snapshot maps the
     member's entry to a source and that source to an audio file; that file is a regular file in the format
     transit writes take files and audio copies in, its header states the channel count and sample rate the
     description records for the member (or, for a source the snapshot records as converted, the session rate
     with the same channels), and the bytes present after the start of its audio data cover the description's
     source frames (after conversion, the frame count the snapshot records for the converted copy) at that
     format. The header's own data length is not trusted for this, since a take file cut by a crash states less
     than it holds (O.10). No hash and no full decode is involved.
   - **Membership.** The same count of members as the description's plan, and member i's track and take file
     name are those of the description's `takes[i]`.
   - **Each member's outcome.** A member the description lists as source material is kept as a source, never as
     absent or unresolved; a member the description lists as unresolved or absent may be kept as such, or as a
     source (a recovery improvement).
   - **MIDI standing.** The manifest's `midi_standing` (O.6.4) is the description's: "complete" needs a journal
     in the folder with the description's journal length and `journal_complete` true; "cut off" needs a journal
     with the description's journal length and `journal_complete` false; "no MIDI" needs no journal and no
     `midi_unavailable`; "unavailable" and "known incomplete" (O.2.3) need `midi_unavailable` with that
     standing's reason and no journal (unavailable) or at most the salvage copy (known incomplete, O.6.4).
     ("Reconstruction pending" with the events still held never reaches retention.)
   - **Timing and rate.** The folder's plan has the description's start, end, punch, cycle, count-in and
     `midi_stop`, and the session rate the description records.
   - **Allowed differences, and only these:** source ids (the snapshot numbers its sources as it does); a source
     whose audio was converted to the session rate, when the folder's snapshot records it as converted from the
     description's source frames and channels; a recovery improvement, where the folder holds more than the
     description promised (a member kept as a source that the description listed as unresolved or absent).
   - **A stated limitation.** A member the description lists as a source whose stored extent differs from the
     description's (for example a later repair that found more audio in the take file) fails the check, though
     nothing was lost. The pass then stays `Failed` with "its kept folder could not be read"; setting that folder
     aside and storing again is later task O6 (O.8).
   The description records the journal's byte length for this (O.5.1); no hash and no document is involved. This
   check alone decides "stored", at a first completion (the job runs it on the folder it just published, after
   `kept.json`'s write returned) and at a rediscovery (O.1.6), and so it alone releases a description. **Placement readiness** stays the Kept design's
   `check::validate` against a document, and decides only whether Place Again or Place on New Tracks is offered.
   A pass stored as unavailable because its description says so (MIDI unavailable, known incomplete or cut off,
   unresolved members, a track of two kinds) passes the storage check and is listed stored and unavailable, also
   when transit crashed before the result was drained. A manifest that parses but fails the storage check never
   releases a description: the job fails with "its kept folder could not be read" and the folder stays (the Kept
   design never deletes one).
6. **Completion.** The UI thread drains the result list once a frame; only then does a record change. On a stored
   result the app removes the registry entry, then the description, and ends the record. Nothing says the pass is stored, adds it to the kept
   index or enables its Place buttons before that. The pass is stored whatever those removals do, since the kept
   folder now owns it; a removal that fails is said, not hidden: "The kept recording is stored, but its old
   description could not be removed ({path}: {error})." An entry left behind is settled at the next launch, a
   description left without its entry when its folder is next looked at (O.1.6).
   A result for an attempt older than the record's latest is logged and otherwise ignored.
7. **What the user sees.**
   - At the refusal: A.4's message "Recording kept but not placed: {reason}." While a record is `Storing`, the
     status line's state text (shown when no message is) is "Storing a kept recording for crash recovery…".
   - Stored at the first attempt: if the line still shows the refusal's message, the message is said again with
     the Kept design's suffix " Open Transport > Kept Recordings to try placing it."; otherwise nothing more.
   - A failed attempt: the not-stored text (O.7). While any record other than a cleanup-only one (O.1.9) is
     `Failed`, `NoFolder`, `Damaged` or `Missing`, the state text is the lasting notice (O.7), and the record's
     row in Kept Recordings shows its state. An automatic retry that fails with the same error as the record's last says nothing new; a different
     error is said; an explicit retry (Store Again, Try Again) always ends in a message, stored or the not-stored
     text.
   - Stored after a failure was said: "The kept recording is now stored for crash recovery. Open Transport >
     Kept Recordings to try placing it."
8. **Retries.** No timers and no backoff. An attempt is one job, numbered per record. A cleanup-only record
   (O.1.9) is never tried, by any event below: it holds no snapshot, and its only retry is its Discard cleanup.
   Every other `Failed` record that holds a snapshot is tried again, once per event, when: (a) the user saves
   any session successfully, with Save or Save As; (b) the autosave writer lands a snapshot write after reporting a failure that came after the record's
   latest attempt was submitted (the writer counts its failures; the record keeps the count at its latest attempt,
   so an old failure never triggers a second retry); (c) the user chooses Try Again in the quit question
   (O.2.11); (d) the user chooses Store Again. A record without a snapshot is tried only by Store Again (O.2.9).
   **The description check, and what wins over `Missing`.** Every attempt, Store Again and Discard first check
   that a description the record wrote or found is still at its path (a description never written is not
   checked, O.1.7; a cleanup-only record's Discard is not checked, O.1.9). When it is not, the first of these
   rules that applies decides:
   1. **Held events win.** A record that holds captured events not yet committed (O.2.3) never becomes
      `Missing`: its attempt runs the MIDI stage, which writes the complete journal and a fresh description from
      the record (O.2.3), then the steps that apply (O.2.2). Its Store Again stays enabled and its Discard
      disabled (O.1.9, O.2.9), and it is in the lose-MIDI quit question whatever its state (O.2.11).
   2. **Otherwise the record becomes `Missing`.** An attempt or a Store Again then does nothing more, and Store
      Again is disabled from then on (nothing is left to store from); a Discard goes on as O.1.9's entry-only
      Discard (its registry entry, if it has one, removed; the record ended), which the check does not stop. What
      was removed outside transit is beyond what any rule here keeps (O.10).
   A record still holding captured events whose MIDI stage failed is tried again on the same events at (a), (b),
   (c) and (d), also in a `NoFolder` record. A worker that cannot take the
   job (the writer stopped, its channel closed) or panics in it ends the attempt at once (`Failed`, or `NoFolder`
   in a run without a settings folder) with "the autosave writer is not running" or "internal error (see the
   log)", never a lasting `Storing`.
9. **Store Again.** Disabled on a cleanup-only record (O.1.9), while the record is `Storing`, `NoFolder`,
   `Damaged` or `Missing`, and when the open
   document holds the pass's placed mark ("This recording is already placed in the open session."), except that a
   record holding captured events not yet committed is enabled in every state but `Storing` (such a record is
   never `Missing`, O.2.8), and its attempt runs the steps that apply (O.2.2: in a `NoFolder` record, the MIDI
   stage alone). A `Missing` record holds no events, so its Store Again is always disabled. A record holding a snapshot
   submits an attempt. A record found on disk never stores into an unrelated document:
   - **The open document lists the pass whole** (an entry tagged with the identity for every member index of the
     description and, when the description names a journal, the journal entry) and runs at the description's
     rate: the attempt stores with that document as its snapshot; nothing is listed.
   - **Otherwise, the open document is the pass's origin:** its session identity (O.4.6) is the one the
     description records, and it runs at the description's rate. Store Again then lists the pass in it as one undo
     step "Restore Kept Recording", by S.9's part 2 run from the description (entries already tagged with the
     identity removed first; each take file added as a source as crash recovery reads it; every entry tagged with
     the identity and its member index; the journal entry; the description's reason; nothing placed), and submits
     the attempt with the document after that step as its snapshot. Undoing the step removes the listing only: it
     never cancels a submitted attempt or deletes a stored folder; redo lists the pass again.
   - **Otherwise** Store Again is disabled and the row says what to do: "Open {session} to store this recording."
     with an Open Session button (the app's normal open, with its save question) when a file is at the recorded
     session path and the open document did not come from it; "The session it was recorded in has changed since,
     so it cannot be stored from it. Its files are in {folders}." when the open document came from that path but
     its identity or rate differs; "The session it was recorded in is gone. Its files are in {folders}." when no
     session file was recorded or none is there now. Recovering such a pass into a new session is later task O5
     (O.8).
   Restoring and storing are separate outcomes. A Restore that cannot be made (the description can no longer be
   read, or a condition above no longer holds at the click) changes nothing and says "The kept recording could not
   be read. Its files were kept."; a Restore made whose storage then fails leaves the listing in the document as
   its own undoable step and the record `Failed` with the why; a stored attempt ends the record as O.2.6 says.
10. **The window and the menu.** Kept Recordings lists, after the passes of the open document, every record that
    is not stored, with its state (O.7), its Place buttons disabled, Store Again and Discard; a pass is offered
    for placing only once stored, under the Kept design's conditions. The Transport menu row counts offered
    passes only.
11. **Session switch, close, quit and crash.**
    - Creating, opening, recovering or closing a session, Don't Save in the save question, another recording:
      records stay and their jobs run; the state text stays.
    - **Quit by the menu, the main window's close button or the system's request:** after the save question, the
      quit waits until the writer has finished every job submitted to it, a running MIDI stage included, and the
      UI thread has drained their results (a forced handshake, as the quit order already flushes the autosave),
      before the session's autosave is closed and before anything is deleted. If a record refused in this run is
      then `Failed` or `NoFolder` and not cleanup-only (O.1.9: never asked about, never retried by Try Again),
      or any record, whatever its state, still holds captured events not yet
      committed (O.2.8), the quit asks with the app's modal (O.7's question and detail): Try Again (the default,
      Enter) retries those records and asks again if any is still not stored or still holds such events; Cancel
      (Escape) returns to the app; Quit Anyway quits. When any record in the question still holds such events (its
      MIDI stage failed), the question is the one that says its MIDI would be lost (O.7), distinct from the one
      that says its files stay on disk. Quit Anyway releases nothing: each description and registry entry stays;
      held events are lost with the process, and a pass whose description was written keeps its pending
      standing, so a later run treats its MIDI as known incomplete (O.2.3). Records found on disk at this run's
      start hold no events and are not asked about: quitting changes nothing for them.
    - **A shutdown without a question** (a lost graphics device, a panic on the UI thread): the same wait, then the
      shutdown; descriptions stay.
    - **A crash** ends the records with the process; the descriptions and entries stay (O.10).

| At the end of the run | The next launch |
|---|---|
| Stored, entry and description removed | The kept folder: one row in the launch window, and the pass in Kept Recordings once a session that lists it is open (the Kept design), by pass identity |
| Stored, crash before the result was drained | The registry entry's description with one complete folder that passes the storage check: entry and description removed, one offer |
| Stored, crash between removing the entry and the description | One offer, from the kept folder; the unregistered description is found if its session is opened or recovered again, passes as stored there and is removed (O.1.6); until then it stays, unlisted, and cleanup leaves its folder alone (O.1.8) |
| `Storing` or `Failed`, quit or crash, description and entry durable | A record, `Failed` with "it was not stored before transit last stopped", listed with Store Again under O.2.9. An interrupted folder of the pass is removed and redone by its next retention (O.2.4); an autosave folder holding only its lock is removed by the launch as today |
| Crash or Quit Anyway with the events held, before the MIDI stage's commit | A record whose MIDI is known incomplete; stored and offered as unavailable with "its MIDI was not fully saved before transit stopped" (O.2.3) |
| Description durable, crash before its entry | Nothing at launch; found and listed when its session is opened or recovered (O.1.6); until then cleanup leaves its folder alone (O.1.8) |
| Description never written (O.1.7) | Nothing is found. The take files, and the journal if it was written, stay where they were recorded; a saved session lists them as unplaced takes |
| `NoFolder` (a run with no settings folder in use) | A pass recorded into a saved session is found when that session is opened in a later run with a registry (and one recorded under a durable autosave root, in a run whose instance lock failed, when its session is recovered); a pass recorded into an unsaved session in the system's temporary folder or under a temporary root is listed by no later run (O.3); a temporary root holding it is left on disk |
| Discarded with known-incomplete MIDI (O.1.9) | No record and no row; the discarded description stays beside the take files, and every later reader of the pass's MIDI, a recovery of a surviving crash folder included, finds it and reads the MIDI as known incomplete (O.5.7); a crash between its rewrite and the entry's removal, or a quit with a cleanup-only record (O.1.9), leaves an entry that the launch removes, making no record (O.1.6) |
| transit still running when it is launched again | The new launch says transit is already running and exits, touching nothing (O.1.10) |
| The registry cannot be read | No record from it and no launch-time cleanup in that run, said once (O.1.6) |

Reason: retention copies the journal, writes a snapshot and copies converted audio, which a slow drive or a long
take turns into a stalled interface; the request is immutable so a worker can own it while the document moves
on. Storage integrity and placement readiness are checked apart because a pass can be preserved whole and still
not be placeable, and only preservation may end the description. Alternative: a thread of its own for
retention; not taken, because the autosave writer already serializes the app's recovery writes off the UI
thread, runs while recording and is waited for at quit (open points 2 and 3 say what is to be measured).

### O.3 No settings folder in use (by delegation)

1. **No registry, no destination.** A run with no settings folder in use (no settings folder at all; preferences
   off, whose runs use the temporary autosave root; or a settings folder whose instance lock could not be taken
   for a reason other than another running transit, O.1.10) has no registry and runs no kept-folder retention:
   the record is `NoFolder {why}`, and the pass is never said to be stored. Its description is written beside its
   take files as in every other case (O.1.2), and a failed journal is still rebuilt by the MIDI stage (O.2.3):
   only kept-folder retention needs a registry and a durable root. A run without preferences writes nothing into the
   settings folder by contract, so it cannot register a pass there. **Supersedes** round 1's "a save is the
   destination" and "a temporary autosave folder counts as one".
2. **What the user sees.** The not-stored text with `{why}` "there is no autosave folder", "the autosave folder
   is temporary" or "the settings folder could not be locked" (O.7), the lasting notice, and the row in Kept
   Recordings with Discard and with Store Again disabled unless captured MIDI is only in memory (O.2.9).
3. **What a later run finds.** Such a description is found only by O.1.6's scan when its session is opened or
   recovered in a later run, which registers it; that is possible only for a pass recorded while its session was
   saved, whose description is in that session's recording folder (opening a session saved from it later looks in
   the new folder, not there), or, in a run whose instance lock failed, for a pass recorded into an unsaved
   session under the durable autosave root, found when that session is recovered. A pass recorded into an unsaved session (in the system's temporary `Audio Files`,
   or under a temporary root) is listed by no later run, even when the session is saved before the run ends:
   the description stays in the folder it was recorded into; its files stay, and the temporary root is left on
   disk while it holds them (O.1.8). This is the stated limitation of a run without a settings folder; the quit
   question says it for each such pass (O.7).
4. **What Save does.** A save writes the document as today, with the pass's tagged entries; it neither ends the
   record nor moves, copies or removes the description. For a `NoFolder` record it retries only a failed MIDI
   stage while the events are held (O.2.8); there is no retention to retry.

### O.4 Identity (by delegation)

1. **The plan carries the pass identity in a new field.** The recording plan gains `pass_id`, an optional pass
   identity written only when set; `pass` keeps its meaning (the loop length). The host mints the identity
   (`kept_pass::mint`, 128 random bits) when it begins a pass, before capture, and every plan of that pass
   carries it: the plan autosaved while it records and the plan Stop falls back to when there was none. Passes
   split by a locate within one Record operation are separate passes with separate identities. A pass whose
   identity cannot be minted does not start: "Recording could not start: {error}" **(choice)**. B.5's "no new
   persisted recording or journal field is required" concerns numbering and stays true.
2. **Initial refusals tag; refused retries change nothing.** The initial refusal of a live or recovered pass
   (live Stop, crash recovery, the keep-whole path for an unusable journal) refuses with the plan's identity
   (`place_pass_as`) and is S.9's two parts: the rollback, then the publication with one "Record" entry; then
   O.2.1. A crash folder whose plan has no `pass_id` (written by an older build) keeps today's path-based
   behavior until an identity is durably established, and gets one before anything is tagged: its
   `recovered-pass` when it has one, else a new identity written as its `recovered-pass` (synced) first, so a
   later recovery of the folder reuses it. An unsuccessful placement of a pass that is already kept (Place
   Again, Place on New Tracks) goes through the Kept design's transaction (`kept_pass::place::place`) and
   changes nothing: no relisting, no `place_pass_as`, no new "Record" step, its listing and its owner untouched;
   the reply says why. Store Again's Restore step is not a refusal; its outcomes are O.2.9's. **Supersedes** in
   the Kept design: "live Stop gets a fresh one" (it gets the plan's) and recovery's "else a fresh one" (the
   plan's comes first).
3. **Members by original index, not by path.** A tagged audio entry also carries `member`, the index of its take
   in the plan's original `takes` (never the index in a filtered list of takes that could be read). Placement
   and recovery resolve take i of a plan with identity P to the entry tagged P with member i, and reuse the
   source it names when its audio is loaded (no file is read and no second source is added). This replaces the
   canonical-path comparison in `kept_source` and in `unfinished_takes` for tagged entries; untagged entries
   from older builds keep today's path rule. Two entries tagged P with one member index, a member index past
   the plan's takes, or an entry whose track is not that take's track, make the listing inconsistent: placement
   and recovery do no work for P (no repair, no reading of a take file to make or resolve a source for P, no
   placement, no relisting), the entries stay listed, the log names the conflict, and the pass shows "The kept
   recording could not be read. Its files were kept." The listing is checked before any such work. Opening the
   recovered snapshot loads the sources the snapshot names, as every recovery does, and that is not work for P.
   (**Amended 2026-12-08 (2)**: this replaces "placement and recovery read nothing and place nothing for P".
   Holding the pass's media unloaded made the recovered document depend on the crash folder, so every save,
   autosave and discard had to compensate, and review found three ways to lose a take through actions that
   reported success. See the O1 implementation round below.) A converted take therefore keeps one source through
   any number of refusals, autosaves, saves and recoveries, whatever the input and session rates.
4. **One listing per pass.** An initial refusal of P in a document that already holds entries tagged P (a crash
   folder recovered again) removes them first, inside the same "Record" step, then lists the pass: one entry
   per member and one journal entry. The journal entry names the journal the attempt read: the original; at live
   Stop after a writer failure, the complete journal under the name chosen at Stop (O.2.3), before that file is
   written; the crash folder's at recovery **(choice)**. Retention takes its journal from the description, never
   from this entry (O.2.4), so an entry naming a journal not yet written never decides what is stored, and every
   other reader of that name resolves it as O.5.7 says. A
   successful placement of P removes every entry tagged P, by tag; `unlist_journal`'s path match stays only for
   untagged entries. The original journal and an owned copy are never both listed. Removing an entry never
   deletes a file (O.1.8).
5. **Offers by identity and state.** `Leftover` gains its plan's `pass_id`; the launch window and Kept
   Recordings name a pass by identity and state (O.7), not by session name and time. A crash folder of the
   recording and the kept folder of its refusal may both name one pass: they are two rows, each labeled with
   its kind, and recovering the crash folder places or refuses the pass under its identity, never a new one;
   shared identity and the Kept design's placed mark keep the pass from being placed twice.
6. **A session identity.** `Session` gains `id`, an optional 128-bit identity saved with the document. A document
   gets one when it is created (a new session, the demo), and when it is loaded or recovered without one (held
   outside undo, written by its next save or autosave). Save As writes the file with a new identity and gives it
   to the open document only once that write has succeeded; a failed Save As leaves the open document's identity
   as it was. Save Session Copy In writes the copy with a new one and leaves the open document's. Save As
   Template writes no identity (`template_session` clears it), so a session made from a template gets a fresh one
   when it is loaded. The autosaves and backups of a document carry its identity, since they are that document;
   two independent documents never share one, except a file copied outside transit, which shares its original's
   (open point 4). The description records the identity of the document the pass was recorded in (O.1.2); only
   O.2.9 reads it.

### O.5 MIDI journals (by delegation)

1. **Trusted, complete, and the standing.** A journal is **trusted** when it is a regular file with the journal
   name, written by this app in a folder it records into (the pass's recording folder, a crash folder's own copy,
   or the kept folder itself). It is **complete** when it reads to the end: a valid header, every line a whole
   record or overrun mark, the last line ending with its line break, and no read error. Trust decides whether the
   app may open a journal at all; completeness decides what it may do with one it opened. The reader returns four
   results instead of `truncated` (code the first installment adds): complete; **cut off** (every line but the
   last is whole, and the last has no line break: a crash during a write), with the records before it;
   **malformed** (a line ending with its line break that is not a record or mark, or a header that is not one);
   **read error** (the operating system's error while reading). The description records the journal's
   **standing**, one of: no MIDI; complete, at its path, with its byte length; cut off, at its path, with its byte
   length and the count of complete records; reconstruction pending, with the partial journal's path (material,
   which may not exist after a header failure), the name chosen at Stop for the complete journal, and the fact
   that the events are held in memory (O.2.3); unavailable, with the reason and, as provenance, the path, never
   opened. A pending standing read by a run that does not hold the events is **known incomplete** (O.2.3);
   it is not written as a standing of its own, so no rewrite is needed to establish it. A recovery refusal whose
   journal is missing, untrusted or cannot be opened records "unavailable" without opening the path. The
   manifest's `journal_complete` is completeness.
2. **No MIDI recorded and expected MIDI unavailable.** "No MIDI was recorded": the plan names no journal, or its
   journal is complete and holds the header and no record. "Expected MIDI is unavailable": the plan names a
   journal that is missing; untrusted; cannot be opened; malformed; holds zero bytes; or gives a read error; and a
   pass whose MIDI is known incomplete, whatever its partial journal reads as (O.2.3). A cut-off journal of a
   writer that did not fail is the crash case, not unavailable: crash recovery reads its complete records, as it
   takes the audio a take file holds, and says so: "Its MIDI journal was cut off by the crash; {n} MIDI events were
   recovered." (`{n}` the complete records read; "1 MIDI event was").
3. **A plan names a journal once its header is written or once it failed.** The journal writer hands its header
   to the operating system when the pass latches, and only then does the plan the host autosaves name the
   journal; if the writer fails before that (the header cannot be written), the plan names the journal's path at
   once. A crash during the count-in, before the latch, therefore leaves a plan that names no journal: no MIDI was
   recorded. A plan that names a journal that is missing, or holds zero bytes, means MIDI was expected and lost:
   unavailable, so the pass is kept whole (O.5.4). Events not yet handed to the operating system when a crash
   comes are lost as a cut-off tail is.
4. **The default.** Expected MIDI that is unavailable keeps the pass whole and unplaced, with the reasons that
   landed before this ("its MIDI journal is missing ({path})", "its MIDI journal was not used ({error})", "its
   MIDI journal could not be opened ({path}: {error})", "its MIDI journal could not be read ({error})"), and the
   journal is never deleted or changed.
5. **Retention never reads an untrusted path.** The standing decides: complete or cut off, the journal is copied
   and the manifest says whether it was complete; reconstruction pending is resolved by the MIDI stage before
   retention (O.2.3); known incomplete, the manifest records `midi_unavailable` with "its MIDI was not fully saved
   before transit stopped", and the partial journal, when it exists and opens, is copied into the folder as the
   salvage copy (O.6.4), never read for placement; unavailable, nothing is read or copied, the manifest records
   `midi_unavailable` with the reason (O.6.4), and the pass is listed in Kept Recordings with the reason as its
   state; its audio is in the folder's snapshot. A kept journal that was not complete stays unavailable for
   placing, as the Kept design says. A live pass whose writer failed is therefore retained with a complete
   journal, unless its run ended before the MIDI stage's commit.
6. **Partial placement is a later task (O4 in O.8).** Only the user starts it, and only when: (a) the pass is
   stored and unavailable only because of its MIDI (every audio member passes the Kept design's validation);
   (b) **Place Audio Only** places the audio members through the same transaction, numbered from the current
   session, keeps the journal listed with the pass and its reason, and gives the pass a new "placed in part"
   mark so it is never offered whole again and never placed twice; (c) **Place Audio and Readable MIDI** is
   offered only for a cut-off journal, or the salvage copy of a known-incomplete one, inside the kept folder whose
   header is valid and matches the plan (the Kept design's header and timing checks); it places the complete
   records and says how many bytes were left out, and for a known-incomplete one that events after them were
   lost; (d) both say what they leave out before they run and are one undo step; (e) neither reads a journal
   outside the kept folder. Not decided now: it needs a window control and a mark the Kept design does not have.
7. **Which result a reader of a pass's MIDI uses.** Every reader of the MIDI of a pass that has an identity
   (retention, crash recovery of a crash folder or of a session autosave, placement and Store Again's Restore of
   a tagged journal entry, and every indirect reader whose behavior depends on a journal's contents, such as
   `io::recording::pass_end`, which reads the journal to estimate where a pass ends) decides in this order,
   whatever journal path it was given (the original journal a recording autosave names, the `-complete` name, a
   kept copy):
   1. **A description for the pass**, found by identity in the registry or as `pass-{identity}.json` in a folder
      O.1.2 could have written it to (the folder of the plan's take files, the folder of the journal the reader
      was given, the crash folder): its standing decides. Pending, read by a run that does not hold the events,
      is known incomplete, also when the reader was given the original journal and it reads as complete (in
      the run that holds the events, the MIDI stage resolves it first, O.2.3);
      complete names the complete journal, read at its recorded path with its recorded byte length; cut off,
      no MIDI and unavailable as recorded. A description that exists but is damaged or cannot be read makes the
      MIDI unavailable with "its kept recording's description could not be read" and is never passed over for
      the next step. A discarded description (O.1.9) is found and decides like any other: its standing is
      pending and no run holds its events, so the MIDI is known incomplete, whatever journal path the reader was
      given and whatever else this step finds (a registry lookup no longer names it; the folder search does).
   2. **Otherwise, a kept folder for the pass** under the autosave root that is whole (O.2.5's first part, which
      needs no description): its manifest's `midi_standing` decides (O.6.4); complete reads the folder's
      journal copy. So a committed reconstruction keeps its standing after storage removed its description.
   3. **Otherwise**, the journal's own reader result (O.5.1, O.5.2), except that a journal under a
      reconstruction output name (`-complete`) is read as cut off, never as complete, since only a description
      could have said it was committed.
   A journal of a pass without an identity (older builds, untagged entries) is read by the third step alone.

Reason: placing the audio of a pass without its MIDI silently breaks the pass and hides the missing part; the
person who played it decides. A journal written by this app proves where it came from, not that it holds the
whole performance. Rebuilding a failed journal is proportional to the recording, so it runs on the writer thread,
not in the Stop. Alternative: place what can be placed automatically; not taken for that reason.

### O.6 Manifest additions before the Kept Recordings window ships (by delegation)

1. **One ordered track inventory.** `kept.json` gains `tracks`: every track the pass recorded on, made at the
   refusal from the snapshot and kept in the description, as `{track, position, name, kind}`: `position` is the
   track's index in the session's track list at the refusal (null when the track was already gone), `name` its
   name then (empty when gone), `kind` `audio` (a member's track) or `midi` (a track of the journal's records).
   Order: by position; tracks without one after, audio in member order, then MIDI by track id. Retention writes
   the description's inventory, so a pass stored after a restart keeps the refusal's order.
2. **Place on New Tracks keeps the order.** The new tracks are made in inventory order, as one contiguous group
   before the master tracks (the Kept design), so audio and MIDI tracks interleave as they did. A track deleted
   after the refusal keeps its inventory place. **Supersedes** the Kept design's "audio tracks first".
3. **One track, two kinds, is damage.** A track id that is both `audio` and `midi` makes the pass unavailable for
   Place Again and Place on New Tracks alike, with "The kept recording could not be read. Its files were kept."
   Retention still publishes such a pass, and it passes the storage check (O.2.5); placement validation refuses
   it. Two tracks with the same name are valid. **Supersedes** the check made only for new tracks.
4. **The MIDI standing.** `kept.json` gains `midi_standing`, the description's standing at retention: `none`,
   `complete`, `cut_off`, `unavailable` or `known_incomplete`. For `complete` and `cut_off`, `journal` names the
   folder's copy of the journal the standing names (for a committed reconstruction, the copy of the complete
   journal, never of the partial one) with its `journal_len`, and `journal_source` records, as provenance, the
   path it was copied from. `midi_unavailable` is the reason for `unavailable` and `known_incomplete` (O.5.5),
   absent otherwise; when present, the pass is unavailable and `journal` is null, except for known-incomplete
   MIDI, where `journal` may name the salvage copy of the partial journal (with `journal_complete` false), which
   only O4's salvage reads. A reader without a description takes the standing from here (O.5.7).
5. **No reader of an older shape.** No build writes `kept.json` until O3 (O.8), so the manifest changes without
   a reader for its earlier form.

### O.7 Messages (by delegation)

| Where | String |
|---|---|
| Refusal (A.4, unchanged) | "Recording kept but not placed: {reason}." |
| Stored | the refusal's message again with " Open Transport > Kept Recordings to try placing it." (Kept design), only while the line still shows it; after a failure was said: "The kept recording is now stored for crash recovery. Open Transport > Kept Recordings to try placing it." |
| Not stored | "It could not be stored for crash recovery ({why}); its files are still on disk in {folders}." then, for `Failed`, " Choose Store Again in Transport > Kept Recordings to try again."; for `NoFolder`, " It stays listed in Transport > Kept Recordings for this run." |
| `{why}` | "its recovery folder could not be written: {error}"; "its description could not be written: {error}"; "its registry entry could not be written: {error}"; "its MIDI journal could not be written: {error}"; "its kept folder could not be read"; "the autosave writer is not running"; "internal error (see the log)"; "it was not stored before transit last stopped"; "there is no autosave folder"; "the autosave folder is temporary"; "the settings folder could not be locked" |
| State texts (the lasting notice) | "Storing a kept recording for crash recovery…"; "A kept recording is not stored for crash recovery. See Transport > Kept Recordings."; with two or more: "Kept recordings are not stored for crash recovery. See Transport > Kept Recordings." |
| Quit question | question "Quit without storing the kept recording?" / "Quit without storing the kept recordings?"; detail, for one record, "It is not stored for crash recovery ({why}). Its files stay on disk in {folders}." followed by one of " transit lists it again at the next start." (its description and registry entry are durable), " transit lists it again when its session is next opened." (its description is durable without a registry entry, in a saved session's recording folder or in an unsaved one under a durable autosave root, whose recovery opens it), " transit will not list it again." (its description could not be written, or it has no registry entry and is in the system's temporary `Audio Files` or under a temporary root); for two or more, "They are not stored for crash recovery. Their files stay on disk in {folders}. Transport > Kept Recordings says for each whether transit lists it again."; buttons Try Again, Cancel, Quit Anyway |
| Quit question, MIDI still in memory (O.2.11) | question "Quit and lose the MIDI of the kept recording?" / "Quit and lose the MIDI of the kept recordings?"; detail "Its MIDI could not be written to disk yet ({why}) and is only in memory: quitting now loses it. Its audio files stay on disk in {folders}." (for two or more: "Their MIDI could not be written to disk yet and is only in memory: quitting now loses it. Their audio files stay on disk in {folders}."); buttons Try Again, Cancel, Quit Anyway; asked instead of the question above when any record in it still holds unwritten events |
| Second launch (O.1.10) | "transit is already running. Switch to its window to keep working." with " {file} was not opened." when a session was named; on standard error with no message box for a `--control` launch or one started from a console, in a message box otherwise |
| Instance lock not taken (O.1.10) | "transit could not lock its settings folder, so it keeps no list of kept recordings and removed no old recovery files this run. ({path}: {error})" |
| Discard disabled, MIDI in memory (O.1.9) | "Its MIDI is only in memory. Choose Store Again to write it to disk." |
| Discard failed (O.1.9) | "It could not be discarded: {error}." (nothing changed yet, or the description was rewritten as discarded and its entry could not be removed); after the entry was removed: "It could not be discarded: {error}. Its description stays at {path}." |
| Launch-window Discard stopped or failed (O.1.8) | "It could not be discarded: {reason}." with "its files belong to a kept recording" or the error |
| Stored, old description left (O.2.6) | "The kept recording is stored, but its old description could not be removed ({path}: {error})." |
| Registry unreadable at launch (O.1.6) | "transit could not read its list of kept recordings, so it removed no old recovery files this time. ({path}: {error})" |
| Store Again refused | "This recording is already placed in the open session." |
| Store Again unavailable (O.2.9) | "Open {session} to store this recording." with the button Open Session; "The session it was recorded in has changed since, so it cannot be stored from it. Its files are in {folders}."; "The session it was recorded in is gone. Its files are in {folders}." |
| Restore step | undo step "Restore Kept Recording"; a Restore that cannot be made: "The kept recording could not be read. Its files were kept." |
| Discard | question "Stop keeping this recording for crash recovery?"; detail "Its take files and MIDI journal stay on disk in {folders}. transit will not offer it from this description again."; buttons Stop Keeping, Cancel |
| Recording start | "Recording could not start: {error}" (O.4.1) |
| Journal reasons | as landed (O.5.4); "its MIDI was not fully saved before transit stopped" (known incomplete, O.2.3); "its kept recording's description could not be read" (O.5.7); a cut-off journal's recovery note (O.5.2) |
| Kept Recordings row, first line | "Kept {date and time} — {track names} — {reason}" (Kept design); track names in inventory order, more than three as "{a}, {b}, {c} and {k} more"; a `Missing` record, whose description cannot be read, shows "Kept recording — pass {label}" |
| Kept Recordings row, second line | "Pass {label} · {state}" with the states "Ready to place", "Storing for crash recovery…", "Not stored for crash recovery: {why}." followed by the quit detail's sentence for that record (with Store Again and Discard), "Its MIDI could not be read: {reason}", "The kept recording could not be read. Its files were kept." (`Damaged`), "Its description is missing ({path})." (`Missing`) |
| Launch window row | a crash folder: "{name}" as today; a kept folder: "{name} (recording kept but not placed, {date and time})"; when two rows would read the same, each adds " · pass {label}" |

`{date and time}` is the local date and time of `kept_at` as `YYYY-MM-DD HH:MM` **(choice)**. `{label}` is the
identity's first eight hexadecimal digits, lengthened by four digits at a time until it differs from every other
label shown in the same list; the app matches passes by the full identity only **(choice)**. `{folders}` is the
landed text's list of the folders the take files and the journal are in. `{session}` is the session name the
description records. Every string is asserted verbatim. **Supersedes** round 1's "Save the session to try
again." and "Save the session to keep it." suffixes, its "The kept recording is saved with “{session}”." and its
quit detail "the next launch will not offer it", round 2's Discard detail "transit will not list it again",
round 3's `NoFolder` suffix "until it is stored or discarded", and round 4's `InUse` row text and "The kept
recording was stored or discarded in another transit window."

### O.8 Installments (by delegation)

Each lands on its own with device-free tests: sessions built in tests, injected identities and clock, an injected
settings folder, injected I/O failures (a root that is a file, a read-only folder, the instance lock, the
retention, description, registry and MIDI stage hooks, a journal writer that fails at its header, an append, a mark or a flush), no
real-time waits (the writer is driven with its flush handshake), and one recorded negative control per new test
(break the guarded code, see the test fail for the right reason, restore). Crash tests stop at the step under
test by an injected hook that ends the attempt without running its error cleanup or any destructor of the
folders it made (the process is not ended; the test then runs the launch path on the files as left). Assertions
compare exact bytes (take files, journals, the description, the registry) and the events, membership (identity,
member index, track) and timing (start, end, punch, cycle, count-in, `midi_stop`) rebuilt from what is on disk,
never only that a file exists. The instance lock is tested through the startup decision as a function of the
settings folder (taken, held, error) and of how the launch was started (with `--control`, from a console, neither), without a window; a held lock is a second handle in the test process
(the primitive conflicts between two handles of one process on every supported system), and a crashed
instance is a handle closed without `unlock`. Orderings through the owner guard are forced with hooks inside
the guard, never with timing.

| # | Work | What the user sees | Tests (new) | Negative controls |
|---|---|---|---|---|
| O1 | Identity, engine and model: `pass_id` on the plan, minted when a pass begins (the host's one mint point), every initial refusal path tagging with it, older plans' path behavior until a `recovered-pass` is synced, `member` on tagged entries by original index with the inconsistent-listing rule, resolution by identity in placement and recovery (O.4.3), one listing per pass (O.4.4), `Leftover`'s identity, the session identity (O.4.6), `discard`'s shared-journal rule (O.1.8), the journal reader's four results (every direct and indirect reader of a journal audited and moved to them, `io::recording::pass_end` included; O3 then routes each through O.5.7) and the plan naming the journal once its header is written or its writer failed, and the cut-off note (O.5.1 to O.5.3). | A recording whose identity cannot be minted does not start. Otherwise nothing; a refused pass's entries now carry its identity. | `a_pass_identity_is_minted_with_its_plan_and_autosaved_with_it`, `every_initial_refusal_path_tags_the_pass_with_its_plan_identity` (live Stop, crash recovery, unusable journal), `an_older_cycle_plan_with_a_numeric_pass_loads_and_recovers_by_path` (a plan whose `pass` is a loop length and has no `pass_id`: laps cut as before, `recovered-pass` written and synced before the first tag, reused by a second recovery), `repeated_recovery_of_a_converted_take_reuses_its_source` (input 44.1 kHz, session 48 kHz: refuse, autosave, recover, refuse, save, recover again: one source each time), `a_converted_take_places_after_repeated_refusals_with_one_source`, `member_indices_are_the_original_take_indices_when_a_take_is_unreadable`, `duplicate_or_inconsistent_member_indices_place_nothing_and_read_nothing` (two entries for one take, a take past the plan, a take on another track: placement changes nothing; recovery places nothing, relists nothing, leaves the entries as they were, leaves every take file of the pass byte for byte as it was and reads none for the pass, while the snapshot's own sources load; a consistent listing shows the repair and the read are seen), `a_refused_pass_is_listed_once_with_one_journal_entry`, `placing_a_pass_removes_every_entry_of_its_identity_and_no_other`, `discarding_an_offer_never_deletes_a_journal_another_offer_names`, `an_untagged_older_entry_keeps_the_path_rule`, `a_session_gets_an_identity_once_and_save_as_and_save_copy_give_new_ones` (created, loaded without one, autosaved and recovered, Save As, Save Session Copy In), `a_failed_save_as_keeps_the_identity` (an injected write failure: the open document's identity unchanged), `a_session_from_a_template_gets_a_fresh_identity` (Save As Template writes none; two sessions loaded from one template file get different ones), `a_crash_during_the_count_in_offers_no_missing_journal`, `a_journal_header_failure_names_the_journal_and_keeps_the_pass_whole`, `a_named_zero_byte_journal_keeps_the_pass_unplaced`, `the_journal_reader_tells_cut_off_from_malformed_from_a_read_error` (a last line without its break; a broken line with its break; a broken line before the last; an injected read error), `recovering_a_cut_off_journal_says_how_many_events_it_kept` | the path comparison put back (a second source appears); member index taken from the filtered list (the unreadable-take test fails); placement unlisting by path (the original's entry stays); `discard` without the shared-journal check (the other offer's journal is gone); Save As keeping the identity (the session test fails); the new identity given before the write (the failed Save As test sees it changed); `template_session` keeping the identity (the template test sees two equal ones); the plan naming the journal before the latch (the count-in test offers a missing journal); `truncated` for all three cases (the reader test fails); the consistency check skipped (the inconsistent-listing test sees a repair, a read and a placement) |
| O2 | Manifest and storage check, engine only (`retain_kept` is still not called by the host): `tracks`, `midi_standing` with `midi_unavailable` and `journal_source`, the two-kinds damage for both targets, retention reading no untrusted journal (O.5.5, O.6), and the storage check (O.2.5) as its own function beside `check::validate`, taking the description's record of the refusal as its input (that type lands here; O3 writes and reads it as a file). | Nothing. | `the_manifest_lists_every_recorded_track_in_session_order`, `place_on_new_tracks_keeps_interleaved_audio_and_midi_order`, `a_track_gone_at_retention_goes_after_the_others_in_a_fixed_order`, `a_track_with_audio_and_midi_is_damage_for_both_targets`, `retention_never_reads_an_untrusted_journal`, `an_unavailable_journal_is_kept_as_unavailable_not_as_no_midi`, `the_storage_check_needs_no_document_and_accepts_an_unavailable_pass` (unavailable MIDI, cut-off MIDI, an unresolved member, a track of two kinds: each passes the storage check and fails `validate`), `the_storage_check_refuses_a_missing_or_short_file_and_a_member_mismatch` (journal one byte short, a snapshot audio file gone, members in another order, another identity in the plan), `the_storage_check_refuses_present_but_short_audio` (an audio file with its header and no data; data one frame short of the description's frames; another channel count; another rate; a converted copy one frame short of its recorded converted count), `the_storage_check_refuses_a_changed_extent_of_a_source_member` (a source member stored with more frames than the description's: refused, the stated limitation), `the_manifest_records_the_midi_standing_and_the_committed_journal` (each standing; a committed reconstruction's manifest names the copy of the complete journal and its source path), `the_storage_check_compares_the_stored_pass_with_its_description` (each refused: a description with a complete journal and a manifest saying `midi_unavailable` with no journal; a source member stored as absent; a source member stored as unresolved; another start, punch, count-in or `midi_stop`; another session rate), `the_storage_check_allows_only_the_named_differences` (each passes: remapped source ids; a source converted to the session rate and recorded as converted; a member the description lists as unresolved stored as a source; known-incomplete MIDI stored as `midi_unavailable` with its salvage copy) | audio-first creation put back (the interleaving test fails); the two-kinds check only for new tracks (Place Again places); an untrusted journal read (the read counter or path guard trips); the storage check calling `validate` (the unavailable-pass test fails); the length comparison removed (the short-journal case passes); the MIDI standing comparison removed (the `midi_unavailable` case passes); the outcome comparison removed (the absent-member case passes); the timing comparison removed (the other-start case passes); the audio check reduced to the file's presence (the short-audio cases pass); the header's data length trusted instead of the bytes present (the truncated-data case passes); `midi_standing` not written (the manifest test fails) |
| O3 | Ownership, engine and host: the instance lock at startup and the second launch's message (O.1.10), the pass description (its schema and reader, written at the refusal, O.1.2), the registry kept in memory and written whole (O.1.3), finding descriptions at launch and on open, and an unreadable registry skipping launch cleanup (O.1.6), the owner record and list with lookup by identity and collisions (O.1.4, O.1.5), the owner guard (O.1.8), every deletion path running the on-disk check before it removes (O.1.8: `Autosave::discard`, the replacement of old audio copies, `leftovers`' removals, `journal_pass`'s placed-journal removal, `autosave::discard` and the release after a recovery, the journal writer's discard and the placed-journal handoff, the temporary root's destructor, the dependency check of the Kept design), Discard with the discarded description and its failure states (O.1.9), the description check's precedence over `Missing` (O.2.8), retention as its own job kind with the MIDI stage independent of registration and of the autosave root, known-incomplete MIDI and every reader's resolution of a pass's MIDI (O.2.2, O.2.3, O.5.7), the storage check as the release test and its result list (O.2.2 to O.2.6), messages and state texts (O.2.7, O.7), retry events and Store Again with Restore (O.2.8, O.2.9), the window's record rows (O.2.10), the quit wait and question (O.2.11), `NoFolder` (O.3), recovery refusals retained with their crash folder (O.4.2). It is the "live Stop and recovery supply identities and publish kept folders" part of the Kept design's installment 4 and lands in that installment's landing, under its rule that nothing kept is published or reachable before then. | A refused pass is described beside its files and registered at once, and stored off the UI thread; failures stay in the lasting notice and Kept Recordings and are retried; a crash or a quit loses no description; Quit asks before leaving a pass refused in this run unstored, and says when MIDI would be lost; Discard waits until MIDI held in memory is written; a second launch says transit is already running. | `a_retention_failure_then_restart_offers_the_pass_once` (S.9: exactly one offer, never zero), `the_description_and_its_entry_are_written_at_the_refusal` (its bytes rebuild the plan, membership by original index, timing, listing, reason and journal standing; the entry names its identity and path), `a_description_is_written_in_every_recording_folder_case` (saved session; unsaved with a durable root; no settings folder; temporary root), `the_ui_thread_writes_only_the_description_and_the_registry` (the UI thread's file writes from the refusal to the next frame, counted through the I/O hooks, are exactly the description and the registry; the journal stage and retention run on the writer), `launch_finds_unstored_passes_only_through_the_registry` (a description in a folder the registry does not name is not listed at launch), `save_as_first_save_and_rename_keep_the_pass_found` (each, then quit and launch: one record, the description unmoved), `opening_a_session_registers_a_description_found_in_its_recording_folder` (a crash between the description and its entry), `a_registry_entry_without_its_description_is_missing_and_discard_removes_the_entry`, `two_descriptions_with_one_identity_are_both_damaged_and_neither_deletes`, `provenance_may_be_anywhere_and_material_must_be_contained` (a session file outside the folder is valid; a take path outside it is damaged), `nothing_says_stored_before_the_storage_check_passes`, `a_manifest_published_before_the_result_is_drained_is_one_stored_offer` (crash after `kept.json`, before the frame drains: launch removes the entry and the description, one offer), `an_unavailable_stored_pass_round_trips_as_stored_after_a_crash_before_polling`, `a_manifest_that_fails_the_storage_check_keeps_the_description`, `a_crash_at_each_publication_step_leaves_exactly_one_offer` (after the description, the entry, the MIDI stage, the folder, the marker, the journal copy, the snapshot and plan, the manifest, the entry's removal, the description's removal: each then launch, the session opened, and `discover` twice: one record or one stored offer, never zero, never two; an interrupted folder removed and redone), `a_crash_while_storing_or_after_a_failure_recreates_the_owner_with_store_again`, `store_again_without_a_snapshot_stores_from_a_document_that_lists_the_pass`, `store_again_restores_only_into_the_origin_session_at_its_rate` (origin open: one "Restore Kept Recording" step, stored; another document, the origin at another rate, an origin file whose identity changed: disabled with the string, document unchanged), `undoing_the_restore_step_removes_only_the_listing` (the attempt still lands, the folder stays; redo lists it again), `a_failed_store_after_restore_keeps_the_listing_and_fails_the_record`, `a_failed_retention_keeps_its_owner_through_a_switch_a_save_and_another_recording`, `a_second_refusal_of_the_same_pass_while_storing_or_failed_reuses_its_owner` (no second job, no replaced request, no second description), `a_retention_job_never_advances_the_snapshot_ticket`, `closing_a_session_does_not_cancel_a_retention_job`, `a_landed_autosave_after_a_failure_retries_once_and_an_old_failure_does_not` (two landed writes after one failure: one retry), `a_stale_attempt_result_does_not_change_the_record`, `a_writer_that_cannot_take_the_job_fails_the_record_at_once`, `a_panic_in_a_retention_job_fails_the_record`, `every_quit_route_waits_for_retention_and_drains_its_results` (menu, close button, system request, lost graphics device, UI panic), `quit_asks_for_a_pass_refused_in_this_run_and_not_for_one_found_on_disk`, `try_again_in_the_quit_question_retries_and_quit_anyway_keeps_the_description`, `cancel_after_the_save_question_returns_to_the_app_with_records_unchanged`, `a_live_journal_failure_is_rebuilt_on_the_writer_before_retention` (header, append, mark and flush failures: the description names the pending reconstruction at Stop; the complete journal written by the stage holds exactly the captured events and marks; the rewritten description names it and keeps the partial journal, byte-identical, as material), `a_crash_before_the_midi_stage_commit_keeps_the_midi_known_incomplete` (the partial journal a newline-terminated prefix of ten records, a header alone, a cut-off line, missing: each stored and offered unavailable with "its MIDI was not fully saved before transit stopped", never complete and never "No MIDI was recorded"; the salvage copy present when the partial journal opens), `an_uncommitted_reconstruction_output_is_never_read_as_complete` (crash recovery of an autosave listing the `-complete` name: with a pending description, known incomplete; with no description and no kept folder, read as cut off), `recovery_by_the_original_journal_path_with_a_pending_description_is_known_incomplete` (a recording autosave names the original journal, a newline-terminated prefix that reads as complete, and a pending description lies beside the take files: known incomplete, never complete), `a_committed_reconstruction_keeps_its_standing_after_its_description_is_removed` (stored, the description removed by the stored result, then a surviving autosave naming the `-complete` journal recovered: complete, from the kept folder's manifest), `a_damaged_description_makes_the_midi_unavailable_for_every_reader` (crash recovery, placement of the tagged entry and retention: unavailable with the reason, never the journal's own result), `the_midi_stage_runs_without_a_registry_entry_an_autosave_root_or_preferences` (a failing registry write, no settings folder, preferences off: in each the complete journal is written and the description committed), `a_failed_midi_stage_keeps_the_events_and_retries`, `discard_is_disabled_while_captured_midi_is_only_in_memory` (an injected MIDI stage failure: Discard disabled with the row text and Store Again enabled, also in a `NoFolder` record; Store Again with the fault cleared commits the journal and Discard is enabled; quitting instead asks the lose-MIDI question), `a_description_never_written_is_written_by_the_next_retry` (an audio-only refusal whose description write fails; the fault cleared; a save: the description and the entry are written and the record is not ended or `Missing`), `a_description_removed_outside_transit_makes_the_record_missing` (a record holding no events), `a_record_holding_midi_whose_description_disappears_rewrites_it_and_is_never_missing` (an injected MIDI stage failure, then the written description removed outside transit: the row keeps Store Again enabled and Discard disabled; Store Again with the fault cleared writes the complete journal and a fresh description naming it as complete, the record is never `Missing`), `quit_asks_the_lose_midi_question_for_every_record_holding_events_whatever_its_state` (a `Failed`, a `NoFolder` and a `Damaged` record, each holding events after an injected MIDI stage failure: the lose-MIDI question names all three), `a_missing_record_without_events_disables_store_again_and_discards_its_entry_only` (a `Missing` record from launch, and one that became `Missing` in this run after its stage committed: Store Again disabled; Discard removes only the registry entry, or nothing when it has none, and ends the record; no other file changes), `a_known_incomplete_discard_survives_a_restart_and_original_journal_recovery` (a pending description found at launch, with a surviving crash folder whose recording autosave names the original journal, a newline-terminated prefix that reads as complete: Discard rewrites the description with `discarded` set and every other field unchanged, then removes the entry; a crash injected between the two leaves an entry that the next launch removes with no record; after a restart there is no record and no row, opening the session registers nothing, cleanup leaves the description and its folder; recovering the crash folder by the original journal path reads the MIDI as known incomplete, never complete, and the new refusal's description keeps the pending standing; the same Discard of a pass whose standing is complete removes its description), `a_recovery_refusal_with_an_untrusted_journal_never_opens_it`, `a_description_that_cannot_be_written_keeps_the_events_and_the_stage_writes_the_journal_then_the_description`, `quit_with_unwritten_midi_asks_the_lose_midi_question_and_waits_for_a_running_stage`, `without_a_settings_folder_a_saved_session_pass_is_found_on_open` (preferences off, the session saved before recording: refuse, quit; a run with a settings folder: nothing at launch, found and registered when the session opens, Store Again, stored, one offer), `without_a_settings_folder_an_unsaved_session_pass_is_not_listed_later` (preferences off, the session unsaved at the refusal and saved afterwards: the quit detail says "transit will not list it again"; a later run opening the saved session lists nothing; the description and take files stay where they were recorded), `a_temporary_root_never_says_stored_and_keeps_its_files_at_shutdown`, `cleanup_never_removes_a_folder_holding_an_owned_file` (each deletion path with a take file, the journal, the description and a resume folder inside the folder it removes), `cleanup_never_relies_on_discovery` (an unregistered description, an unreadable one, and a crash folder whose pass's unregistered description lies in its take files' folder: each deletion path removes nothing of them; a search that fails part way removes nothing; the same crash folder once its pass is stored or discarded is released, unless a discarded description names it as material), `an_unreadable_registry_skips_launch_cleanup_and_says_so_once`, `saving_the_origin_session_while_its_pass_is_owned_leaves_the_material_unchanged`, `discard_of_a_non_pending_pass_is_disabled_while_storing_and_removes_only_the_entry_and_description`, `a_failed_discard_keeps_the_record_and_says_so` (entry removal failing; description removal failing after the entry; for known-incomplete MIDI, the discarded rewrite failing, and the entry removal failing after the rewrite; in that last case the record is a recovery refusal holding a snapshot whose retention failed, and with the fault cleared a successful save and then an autosave write landing after a newer reported failure submit no retention job, Store Again is disabled, the quit question does not name the record, and the discarded description stays byte-identical; a later Discard retry removes only the entry and ends the record), `a_stored_pass_whose_description_cannot_be_removed_says_so`, `a_launch_window_discard_stopped_by_a_kept_recording_keeps_its_row`, `a_second_launch_against_a_held_instance_lock_exits_without_touching_anything` (the lock held by another handle: the startup decision is "already running" with the message text, with and without a session named; the registry, every description, pass file and file in the settings folder byte-identical afterwards; no log file attached and no preferences read; the output is standard error with no message box for a `--control` launch and one started from a console, and the message box otherwise), `an_instance_lock_error_is_not_taken_for_a_running_transit` (the settings folder a file, read-only, and an injected `TryLockError::Error`: the run starts, keeps no registry, does no launch cleanup, says it once, and a refusal is `NoFolder` with "the settings folder could not be locked"), `a_crashed_instance_leaves_a_lock_the_next_launch_takes` (the handle closed without `unlock`: the next launch takes the lock; the lock file is never removed), `a_failed_registry_write_changes_neither_the_list_nor_the_file`, `cleanup_holds_the_owner_guard_from_its_check_to_its_removal` (a deletion path stopped by a hook after its check, inside the guard; a description write for a pass in that folder started on another thread reports through a hook that it waits for the guard and has written nothing until the removal ends; the reverse order: a description write stopped inside the guard, then a deletion whose check runs after it and removes nothing), `a_damaged_description_is_listed_and_removed_only_by_discard`, `a_session_switch_during_storing_stores_the_refused_snapshot`, `two_refusals_are_stored_in_refusal_order`, `the_original_journal_and_take_files_survive_every_owner_state`, `a_recovery_refusal_is_stored_with_its_crash_folder_identity`, `a_refused_place_again_changes_nothing_and_keeps_the_owner_and_listing` (Place Again, Place on New Tracks: no new step, no relisting, document, history and messages unchanged), `an_undone_record_step_does_not_change_what_is_stored` | the description written after the job is queued (the crash-after-refusal test finds nothing); launch scanning folders (the registry-only test lists the unregistered description); the entry removed before storage (the restart test offers nothing); the record released on failure (the restart test offers nothing); the manifest written before the snapshot (the crash-step test offers an incomplete pass); the entry and description kept after storing (two offers); release decided by `validate` (the unavailable round trip test fails); a retention that stores into the snapshot ticket (the ticket test fails); the MIDI stage run on the UI thread (the UI-thread test counts an extra write); Restore into any open document (the origin test lists the pass in the other document); "stored" said at the refusal (the message test fails); every landed write a retry (the event test counts attempts); the partial journal retained when the events were held (the reconstruction test fails); a deletion path without the owner check (the cleanup test finds a file gone); Discard enabled while storing (the discard test publishes after discard); Discard enabled while events are held (the MIDI-in-memory test ends the record with the events); the second launch continuing past the held lock (the settings folder test sees a log file or a changed byte); a lock error taken as another running transit (the error test exits); the instance lock file removed at shutdown (the crash test finds it gone); the registry list changed before the write returned (the failed-write test sees the entry); the owner guard released between check and removal (the guard test sees the description written before the removal); a never-written description taken as removed (the retry test sees the record `Missing`); a reader taking the journal's own result before the description (the original-path test reads complete); the kept manifest's standing ignored (the committed-reconstruction test reads cut off); cleanup checking only the registry (the discovery test finds a folder gone); a pending standing read by what its partial journal looks like (the known-incomplete test stores the prefix as complete); the MIDI stage gated on the registry entry (the registry-failure case has no complete journal); a failed removal reported as done (the failed-discard test sees the record end); the cleanup-only record treated as an ordinary `Failed` record holding its snapshot (the failed-discard test sees a retention job submitted at the save and the discarded description removed when it is stored); the description check applied before the held-events rule (the disappearing-description test sees the record `Missing` and no journal written); the quit question limited to `Failed` and `NoFolder` records (the quit test quits without asking about the `Damaged` record); the description check stopping a `Missing` record's Discard (the entry-only test keeps the record); Discard removing the description whatever its standing (the known-incomplete Discard test reads the prefix as complete); a discarded description registered when its session is opened (the same test lists a row after the restart); a message box shown for a `--control` launch (the second-launch test sees the box) |
| O4 | Partial placement (O.5.6). | Place Audio Only and Place Audio and Readable MIDI on a pass whose MIDI is unavailable. | named when it is dispatched | named then |
| O5 | Recover to New Session for a found pass whose origin session is gone (O.2.9): a new unsaved document at the recorded rate holding the pass's tracks by the inventory, with a mapping of the recorded track ids to the new tracks that the Kept design's placement and the journal's records both follow. | A row action on such a pass. | named when it is dispatched | named then |
| O6 | Set aside a complete kept folder that fails the storage check (O.2.4): an explicit row action that moves it aside under a new name, never deletes it (it may hold unique material), and stores the pass again. | A row action on a pass whose kept folder could not be read. | named when it is dispatched | named then |

**Order.** Before 2.1: the two changes landed before this, O1, O2, then O3 with the Kept design's installment 4;
together they are S.9's prerequisite 4 and meet the S.9 test above. O1 is also 2.5's prerequisite (a converted
take's identity across repeated recovery). O4, O5 and O6 may land after 2.1, and after the window. O1 and O2 touch
disjoint files (O1: `io/recording.rs`, `autosave.rs`, `midi_journal.rs`, `model/src/unplaced_take.rs`,
`model/src/session.rs`, `io/session.rs`, the host's pass start; O2: `kept_pass.rs`, `kept_pass_check.rs`, `kept_pass_place.rs`)
and may run in parallel.

**Gates.** Each installment runs the landing gates of the contributing guide; O1 and O3 change the shared
placement and recovery path, so their builders run the full workspace test before review. The tests of O3 that
go through the host's quit and frame paths use the existing device-free host harness; none opens a device.

### O.9 The order against swipe installment 2.1 (by delegation)

S.9's prerequisite 4 is met only by O3, which lands with the Kept design's installment 4, so the Kept
Recordings window comes before swipe installment 2.1. This is an ordering decision made by delegation that the
maintainer may overturn. The alternative a judging round named: land final-format storage (O1 to O3 without the
window) plus one explicit command that places a stored pass in the current document, and the window later; it
would need an explicit change to the Kept design's rule that nothing kept is published or reachable before its
installment 4. An interim retention in today's folder format is not an alternative: it needs a second folder
format and a second way of telling offers apart, and its retry (restart and recover a snapshot) loses the edits
(an unlock, a moved clip) that S.11 and S.12 expect a retry to follow.

### O.10 Failure model

What the code gives, and so all this amendment promises:
- **A crash of transit** (a panic that ends the process, the process killed): every write whose call returned is
  on disk, because the operating system keeps what it was handed. A description, a registry or a manifest written
  with `write_atomically` is there whole or not at all (a leftover `.tmp` beside it is ignored). Journal lines
  handed to the operating system are there; a line being written may be cut off (O.5.2). A take file's audio is
  there, its header covering up to one second less (recovery repairs it, as today). The crashed process's file
  locks (the instance lock, its autosave folder's lock) are released by the operating system (O.1.10). The crash
  windows:
  - between a refusal and the description's rename: what was on disk before it, the take files and the journal as
    written, listed as unplaced takes by any autosave that landed after the refusal, with no description;
  - between the description and its registry entry: the description is not registered; O.1.6's scan finds it
    when its session is opened or recovered, and nothing finds it before; cleanup leaves its folder alone because
    it looks there first (O.1.8);
  - before the MIDI stage's commit: the held events are lost and the pass's MIDI is known incomplete (O.2.3); an
    autosave that landed in between lists the complete journal's chosen name in the pass's journal entry, which
    decides nothing stored (O.4.4), and a part-written file under that name is never read as complete and never
    deleted;
  - between the removal of an entry and of its description: an unregistered description of a pass that was
    stored (found stored and removed when its session's folder is next looked at) or discarded (listed again
    then, as O.1.9 allows);
  - between a description's rewrite as discarded and the removal of its entry: the next launch removes the entry
    and makes no record (O.1.6).
- **A transit that hangs** (alive, not responding) keeps the instance lock: every new launch says transit is
  already running until the hung process is ended. No rule here detects a hang.
- **A power loss or an operating system crash:** a synced file's contents survive, but a rename, a creation or a
  removal whose folder was not synced may be lost or undone, in any order the file system allows; journal lines
  and take files' recent audio may be lost too, since they are not synced as they are written. So a description,
  a registry entry or a manifest the app reported written may be missing afterwards, and a removed one may come
  back. "Stored for crash recovery" means stored against a crash of transit, not against a power loss (decided:
  power loss stays outside the guarantee). Syncing
  the folders after each rename and removal would not by itself extend the claim: the journal, the take files and
  the order in which a kept folder is published across files would each need the same audit.
- **What no rule here can keep:** files the user or another program deletes or moves (a pass whose take files
  are gone becomes unavailable, never "stored": the storage check fails); a settings folder wiped or reset by
  hand, which loses the registry (a description in a saved session's recording folder is found again when that
  session is opened; one in an old unsaved recording folder may stay unreachable); a recording folder that cannot
  be written at all (O.1.7); the system's temporary folder emptied by the operating system; two settings folders
  whose runs share a recording folder, and a settings folder synced between machines (O.1.10).

### Supersedes, and what stays

- S.9, part 2 of a refusal: "the pass is handed to its durable owner (prerequisite 4) and offered for retry"
  becomes "the pass is described on disk, registered, and handed to its owner record (O.1) and offered for retry
  once it is stored (O.2.6)".
- S.9, prerequisite 4: "durable, discoverable" is the description and its registry entry (O.1.2, O.1.3, O.1.6)
  with O.10's failure model; "keeps trying to retain it" means the retry events of O.2.8, never a timer; "until
  the user discards it" is Discard (O.1.9); "survives ... a restart" holds for a quit and a crash of transit
  wherever a description could be written; "which every later launch offers" means: listed in Kept Recordings by
  every launch that reads its registry entry (or, for a description without one, when its session is opened),
  and offered for placing once stored; "the running session" is the running app, the description and the
  registry, not the open document (O.1.4).
- S.9, prerequisite 4 is met only together with the Kept design's installment 4 (O.9).
- The Kept design: who supplies the identity (O.4.2), the removal of interrupted folders of a pass a job is
  retaining (O.2.4), the order of new tracks (O.6.2), the two-kinds check (O.6.3), its manifest (O.6.1, O.6.4), the
  kept folder's launch row label (O.7), and a storage check apart from `validate` (O.2.5); its other rules stand,
  including that a kept folder is never deleted automatically, that a refused retry changes nothing, and the
  conditional release of a crash folder after a recovery's retention (which now also runs O.1.8's on-disk check).
- `autosave::discard`'s journal rule and every other deletion path (O.1.8).
- A.4's "does not enter cleanup that deletes a successfully placed or corrupt journal" becomes "does not enter
  the cleanup that deletes a placed journal; a journal recovery cannot use (missing, untrusted, unopenable,
  malformed, unreadable) is never deleted or changed" (O.5.4): no cleanup deletes a corrupt journal any more.
- Round 1 of this amendment: the owner as a record in memory only, its release by Quit Anyway and by a save, the
  save as a destination without an autosave folder, the temporary root counted as durable, "every retry" through
  `place_pass_as` and its relisting, and the known limits of its open points 1 and 2.
- Round 2 of this amendment: finding descriptions by searching folders (unsaved recording folders, the temporary
  `Audio Files`, leftovers' folders, recent sessions), the rule that every path a description names lies in its
  folder, the complete journal written before the description at Stop, the sync of the original journal before
  the description, the sync of the journal header at the latch, `check::validate` as the test for an
  already-stored pass, Store Again restoring into whatever document is open, and Discard while `Storing`.
- Round 3 of this amendment: the registry rewritten whole without a lock; deletion paths checking only records
  and registered descriptions; a partial journal of a pending reconstruction taken by what it reads as after a
  crash; no MIDI stage before the registry entry was written or without a durable root; the storage check
  comparing membership by track and file name alone; the rule that nothing rewrites any file a description names
  (provenance included), which forbade saving the origin session; "two files that transit wrote never share an
  identity"; the `NoFolder` promise "until it is stored or discarded".
- Round 4 of this amendment: several transit processes on one settings folder, with registry transactions under
  `unstored-passes.lock`, the per-pass lock files `pass-{identity}.lock`, the `InUse` state and its row text, the
  record ended "in another transit window", and the two-window tests (replaced by O.1.10's instance lock and
  O.1.8's owner guard); a `-complete` journal read as cut off after its description was removed by storage
  (replaced by O.5.7); the storage check's "audio file present" (replaced by its extent); Discard enabled with
  captured events held in memory.
- Round 5 of this amendment: Discard removing a description whose MIDI is known incomplete, with its stated limit
  that a later recovery reads the journal as for a pass with no description (replaced by the discarded
  description, O.1.9); "the record becomes `Missing` and nothing else is done" (replaced by O.2.8's ordered rule);
  the quit question asked only for `Failed` and `NoFolder` records (O.2.11); the second launch's unconditional
  message box (O.1.10); "none of them cleans up" for runs whose instance lock failed; "`--report` only reads".
- Round 6 of this amendment: a record whose description was rewritten as discarded and whose entry could not be
  removed kept its snapshot and only had Store Again disabled, so O.2.8's automatic retries and the quit
  question's Try Again could still retain it (replaced by the cleanup-only record, O.1.9).
- What stays: A.4's text and string, the two-part refusal of S.9, S.11 and S.12, 2.5's contract, and the
  behavior of the two changes landed before this.

### Delegated decisions (the maintainer may overturn any)

- O.1: the pass description beside the take files is the durable owner, written at the refusal and found through
  one registry in the settings folder; the record in memory caches it; every deletion checks the place it removes
  on disk first, serialized with publication by one in-process guard; released only when stored or discarded.
  Alternatives: the open document owns the pass and a save stores it; the description in the autosave root;
  searching folders for descriptions.
- O.1.10, a product decision made by delegation after judging round 4, changing today's behavior: one transit
  per settings folder under an instance lock; a second launch says so and exits; a lock error is never taken
  for a running transit. Convention and the alternative not taken (round 4's cross-process locks): O.1's Reason.
- O.2: retention runs as its own job kind on the autosave writer, after the MIDI stage, in the Kept design's
  publication order; a storage check without a document decides "stored"; retries on events (a save, the disk
  taking autosaves again, Try Again, Store Again), never on a timer; a found pass is stored only from a document
  that lists it or its origin session; quit waits for every job and then asks before leaving a pass refused in
  this run unstored. Alternatives: retry on a timer; quit without asking; restore into any open document.
- O.3: without a settings folder in use the pass stays owned and described beside its files, its failed MIDI
  journal still rebuilt, and it is found later only when its saved session is opened. Alternative: a save or a folder picker as the destination.
- O.4: the pass identity is minted when a pass begins and carried by the plan's new `pass_id`; members are matched
  by original index; one listing per pass; a refused retry of a kept pass changes nothing; a session identity
  tells the origin document. Alternative: mint at the refusal and keep matching by path; match the origin by its
  file path.
- O.4.3 (amended 2026-12-08 (2), O1 implementation round): for an inconsistent listing recovery does no work for
  the pass, but the snapshot's own sources load as on every recovery. Alternative: leave the pass's media
  unloaded, with every writer copying it out of the crash folder and the open document depending on that folder
  until a later installment's instance lock.
- O.5: trust and completeness are separate; a live pass whose journal failed is rebuilt from the events in memory
  on the writer thread before retention, in every run; an uncommitted rebuild leaves the MIDI known incomplete; a
  pass whose expected MIDI is unavailable stays whole and unplaced;
  partial placement is a later, user-started task with the preconditions above.
- O.6: one ordered track inventory, made at the refusal; a track with both audio and MIDI is damage for both
  targets.
- O.7: the strings, with "stored for crash recovery" as the only words that say a pass is durably kept.
- O.8: the installments and their tests.
- O.9: the Kept Recordings window comes before installment 2.1 (alternative above).

### Choices for the judging round (sources silent)

1. The autosave writer thread runs retention and the MIDI stage, as its own job kind, not a thread of its own
   (O.2.2, O.2.3). Round 1: accepted.
2. Store Again on a record's row in Kept Recordings (O.2.9), for a found record only from a document that lists
   the pass whole or from its origin session, with the "Restore Kept Recording" step in the second case.
3. A pass whose identity cannot be minted does not start, with "Recording could not start: {error}" (O.4.1).
   Round 1: accepted.
4. The journal entry of a refused pass names the journal the attempt read, at live Stop after a writer failure
   the complete journal's name chosen at Stop (O.4.4). Round 1: accepted for the read journal.
5. The file names `pass-{identity}.json` in the recording folder (O.1.2), `unstored-passes.json` and
   `transit.lock` in the settings folder (O.1.3, O.1.10); the complete journal's name, chosen at Stop, is the
   partial journal's name with `-complete` before its extension.
6. Discard of an unstored pass removes only its registry entry and description, after a question, and is
   disabled while storing and while captured MIDI is only in memory; when its MIDI is known incomplete, the
   description is rewritten as discarded instead of removed (settled after judging round 5) (O.1.9).
7. The date format, the second row line's label of at least eight digits lengthened until unique, and the launch
   row's disambiguation (O.7). Round 1: accepted (full identity internally).
8. An automatic retry with the same error says nothing new; an explicit retry always ends in a message (O.2.7).
   Round 1: accepted.
9. The session identity is given at creation and at a load without one, and renewed by a successful Save As and
   in a Save Session Copy In copy; templates carry none (O.4.6).
10. A second launch says so and exits with status 1, on standard error for a `--control` or console launch and
    in a message box otherwise, and does not bring the running window forward or hand it the file (a later
    nicety, O.1.10).
11. Known incomplete is derived from a pending standing read without the events, not written as a standing, so
    a crash needs no rewrite to establish it (O.2.3, O.5.1).

Decided by the judging rounds (no longer open): the registry entry is removed before its description (round 3:
accepted; a crash between the two leaves an unregistered description that the next look at its folder
settles); the origin session is matched by session identity, not by path (round 3: accepted with the lifecycle
of O.4.6); power loss stays outside the guarantee (O.10); both disk-contention directions are measured (open
point 2); a complete kept folder that fails the storage check is kept, never deleted, and setting it aside to
store again is later task O6; the autosave writer runs retention (choice 1).

### Rounds 1 to 3

Each earlier round's required changes are in the body and its replaced rules are listed under Supersedes.
Round 1: the identity field, discoverable retry information, captured MIDI, no autosave folder, the temporary
root and the two kinds of refusal (O.3, O.4, O.2.3). Round 2: one registry for discovery, the description's three
kinds of field, MIDI staged on the writer thread, Store Again only from a document that lists the pass or its
origin, the storage check apart from `validate`, and Discard's narrow promise (O.1.2 to O.1.9, O.2.3, O.2.5,
O.2.9); Quit Anyway releases nothing, and power loss stays a stated limitation (O.10). Round 3: cleanup that
looks in what it removes and skips launch cleanup on an unreadable registry, known-incomplete MIDI, the MIDI
stage independent of registration, the storage check compared with the description, and the rewrite rule
narrowed to the recorded material (O.1.6, O.1.8, O.2.2 to O.2.5); its two-window item, answered in round 4 with
cross-process locks, is replaced by one transit per settings folder (round 4, item 1).

### Round 4 responses

1. **Items 1 to 3 and the lock-error half of 4** existed only because two transit processes could share a
   settings folder: one transit per settings folder (O.1.10) removes the registry lock, the pass lock files,
   `InUse` and the two-window rules and tests; registry changes are in-process (O.1.3), and one in-process owner
   guard serializes cleanup's check and removal with every description and registry write (O.1.8). A Stop never
   waits for another process.
2. **A description never written (4):** written by the next attempt, never taken as removed (O.1.7, O.2.8).
3. **MIDI standing (5):** one resolution order for every reader: description, kept manifest, journal (O.5.7,
   O.6.4), with the two tests the judge named.
4. **Stored audio (6):** header and bytes present must cover the promised extent (O.2.5), with a short-audio
   test; a changed extent of a source member is a stated limitation (O6).
5. **Discard (7):** disabled while captured MIDI is only in memory (O.1.9).

The judge's note on the Discard-while-storing test lapses with the two-window tests.

### Round 5 responses

1. **Known-incomplete MIDI survives Discard:** Discard of a pass whose standing is pending rewrites its
   description as discarded, before the registry entry is removed, instead of removing it; every reader that
   meets it reads the MIDI as known incomplete (O.1.2, O.1.9, O.5.7), with the restart and original-journal
   recovery test the judge named. The stated limit is gone, except for a `Damaged` description, whose standing
   cannot be read (O.1.9).
2. **`Missing` precedence:** one ordered rule (O.2.8): held events win, so such a record runs its MIDI stage
   and rewrites its description and is never `Missing`; every record holding events is in the lose-MIDI quit
   question whatever its state (O.2.11); a `Missing` record without events has Store Again disabled and an
   entry-only Discard the check does not stop (O.1.9, O.2.9), with a test for each.
3. **Notes:** the second launch touches nothing once the legacy migration is behind it, and prints to standard
   error without a box for a `--control` or console launch (O.1.10); runs whose lock failed perform no
   launch-time cleanup, while explicit Discard and per-session autosave deletion still run there; `--report`
   writes its report output; the preferences-off control-token write is today's (Context); indirect journal
   readers such as `io::recording::pass_end` are within O.5.7 and audited in O1; the Stop's wait for a removal
   under the owner guard has no claimed bound and is measured (O.1.8, open point 2).

### Round 6 responses

1. **A discarded description is never retained, by any route:** once the discarded rewrite commits and the
   entry's removal fails, the surviving record is a cleanup-only record: it drops its snapshot, permits only
   the Discard cleanup (the entry's removal), and is excluded from O.2.8's automatic retries, Store Again,
   the quit question and its Try Again, and the lasting notice (O.1.5, O.1.9, O.2.7 to O.2.9, O.2.11), with
   the failed-Discard test extended to a save and a landed autosave and its negative control.
2. **Notes:** the broad Discard test is named for its non-pending case; "never a record" names the
   cleanup-only record as its one exception; the three limitations the judge accepted are recorded as decided
   where they arise (O.1.8, O.1.9).

### O1 implementation round responses (2026-12-08)

1. **An inconsistent listing loads the snapshot's sources (O.4.3, amended 2026-12-08 (2)):** the first build of
   O1 met "read nothing" by leaving the pass's sources unloaded when recovery opened the snapshot. Review found
   three ways that lost a converted take through steps that each reported success: a save that named the crash
   folder's copy and then a Discard, an autosave that named it and then a Discard of the older offer, and a
   second transit discarding the crash folder while the recovered document was open. Each fix needed more
   copying in another writer. The rule now forbids the work that changes or resolves the pass (repair, reading a
   take file for the pass, placement, relisting) and lets the open load the document's sources as every recovery
   does, so every writer and deleter behaves as it did before O1.
2. **A recovered copy that could not be loaded** (damaged, or not readable at recovery) is copied byte for byte
   into the session's `Audio Files` by a save, and into its own folder by an autosave and a kept pass's folder,
   so a Discard, or the release of the crash folder after a recovery, no longer deletes bytes a written document
   names. A copy that fails fails the save or the autosave, as a disk-backed source's copy fails a save. This
   corrects behavior older than O1. The open document itself still names the released file, so a later save
   names a missing file; that stays a known defect.

### Cases the earlier change left open, ruled here

1. **A crash during the count-in** was offered as a pass whose MIDI journal is missing although nothing was
   recorded: ruled by O.5.3 (the plan names the journal only after its header is written at the latch, or after
   its writer failed).
2. **A zero-byte journal**: with O.5.3 a named zero-byte journal is damage and stays "could not be read",
   unplaced (O.5.4).
3. **A recovered refused pass offered twice** (the crash folder kept for retry, and the recovered session's own
   autosave listing the same takes): the session's autosave is a session row, never an offer of the pass; from
   O3 the refusal is described and stored as a kept folder for the pass's identity with the crash folder as its
   resume folder, and until the Kept design's conditional release removes the crash folder, its row and the kept
   folder's name the same pass by kind (O.4.5) and recovering either never mints a second identity.
4. **A lasting notice** for a pass that is not stored: the state text of O.7, shown whenever the status line has
   no message and no transport state while any record other than a cleanup-only record is `Failed`, `NoFolder`, `Damaged` or `Missing`, and the
   record's row in Kept Recordings (O.2.10); the status message alone ages out.
5. **Task lines proposed by that change** are covered: explicit partial salvage is O4 (O.5.6); the lasting
   notice is O3; the cut-off journal's note is O1 (O.5.2).

### Open points

1. **Power loss** (O.10) stays a stated limitation; reopen if a tester loses a pass to one, with the audit O.10
   names, not folder syncs alone.
2. **Disk contention.** The Stop's writes (the description and the registry, whose rewrite grows with the
   number of unstored passes), and a retention running while a recording runs, compete with the take writer
   (read from the code, not measured). O3's builder measures the time of the Stop's writes with one and with a
   hundred unstored passes in the registry, the longest wait for the owner guard a Stop sees while the writer
   searches and removes a session's autosave folder (the actual stall is reported; it establishes no bound, and
   none is claimed: making that wait bounded would need deferred removal with renewed checks, a separate design),
   and the recorder's lost-input count
   (`Recorder::lost_ms`) in two cases: a retention of a long converted take submitted while a
   recording runs, and a recording started while such a retention is already running. If input is lost in the
   first case, retention jobs wait while a recording runs (the admission rule). If it is lost only in the second,
   a running job is not stopped part way: the loss is recorded as a known issue with the measurement, and making
   the job's copy cheaper is a later change. Both measurements go in the benchmark decisions table. Not a
   blocker.
3. **One writer for autosaves and retention:** a large retention delays the next autosave write by its own
   length. O3's builder measures the delay for the largest retention the tests make and records it; a separate
   thread is considered only if it exceeds the autosave interval several times over. Not a blocker.
4. **A file copied outside transit** shares its original's session identity (O.4.6); if both copies are edited,
   a track id can name different tracks in each, and Store Again's Restore into the other copy could list the pass
   on an unrelated track of the same id. Rare; a known issue, not a blocker.
5. **Old sessions and older builds.** A session without an identity gets a new one at every load until it is
   saved; a pass refused in it, with the document then closed without saving, records an identity no file
   holds, and an older build that saves the session drops the field. Either way Store Again from the origin is
   unavailable ("has changed since") although the origin is still there: a safe refusal, not proof that the
   origin is gone. The routes back are a document that lists the pass whole (O.2.9) and later task O5. Known
   limitation, not a blocker.

## Amendment 2026-12-28: an interrupted recording over a followed clock

**Status:** Accepted by the maintainer on 2026-12-30 after two judging rounds (proposed 2026-12-28, #940).

A recording made while following an external clock ends where following takes the playback away: at the master's
Stop, at a Start with no Stop before it, or where the clock or its source is lost. A Continue ends nothing by
itself. After a Stop a recording without parts has already ended, and while the master runs a Continue moves
nothing. A recording with parts goes on over a Stop or a Start instead (item 5; there are none in shipped
builds). The recording's take files run on past that place until transit has finished them. So the end of an
interrupted one cannot be told from how long its files are, as the end of any other interrupted recording is.

1. **Where keeping recordings over restarts is disabled, recovery places a recording over a followed clock only
   up to a saved end or saved progress.** Its recording plan says that a clock was followed, and has the end
   once it is known: the audio's in samples since the latch, and the MIDI's as the followed clock counted them,
   which differ at another tempo than the session's. Until then the plan is written marked as one that is not
   placed.
2. **While it records, transit saves how far it has come.** At each block the audio thread tells the frame and
   the session position the recording has reached (of one with parts only up to its first Stop or Start, and
   recovery does not read it); it tells them only while the recording goes on, so whatever ends it lies at or
   past them. The host reads both, hands the MIDI journal's lines to the file, and then gives both to the
   autosave's thread at most once in 250 ms. That thread appends one line to `recording-reached.jsonl` beside
   the plan, about 80 bytes, not synced, as the journal's lines are not.
3. **Recovery without a written end places the recording up to the newest line,** the audio and the MIDI each by
   its own figure, as it places one that ended there, and says so. A take whose file holds less is placed with
   what it holds. What came after the newest usable saved line is not placed. The host hands over progress at
   most once in 250 ms, but a delayed or missing write can leave a longer interval unplaced. The audio of
   what is not placed stays in the take's file, past the clip's edge. Its notes are never moved to the end: when
   the journal holds any, a copy of it is kept beside it and listed with the session, since recovery deletes the
   journal it placed.
4. **With neither, a recording whose plan says that a clock was followed is not placed:** the files and the
   journal are kept and listed, with the reason (A.4). This includes a recording interrupted before the first
   host look after its latch, or before any usable progress line reached the file. Its audio can be imported by
   hand; nothing in transit places the MIDI of a kept journal yet.
5. **Exactly one owner is responsible for ending a recording across the master's Stop or Start.** Without parts
   the audio thread ends it at that event. With parts the boundary records describe the parts and say when the
   recording is over, and the host ends it then, or when the musician does. A part is one stretch of a recording
   that is kept over its master's restarts. A recording has parts if and only if boundary records are installed
   for that pass and its first part began at a followed latch. It cannot acquire parts later.
   - *With parts,* the records say where each part ends. They close, and the recording is over, when the master
     does not start again within two seconds, when it has started again too often, when the source is
     withdrawn, or when the audio output fails. Where recordings are kept so, the plan does not say that a clock
     was followed, items 1, 3 and 4 do not apply, and recovery places a recording with parts by its parts.
   - *Without parts,* the audio thread says where it ended, once. No part is recorded.

   Only where following stops the playback is it asked whether the recording has parts. A followed start ends
   whatever the transport still records, without asking; that is nothing when following stopped the playback
   first, as it does at a Start with no Stop before it.

   **In shipped builds this rule is inert.** Keeping recordings over restarts can be switched on only in test
   builds. So no recording has parts, and the rule reduces to what the rest of this amendment says: the audio
   thread ends every such recording. Switching it on is a decision of its own.

   **Required before it is switched on:** a recording without parts that can end at a followed boundary must use
   the saved-end recovery rules of items 1 to 4, or the transition exposing it to that boundary must be refused.

A line names its pass, so one left by an earlier pass is not used; one a crash cut off is passed over for the
line before it. An older build does not know the lines and keeps such a recording without placing it, by the
mark in the plan. The lines are apart from the plan because writing the plan writes the whole session with it,
synced, and apart from the MIDI journal because a recording of audio alone has none.
