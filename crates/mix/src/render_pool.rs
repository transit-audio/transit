use super::*;

std::thread_local! {
    static AUDIO_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Mark the calling thread as the realtime audio thread (`transit_playback`'s cpal callbacks
/// do, every call: one thread-local store). Strips [`MixEngine::render_active`] hands to worker threads
/// count as the audio thread while they render for it. Code that might run there asks
/// [`on_audio_thread`] before doing anything that blocks; the desktop app's logger does, so a
/// `log::` record from the audio thread never takes a lock or touches a file.
pub fn mark_audio_thread() {
    AUDIO_THREAD.set(true);
}

/// Takes the mark of [`mark_audio_thread`] off the calling thread. For a thread that stood in for
/// the audio callback for a while (device-free test stepping) and then goes back to being an
/// ordinary thread, whose panics and log records must then be reported normally.
///
/// Exists for device-free tests only (`Player::step_device_free`); a real audio thread keeps
/// its mark for its whole life.
#[doc(hidden)]
pub fn unmark_audio_thread() {
    AUDIO_THREAD.set(false);
}

/// True on the thread [`mark_audio_thread`] marked, and on a worker while it renders strips for
/// it. Lock-free and allocation-free.
pub fn on_audio_thread() -> bool {
    AUDIO_THREAD.get()
}

/// Run `f` on this thread as (or as not) the audio thread, then restore the thread's own mark
/// (also when `f` unwinds): a global pool worker may render for an offline bounce.
fn as_audio_thread(audio: bool, f: impl FnOnce()) {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            AUDIO_THREAD.set(self.0);
        }
    }
    let _restore = Restore(AUDIO_THREAD.replace(audio));
    f();
}

/// Strips render in parallel from this many on; below it the fan-out costs more than it saves.
pub(crate) const PARALLEL_STRIPS: usize = 4;

/// An engine's render workers never number more than this, whatever the core count.
pub const MAX_RENDER_WORKERS: usize = 8;

/// Environment variable: the multicore strip render for the audio thread is the default (the
/// live engine starts its render workers, [`MixEngine::start_render_workers`], issue #124, ADR
/// 0029); `0` opts out, as [`MixEngine::force_serial`]`(true)` does, and the strips render
/// serially on the audio thread. Unset or `1`: the render workers; anything else is logged once
/// and the workers stay on ([`render_pool_setting`]). Read once, when the first engine is made.
///
/// The default since 2026-10-29 (ADR 0012 gate G1 measured on the reference hardware, #124 gate
/// 6, and the #130 eight-hour run).
pub const RENDER_POOL_ENV: &str = "TRANSIT_RENDER_POOL";

/// Environment variable: `1` leaves the render workers at the OS default priority instead of
/// promoting them with [`transit_rt::promote_audio_thread`]. Read when the workers start. It does
/// not affect the audio callback thread: this crate never promotes that.
pub const RENDER_NO_PRIORITY_ENV: &str = "TRANSIT_RENDER_NO_PRIORITY";

/// Environment variable (#172): the strips' deadline as a whole-number percentage of the block
/// period, from 25 to 300. A measurement knob for the render workers (ADR 0029 "Deadline"): set,
/// it overrides [`default_strip_deadline_percent`] at every buffer size; it moves the one deadline
/// `finish` waits to and the inline admission measures against. Read once per process, when the
/// first engine starts its render workers; anything else is logged once and ignored. No effect
/// with the workers off.
pub const STRIP_DEADLINE_PERCENT_ENV: &str = "TRANSIT_STRIP_DEADLINE_PERCENT";

/// The longest device callback period, microseconds, whose strips get the small-buffer share
/// ([`default_strip_deadline_percent`]): 1.5 ms and below, 150%; above, 100%. At 48 kHz that is
/// up to 72 frames (64 frames is 1.33 ms, 72 frames exactly 1.5 ms, 73 frames 1.52 ms); 64 frames at 44.1 kHz
/// is 1.45 ms and 128 at 96 kHz 1.33 ms (150%), 128 at 48 kHz 2.67 ms (100%).
pub const SMALL_PERIOD_MICROS: u64 = 1500;

