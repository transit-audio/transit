//! Realtime playback through the system audio device (cpal: CoreAudio, WASAPI, ALSA/Pulse/
//! PipeWire via ALSA, JACK, WebAudio).
//!
//! [`Player`] owns prepared plans, bounded action ingress and Main-thread plug-in
//! handles. The callback borrows its anchored audio state and never prepares or
//! reclaims a session. Requests return admission identities; [`Player::poll_notices`]
//! and recovery frontiers report application or refusal. Position follows consumed
//! output frames. Native clock fitting runs independently of the UI.
//!
//! Call [`Player::idle`] on the creating thread for plug-in service and reclamation,
//! and drain notices regularly to return request credits. The explicit silent
//! fallback preserves elapsed frame debt without claiming a hardware clock.
//!
//! Main mix channels follow SMPTE/WAV order; fewer device channels fold to stereo
//! using ITU-R BS.775. Plug-ins and editor/state handles remain Main-owned through
//! callback quiescence.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod action_lane;
pub mod backend;
mod band_limited;
mod delivered;
pub mod device_clock;
pub mod devices;
pub mod external_probe;
pub mod hardware_probe;
pub mod heard;
pub mod input_source;
pub mod live_controllers;
pub mod loop_probe;
pub mod midi_capture;
pub mod monitor_path;
pub mod onset;
mod open_log;
pub mod pipewire;
pub mod plan_bridge;
pub mod player;
pub mod preview;
pub mod publication;
pub mod realtime_render;
pub mod record;
pub mod render_measurement;
pub mod reopen;
pub mod scheduling;
pub mod system_audio;
pub mod telemetry;
pub mod timeline_map;

#[cfg(test)]
mod no_machine_scan_tests;

#[cfg(test)]
pub(crate) use backend::cpal::OutputCallback;
pub use devices::{AudioConfig, Backend, LoopbackCalibration};
pub use player::ButtonEvent;
#[cfg(any(test, feature = "test-hooks"))]
pub use player::KeptForTest;
pub use player::{
    ActionResult, CountIn, MapMsg, MidiInputs, MidiTake, PlayedMidi, PlayedNote, Player, PlayerCommand, PlayerError, PlayerNotice, SlotLoad,
    StartFailure,
};
#[cfg(any(test, feature = "test-hooks"))]
pub use player::{Clock, Deferred, Factory, PluginTestHooks};
pub use player::{EditorOpened, LoadedIn};
pub use player::{KeptEvent, KeptNews, RecordingOver};
pub use player::{MapHeard, MapSpec};
/// What a reopen holds of the device's links between the old Player and its replacement
/// ([`Player::snapshot_links`]).
pub use transit_audio_backend::LinkSnapshot;
/// How a backend's output stamps know the output delay ([`Player::output_provenance`], ADR 0072
/// rule 2.15).
pub use transit_audio_backend::OutputProvenance;
pub use transit_midi_io::TRANSPORT_CAPACITY;
pub use transit_plugin_host::{HiddenWindows, LoadPhase, RELOG_EVERY, StuckCall, loading_text, seconds_text};
/// ADR 0018 F.2 (macOS): the process main thread becomes the plug-in main thread, and the UI frame
/// runs what other threads queued for it.
pub use transit_plugin_host::{
    adopt_main_thread as adopt_plugin_main_thread, in_nested_loop as plugin_main_thread_nested, run_main_thread_jobs as run_plugin_main_thread_jobs,
    set_main_thread_wake as set_plugin_main_thread_wake,
};

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use transit_mix::{MAX_CHANNELS, StripMeter, itu_stereo_fold};
use transit_model::{Session, TrackId};

/// The realtime audio thread marker lives in the mix engine, which carries it into the strips it
/// renders on worker threads; the cpal callbacks here set it.
pub use transit_mix::{mark_audio_thread, on_audio_thread};

/// Meter values for the UI.
#[derive(Debug, Clone, Default)]
pub struct MeterSnapshot {
    pub tracks: HashMap<TrackId, StripMeter>,
    pub main: StripMeter,
}

/// Plugin states read from the live instances: `(track, slot or INSTRUMENT_SLOT, state)`.
pub type PluginStates = Vec<(TrackId, usize, Vec<u8>)>;

/// A parameter edit made in a plugin's own editor: `(track, slot, param id, value)`.
pub type EditorEdit = (TrackId, usize, String, f32);

