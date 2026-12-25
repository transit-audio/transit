# Session format

A session is `crates/model` data (`Session` in `crates/model/src/session.rs`), saved as `.transit`
JSON plus an `Audio Files/` folder. Users' work lives in these files. The engine can also read and
write a session as one zip bundle, `.transitz`, holding the `.transit` and its `Audio Files/`; only the retired web app used it (ADR 0032).

## Rules

1. **New fields use `#[serde(default)]`** (and `skip_serializing_if` where an absent value is the
   default), so an old session loads unchanged.
2. **Never `deny_unknown_fields`.** A file written by a newer build must load on the previous build,
   ignoring what it does not know.
3. **Old sessions load, as a guarantee from beta on.** Every session saved from the
   [beta release](../../roadmap.md#beta) on loads in every later build. While transit is alpha the
   guarantee is not in force, and three rules hold instead:
   - Avoid gratuitous incompatibility. The corpus (below) holds sessions saved by released builds, and
     every build loads them unless a documented break says otherwise.
   - A break of the format is intentional and documented: in the record that decides it and in the
     release notes.
   - Alpha never permits silent corruption or destruction of existing session data.

   Rule 2 is separate and holds in alpha too: a new file loads on the previous build.
4. **No silent rewrites.** Unknown or unresolved values (for example route names) are preserved on
   save (`routing.md`).
5. **Hostile input:** treat file contents as untrusted; no panics, bounded allocations
   (`crates/engine/tests/hostile_sessions.rs`).
6. **Runtime state stays out.** Record arm and input monitor are runtime state, not session data
   ([ADR 0011](../../adr/0011-record-arm-and-input-monitor-are-runtime-state.md)).
7. Per-machine settings (devices, paths) belong in `ui.json`, not in the session.

## The corpus and the field rule

`crates/model/tests/corpus/` holds two sessions per release, `v<version>-demo.transit` and
`v<version>-features.transit`, produced by the release's own code (its README says how). The tests
in `crates/model/tests/corpus.rs` load each one with no `load_notes`, check that a save then load
is lossless, and that no JSON key of the old file is missing after a save. **Every release adds
its two files** (`docs/releasing.md`, step 3); existing files are never regenerated. A change to a
serialized type in `crates/model` keeps the corpus tests green, or is a documented break (rule 3),
with a `format_version` bump when an older build could not load the file safely
([ADR 0023](../../adr/0023-session-compatibility-markers.md)). From beta on it needs a migration as well.

**Field rule, enforced by `crates/model/tests/serde_defaults.rs`:** every field of a struct that
derives `Deserialize` is `Option<_>`, carries `#[serde(default ...)]` (or a `skip` attribute), or
sits in a struct with a container-level `#[serde(default)]`. The fields that are required by design
(written by every build since the first release) are the baseline list `REQUIRED_BY_DESIGN` in that
test; a new field joins the code with a default, not that list. The check is a line-based scan of
`crates/model/src`: it reads structs with named fields and skips enum variants and tuple structs,
so a new serialized enum variant with fields still needs the review question "does an old file
load".

## The `needs` marker

`format_version` only gates files this build is too old for (it refuses them). A feature that an
older build would silently drop instead is listed by `Session::to_json` under a top-level
`needs` array (`Session::needs`; today `["clip_loop"]` when any clip loops, ADR 0019). The key is
absent when nothing needs it, so those files are unchanged. Builds that predate the marker ignore
it (rule 2); builds that have it compare each entry with `Session::KNOWN_NEEDS` on load and post one
status message for unknown entries (`Session::load_notes`, shown by `open_session`), then load the
file as usual. It cannot warn from builds that shipped before it existed: an older build still
drops a loop on save (known issue K40). Add an entry to `needs()` and `KNOWN_NEEDS` together when
a new feature would be lost by an older reader, and test a round-trip with and without it.

## Recording timing (#801, ADR 0073 rule 3.1)

A track's recording timing is `mixer.placement`: `"heard"` or `"monitored"`, written only when it
is not `Auto`, so a session that never sets it saves byte for byte as before the field existed and
loads every track as `Auto`. A track not on `Auto` lists `placement` under `needs`: an older build
drops the setting on save, so it warns first. Until ADR 0073's activation nothing reads the field.
The recording plan an autosave holds (`recording.json`) carries each take's latched `placement`
(`shift` 0 until activation) and the MIDI journal's header each armed track's `shifts`; older
readers ignore both, and a plan or journal without them places as before.

## Clip anchor (#554, ADR 0056 decision 5)

An audio clip's content is `{"Audio": {"source", "offset", "anchor"}}`: source frame `offset` is
read at clip time `anchor`, and the clip time around it at the clip's rate (`Clip::source_pos`).
`anchor` is written only when it is not 0. Every clip at rate 1 is stored in normal form (anchor
0, the offset moved instead), and so is a stretched clip that was never split or start-trimmed, so
those sessions save byte for byte as before this field existed. A split or start-trimmed piece of a
clip with a stretch other than 1 keeps its offset and moves its anchor (the fix for #554), writes
`anchor` and lists `clip_anchor` under `needs`; an older build reads such a piece from `offset` at
its start, the wrong part of the file. A loaded anchor outside ±2^46 (only a hand edit makes one) is
reset to 0 with a load note. A clip group file holding a re-anchored clip is written at format
version 2, which builds without the field refuse.

## Sampler patch (#269, ADR 0041)

`Insert::sampler_patch` holds the built-in Sampler's patch (`crates/model/src/sampler_patch.rs`),
schema version 1: populated zones by fixed id, nondefault pads, source references (an absent
`ownership` is managed audio; `referenced` media keeps its path through every save), groups, the
seed, the loop's Auto and Manual marker sets, and the sparse map of nondefault slot controls.
Every field has a default and unknown fields are kept and written back at every level. An unknown
schema version or an invalid patch is kept as its raw object with a load note, plays silence and is
never rewritten. A session with a patch lists `sampler_patch` under `needs`, and
`sampler_slicing_modes` when the patch has a loop. The retired one-sample Sampler (a `sampler`
slot with no `sampler_patch`, its state in `Insert::sample` and 19 parameters) is dropped on parse
(`crates/model/src/legacy_sampler.rs`, ADR 0041 amendment 2026-11-11, #455): the slot gets an empty
patch (seed 1, pad start note 36), `sample`, the 19 ids and the instrument's user pages go, and
so do the lanes, session MIDI mappings and rack macro targets on those ids; one load note per track
and a summary, and the open reads as modified. A patch in any state, opaque included, is never
touched. The old source stays in `sources` and, now named by no instrument, decodes at the session
rate like timeline audio; a source shared with a timeline clip did so for the clip already.

### Kit preset file (#467)

A Sampler kit preset (`.tkit`, `crates/model/src/sampler_portable.rs`) is not a session file but
the same patch serialization: `{"format": "transit-sampler-kit", "version": 1, "kit": ..}`, the
patch with each `sources` entry carrying `file: {path, name, frames, channels, sample_rate,
format}` in place of the session's source id (relative with `/` in or below the kit file's folder,
else absolute). A recall writes new session sources (referenced, or in the missing state with the
kit's recorded facts); the session format itself does not change and no `needs` entry is added.
Unknown fields inside `file` are not kept. The rules are ADR 0041's amendment of 2026-11-11, "kit
presets".

## Device pages (#355, ADR 0047)

`Insert::pages` (instruments and inserts) and `MidiEffectSlot::pages` hold the macro strip's user
pages (`crates/model/src/device_pages.rs`): `{name, slots}` with all eight slots written, `null`
for empty, and the field absent while the list is empty, so sessions without pages are unchanged.
Reading follows ADR 0047 decision 4.2 and never fails: a bad name reads empty, a name is trimmed
and cut to 32 characters, slots pad or cut to eight, a non-string, empty or over-long (past 64
characters) id reads empty, a repeated id keeps its first slot, and pages past the sixteenth are
dropped with one load note per device. A session with user pages anywhere lists `device_pages`
under `needs`. Pages are not freeze material: `Track::freeze_inputs` hashes and compares the slot
records without them, so a pages edit is allowed on a frozen track and never changes its freeze
hash (ADR 0047 decision 4.5).

## Track-height format (#314, slice 1)

[ADR 0044](../../adr/0044-vertical-track-zoom.md) uses the already serialized
`Track.height`, retaining the presets, `Custom(u16)` and `Fit(u16)` with their existing serde
spellings. No new variant, `needs` entry or format-version bump is needed. Both payload variants
read as 24..440 points without rewriting out-of-range payloads merely on load/save. The 16-point
Micro preset was retired with the 24-point minimum track height (#516): its spelling still reads,
as Mini, and is saved as Mini. New tracks
and Reset use Small (46); a missing field defaults to Medium (88). In slice 2, existing Medium files
will visibly change from the old uniform 46-point view to 88, deliberately preserving stored preset
meaning. Existing corpus files remain unchanged and must load, round-trip and draw at those points.
The retired `ui.json` track-height key is ignored, never migrated into the session. Slice 1 implements
the format and commands; per-track drawing remains slice 2. The current arrangement uses uniform
46-point rows.

Drag/wheel previews remain transient UI state and never reach session serialization; one ordinary
command commits the final heights. Saving retains the existing live-state capture and document
path. Automation lane bases remain transient open-session state, skipped by serde, and are not
saved in ui.json or the session.

## Retired features

A feature that is removed leaves old files that still carry it. Its serde variants are gone, so
`Session::from_json` strips it from the parsed JSON before deserializing (`crates/model/src/legacy.rs`)
and posts one `load_notes` line, so the file opens instead of failing. Today that is video (ADR 0031):
a `Video` track, `Video` clip content and the `videos` list are dropped. The corpus holds a
hand-written file for it (`v0.3.2-video.transit`, loaded by its own test, not the lossless round
trip), and `RETIRED_KEYS` in `tests/corpus.rs` names the key the older corpus files have and a save
no longer writes. Add a retired feature to the same pre-pass, with a fixture and a note.

A format change is reviewed like an engine change: the refutation attack list includes format
compatibility both ways. Old sessions load as rule 3 says, and a file written by a newer
build still loads on the previous one (`../evidence/refutation-review.md`).