/// The shares [`STRIP_DEADLINE_PERCENT_ENV`] accepts, percent of the period.
pub const STRIP_DEADLINE_PERCENT_RANGE: std::ops::RangeInclusive<u32> = 25..=300;

/// The strips' deadline share of the period for a device whose callback is `frames` long at
/// `rate` Hz, unless [`STRIP_DEADLINE_PERCENT_ENV`] sets another (#172, decided 2026-10-28 on the
/// Scarlett): 150 when the callback's period is at most [`SMALL_PERIOD_MICROS`] (1.5 ms, inclusive),
/// 100 above it; a rate of zero counts as a long period (100). Time-based, so 128 frames at 96 kHz
/// gets the share of 64 at 48 kHz. At small buffers a callback that runs late inside the driver's
/// slack is the trade the hardware absorbs, and a dropped strip is a guaranteed hole; at larger
/// buffers holes are rare and the full period is the principled line. Pure; allocation-free.
#[must_use]
pub const fn default_strip_deadline_percent(frames: u32, rate: u32) -> u32 {
    // frames / rate <= SMALL_PERIOD_MICROS / 1e6, in integers.
    if rate > 0 && frames as u64 * 1_000_000 <= SMALL_PERIOD_MICROS * rate as u64 { 150 } else { 100 }
}

/// The share in effect: `overridden` (the [`STRIP_DEADLINE_PERCENT_ENV`] value, when set and
/// valid) wins, else [`default_strip_deadline_percent`] of the device's callback (`frames` at
/// `rate`). Pure; allocation-free.
#[must_use]
pub const fn resolve_strip_deadline_percent(overridden: Option<u32>, frames: u32, rate: u32) -> u32 {
    match overridden {
        Some(p) => p,
        None => default_strip_deadline_percent(frames, rate),
    }
}

/// How the diagnostics report and the log say the share in effect: `150% of the period (default
/// for 64 frames at 48 kHz)`, or `150% of the period (TRANSIT_STRIP_DEADLINE_PERCENT)` when the
/// variable set it. One wording for the report row and the log lines. Allocates.
#[must_use]
pub fn strip_deadline_text(percent: u64, frames: u64, rate: u64, overridden: bool) -> String {
    if overridden {
        return format!("{percent}% of the period ({STRIP_DEADLINE_PERCENT_ENV})");
    }
    let (khz, rest) = (rate / 1000, rate % 1000);
    let rate = if rest == 0 { format!("{khz} kHz") } else { format!("{khz}.{} kHz", format!("{rest:03}").trim_end_matches('0')) };
    format!("{percent}% of the period (default for {frames} frames at {rate})")
}

/// The strips' share of `span` (a block period, or several of one callback) at `percent`: the
/// one rule both the engine's own deadline and playback's callback deadline use. Allocation-free.
#[must_use]
pub fn strip_deadline_share(span: std::time::Duration, percent: u32) -> std::time::Duration {
    span.saturating_mul(percent) / 100
}

/// The override a [`STRIP_DEADLINE_PERCENT_ENV`] value sets: unset is `Ok(None)` (the rule
/// decides), a whole number in [`STRIP_DEADLINE_PERCENT_RANGE`] is taken, anything else is `Err`
/// (the caller keeps the rule).
pub(crate) fn deadline_percent_value(value: Option<&str>) -> Result<Option<u32>, ()> {
    let Some(v) = value else { return Ok(None) };
    v.trim().parse::<u32>().ok().filter(|p| STRIP_DEADLINE_PERCENT_RANGE.contains(p)).map(Some).ok_or(())
}

/// Reads [`STRIP_DEADLINE_PERCENT_ENV`] once per process (never on the audio thread: the engine
/// calls it where it starts its render workers, playback where it opens a device); a rejected
/// value is logged once. `None`: the share follows the device's buffer size.
#[must_use]
pub fn strip_deadline_override() -> Option<u32> {
    static PERCENT: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *PERCENT.get_or_init(|| {
        let value = std::env::var(STRIP_DEADLINE_PERCENT_ENV).ok();
        deadline_percent_value(value.as_deref()).unwrap_or_else(|()| {
            log::warn!(
                "mix: {STRIP_DEADLINE_PERCENT_ENV}={:?} ignored (a whole number from {} to {}); the strips' deadline follows the device's buffer size",
                value.unwrap_or_default(),
                STRIP_DEADLINE_PERCENT_RANGE.start(),
                STRIP_DEADLINE_PERCENT_RANGE.end()
            );
            None
        })
    })
}