struct Shared {
    position: AtomicI64,
    /// The fingerprint of the tempo map `position` is a sample of ([`TempoMap::fingerprint`]; 0
    /// before the first plan with a tempo change), published with it under `position_seq`.
    position_map: AtomicU64,
    /// Odd while the audio thread writes `position` and `position_map`: a reader takes the pair
    /// only between two equal even values ([`Shared::publish_position`], [`Shared::read_position`]).
    position_seq: AtomicU64,
    /// The output frame the transport's timeline has consumed to (`Timeline::next_output`),
    /// stored beside `position` at each consumed-progress publication, which occurs at render
    /// boundaries, including zero-progress calls, and at the end of each conversion chunk:
    /// unlike the position it never wraps, so the
    /// control side counts a recording's laps from it exactly (#522).
    output_frame: AtomicU64,
    playing: AtomicBool,
    /// Speed × 1000.
    speed: AtomicU32,
    /// A hosted plug-in's editor is open (set by the UI thread each frame): the engine keeps
    /// running while stopped, because such GUIs initialise and sync through `process` calls.
    editors_open: AtomicBool,
    /// Options > Monitor Armed Tracks (per machine, on by default): the callback reads it each block.
    monitor_armed: AtomicBool,
    metro: Metro,
    /// Mono, Dim, Ref, the monitor levels and the published loudness (#366).
    monitor: monitor_path::MonitorControls,
    /// Tests only: the audio thread's next actions service applies nothing (one atomic swap at the
    /// top of every `service_actions` call), as if every command submitted so far reached the lane
    /// just after it.
    #[cfg(feature = "test-hooks")]
    skip_actions: AtomicBool,
    /// Clock follow: the cycle Play would loop now, kept current by the host every
    /// frame; the callback loops it while following (ADR 0043 follow amendment 5.6).
    follow_cycle: FollowCycle,
}

/// The host's wanted cycle for the callback while following (clock follow slice 3): a sequence
/// lock written by control only, read by the callback without waiting (a read that overlaps a
/// write returns nothing and the callback keeps the last cycle it read).
#[derive(Default)]
struct FollowCycle {
    /// Odd while control writes.
    seq: AtomicU64,
    /// Bit 0: a cycle is wanted.
    present: AtomicU64,
    start: AtomicI64,
    end: AtomicI64,
    /// The host's local Play requests while following (slice 4, ADR 0043 follow amendment 5.8):
    /// counted; the callback joins a running master at the first boundary after a new one.
    joins: AtomicU64,
    /// The sessions the host opened in place of another one (#928), counted: where following stopped
    /// before a new one is of the session before it. Written after `resume`.
    sessions: AtomicU64,
    /// Where the host's session stands, in its samples: where a master's Continue resumes in a session
    /// that replaced another one and was not followed yet.
    resume: AtomicI64,
    /// S7, a punch-out while following: the record-off that ended a pass latched at a followed
    /// position, applied while following played: its ticket's sequence (0: none, or a write under
    /// way) and the FOLLOWED session sample of the frame it was applied at, the MIDI's end (the
    /// audio's is the receipt's frame). Written by the callback only.
    record_off_ticket: AtomicU64,
    record_off_sample: AtomicI64,
    /// The host follows a source under Transport and Clock (its master owns transport), the source
    /// present or missing: a Record from stopped waits for the master's Start even while no
    /// follower runs. Written by control every frame.
    owned: AtomicBool,
    /// The host follows no clock (Transport and Clock is not in force): whatever the ingress worker
    /// still publishes about a followed source is of a source the host gave up, and the callback
    /// adopts none of it. Written by control every frame and before it submits a transport
    /// command, so a command never meets the follow state of the settings before it.
    released: AtomicBool,
}

impl FollowCycle {
    /// Control: the wanted cycle (none: Cycle off or an empty range). Stores only a change.
    fn set(&self, cycle: Option<transit_time::Range>) {
        if self.read() == Some(cycle) {
            return;
        }
        let seq = self.seq.load(Ordering::Relaxed);
        self.seq.store(seq.wrapping_add(1), Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Release);
        self.present.store(u64::from(cycle.is_some()), Ordering::Relaxed);
        self.start.store(cycle.map_or(0, |c| c.start), Ordering::Relaxed);
        self.end.store(cycle.map_or(0, |c| c.end), Ordering::Relaxed);
        self.seq.store(seq.wrapping_add(2), Ordering::Release);
    }

    /// The wanted cycle; `None` when the read overlapped a write.
    fn read(&self) -> Option<Option<transit_time::Range>> {
        let before = self.seq.load(Ordering::Acquire);
        let (present, start, end) = (self.present.load(Ordering::Relaxed), self.start.load(Ordering::Relaxed), self.end.load(Ordering::Relaxed));
        std::sync::atomic::fence(Ordering::Acquire);
        (before.is_multiple_of(2) && self.seq.load(Ordering::Relaxed) == before)
            .then(|| (present & 1 == 1 && start < end).then_some(transit_time::Range { start, end }))
    }

    /// Control: whether the master owns transport (a source followed under Transport and Clock,
    /// present or missing).
    fn set_owned(&self, owned: bool) {
        self.owned.store(owned, Ordering::Relaxed);
    }

