# MIDI output

A MIDI or instrument track can send its MIDI to a hardware or virtual port instead of its hosted
instrument (#61). Input side: `midi.md`; clocks: `clocks.md`; device layer:
[ADR 0012](../../adr/0012-midi-device-layer.md), decision 5.

## Model and command

- `Track::midi_output` (`crates/model/src/midi_output.rs`): `Internal` (the default, not written to
  the file) or `External { port, channel, offset_ms }`. The port is stored by backend, name and
  ordinal plus the backend's stable id when it has one (WinMM interface path). Channel is
  `as_recorded` or 1 to 16. The offset is clamped to ±500 ms when read, since files are hostile.
- `midi.output` (`crates/engine/src/cmd/midi_output.rs`): one undo step for any number of tracks;
  omitted fields keep their values. UI: the "Out" button at the end of a MIDI strip's input row
  (`crates/ui-studio/src/midi_output.rs`). The arranger track header shows the same destination as a compact chip (state dot, port and channel; red when the device is missing, label hidden at narrow widths) that opens the same picker (#69).

## Routing rule: instead of, not in addition to

An external destination replaces the hosted instrument for that track. Clip notes and controllers
go to the port; the instrument receives only note-offs, so switching destination mid-note cannot
leave a voice stuck. Live input on an armed or monitored track is echoed to the port and does not
reach the instrument, but it is still captured for a MIDI recording, so a MIDI track with no
instrument can record. Track mute and solo silence the port (note-offs still pass), for clips and
for live input alike: both read `transit_mix::external_silent_at` (the track's own mute, an active
muted group around it, a muted active VCA on it or on such a group, each by its button or its Mute
lane at that position, or soloed out; the mix's gate gives the same answer for every track, ADR 0058
decision 6), clips at each event's own sample and live input through `Destination::silent`, resolved
at the playhead once per `Native::service`. Live input
on a silenced track also passes a controller's return to rest (pitch bend at center; mod wheel,
channel and poly pressure at 0); clips do not. Track
automation lanes do not generate MIDI CCs today, so there is nothing of theirs to forward; clip
controllers (CC, pitch bend, pressure, program) are sent.

## Threads

| Thread | Does | Never |
|---|---|---|
| Audio callback (`player/audio/external.rs`) | Per block, visits the clip events of external tracks (`transit_mix::external_midi_events`) and pushes stamped copies into a preallocated SPSC ring | Calls into `transit-midi-io`, allocates, locks, blocks |
| MIDI ingress (`player/ingress.rs`) | Pushes live input of echo routes into a second ring as soon as it pops it | Waits on the output thread |
| MIDI output (`player/midi_out.rs`, `transit-midi-io` sends) | Owns every `OutputHandle`; sorts events by deadline; sends; tracks held notes; polls ports | Runs on an audio thread (counted in `audio_thread_sends`, tested) |
| Main | Sends the destination table on each `Player::service`, the panic on Stop and All Notes Off; reads the status | Sends MIDI |

Ring full: the event is dropped and counted; the last 256 slots are kept for releases.

## Timing model

For each block about to render, the audio thread takes the block's first render frame, maps it
through the converter phase to an output-device frame (`Phase::lead`), and maps that frame to host
time H through the device clock map (`ClockMap::frame_to_host`, ADR 0017). While no map is valid,
it falls back to the host time at callback entry plus the frames between, which is early by the
device's output latency. The mix holds every software path back by its delay compensation A
(the plan's device latency: Main's arrival plus the master inserts, `MixEngine::latency`), so a
bare MIDI-out track's `H(block)` also adds `A × ns_per_session_sample`: its MIDI for a sample goes
out when the mix plays that sample, and a synth heard outside the plan stays with the delayed mix
(ADR 0020 decision 2; before, a MIDI-out track was early by A whenever a plug-in added latency). A
track that holds an External Instrument does not add A (`external::Block::host_for`): its return
comes back through the plan, which compensates it. Each event gets
`H(block) + offset_in_block × ns_per_session_sample` at the current speed. The output thread
sends it at `H + destination offset`.

- **Deadlines never go backwards per track.** A is read on every block, so it can drop while a
  note sounds (a latent insert removed or bypassed, a manual latency lowered, another External
  Instrument's port lost). A note-off stamped with the new A could then fall due before its
  note-on stamped with the old one, and the synth would hold the note. The output thread clamps
  each playback event's deadline to the latest one already queued for that track
  (`Track::last`; equal deadlines keep arrival order), so for at most the drop in A events bunch
  at the old instant instead. Notes that fall inside that window right after A drops are held to
  the previous deadline and may be shortened. Stop, the panic and a destination change reset it; a
  wrap or locate release sets it to the release instant, so the next lap goes out on time. The
  clamp never holds an event more than 2 s past now (`CLAMP_CAP_NS`), so one bogus far-future
  stamp cannot stall a track.

- The audio is rendered ahead of presentation, so events usually arrive at the output thread
  before their instant. A negative offset larger than that lead cannot be honored: the event is
  sent at once and counted late.
- The output thread sleeps until 0.3 ms before the next deadline (high-resolution sleep, at most
  1 ms at a time, which also bounds echo polling) and yields for the rest. Expected thread jitter
  is well under 1 ms on an idle machine; the OS MIDI driver and USB add their own. A send more than
  2 ms late is counted (`late`, `max_late_ns`, in the Out button's tooltip). Hardware accuracy is
  not established by the fake-backend tests; it needs Derek's hardware check.
- Echo ignores the offset and goes out at once. Its latency is the ingress worker's wake plus the
  output thread's poll. The ingress worker parks without polling and the input callback unparks it
  after publishing (#62), so only the output thread's 1 ms loop remains. The worker records
  callback-to-pop latency (`Counters::latency_last_ns`, `latency_max_ns`).
- With no external destination the thread parks between port polls (4 per second, for the
  picker's list) instead of waking every millisecond.
- The output thread runs at normal priority; promoting it is a follow-up if jitter under load
  matters.

## Safety

- **Stop** (the audio thread's transition, plus a direct panic from `Player::stop`): scheduled
  playback is dropped; every held note gets a note-off, held pedals go up, then Sustain off
  (CC 64 = 0) and All Notes Off (CC 123) on every channel the port was used on. Notes that waited for an opening's
  state (up to 6 ms of them) are dropped with the rest and not reported: Stop ends every note, so none is missed. Playback notes queued behind
  a bank select or program can have waited as long as a state's reading: those are reported (`forget_openings`). A
  loop wrap reports them, because playing goes on.
- **Loop wrap and locate** (#47's rule): at the jump instant (plus A on a bare MIDI-out
  destination, as its notes carry it, plus each destination's offset) the notes playback holds end; events scheduled at or after it are dropped (a locate discards its
  rendered-ahead block); the new lap or position starts again every note that sounds across it
  (`chase`). The same chase runs at play start.
- **A silent track becomes heard while playing** (#888: its Mute, a group's or a VCA's released, a Solo elsewhere
  released, the track activated): its state is chased before its next note, on the channels its clips wrote, quietly (what
  the port was last sent is not repeated). A note whose onset was silent stays silent when the track is heard midway through it,
  and gets no note-off; only a locate, a start or a loop wrap starts the notes that sound across it. A note that began while
  the track was heard goes on through the silence to its own end. When a sent and an unsent note share a pitch, an end goes to
  the note that began where the ending one began (`Sent`, `ends` in `player/audio/external.rs`). One place decides it, for every cause: `player/audio/external_hearing.rs`. It compares each hardware track's
  silence with the last part's; a Mute lane silences by position (`external_silent_at`, `mix/src/external_mute.rs`), and the block is
  played in parts cut where the lanes change (`next_edge`). The chase is `ExternalChase::start_heard` (`mix/src/chase_heard.rs`).
- **That track pays for its state, not its neighbors** (`midi_out/opening.rs`): its restorations carry `YIELDS`, go behind
  everything else due on the port and one at a time, each only when nothing is on the wire. `Kind::Opened` names the track
  whose notes wait for them. A value a neighbor wrote later replaces the owed one; a neighbor's bank select or program
  waits for the owed bank and program group, whole, and everything of later arrival on that port and channel waits behind it,
  whichever track it is of. That wait is bounded by what was already due ahead of the program on that wire: the
  message leaving, every group owed on its channel, and each note of the opened track that was due before it and needs an
  earlier group. On DIN (320 us a byte; a full group is 14 bytes): 5.44 ms for a message and a group, 6.40 ms with one such
  note, 8.32 ms with three, 10.88 ms with two groups and one note; 3.52 ms with the usual group of 8 bytes and no note. What
  other channels have due meanwhile adds its time. So a neighbor's program can go more than 6 ms late: it is late, not
  withheld, except at a limit (below). While the audio side is still reading the state, the group has not come: `Kind::Banks`
  (`player/audio/external_banks.rs`) names the channels, and a bank select or program waits there as behind a group owed. It names a
  jump's channels too, for live input only: the chase keeps the clips' programs (`hold_program`), and a clip's own bank select
  ends the wait, with what live input had waiting withheld and reported (`clip_selects`). A loop shorter than a port's reading takes it up
  again in the next lap (`mix/src/chase_aside.rs`). The opened track's own note that would start more than 6 ms late is withheld and adds nothing.
  Each value is owed once, at most 4,096 on a port. Past that the notes that keep older values are withheld, then the oldest
  groups are given up together with the programs that need them and the notes behind those (`shed`, `give_up_groups`), reported:
  no program goes on another bank at that limit. What the output refuses with 16,384 events scheduled or waiting is remembered for
  the channel (`midi_out/refused.rs`): a program without its bank and a note without its program are withheld and reported until the
  missing one goes out again, or a jump or a Stop. Its notice says so (`WithheldWhy::PatchRefused`), and comes from the output thread,
  not through a ring. A clip's bank select or program the ring refuses holds its track back to the end of the block's part, and it is
  opened again (`Banks::miss`); the report of a note so held back goes through that ring and can be refused too. **Known defects, not
  limits:** a note can still sound on another patch, unreported, in the cases known so far. They are items 1 to 11 of the list in
  [ADR 0071](../../adr/0071-midi-controller-chase-and-same-time-order.md), all open on
  [#931](https://github.com/transit-audio/transit/issues/931). Items 1 to 6 need a full queue: the ring full to its last slot when a bank is to come (`Banks::tell`);
  a program handed over by a track before the one whose bank select is refused, or live input
  before that track is opened again; a live bank select or
  program refused by live input's ring (the push in
  `ingress/pump.rs`) or by the input port's (`offer` in `midi-io/src/ring.rs`); and one the output refused, then forgot at a jump
  (`jump_refusals`) or a Stop, where a clip's
  counts too for what is played live before the next start. The notice warns of those two. A track that leaves the port hands on what another opened track waits
  for, never a held pedal (CC 64, 66, 67, 69 at 64 or more), which nobody would lift.
  At its old place the note-offs and pedal-ups go at the instant it leaves, on a saturated port too, and a press owed or waiting
  goes nowhere (`vacate`). A note that waits there is withheld and reported. The entry stays only for a waiting bank select or
  program and the controllers that queued behind it (`still_queued`); one that waited ahead of it is dropped.
  Other channels never wait for more than the message on the wire. A jump's restorations go as before, in one pass.
- **A silent track's clips** end only what the track sent: a note-off if its note-on went out, a pedal-up (CC 64, 66, 67, 69) if
  a value above 0 of its own did, a half pedal (1 to 63) included, from the clips or a chase (`Held::pedals`, `holds_pedal` in
  `player/audio/external.rs`, by output channel). The
  claim on a pedal ends at value 0, not at the first value below 64, so a half-pedaling instrument gets the whole way up. CC 120,
  121 and 123 are not sent. Anything else would end what a neighbor on the port and channel holds, or cancel what it is owed.
  Limits, both on a shared channel: a pedal at rest between 1 and 63 is still the track's, so the ups after a later, unsent press
  go out; and so does the up of a chase's press the output skipped because the port already had that value. A jump
  lifts only a pressed pedal (64 or more), and Stop also sustain, so the claim on one resting between 1 and 63 is kept over them
  (`Held::released`, `Held::stopped`) while the track plays at the same port and channel. A 0 still waiting at the output is discarded by
  Stop, and by a jump when its block was rendered ahead and taken back; the claim comes back (`Held::up_at`, `Held::discarded`). At Stop a 0
  due less than `LATE_NS` (2 ms) ago counts as discarded, for the audio side cannot know; if it did go out, the clip's
  values from 1 to 63 and its next 0 go out once more in the next silence. Limit: a locate past the clip's 0 in the silence sends no 0;
  and a press discarded that way counts as sent, so a half pedal under it is no longer the track's and, once muted, its 0 is held back (#931).
- **Live input on a silent track** (`Worker::echoes`, the one answer, in `midi_out/worker.rs`): sent are the key-up of a key the
  echo holds, the up of a pedal it holds (`PEDALS`: CC 64, 66, 67 and 69, tracked for each origin and channel), and a controller's return
  to rest. Every release (Stop, panic, jump, move, end of the live route) lifts the pedals it finds held. What is not sent does not wait, hold a note back or stand for an owed
  value. The rule itself is `sends_live`; `end_echo` asks it of the input that waits when a live route ends. Limits: a
  pedal pressed in the silence and let go after the unmute still sends its up;
  live notes never wait for restored state (`owes` asks it of clips' notes only),
  so a key played in the few milliseconds after an unmute can sound on the channel's earlier state. Known defects on #931 (items 10 and 9 of ADR 0071's list): a program
  played in the silence is dropped; and a live bank select already out when an opening's group leaves is replaced by the group's bank,
  which a live program after it then selects from.
- **A block's cuts are shared** (`PARTS`, eight parts): what counts is the different samples in one audio buffer where any hardware track's
  silence changes (many members of a group at one sample are one). Past the seventh a mute is still on time. A
  track silent when that last part begins (also if it missed nothing), or with an event in a later silence, is held back to the
  buffer's end: its notes that begin while it is heard are withheld, reported as `WithheldWhy::Toggled`, and the next buffer
  restores the state (`missed` in `player/audio/external.rs`).
- **Rig check, open:** does the synth cut, change or leave a sounding note when a program change or sustain-off reaches its
  channel (an unmute on a channel another track is playing, and on a track that held a note through its silence)?
- **Same-time order** (ADR 0071 C1): at one sample a track's clips send note-offs and clip-end releases, then controllers
  (bank select CC 0, then CC 32, then program, then the rest in stored order), then note-ons, then polyphonic key pressure
  (it belongs to a sounding note), to the instrument, the MIDI
  effects and an external port alike (`same_time_rank`, applied by the sort in `sorted_events`). A note whose on and off
  round to one sample keeps on-then-off.
- **Clip end** (#94): a pedal (CC 64, 66, 67, 69) that a clip's last event on a destination channel leaves down gets value 0
  at the clip end (`visit_clip_events`, in the note-off rank, so the next clip's down at the same sample follows it; looped
  clips count every cycle). Overlap rule: the destination's pedal belongs to the clip that wrote it last, so only that clip's
  end releases it; a later write by an overlapping clip (an up, or a down it releases itself) supersedes. Writes are compared
  per destination channel (ADR 0071): channel 1 for every recorded channel on an internal instrument, the resolved channel on
  an external port. Live input is a separate source and the instrument's OR keeps its pedal. Limit: two clips writing at the
  same sample are not told apart.
- **Destination change** (port or channel, or back to internal): the track's held notes end on the
  old port, then Sustain off and All Notes Off on the channels that track used. That is while stopped.
- **Destination change while playing** (#888, `midi_out/table.rs`): the table follows the plan the audio side plays, not
  control. `plan_bridge` writes each plan's destinations in the `MapBook` before it publishes the plan; `External` pushes
  `Kind::Plan` at the first block of each plan; the output changes there. The place left keeps its own entry until the
  instant of the change, then gets the note-offs and pedals it is owed and no All Notes Off. Live input alone follows
  control at once: whether it is echoed, and whether a Mute (a lane's too, at the playhead) or a Solo silences it. Limit: with the transport playing and the device's callback stalled, a new port for live input waits
  for the callback.
- **Echo route revoked** (disarm, monitor off, a MIDI input or channel filter change, the input
  controller unplugged): the key-up can no longer be echoed, so the output thread ends every note
  and pedal the echo holds for that track (note-offs, and each of CC 64, 66, 67 and 69 up), as revoking the source does for
  an instrument. `Native::service` sends `release_echo` for each revoked echo route; the
  destination's `echo` flag (armed or monitored) also releases when it goes false, and while it is
  false a late echo may only end notes, never start them.
- **Route generation** (#69): a revoked route's release cannot catch a note-on whose route check
  came before the revocation but whose push came after (the ingress worker preempted between
  the two). Every echo event carries the echo route generation, read before its route check
  (`Producer::echo_generation`, stored in the event's `delay_ns` word, which echo does not
  otherwise use; 0 means untagged); `Out::release_echo` raises the generation before it queues the
  release. The output thread keeps the release's generation as the track's floor and drops an echo
  event stamped below it (`stale_echo` in the status). Events whose check came after the
  revocation carry the new generation and pass.
- **Releases survive a full control queue** (#69): the control queue to the output thread holds 64
  entries. If the thread is stuck in a driver and the queue is full, `release_echo` and `panic`
  (Stop, All Notes Off, disarm) are not skipped: each leaves a sticky pending request (a panic flag;
  one newest-generation entry per track) that the thread honors as soon as it drains, after the
  queue. The warning stays in the diagnostic log (Main writes it, never an RT thread). Honoring it
  swaps preallocated vectors, so the thread does not allocate.
- **Device loss**: any `PortWatcher` poll (the output thread polls every 250 ms) flags the handle;
  the port is closed and marked missing, held state is forgotten and sends are counted as unsent.
  When the port appears again it reopens and first gets Sustain off and All Notes Off on its used
  channels, with every pedal it was last sent down (`Port::down`: CC 64, 66, 67, 69) going up before All Notes Off: a synth
  behind an unplugged interface keeps its pedals. Limits: a pedal-up the driver took after the device had gone counts as sent,
  and an output thread that ends while the device is gone (the app closed, the audio device reopened) takes what it knew with it. A used port that is missing or failed to open is retried on every poll, so a port an
  old output thread still held (stuck in a driver at a device reopen) opens once it lets go.
- **Exit**: dropping the Player stops the thread, which releases everything on every open port; the
  drop waits up to 500 ms for that and never joins a stuck driver.

## Feedback protection (#99)

A controller that merges its MIDI In to its Out (MIDI thru: the Arturia KeyStep Pro in #99) sends
every echoed message straight back. With a track's input and destination on that one device, a
single key press, or transit's own Sustain off and All Notes Off, went round at the output poll
(about 1 ms per pass) until the app was closed. Three guards, each with its own test:

- **No self-echo by default.** `Native::service` gives each input port its own copy of a track's
  route (`port_routes`): when the port and the destination are one device the route keeps
  capturing for a recording but its `echo` is off. The rule is
  `transit_model::same_midi_device` (one function, tested): same backend, and either the
  backend ids name one device (`device_of_id`: a WinMM interface path up to its `#{class}`
  suffix) or the port names match once a direction suffix is removed (`device_name`: `MIDI In`,
  `Out 2`, `Input`, `MIDIIN2 (x)`, a trailing `MIDI`). Names are compared even when both ids are
  present (the in and out paths of one USB device have not been checked on hardware). Playback to
  the port is unaffected. The per-track opt-in is `Track::allow_echo_to_device` (saved, off by
  default, not written while off), set by `midi.output {allow_echo_to_device}`: the Out menu's
  "Allow echo to this device". `MidiStatus::self_echo` lists the tracks the rule applies to; the
  Out tooltip and the External Instrument card's status row say "Echo back to <device> is off to
  prevent a feedback loop".
- **Channel-mode messages are never echoed.** CC 120 to 127 in reach the track (recording, the
  instrument's own release where it has one) but the ingress worker never pushes them to the echo
  ring. An incoming CC 123 therefore sends nothing to the port: the output thread's echo held state
  keeps its notes, which end with explicit note-offs when the echo route is revoked.
- **Storm detector** (`player/ingress/storm.rs`). Per input port, on the worker, counters only, and
  only while the port has an echo route (no loop can form without one; a port that only feeds an
  instrument or a recording is never watched). In windows of 50 ms of arrival time a window is hot
  above 2,000 messages a second (`RATE`; twice a 1,000-a-second sequencer and under a DIN link's
  3,125), Clock and Active Sensing excluded, or when one identical *returned* message repeats more
  than 250 times a second (`REPEAT`). A message is returned only when the port echoes to its own
  device (the opt-in, `Route::self_echo`) and it matches one of the last 16 messages echoed there
  within 20 ms (`RETURN_NS`): a thru loop returns transit's own bytes once per round trip, so this
  catches a round trip up to 4 ms. NRPN sweeps and relative encoders repeat identical bytes on every
  update; echoed to another device they never count as returned, and NRPN's CC 6, 38 and 96 to 101
  never count even on an opted-in self-echo port (bytes cannot tell a performer from a loop there;
  a loop of those alone is four messages per update and trips `RATE`). Four hot windows in a row
  (200 ms) mute the port: its permits are invalidated at once, Main sees the routes revoked and
  releases what they hold through the usual path (the instrument's notes, `release_echo` on the
  output port), and keeps the port without routes (by key, across a close and reopen) until the
  user re-enables it. A muted port feeds nothing, so a recording from it stops too; the message
  says so. `MidiStatus::muted_inputs` names it and the tracks it feeds; "<port> muted: feedback
  storm detected (recording from it stops too); click to re-enable" is a button in the track's
  MIDI input menu and the External Instrument card's status row (`MutedInput::reenable`). The
  arranger header chip of a track whose echo is held back reads "echo off".

Tests: `crates/playback/src/player/native/tests/feedback.rs` (a fake device whose output is looped
to its own input: the storm forms with echo allowed and the detector off; the default does not
echo; allowed with the detector on, the port mutes, the held note and pedal are released and the
flag is set; a 1,000-a-second stream is never muted; channel-mode CCs are not echoed and an
incoming All Notes Off sends no release), `crates/playback/src/player/ingress/storm.rs` (the
windows on stamped times: dense streams, a flood, a looping message, Clock, bursts, an NRPN sweep at
500 updates a second and encoder ticks at 300 a second never muted, a returned echo muted),
`crates/model/src/midi_output.rs` (the device rule, the opt-in's persistence),
`crates/engine/tests/routing/midi_output.rs`, `crates/ui-studio/src/midi_output.rs`. Escape record:
[E55](../../escapes/E55-midi-feedback-loop-ran-until-the-app-was-closed.md).

## External Instrument (ADR 0020)

An instrument track's instrument slot can hold an External Instrument (`external.instrument`,
`Insert::external`): a hardware synth played over MIDI, its audio returned on an input path. The
MIDI side is this page's destination, unchanged: `Track::midi_output` holds the port and channel,
and every safety rule above applies. The device holds the return path, a gain on the return and
the latency `manual_ms` set by hand; the measured latency is per machine (Measure, below).

- **One timing knob.** While the device is on the track, the destination offset is held at 0:
  `instrument.external` writes 0, `midi.output` refuses a nonzero offset there, and playback reads
  `Track::midi_out_offset_ms` (0 on such a track) even from a hand-edited file. The Out button's
  offset row reads "Latency is set on the External Instrument".
- **Compensation, not early sends.** The device track's notes go out at P(R(S)), the stamp
  above without A (ADR 0020 decision 2: offset 0, not early, not delayed). The strip reads the
  return from the live input and reports C frames at its head (the lookup below), where
  a latent instrument's latency counts, so delay compensation aligns the return at Main like a
  hardware insert's round trip (`crates/mix/src/external.rs`). C is part of A, so the rest of the
  mix (and every bare MIDI-out track) waits for the synth. Were the device's notes delayed by A
  too, the synth would land late by A and raising `manual_ms` would only delay the rest of the
  mix.
- **The card's rows** (`external_instrument.rs`, `Rows`; #96): Out (the track's MIDI port and
  channel: the same setting and popup as the header chip), Return, Latency (the field with Measure
  beside it; Measure is off with the tooltip "Choose a MIDI Out port and a Return first" until both
  are set), the result line under it (Manual or Measured text, Keep at its end), Gain, and a status
  row last for refusals and notices. The Devices row takes the card's height.
- **Missing states.** No audio device, no live input (not duplex), a return path this interface
  does not have, no port chosen, a port the output thread reports missing or failed, or no MIDI
  runtime at all: the strip is silent and reports 0, so compensation does not move. The Player
  follows the port's state (`Player::service`, `follow_external_ports`) and prepares a new plan
  when it changes. The card
  says which: "No audio device", "MODEL D missing: notes are not sent", "Return In 1 is not on
  this interface", "Needs a duplex device", "Not measured: notes sound late by the round trip",
  else where C comes from: "Manual: 19.5 ms", "Measured 19.9 ms on 2026-10-24 at 48 kHz/64", or
  as a warning "Measured at 48 kHz / 64, now 44.1 kHz / 128: measure again".
- **Measure (slice 2, decision 3).** The card's Measure button (and `instrument.measure_external
  {track, action?: start|cancel|keep|status}`) plays one unmeasured warm-up note (200 ms), then 8
  notes 1500 ms apart (note 60, velocity 100, held 100 ms) on the track's channel (channel 1 when
  it sends as recorded), and times each one's onset on the return: about 13 s, never blocking; the
  card shows "Measuring… 3/8" with Cancel. The audio thread does the sending and the recording
  (`crates/playback/src/external_probe.rs`, `ExtProbe`, armed by `Player::start_external_measure`):
  at the first block at or after a note's due frame it pushes the note-on onto the playback ring
  stamped P(R0), as a clip note on the track would be, and remembers R0; it records the return the
  plan reads for each block at its plan frame, as the hardware insert probe does. Each note's
  latency is R1 - R0 with R1 the onset; C is the median. That is decision 2's C, in plan frames.
  The detector and the trial summary are the bench's, moved to `transit_playback::onset`
  (envelope over 0.25 ms, threshold 12 dB over the lowest floor, refined to 10 percent of the
  attack peak); `tools/audio-bench` imports them. The stamp needs the output map: with no valid
  map Measure is refused ("Timing approximate: device clock not settled").
- **Measure refusals.** Before it starts: "No audio device", "Needs a duplex device", "Stop the
  transport to measure.", "Disarm the track to measure: live input would play the synth.", the
  port missing or not chosen, the return not on this interface, the clock not settled, "A
  measurement is already running." The transport cannot start during it. After it: fewer than
  half the notes (or fewer than 3) with an onset within 1 s refuses with "No sound came back on
  In 1 within 1 s. …"; a reference floor or a pre-note window above -20 dBFS, or more than half
  the notes 6 dB over the floor (the run's schedule is fixed, so this stands in for the bench's
  retry), refuses with "The return is not quiet before the note: …"; any attack sample at or above
  -0.5 dBFS refuses with "The return clipped: …". A spread (standard deviation) above 1.0 ms is
  shown with its warning and stored only on Keep. Nothing is stored for a refusal.
- **The alignment guard (#98, E54).** "Input alignment changed during the measurement: measure
  again." refuses a run whose live-input alignment moved. The probe adds the ring's backlog B after
  each plan read to the current note's window and compares the windows' means, refusing a
  difference above half a plan block (at least 2 frames). A single snapshot is not stable on a
  device whose capture runs on its own callback (WASAPI, cpal): it is a sawtooth of up to a
  capture period plus the callback order, which refused every run on hardware. A block that gets
  ahead of the plan and stays still moves the mean by the block. The log line `External
  Instrument Measure at … Hz` in transit.log gives the outcome and each window's mean/min/max B.
- **Note safety in Measure.** Every exit sends the note-off and All Notes Off (CC 123) on the
  channel through the output thread: at the end of the run and on Cancel the audio thread pushes
  them onto the playback ring; on Cancel and on a device loss control also asks the output thread
  to release the track (`Out::release_track`: drops its scheduled playback, ends what it holds,
  Sustain off and All Notes Off), since the audio thread may not run again; a device reopen
  cancels it, and the old Player's output thread releases everything as it exits.
- **Storage and lookup (decisions 4 and 5).** `IoMap.external_latency` in `ui.json`, per device,
  next to and never merged with `hardware_latency`: `{port_id, port_name, ret, rate, buffer,
  frames, spread_frames, notes, measured_at}`, keyed by (port id, else name; return; rate;
  buffer). The open device's buffer reaches the plan as `IoMap.buffer` (set by `Player::set_io`,
  not saved). C is, in order: `manual_ms` at the plan rate (it wins while set; the measured value
  is kept); the measurement of the exact key; the newest measurement of the same port and return
  at another rate or buffer (another rate rescaled by time, 1061 at 48 kHz is 975 at 44.1 kHz),
  labeled "measure again"; else 0 ("Not measured").
- **Renders.** The synth only sounds in real time. A bounce, stems or bounce by path with an
  unfrozen External Instrument and no `mode` is refused, naming both ways out. The Bounce
  dialog asks: "Render in real time", "Render without hardware (offline, faster)" or Cancel.
  `mode: "offline_without_external"` (or the older `without_external: true`) leaves the devices
  out, and the status names the tracks left out. Freeze, flatten and bounce in place of the
  device track itself are still refused (K64).
- **Real-time render (slice 3, [ADR 0027](../../adr/0027-external-instrument-real-time-render.md)).**
  `file.bounce_mix {mode: "realtime", stems?, uncompensated?}`. The engine checks what it can see
  (`cmd::realtime_plan`: the transport, each device's port, return and C) and names the files.
  The app runs the command itself (`finish/realtime.rs`): it adds the device checks (open,
  duplex, no measurement, ports present), then calls `Player::start_realtime_render`, which plays
  from the range start minus max(C, one block).
  - The MIDI goes out exactly as in playback.
  - Each block, after `plans.render`, the audio thread copies Main's channels and each return's
    input channels into `RenderTap`'s preallocated ring (`crates/playback/src/realtime_render.rs`).
    It never waits: a full ring, a jump, an early stop or a change of A fails the capture.
  - The `transit-render-writer` thread places the frames. The mix's sample s is the frame
    rendered at s + A, and a stem's is the frame read at s + C, times the device gain. It writes
    `.part` files and renames them when complete.
  - The Player stops the transport when the capture is complete. Cancel, a failure and a device
    loss also release each device's track through the output thread (`release_track`), and the
    part files are removed before `cancel_realtime_render` returns.
  - The dialog shows "Rendering in real time… bar N of M" with Cancel, and the transport commands
    are refused while it plays.
- **Live playing.** Echo goes out at once; the return is monitored through the strip with no
  added delay, transport running or not.

## Persistence

Saved by port name and id. A session opened where the port is absent shows "device missing" on
the strip's Out button (red, with a warning icon and tooltip) and sends nothing; it connects when
the port appears. A port of another backend (a session from another OS) stays missing. The track
header indicator is a follow-up (`TODO(#61)` in `midi_output.rs`): the header lives in
`arrange.rs`.

## Not in scope

MIDI clock and MTC out, transport messages, SysEx, program change management.

Tests: `crates/playback/src/player/midi_out/tests.rs` (fake backend: order and offset, thread
identity, Stop, wrap, destination change, loss and reconnect, missing at load, echo, exit),
`crates/playback/src/player/device/external_tests.rs` (through the Player: a looped clip to the
port, no allocation in the callback, live echo without an instrument), `crates/mix/src/external_midi.rs`,
`crates/engine/tests/routing/midi_output.rs`, `crates/model/src/midi_output.rs`, `crates/ui-studio/src/midi_output.rs`.
External Instrument: `crates/mix/tests/delay_compensation/external_instrument.rs` (alignment at Main, bit exact; the
missing states), `crates/mix/src/external.rs`, `crates/playback/src/player/audio/external.rs`
(the send chained to the plan: the stamp External pushes, read back as a frame, feeds the fake
return, so the onset lands on the click; a bare track behind a latent master insert),
`crates/playback/src/player/audio/tests.rs` (`external_midi_stamps_move_with_the_mixs_delay_compensation`,
`an_external_instruments_notes_are_not_stamped_with_the_mixs_delay`, fake clock), the
deadline-order and per-kind release tests in `crates/playback/src/player/midi_out/tests.rs`, the
missing-port, failed-port and no-MIDI tests in `crates/playback/src/player/device/external_tests.rs`, `crates/engine/src/cmd/external_instrument.rs`,
`crates/ui-studio/src/external_instrument.rs`. Measure: `crates/playback/src/onset.rs` (the
detector, moved from the bench with its tests), `crates/playback/src/external_probe.rs` (the run
block by block with a scripted synth: median, warm-up not counted, spread, no sound, drone,
clipping, Cancel), `crates/playback/src/player/device/external_measure_tests.rs` (through the
Player with a fake duplex device and a fake MIDI port: the median is C, the port gets nine notes and
All Notes Off off the audio thread; Cancel and a device loss release the note; the refusals),
`crates/model/src/io_map.rs` (the key and the lookup), `crates/mix/src/external.rs` (C in the
plan), `crates/engine/src/cmd/external_instrument.rs`, `crates/ui-studio/src/external_measure.rs`
and `external_measure_tests.rs` (the card: progress, Cancel, the stored key, manual wins, a buffer
change and a rate change, the refusal texts, Keep). Real-time render:
`crates/playback/src/realtime_render.rs` (the tap: window, reach, overrun, jump, stop, late
start, a change of A), `crates/playback/src/player/device/realtime_render_tests.rs` (through the
Player with a fake duplex device and a fake MIDI port, pumped in lockstep: the bounce is the
offline software render plus the return on the grid within one frame, and the stem is at plan
position - C; Cancel releases the held note and leaves no file; an overrun fails with its message;
a device loss; the Player's refusals), `crates/engine/src/cmd/realtime_render.rs` (the engine's
refusals and the plan; the offline mode under both names), and
`crates/ui-studio/src/finish/realtime/tests.rs` (the question's three choices, the refusals shown
before starting, bar N of M, Cancel, the transport refusal, the outcome).
