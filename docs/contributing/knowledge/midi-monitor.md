# MIDI Monitor

Window > MIDI Monitor (issue #91): every message from every open input port, routed or not, and
every message transit sends to an output port, plus the "MIDI" LED at the right of the transport
bar. Input side: `midi.md`; output side: `midi-output.md`; thread rules: `audio-thread.md`.

## Shape

| Piece | Where | Thread |
|---|---|---|
| Input tap | `Mon::tap` in `crates/playback/src/player/ingress.rs` | ingress worker (never the OS callback) |
| Output tap | `Worker::send` in `player/midi_out/worker.rs`, right after a successful send | output thread |
| Rings, element, clock readout slots, activity counter | `player/monitor.rs` | both producers; the UI reads |
| Clock follower: sync lane drain, estimator, display rule, readout | `player/follow/` | ingress worker |
| Player API | `Player::set_midi_monitor`, `take_midi_monitor`, `midi_activity` | UI |
| Window, decoder, filters, copy, LED | `crates/ui-studio/src/midi_monitor.rs` | UI |

## The ring

One `rtrb` SPSC ring per direction, 4096 elements, allocated in `Hub::new`. Element `MonitorEvent`
(24 bytes, `Copy`): `host_ns` (the runtime's host clock; inputs carry the callback's arrival time,
outputs the send time), `sysex_len`, `sysex_id`, `port` (the ingress input id, or the output thread's port
index), `dir`, `channel` (`NO_CHANNEL` for system messages), `status`, `data1`, `data2`. A separate
preallocated payload ring per direction carries the first 64 SysEx bytes, associated by direction
and nonzero `sysex_id`. Payload and event are admitted together or both dropped. A full ring drops
the event and bumps a counter per direction; the window shows it.
The window samples transport position when draining a frame while playing, and samples UTC wall-clock time while stopped (Z suffix). If the system clock is unavailable, elapsed host time is the fallback. A row keeps that display time across later stops and seeks; copy/report
use the same value; reports also preserve original `host_ns`. This is a receipt-frame transport snapshot, not historical event-position
mapping across seeks or loop wraps.

## Thread contract

The producers do no allocation, locking, logging or blocking for the monitor: a `Copy` struct
into a preallocated ring, a few relaxed atomics. No monitor rows are produced while the window is closed
(`Tap::enabled`), and the ingress worker runs no monitor work (`Mon::watch`) then. SysEx capture is gated by the
monitor being on: the ingress worker sets a per-port atomic that the OS callback reads once per `F0`, so with the
monitor off the callback only counts dropped SysEx bytes, as before the monitor. Switching on discards stale captures
and rebaselines the drop and truncation counts so the first frame is clean. The ingress worker reads input in the order it
pops it. A port with no admitting route is read without being popped (`for_each_pending`), so a
route attached later keeps its backlog; such a port is trimmed only past 512 pending events, all of
them already shown. While the monitor is on, `Native::service` opens every present input port with
no routes, and closes the extra ports when it goes off: the only change to what transit opens.
Routing, delivery and echo are unchanged (tests: `monitor_shows_an_unrouted_port_and_leaves_routing_alone`).

## What is not an event

- **Clock (0xF8)** reaches the clock follower (ADR 0043 amendment 2026-12-10 (2), installment 3a):
  the input callback offers every Clock of every attached port to the port's own sync lane
  (`transit_midi_io::ClockPulse`, 2048 entries, with a per-port clock ordinal), and the ingress
  worker drains it every step, monitor open or not, into `player::follow` (the estimator of the
  record's item 2: a robust fit of the stamps against the count, its restart rules, lock and the
  displayed tempo). Each snapshot goes into the input's slot (`follow::Slot`, single-slot latest
  value); `Hub::input_rate` turns it into a `ClockView` at the reading time: Waiting, Acquiring or
  Locked, the shown tempo to 0.1 BPM, `(measuring)` while the display window is short, and Waiting
  with the last measured tempo once more than one beat has passed since the last pulse. A Clock
  becomes an event only with "Show clock pulses". A sent Clock follows the same option: both taps
  ask `Tap::admits`, so a sync output's 24 pulses a beat are not captured while it is off (test
  `the_monitor_lists_a_sent_clock_only_with_clock_pulses_shown`).