/// Audio-thread strips render serially when set ([`MixEngine::force_serial`]). Off by default
/// (the render workers); [`RENDER_POOL_ENV`]`=0` sets it at startup.
pub(crate) static FORCE_SERIAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// True when `name` is set to `1` (or `true`/`yes`, any case).
pub(crate) fn env_flag(name: &str) -> bool {
    flag_value(std::env::var(name).ok().as_deref())
}

pub(crate) fn flag_value(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

/// What a [`RENDER_POOL_ENV`] value asks for ([`render_pool_setting`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RenderPoolSetting {
    /// Unset or `1`: the render workers (the default).
    Workers,
    /// `0`: the opt-out, the strips render serially on the audio thread.
    Serial,
    /// Anything else: logged once, and the render workers stay on.
    Unrecognized,
}

/// The setting a [`RENDER_POOL_ENV`] value (`None`: unset) asks for. Surrounding whitespace is
/// ignored. Pure, so the parse is testable without touching the process environment.
pub(crate) fn render_pool_setting(value: Option<&str>) -> RenderPoolSetting {
    match value.map(str::trim) {
        None | Some("1") => RenderPoolSetting::Workers,
        Some("0") => RenderPoolSetting::Serial,
        Some(_) => RenderPoolSetting::Unrecognized,
    }
}

/// Reads [`RENDER_POOL_ENV`] once per
/// process (never on the audio thread): `0` sets [`FORCE_SERIAL`], the opt-out; anything but
/// unset, `1` or `0` is logged once and leaves the render workers on. [`MixEngine::new`] calls
/// this.
pub(crate) fn init_render_switch() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    if !on_audio_thread() {
        ONCE.call_once(|| {
            let value = std::env::var(RENDER_POOL_ENV).ok();
            match render_pool_setting(value.as_deref()) {
                RenderPoolSetting::Workers => {}
                RenderPoolSetting::Serial => {
                    log::info!("mix: {RENDER_POOL_ENV}=0; the live engine renders strips serially on the audio thread");
                    FORCE_SERIAL.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                RenderPoolSetting::Unrecognized => log::warn!(
                    "mix: {RENDER_POOL_ENV}={:?} ignored (0 renders serially, 1 or unset uses the render workers); the render workers stay on",
                    value.unwrap_or_default()
                ),
            }
        });
    }
}

/// Runs `f` (one phase-1 strip's processing) unless the strip holds a panic, and keeps a panic
/// out of it in [`Strip::panic`] instead of letting it unwind. A panic that reached a worker's
/// frame would end there and drop its payload, which a plug-in may own, on that thread (every
/// last-owner drop belongs on the permitted thread). Caught the same way on every path (serial,
/// render workers, offline), so the render behaves the same whichever way its strips ran: it
/// re-raises the first strip's.
pub(crate) fn guarded(strip: &mut Strip, f: impl FnOnce(&mut Strip)) {
    if strip.panic.is_some() {
        return;
    }
    if let Err(panic) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&mut *strip))) {
        strip.panic = Some(panic);
    }
}

/// Resume only legally home payloads, in the plan's phase-1, tail, master order.
pub(crate) fn panic_checkpoint(strips: &mut [Strip], pool: Option<&strip_pool::StripPool>) {
    for (i, st) in strips.iter_mut().enumerate() {
        if !pool.is_some_and(|p| p.is_away(i))
            && let Some(payload) = st.panic.take()
        {
            std::panic::resume_unwind(payload);
        }
    }
}

