# Hosted block: what a hosted plug-in is told it will be given

A contract the code keeps (no ADR: there was no choice between alternatives). Code:
`crates/playback/src/player/hosted_block.rs`. Clock contract: [ADR 0017 annex](../../adr/0017-clock-contract-annex.md).

- **What is told.** Every hosted plug-in (VST3 `ProcessSetup.maxSamplesPerBlock`, CLAP `activate`'s
  `max_frames_count`, an Audio Unit's maximum frames per slice) is prepared for the device's *hosted
  block*: the most frames one `process` call can carry on the open device. Built-ins keep the
  engine's buffers (512, `RenderTarget::max_block`, unchanged).
- **When.** At device open, from the buffer the driver runs (`achieved.period`, JACK's settled
  quantum), before any hosted instance is submitted (`device/open.rs` → `RuntimeControl::follow_device`
  → `Handles::service`'s factory through `prepared_block`). Until the buffer is known (the silent
  runtime, a JACK rebuild pending, cpal with a default buffer): 512. A buffer or rate change is a
  device reopen: a new Player, instances made again from their captured state and told the new
  size. A latency or I/O restart of a live instance keeps the size it was told.
- **The bound** (N device frames, q = session rate / device rate, speed 1):
  - Equal rates: the converter's position is always a whole frame, so a callback's block is at most N.
  - Other rates: the reader reaches `R = 16·max(1, q)` frames past a position, and the frame that asks
    for a block sits at or before the block's frame 0, so a block ends before `(N − 1)·q + R`.
  - Bound: N, or `ceil((N − 1)·q + R) + 1`; never more than 512. 128 frames: 134 (44.1 kHz session
    on a 48 kHz device), 157 (48 on 44.1), 287 (96 on 48). A 1,024 or 2,048 buffer: 512.
- **The render cap.** The bound is also the most frames one render carries
  (`plan_bridge::Audio::render_cap`): what the converter would render longer (speed other than 1,
  a phase left fractional by a speed change, a callback longer than the reported buffer) is
  rendered as several shorter blocks. Cost: the per-block overhead (plan service, MIDI dispatch,
  render-worker wake) once per extra block, about 2x blocks at 2x speed and 4x at 4x; the per-frame
  work is unchanged. Equal and unequal rates at speed 1 render the same blocks as before.
- **Never more than told.** The VST3 and CLAP hosts split a longer call (as before), count it on the
  audio side and warn from the instance's main-thread service: at once, then at most once per 1,000
  service calls (`transit_host_common::oversize`). The plug-in host's proxy asserts it in debug
  builds (`plugin-host/src/hosted.rs`, `within_prepared`).
- **Offline renders** (bounce, export, freeze) prepare their instances for the render's own block
  (`RangeRender`'s target) and hand none a longer call. `processMode` stays realtime there too.
- **Log lines.**
  - At open: `hosted plug-ins: at most 128 frames per process call (device buffer 128 frames at
    48000 Hz, session 48000 Hz)`.
  - At every preparation or activation of an instance: `plug-in prepared: id=<id> max_block=128
    frames sample_rate=48000 Hz mode=realtime latency=<L> samples`.

  L is what the plug-in reports at that size; the plan compensates it.

Tests: `crates/playback/src/player/hosted_block.rs`, `player/audio/tests/hosted_block.rs`,
`hosted_prepare.rs`, `player/device/tests/hosted_block.rs`, `hosted_fixtures.rs` (the VST3 and CLAP
fixtures through the Player), `crates/vst3-host/tests/max_block.rs`, `crates/clap-host/tests/max_block.rs`,
`crates/mix/src/offline_block_tests.rs`.