- **Active Sensing (0xFE)** is filtered by the backend and counted; the worker turns the counter
  moving into "Active Sensing present" (2 s window).
- **SysEx** never enters the playable input ring. A separate 64-message ring stores the first
  64 bytes and saturated total length for each complete or status-interrupted message. Capture
  spans callback chunks, excludes interleaved realtime bytes, and retains the first callback's
  host timestamp. An unfinished message remains pending until completion or another status.
  Ingress drains at most 64 captures per port per step. The monitor row and report show total
  length and the prefix, marked when truncated. Capture-ring losses join the input drop count;
  truncated-message counts are shown separately (including truncated captures subsequently
  dropped). Counters are accumulated once while monitoring; playback routing is unaffected.
- Start, Continue, Stop, Song Position and the rest are ordinary single rows.

## Header LED

`Hub::activity` counts every input message except Clock and Active Sensing, whether or not the window
is open (it is lit by the ports open for routing; with the window open, by all of them). The UI
reads the counter once per frame; `Led::level` lights it on a change and fades it linearly over
120 ms, so a stream reads as steady and one tap as a blink. Clicking it opens the window; the
tooltip is the last port and message.

## Window

Filters (saved in `ui.json` with the window state): direction, devices, channels, type chips, text
(matches the decoded text and hex). Port header lines: state, tracks, msg/s, Clock tempo and lock
state (`Clock 120.0 BPM, Locked`; `Clock 126.3 BPM (measuring), Acquiring`; `Clock Waiting, 120.0
BPM (last measured)`; `Clock Waiting`), Active
Sensing, "no data in N s" after 10 s. Rows: time, direction, port (colored dot), channel, decoded
message, hex. Hovering a note or CC row highlights the same number. Pause freezes the view while
rows keep arriving (the count is shown); Follow pins to the newest; Learn catches the next input
message in large type, scrolls to its row once and flashes it for 1.5 seconds using the UI frame
clock. The caught row temporarily bypasses filters and Pause so it remains inspectable; Follow
waits until the spotlight is dismissed. Clock rows are their own class (`Class::Clock`), listed
only with "Show clock pulses" and not by the Real-time chip, which covers the other system
messages; rows captured while the option was on are hidden when it goes off. `State::shown` is
the one list the window draws, and Copy last 100 lines and Copy report take their rows from it,
so a copy holds what the window shows under the filters, the clock option and Pause (test
`the_report_and_copy_hold_what_the_window_lists`). Both put plain text on the clipboard. Closed header lines distinguish failed opens from disappeared ports; disappeared ports
remain visible and a reopening replaces their closed line. Direction uses the existing Lucide
ChevronDown and OpenEditor icons beside the In/Out text, honoring the glyph guard.
Bounded to 5000 rows.

## Log to File (#805)

`midi_monitor/log_file.rs`. A toggle in the window writes the rows to
`<settings>/logs/midi-monitor-<UTC stamp>.log`, one new file per run (`create_new`, a `-2` suffix
within the same second), never appended to.

**The tap is the UI-thread drain, not a producer.** `midi_monitor_feed` already takes at most
`PER_FRAME` events per ring per frame and builds the rows; `State::ingest` hands each row's
`report_row` text to `Logger::line`. The ingress worker, the output thread and the OS callback gain
nothing: no allocation, no lock, no wait; they push into the same preallocated rings as before. The
one producer-side difference is the taps' Clock switch (`tap_clock`: the window's option or a log
running), two relaxed stores per frame, so a Clock reaches the ring and the log whatever the window
lists; `ingest` keeps a Clock the window does not list out of the rows, the rates and Learn.
`Logger::line` is `try_send` into a bounded `sync_channel` (`QUEUE_LINES`, 16384): never blocks, a
full queue counts the line (`queue_lost`). A writer thread owns the file, a `BufWriter` flushed when
the queue is empty.