/// Process strips: serially on the audio thread (its render workers are driven by
/// `StripPool::render`, not here), in parallel on Rayon's global pool for an offline render when
/// there are enough of them. The strips are independent and are summed afterwards in a fixed
/// order, so the result is the same whichever way they ran.
pub(crate) fn run_strips<T: Send>(work: &mut [T], parallel: bool, f: impl Fn(&mut T) + Sync + Send) {
    use rayon::prelude::*;
    if !parallel || work.len() < PARALLEL_STRIPS || on_audio_thread() {
        work.iter_mut().for_each(f);
    } else {
        // Test guard: a test counting this thread's allocations is checking the audio thread's
        // rule, but an unmarked thread takes the offline path, whose shared pool allocates.
        #[cfg(feature = "testing")]
        assert!(
            !transit_rt::testing::counting(),
            "a test counts allocations while {} strips render on an unmarked thread: it is measuring the offline path (the shared pool), not the audio thread's; mark the thread with `mark_audio_thread` as the device callback does",
            work.len()
        );
        // A global worker renders for an offline caller here: it is not the audio thread.
        work.par_iter_mut().for_each(|w| as_audio_thread(false, || f(w)));
    }
}

/// Stop or panic for the parts of a strip a render owns: plug-ins reset, the instrument's
/// sources released and the instrument reset ([`MixEngine::reset`] does the rest).
pub(crate) fn reset_render_state(st: &mut Strip) {
    // A Stop clears the boundary ownership and the audio continuation (ADR 0066 section 7).
    st.own.clear();
    st.cont.clear();
    for p in st.plugins.iter_mut().flatten() {
        if let Some(delay) = &mut p.note_delay {
            delay.clear();
        }
        p.plugin.reset();
        p.failed = false;
    }
    if let Some(i) = &mut st.instrument {
        if let Some(e) = i.events.as_deref_mut() {
            e.release_all(&mut *i.plugin);
        }
        i.plugin.all_notes_off();
        i.plugin.reset();
        i.failed = false;
    }
    st.chase = true;
}

/// Releases every source the strip's instrument holds, and tells the plug-in to release too.
pub(crate) fn release_instrument(st: &mut Strip) {
    if let Some(i) = &mut st.instrument {
        if let Some(e) = i.events.as_deref_mut() {
            e.release_all(&mut *i.plugin);
        }
        i.plugin.all_notes_off();
    }
}