    /// The callback: [`FollowCycle::set_owned`]'s latest value.
    fn owned(&self) -> bool {
        self.owned.load(Ordering::Relaxed)
    }

    /// Control: whether the host follows no clock.
    fn set_released(&self, released: bool) {
        self.released.store(released, Ordering::Relaxed);
    }

    /// The callback: [`FollowCycle::set_released`]'s latest value.
    fn released(&self) -> bool {
        self.released.load(Ordering::Relaxed)
    }

    /// Control: another session begins, at `at`.
    fn begin_session(&self, at: transit_time::Samples) {
        self.resume.store(at, Ordering::Relaxed);
        self.sessions.fetch_add(1, Ordering::Release);
    }

    /// Control: where the session stands ([`Self::resume`]).
    fn set_resume(&self, at: transit_time::Samples) {
        self.resume.store(at, Ordering::Relaxed);
    }

    /// The callback: the sessions begun so far, and where the current one stands (read after the count,
    /// so never a place of the session before the one counted).
    fn session(&self) -> (u64, transit_time::Samples) {
        let sessions = self.sessions.load(Ordering::Acquire);
        (sessions, self.resume.load(Ordering::Relaxed))
    }

    /// Control: a local Play while following (the join's request).
    fn request_join(&self) {
        self.joins.fetch_add(1, Ordering::Release);
    }

    /// The callback: the local Play requests made so far.
    fn joins(&self) -> u64 {
        self.joins.load(Ordering::Acquire)
    }

    /// The callback: the record-off of the pass `ticket` (its sequence, never 0) was applied at
    /// the followed session sample `sample` (the ticket cleared, the sample, then the ticket: plain
    /// stores, never a wait).
    fn set_record_off(&self, ticket: u64, sample: transit_time::Samples) {
        self.record_off_ticket.store(0, Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Release);
        self.record_off_sample.store(sample, Ordering::Relaxed);
        self.record_off_ticket.store(ticket, Ordering::Release);
    }

    /// Control: the followed session sample the record-off of the pass `ticket` was applied at;
    /// `None` when the newest one published is another pass's, none is, or the read overlapped a
    /// write.
    fn record_off(&self, ticket: u64) -> Option<transit_time::Samples> {
        let before = self.record_off_ticket.load(Ordering::Acquire);
        let sample = self.record_off_sample.load(Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Acquire);
        (ticket != 0 && before == ticket && self.record_off_ticket.load(Ordering::Relaxed) == ticket).then_some(sample)
    }
}

impl Shared {
    /// The audio thread publishes the transport position with the fingerprint of the tempo map it
    /// is a sample of (a sequence lock: plain atomic stores, never a wait).
    fn publish_position(&self, position: i64, map: u64) {
        let seq = self.position_seq.load(Ordering::Relaxed);
        self.position_seq.store(seq.wrapping_add(1), Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Release);
        self.position.store(position, Ordering::Relaxed);
        self.position_map.store(map, Ordering::Relaxed);
        self.position_seq.store(seq.wrapping_add(2), Ordering::Release);
    }

    /// The position and its map's fingerprint as one pair (control side: retries while the audio
    /// thread is between its two stores, a few instructions). `None` when every one of
    /// [`POSITION_READ_TRIES`] reads overlapped a write: an audio thread that was suspended or
    /// ended between its two stores never completes it, and the reader must not wait for it (the
    /// caller keeps the last pair it read, [`player::Player::position_and_map`]).
    fn read_position(&self) -> Option<(i64, u64)> {
        for _ in 0..POSITION_READ_TRIES {
            let before = self.position_seq.load(Ordering::Acquire);
            let pair = (self.position.load(Ordering::Relaxed), self.position_map.load(Ordering::Relaxed));
            std::sync::atomic::fence(Ordering::Acquire);
            if before.is_multiple_of(2) && self.position_seq.load(Ordering::Relaxed) == before {
                return Some(pair);
            }
            std::hint::spin_loop();
        }
        None
    }
}

/// How many times the control side reads the published position before it gives up on a
/// publication that stays half done ([`Shared::read_position`]). A live audio thread finishes its
/// two stores within a few instructions, so a retry or two is all a running output ever costs;
/// the bound is the one the follow slot's reader uses.
const POSITION_READ_TRIES: usize = 16;

/// The click's level and the record count-in, shared between Main and the audio thread. Plain
/// atomics: neither side allocates or waits.
struct Metro {
    /// Linear click trim, as `f32` bits.
    gain: AtomicU32,
    /// Project samples of the count-in still to play; 0 when none is running.
    count_in_left: AtomicI64,
    /// Length of the running count-in, in project samples.
    count_in_total: AtomicI64,
}