**Where lines can still be lost.** (1) A ring holds 4096 events; the drain takes 1000 per ring per
frame (60 frames a second), so a burst past 4096 between two drains, in practice a UI stall of
seconds at a thousand messages a second, is dropped by the ring and counted in `dropped`.
`State::note_ring_drops` hands the log the drops since it started. (2) The queue is full because
the disk is slower than 16384 lines. Both counts go into the file where seen ("-- Events lost so
far") and into the footer, and the window shows them (`log_file::notice`).

**Stops.** Toggle off, window closed (`midi_monitor_feed` sees `open` false), quit (`begin_close`),
the size cap (`MAX_BYTES`, 64 MB; the writer writes a note and stops, the next frame ends the log),
a write error (`Status::failed`). `Logger` also finishes on drop. The header is built from `Facts`
and passes `Redaction`; it never prints the log's own path (test
`the_header_lists_what_a_troubleshooter_asks_for_and_nothing_that_names_the_person_or_machine`).

**Review round (2026-12-12).** The OS name is read once on a detached thread (`OsName`; a file read on
Linux and macOS, `cmd /C ver` on Windows) and the header carries what is known when a log starts, so no
start, stop or quit waits on a probe; the writer runs no helper program (a test reads the source).
The end reason travels in the queue (`Msg::End`) behind the lines, so the footer cannot lose a race.
Flush and create errors fail the log with the system's reason (window and status line). `Redaction`
(user, home, computer name) runs in `Logger::line` on the UI thread and on the header. The computer's
name comes from the environment, `/etc/hostname`, or on macOS (no `HOSTNAME`, no such file) the
three names in the system preferences file, read once when a log starts (path and XML form not yet confirmed on a
Mac; `plist_computer_names`, read capped at 1 MiB, a `warn` line in transit.log when nothing is found, no helper
process). The owner in a computer name of the form "<Owner>'s <model>" (a straight or curly apostrophe followed by `s`
and a space; three characters or more) is replaced like the user name. The profile folder's name counts as a user name
(unless it has no letter). `Redaction::apply` is one pass over the original text (`redaction.rs`): every name's matches
are found first, overlapping matches merge into one span, and each span is replaced once, by the placeholder of the
longest name inside it (a tie goes to the computer name, then the home folder, then the user), so no order of names can
leave a fragment; a property test with a seeded generator and an oracle with an independent matcher holds that. User names and owners
match as substrings (missing an identity is worse than damaging a gear name); computer names match whole words (a
15-character computer name, the Windows limit, also takes the rest of the word), and a letter beside one that lies inside
another hidden name does not block the match: a user name or the home folder ("aliceBatcave" hides both), or another
computer name that is itself kept. Computer names are kept by the greatest fixed point: all start kept, and one is dropped
while a neighbor letter is covered by nothing still kept, so names glued only to each other ("BatcaveRobin") all stay hidden,
while a plain letter at either end of such a chain ("xBatcaveRobin") keeps the whole chain, and a word made only of
overlapping copies of one computer name is hidden. The header has a "Hidden names" line
(`Redaction::hidden_names_line`: the kinds hidden, never the names; the kinds too short to hide; and a sentence when the
computer's name was not found). The header
states the filters, time column, `host_ns`, Middle C and SysEx rules and names the audio device.

**Retention (maintainer, 2026-12-12).** Logs are deliberate, individually capped captures: nothing
prunes, ever (test `starting_a_log_never_deletes_or_truncates_an_existing_file`). The only deletion
is the user's "Clear old logs…" (`midi_monitor/log_clear.rs`): regular files directly in the logs
folder named `midi-monitor-*.log` (`is_monitor_log`), never the running log, behind the chrome's modal
that states the count, the size and that it cannot be undone. `delete_with` re-checks every path, so a
caller cannot widen it; a failure is listed in the result. The count on the button comes from a worker
thread (`poll_old_logs`); the modal's list is read fresh when the button is clicked. Show in folder is
enabled whenever there is a settings folder and makes the logs folder when absent.

## Extending

A new message kind: add its decode to `describe` and a row to the table test
`every_message_class_decodes`. A new filter: a field in `Filters` (with `#[serde(default)]`), a
branch in `passes`, a row in `filter_combinations`. A new tap point (a later slice: the track insert
variant) takes a `Tap` from `Hub::new` and follows the contract above.