/// The multicore strip render's stream faults (ADR 0029), cumulative for the engine's life. Read
/// with [`MixEngine::strip_faults`]; `docs/troubleshooting.md` defines each figure.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StripFaults {
    /// Informational attempt counters. Measurements use the acknowledged mailbox instead.
    pub queue: transit_rt::worker_set::queue::QueueSnapshot,
    /// Mailbox: 0 idle, 1 requested, 2 complete response, 3 incomplete response.
    pub measurement_status: u32,
    /// Render worker threads (0: no pool, the strips render serially).
    pub workers: u64,
    /// The last block's render path and, with the tail switch on, why it did not take the tail
    /// graph (#174; [`crate::render_path_text`] reads it).
    pub render_path: u32,
    /// The bus tail's task graph is switched on ([`crate::MixEngine::tail_enabled`]).
    pub tail_on: bool,
    /// Why the tail switch is on or off.
    pub tail_why: crate::TailWhy,
    /// The strips' deadline in effect, percent of the block period (#172): the
    /// [`STRIP_DEADLINE_PERCENT_ENV`] override, else [`default_strip_deadline_percent`] of
    /// [`StripFaults::deadline_frames`].
    pub deadline_percent: u64,
    /// The device callback length, frames, the default share was taken from (the engine's largest
    /// block until the device's first callback reaches the engine).
    pub deadline_frames: u64,
    /// The device rate, Hz, of [`StripFaults::deadline_frames`].
    pub deadline_rate: u64,
    /// The share came from [`STRIP_DEADLINE_PERCENT_ENV`], not the rule.
    pub deadline_overridden: bool,
    /// Blocks the pool rendered.
    pub blocks: u64,
    /// Strip overruns because a worker still held the strip from an earlier block: not rendered
    /// this block (silence, and a hole in the strip's own time).
    pub overruns_busy: u64,
    /// Strip overruns because the worker that took the strip had not finished at the deadline
    /// (silence this block; the strip's time stays continuous).
    pub overruns_late: u64,
    /// Strip overruns because no thread had started the strip at the deadline and the time left
    /// could not fit it (silence, and a hole).
    pub overruns_unstarted: u64,
    /// Late results: renders finished after their block's deadline, discarded.
    pub late_results: u64,
    /// Strips the callback rendered itself inside the deadline (unstarted by any worker).
    pub inline_renders: u64,
    /// Unstarted strips the callback did not render itself because their processing chain had
    /// never been rendered (no cost history; once per strip per block).
    pub inline_refused_no_history: u64,
    /// Unstarted strips the callback did not render itself because their worst observed render
    /// time did not fit in the time left.
    pub inline_refused_worst_case: u64,
    /// Unstarted strips the callback did not render itself because they had overrun in the last
    /// few blocks.
    pub inline_refused_recent_overrun: u64,
    /// Strips the callback rendered itself because they read the live input or hardware, or lie
    /// past the pool's cells.
    pub callback_renders: u64,
    /// Strip renders that faulted on a worker (silence; the strip is suspect).
    pub faulted: u64,
    /// Blocks a suspect strip stayed silent until its instance was replaced.
    pub suspect: u64,
    /// Refused cell borrows and results of the wrong block (both protocol faults: zero).
    pub conflicts: u64,
    /// Blocks with at least one strip overrun.
    pub overrun_blocks: u64,
    /// Blocks whose wait for the workers ended more than 100 µs past the strips' deadline (the
    /// callback started late, or an inline render ran longer than its worst observed time).
    pub deadline_overshoots: u64,
    /// Live MIDI events deferred for a strip a worker held.
    pub midi_deferred: u64,
    /// Deferred MIDI events the overflow rule dropped (silences included).
    pub midi_dropped: u64,
    /// Deferred-MIDI rings that overflowed past their release class: the strip got All Sound
    /// Off, All Notes Off and sustain off.
    pub midi_silences: u64,
    /// Strips (and auxes) skipped for a block because a sidechain key source they depend on had
    /// no result (#174, the task graph): silent like an overrun, counted apart from the overruns,
    /// which count the source once.
    pub upstream_missed: u64,
    /// Aux task overruns because a worker still held the aux (a subset of `overruns_busy`; once
    /// per host block per aux, as the other overrun counts).
    pub aux_overruns_busy: u64,
    /// Aux task overruns because the worker that claimed it had not finished at the deadline (a
    /// subset of `overruns_late`).
    pub aux_overruns_late: u64,
    /// Aux hole task-blocks (`H` of the tail acceptance rule): one per host block per aux task
    /// that was Late or Busy in any of the block's sub-blocks.
    pub aux_holes: u64,
    /// The strips with the most overruns, most first (#169): at most [`TOP_STRIPS`], only strips
    /// with an overrun, the rest `None`.
    pub top_strips: [Option<StripFigure>; TOP_STRIPS],
    /// Late results by how far past their block's deadline the render finished, by bucket
    /// ([`POOL_HISTOGRAM_LIMITS_NS`], then the open last bucket).
    pub lateness: [u64; POOL_HISTOGRAM_BUCKETS],
    /// Worker wake latency, from a block's publish of a strip to a worker's claim of it, by
    /// bucket ([`POOL_HISTOGRAM_LIMITS_NS`], then the open last bucket).
    pub wake: [u64; POOL_HISTOGRAM_BUCKETS],
}

/// The most strips [`StripFaults::top_strips`] lists.
pub const TOP_STRIPS: usize = 8;

/// Upper limits of the buckets of [`StripFaults::lateness`] and [`StripFaults::wake`],
/// nanoseconds: 50 µs, 100 µs, 200 µs, 500 µs, 1 ms, 2 ms.
pub const POOL_HISTOGRAM_LIMITS_NS: [u64; 6] = transit_rt::worker_set::figures::LIMITS_NS;

/// Buckets of [`StripFaults::lateness`] and [`StripFaults::wake`]: one per limit, then the open
/// last one.
pub const POOL_HISTOGRAM_BUCKETS: usize = transit_rt::worker_set::figures::BUCKETS;