impl Default for Metro {
    fn default() -> Self {
        Self { gain: AtomicU32::new(1.0f32.to_bits()), count_in_left: AtomicI64::new(0), count_in_total: AtomicI64::new(0) }
    }
}

/// What the status line says when a driver asked to be reset ([`OutputTrouble::ResetRequested`],
/// and the input's [`record::Trouble::Device`] for the same request).
pub const RESET_REQUESTED_TEXT: &str = "ASIO driver asked for a reset; reopen the device";
/// What the input's trouble says when the backend's watchdog found the driver had stopped calling
/// back (the output's is [`OutputTrouble::Stalled`]).
pub const DRIVER_STALLED_TEXT: &str = "the ASIO driver stopped calling back; reopen the device";

/// What stopped the audio output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputTrouble {
    /// A block panicked; the output stays silent.
    Bug,
    /// The device went away.
    Gone,
    /// The device stopped asking for audio while playing, or (ASIO) the backend's watchdog found
    /// the driver had stopped calling back.
    Stalled,
    /// The driver asked to be reopened (ASIO `kAsioResetRequest`, or its rate changed under the
    /// stream); the output is silent until the device is reopened.
    ResetRequested,
}

/// How the audio output is doing, for the UI.
#[derive(Default)]
struct Fault {
    telemetry: telemetry::Counters,
    /// A block panicked: output stays silent from then on.
    failed: AtomicBool,
    gone: AtomicBool,
    /// The driver asked for a reset (set with `gone`, which silences the output).
    reset: AtomicBool,
    /// The backend's watchdog found the driver had stopped calling back (set with `gone`).
    driver_stalled: AtomicBool,
    /// Blocks so far, to tell a device that stopped asking for audio.
    beats: std::sync::atomic::AtomicU64,
    /// The UI has been told.
    reported: AtomicBool,
}

impl Fault {
    /// What stopped the output, once.
    fn trouble(&self, stalled: bool) -> Option<OutputTrouble> {
        let trouble = if self.failed.load(Ordering::Relaxed) {
            OutputTrouble::Bug
        } else if self.reset.load(Ordering::Relaxed) {
            OutputTrouble::ResetRequested
        } else if self.driver_stalled.load(Ordering::Relaxed) {
            OutputTrouble::Stalled
        } else if self.gone.load(Ordering::Relaxed) {
            OutputTrouble::Gone
        } else if stalled {
            OutputTrouble::Stalled
        } else {
            return None;
        };
        (!self.reported.swap(true, Ordering::Relaxed)).then_some(trouble)
    }
}

/// The input a player opened with its output (`Backend::capture_with_render`).
enum HeldInput {
    /// None: the input opens on demand, through the backend that serves the output
    /// ([`player::Player::open_input`]).
    No,
    /// The input, while the player holds it (`None` while the UI has it). Boxed: a recorder is
    /// far larger than the other variants.
    Held(Option<Box<record::Recorder>>),
    /// It could not open with the output (or the ASIO device has no inputs), and must not open
    /// later while the output runs.
    Failed(String),
}

/// How long a playing output, or an input that records, may go without a block before it counts as
/// stalled; and how long the host may not have looked at one and still know that it runs.
const STALL: std::time::Duration = std::time::Duration::from_secs(2);

/// True once the block count `beats` has stood still for `STALL` while playing; `seen` is the
/// count last seen and since when, `now` the watchdog's time (the caller's clock).
fn stalled(seen: &mut Option<(u64, std::time::Instant)>, beats: u64, playing: bool, now: std::time::Instant) -> bool {
    match *seen {
        Some((b, since)) if playing && b == beats => now.saturating_duration_since(since) >= STALL,
        _ => {
            *seen = Some((beats, now));
            false
        }
    }
}

/// Whether any track of `s` carries a hosted (third-party) plug-in. Allocation-free: runs on the audio thread.
fn session_has_hosted(s: &Session) -> bool {
    s.tracks.iter().any(|t| {
        t.instrument.as_ref().is_some_and(|i| transit_mix::is_third_party(&i.plugin))
            || t.mixer.inserts.iter().flatten().any(|i| transit_mix::is_third_party(&i.plugin))
    })
}

/// ITU stereo fold-down gains for each main channel of a session.
fn fold_gains(s: &Session) -> [(f32, f32); MAX_CHANNELS] {
    let mut g = [(0.0, 0.0); MAX_CHANNELS];
    let f = s.main_format();
    let sp = f.speakers();
    if sp.len() == f.channels() {
        for (o, x) in g.iter_mut().zip(sp.iter()) {
            *o = itu_stereo_fold(*x);
        }
    } else {
        // Ambisonics: W only, at -3 dB per side.
        g[0] = (std::f32::consts::FRAC_1_SQRT_2, std::f32::consts::FRAC_1_SQRT_2);
    }
    g
}