/// One strip's render worker figures (#169), cumulative for the strip index since the device
/// opened, named by the track the index holds now. The counts restart from zero when another
/// track's strip takes the index (the cost figures follow the processing chain, as admission
/// does).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StripFigure {
    /// The track index, as the callback's phase marker names a strip.
    pub track: u32,
    /// Overruns because a worker still held the strip.
    pub overruns_busy: u64,
    /// Overruns because the strip's worker had not finished by the deadline.
    pub overruns_late: u64,
    /// Overruns because no thread had started the strip by the deadline.
    pub overruns_unstarted: u64,
    /// Inline renders by the audio thread.
    pub inline_renders: u64,
    /// The render cost estimate (an average), nanoseconds; 0 without a history.
    pub cost_ns: u64,
    /// The worst recent render cost (a decaying maximum), nanoseconds; 0 without a history.
    pub worst_ns: u64,
    /// Blocks the strip was skipped because a key source it depends on missed (#174; not in
    /// [`StripFigure::overruns`]).
    pub upstream_missed: u64,
    /// The track index of the strip the last of those misses came from (its origin), as
    /// [`StripFigure::track`] names one; `u32::MAX` for none.
    pub upstream_origin: u32,
}

impl StripFigure {
    /// Overruns of every cause.
    #[must_use]
    pub const fn overruns(&self) -> u64 {
        self.overruns_busy + self.overruns_late + self.overruns_unstarted
    }
}

impl StripFaults {
    /// Overruns of every cause.
    #[must_use]
    pub const fn overruns(&self) -> u64 {
        self.overruns_busy + self.overruns_late + self.overruns_unstarted
    }
}

#[cfg(test)]
mod render_switch_tests {
    use super::*;

    /// #124: the render workers are the default; `0` is the opt-out; anything else keeps the
    /// workers (and `init_render_switch` logs it once).
    #[test]
    fn unset_and_1_are_the_workers_0_is_serial_and_anything_else_is_logged() {
        assert_eq!(render_pool_setting(None), RenderPoolSetting::Workers);
        for v in ["1", " 1 ", "1\n"] {
            assert_eq!(render_pool_setting(Some(v)), RenderPoolSetting::Workers, "{v:?}");
        }
        for v in ["0", " 0", "0 "] {
            assert_eq!(render_pool_setting(Some(v)), RenderPoolSetting::Serial, "{v:?}");
        }
        for v in ["", "  ", "2", "00", "01", "true", "false", "yes", "no", "off", "on", "-1", "0.0"] {
            assert_eq!(render_pool_setting(Some(v)), RenderPoolSetting::Unrecognized, "{v:?}");
        }
    }
}

#[cfg(test)]
mod deadline_percent_tests {
    use super::*;

    #[test]
    fn unset_is_no_override() {
        assert_eq!(deadline_percent_value(None), Ok(None));
    }

    #[test]
    fn a_whole_number_from_25_to_300_is_taken() {
        for (v, p) in [("25", 25), ("75", 75), ("100", 100), (" 150 ", 150), ("300", 300)] {
            assert_eq!(deadline_percent_value(Some(v)), Ok(Some(p)), "{v:?}");
        }
    }

    #[test]
    fn out_of_range_or_garbage_is_rejected() {
        for v in ["24", "0", "301", "1000", "-75", "75%", "0.75", "1.5", "", "  ", "abc", "99999999999"] {
            assert_eq!(deadline_percent_value(Some(v)), Err(()), "{v:?}");
        }
    }

    /// #172: 150% for a period of 1.5 ms and below, 100% above, whatever the rate.
    #[test]
    fn the_default_is_150_up_to_a_period_of_1_5_ms_and_100_above() {
        for (frames, rate, percent) in [
            (32, 48_000, 150),  // 0.67 ms
            (64, 48_000, 150),  // 1.33 ms
            (65, 48_000, 150),  // 1.35 ms
            (72, 48_000, 150),  // 1.5 ms exactly: inclusive
            (73, 48_000, 100),  // 1.52 ms
            (128, 48_000, 100), // 2.67 ms
            (256, 48_000, 100), // 5.33 ms
            (64, 44_100, 150),  // 1.45 ms
            (128, 96_000, 150), // 1.33 ms
            (32, 192_000, 150), // 0.17 ms
            (256, 96_000, 100), // 2.67 ms
            (64, 0, 100),       // no rate: a long period
        ] {
            assert_eq!(default_strip_deadline_percent(frames, rate), percent, "{frames} frames at {rate} Hz");
        }
        assert_eq!(SMALL_PERIOD_MICROS, 1500);
    }

    #[test]
    fn the_override_wins_over_the_rule_at_every_size() {
        assert_eq!(resolve_strip_deadline_percent(None, 64, 48_000), 150);
        assert_eq!(resolve_strip_deadline_percent(None, 128, 48_000), 100);
        for frames in [32, 64, 128, 512] {
            assert_eq!(resolve_strip_deadline_percent(Some(75), frames, 48_000), 75, "{frames} frames");
        }
    }

    #[test]
    fn the_share_says_where_it_came_from() {
        assert_eq!(strip_deadline_text(150, 64, 48_000, false), "150% of the period (default for 64 frames at 48 kHz)");
        assert_eq!(strip_deadline_text(100, 128, 48_000, false), "100% of the period (default for 128 frames at 48 kHz)");
        assert_eq!(strip_deadline_text(150, 64, 44_100, false), "150% of the period (default for 64 frames at 44.1 kHz)");
        assert_eq!(strip_deadline_text(150, 32, 22_050, false), "150% of the period (default for 32 frames at 22.05 kHz)");
        assert_eq!(strip_deadline_text(75, 64, 48_000, true), "75% of the period (TRANSIT_STRIP_DEADLINE_PERCENT)");
    }

    #[test]
    fn the_share_is_the_percentage_of_the_span() {
        let period = std::time::Duration::from_micros(1000);
        assert_eq!(strip_deadline_share(period, 75), std::time::Duration::from_micros(750));
        assert_eq!(strip_deadline_share(period, 150), std::time::Duration::from_micros(1500));
        // The old rule, `period * 3 / 4`, to the nanosecond.
        let odd = std::time::Duration::from_nanos(1_333_333);
        assert_eq!(strip_deadline_share(odd, 75), odd * 3 / 4);
    }
}

#[cfg(test)]
mod audio_thread_tests {
    use super::*;

    #[test]
    fn only_a_marked_thread_is_the_audio_thread() {
        assert!(!on_audio_thread());
        let marked = std::thread::spawn(|| {
            let before = on_audio_thread();
            mark_audio_thread();
            (before, on_audio_thread())
        })
        .join()
        .unwrap();
        assert_eq!(marked, (false, true));
        assert!(!on_audio_thread(), "marking another thread leaves this one alone");
    }

    /// What `on_audio_thread` says inside each strip job, for strips run from a thread that is
    /// (or is not) the audio thread.
    fn seen_by_strips(audio: bool) -> Vec<bool> {
        jobs(audio).into_iter().map(|j| j.audio).collect()
    }

    /// Where one strip job ran.
    #[derive(Clone, Copy, Default)]
    struct Job {
        audio: bool,
        /// On a worker of Rayon's global pool.
        global: bool,
    }

    fn jobs(audio: bool) -> Vec<Job> {
        std::thread::spawn(move || {
            if audio {
                mark_audio_thread();
            }
            let mut work = vec![Job::default(); 64];
            run_strips(&mut work, true, |w| {
                // Long enough that the global pool's workers take part.
                std::thread::sleep(std::time::Duration::from_millis(1));
                *w = Job { audio: on_audio_thread(), global: rayon::current_thread_index().is_some() };
            });
            work
        })
        .join()
        .unwrap()
    }

    #[test]
    fn strips_rendered_for_the_audio_thread_count_as_the_audio_thread_and_only_then() {
        assert!(seen_by_strips(true).iter().all(|&rt| rt), "a strip rendered for the audio thread is on it");
        assert!(seen_by_strips(false).iter().all(|&rt| !rt), "an offline render's strips are not");
    }

    /// ADR 0012 gate G1: a render on the audio thread dispatches no job to the global pool (its
    /// render workers are an engine's own `transit-rt` worker set, see `strip_pool`).
    #[test]
    fn audio_thread_strips_never_reach_the_global_rayon_pool() {
        assert!(jobs(true).iter().all(|j| !j.global), "an audio-thread strip ran on the global pool");
        assert!(jobs(false).iter().any(|j| j.global), "an offline render still fans out on the global pool");
    }

    /// Sixteen strips of distinct deterministic material, levels, pans and built-in inserts.
    fn sixteen_strips() -> Session {
        use transit_audio_io::AudioBuffer;
        use transit_model::{Insert, SourceAudio, SourceId};
        let mut s = Session::default();
        let len = 48_000usize;
        for k in 0..16u32 {
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            let f = 0.003 + 0.0007 * k as f32;
            let signal: Vec<f32> = (0..len).map(|i| (i as f32 * f).sin() * 0.2 + ((i * (k as usize + 3)) % 97) as f32 * 1e-3).collect();
            let src = SourceId(1000 + u64::from(k));
            s.pool.insert(src, std::sync::Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![signal] })));
            let id = s.new_clip_id();
            let tr = s.track_mut(t).unwrap();
            tr.playlist_mut().unwrap().clips.push(Clip::audio(id, "x", src, 0, 0, len as i64));
            tr.mixer.volume_db = -(k as f32) * 0.5;
            tr.mixer.pan = vec![(k as f32 / 7.5) - 1.0];
            tr.mixer.inserts[0] = Some(Insert::new(if k % 2 == 0 { "compressor" } else { "room_reverb" }));
        }
        s
    }

    /// Render `blocks` blocks of 512 on a fresh thread, marked as the audio thread or not; with
    /// `workers`, through the engine's render workers (the pool path).
    fn render_blocks(s: &Session, serial: bool, audio: bool, blocks: i64) -> Vec<Vec<f32>> {
        render_blocks_with(s, serial, audio, false, blocks)
    }

    fn render_blocks_with(s: &Session, serial: bool, audio: bool, workers: bool, blocks: i64) -> Vec<Vec<f32>> {
        let s = s.clone();
        let mut eng = RangeRender::new(&s, None, Range::new(0, blocks * 512), 512).eng;
        eng.serial = serial;
        if workers {
            assert!(eng.start_render_workers(64) > 0 || std::thread::available_parallelism().map_or(1, |n| n.get()) < 2);
            // A worker descheduled past the default deadline would make its strip silence: wait.
            eng.set_strip_deadline(Some(std::time::Duration::from_secs(30)));
        }
        std::thread::spawn(move || {
            if audio {
                mark_audio_thread();
            }
            let mut all = vec![Vec::new(); 2];
            let mut out = vec![vec![0.0f32; 512]; 2];
            for b in 0..blocks {
                eng.render_active(b * 512, 512, &mut out);
                for (a, o) in all.iter_mut().zip(&out) {
                    a.extend_from_slice(o);
                }
            }
            if let Some(f) = eng.strip_faults().map(|r| r.snapshot()) {
                assert_eq!((f.blocks, f.overruns()), (u64::try_from(blocks).unwrap(), 0), "every block went through the workers: {f:?}");
            }
            // Off the audio thread: the workers shut down here.
            unmark_audio_thread();
            drop(eng.into_retired());
            all
        })
        .join()
        .unwrap()
    }

    #[test]
    fn parallel_and_serial_renders_are_bit_identical() {
        let s = sixteen_strips();
        let serial = render_blocks(&s, true, false, 40);
        assert!(serial[0].iter().any(|x| x.abs() > 1e-3), "the fixture should sound");
        assert!(serial == render_blocks(&s, false, false, 40), "global pool differs from serial");
        assert!(serial == render_blocks(&s, true, true, 40), "serial on the audio thread differs");
        let _switch = crate::strip_pool::SWITCH.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        MixEngine::force_serial(false);
        let pool = render_blocks_with(&s, false, true, true, 40);
        MixEngine::force_serial(true);
        assert!(serial == pool, "the render workers differ from serial");
    }
}
