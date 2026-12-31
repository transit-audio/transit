//! The input picker's level meters: while a track's input menu is open, each hardware input in it
//! (a mono channel or a stereo pair) shows a live meter beside its name, so tapping a microphone
//! shows which input it is on, routed or not. The menu names the input device above its inputs.
//!
//! The levels come from the open input ([`transit_playback::record::InputLevels`]): the audio side
//! measures only while a read renews its lease, and the menu reads only while it is open, so a closed
//! menu costs nothing. All of it is behind Audio > Input Levels in the Input Menu
//! (`UiState::input_levels`), off by default: off, the menu shows no levels and opens nothing. On,
//! opening the menu opens the configured input when nothing has yet, and an input it had to open is
//! closed again with the menu, unless a track was armed or monitored meanwhile: capture lasts as long
//! as somebody looks. While the transport runs the menu opens nothing (what that does to a playing
//! device is the driver's business) and says why it shows no levels. Display only; nothing here touches
//! routing or recording.
//!
//! The meter is the design language's level meter (Components > Level meter): a 4 px bar per
//! channel on a `line` track, radius 2, filled along the fader's taper with peak fall-off, in
//! `meter.ok` and `meter.hot` above 0 dBFS, with the 2 px `text` peak-hold mark (held
//! [`level_meter::PEAK_HOLD_MS`], then falling [`level_meter::PEAK_HOLD_FALL_DB_PER_S`]).

use super::*;
use crate::widgets::{fader, level_meter};

/// The meter beside an input's name: its width, and each channel's bar and the gap between them.
pub const METER_W: f32 = 40.0;
pub const BAR_H: f32 = 4.0;
pub const BAR_GAP: f32 = 2.0;
/// The slot a row keeps for its meter: two bars high, so mono and stereo rows line up.
pub const SLOT: egui::Vec2 = egui::vec2(METER_W, 2.0 * BAR_H + BAR_GAP);
/// What the menu says in the levels' place while the transport runs and the input is closed.
pub const WAITS_FOR_STOP: &str = "Levels show when stopped";
/// A read after a pause this long starts the readings from silence (the menu was closed).
const RESTART_S: f64 = 0.25;

/// One channel's reading as shown: the bar (peak fall-off) and the peak-hold mark, in dBFS.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChannelLevel {
    pub shown_db: f32,
    pub hold_db: f32,
    hold_age: f32,
}

impl Default for ChannelLevel {
    fn default() -> Self {
        ChannelLevel { shown_db: fader::FLOOR_DB, hold_db: fader::FLOOR_DB, hold_age: 0.0 }
    }
}

impl ChannelLevel {
    /// One frame of `dt` seconds toward the peak `target_db`.
    fn step(&mut self, target_db: f32, dt: f32) {
        self.shown_db = level_meter::meter_step(self.shown_db, target_db, dt, level_meter::Ballistics::PEAK_FALLOFF);
        if target_db >= self.hold_db {
            self.hold_db = target_db.max(fader::FLOOR_DB);
            self.hold_age = 0.0;
            return;
        }
        self.hold_age += dt;
        if self.hold_age > level_meter::PEAK_HOLD_MS / 1000.0 {
            self.hold_db = (self.hold_db - level_meter::PEAK_HOLD_FALL_DB_PER_S * dt).max(self.shown_db);
        }
    }
}

/// A peak (linear) in dBFS, the floor for silence.
fn db(peak: f32) -> f32 {
    if peak > 0.0 { (20.0 * peak.log10()).max(fader::FLOOR_DB) } else { fader::FLOOR_DB }
}

/// The open input's channels as the picker shows them (view state, never in the document).
#[derive(Debug, Default)]
pub struct InputLevelsView {
    channels: Vec<ChannelLevel>,
    /// The frame time of the last step.
    stepped_at: Option<f64>,
    /// The last read's peaks (kept for its storage).
    peaks: Vec<f32>,
    /// An input menu is open: set as it is drawn, taken by the next step.
    watched: bool,
    /// The input is open for the menu alone, and is closed with it.
    opened: bool,
    /// What the open input menu drew this frame, for `ui.inspect` (moved into the mixer's layout).
    pub(super) drawn: DrawnMeters,
}

/// An open input menu's meters and the input device its heading names, as drawn.
#[derive(Debug, Default)]
pub(super) struct DrawnMeters {
    pub meters: Vec<InputMeterLayout>,
    pub heading: Option<String>,
}

impl DrawnMeters {
    /// Adds what another menu drew this frame.
    pub fn absorb(&mut self, other: DrawnMeters) {
        self.meters.extend(other.meters);
        self.heading = self.heading.take().or(other.heading);
    }
}

impl InputLevelsView {
    /// One frame at time `now` with the peaks read since the last one: each channel steps toward
    /// its peak; after a pause (the menu was closed) or a change of width every reading starts
    /// from silence. A second step at the same time changes nothing.
    pub fn step(&mut self, peaks: &[f32], now: f64) {
        let dt = match self.stepped_at {
            Some(t) if now == t => return,
            Some(t) if now > t && now - t < RESTART_S && self.channels.len() == peaks.len() => (now - t) as f32,
            _ => {
                self.channels.clear();
                self.channels.resize(peaks.len(), ChannelLevel::default());
                0.0
            }
        };
        self.stepped_at = Some(now);
        for (c, &peak) in self.channels.iter_mut().zip(peaks) {
            c.step(db(peak), dt);
        }
    }

    /// Channel `c` as stepped at `now`; silence when it was not (a menu that just opened).
    pub fn channel(&self, c: usize, now: f64) -> ChannelLevel {
        if self.stepped_at != Some(now) {
            return ChannelLevel::default();
        }
        self.channels.get(c).copied().unwrap_or_default()
    }
}

/// One input's meter as drawn in the open menu (`ui.inspect`).
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct InputMeterLayout {
    /// The entry's value (the route it picks) and the device channels it reads (0-based).
    pub value: String,
    pub channels: Vec<usize>,
    pub rect: R4,
    /// Each channel's bar: the reading in dBFS, its fill (to 0 dBFS) and the peak-hold mark.
    pub levels_db: Vec<f32>,
    pub fills: Vec<R4>,
    pub holds: Vec<Option<R4>>,
}

/// The device channels an input menu entry reads, as the engine resolves the route
/// ([`transit_model::resolve_input`]): one for a mono input, two for a pair; none for a bus,
/// "No input" or an input that is unavailable here.
pub fn entry_channels(io: &IoMap, value: &str) -> Vec<usize> {
    let Ok(route) = transit_model::resolve_input(io, value, 2) else { return Vec::new() };
    let mut channels: Vec<usize> = route.into_iter().flatten().map(usize::from).collect();
    // A mono input feeds both sides of the stereo route asked for: one channel.
    channels.dedup();
    channels
}

/// What an input menu meters: the levels, the table that resolves its entries, the input
/// device's name for the heading, and the frame time.
pub(super) struct PickerMeters<'a> {
    pub view: &'a InputLevelsView,
    pub io: &'a IoMap,
    pub device: &'a str,
    pub now: f64,
}

impl PickerMeters<'_> {
    /// Paints the meter of entry `value`, which reads device `channels` ([`entry_channels`]), in
    /// `slot` (its row's trailing slot): one bar per channel, centered.
    pub fn paint(&self, p: &egui::Painter, slot: Rect, value: &str, channels: Vec<usize>) -> InputMeterLayout {
        let n = channels.len().max(1) as f32;
        let height = n * BAR_H + (n - 1.0) * BAR_GAP;
        let top = slot.center().y - height / 2.0;
        let mut out = InputMeterLayout { value: value.to_owned(), rect: r4(slot), ..Default::default() };
        for (i, &c) in channels.iter().enumerate() {
            let level = self.view.channel(c, self.now);
            let bar = Rect::from_min_size(pos2(slot.min.x, top + i as f32 * (BAR_H + BAR_GAP)), vec2(slot.width(), BAR_H));
            p.rect_filled(bar, crate::tokens::fader::TRACK_RADIUS, TOKENS.line);
            let (ok, over) = crate::device_editor::title_bar::meter_fractions(level.shown_db);
            let fill = Rect::from_min_size(bar.min, vec2(bar.width() * ok, BAR_H));
            if fill.width() > 0.0 {
                p.rect_filled(fill, crate::tokens::fader::TRACK_RADIUS, TOKENS.meter_ok);
            }
            if over > 0.0 {
                p.rect_filled(Rect::from_min_size(pos2(fill.max.x, bar.min.y), vec2(bar.width() * over, BAR_H)), 0.0, TOKENS.meter_hot);
            }
            let hold = (level.hold_db > fader::FLOOR_DB).then(|| {
                let (ok, over) = crate::device_editor::title_bar::meter_fractions(level.hold_db);
                let x = (bar.min.x + bar.width() * (ok + over)).clamp(bar.min.x + 1.0, bar.max.x - 1.0);
                let mark = Rect::from_center_size(pos2(x, bar.center().y), vec2(crate::tokens::fader::METER_HOLD, BAR_H));
                p.rect_filled(mark, 0.0, TOKENS.text);
                r4(mark)
            });
            out.levels_db.push(level.shown_db);
            out.fills.push(r4(fill));
            out.holds.push(hold);
        }
        out.channels = channels;
        out
    }
}

impl StudioApp {
    /// `options.input_levels {value?}`: Audio > Input Levels in the Input Menu, set to `value` or
    /// flipped without it. Per machine (`ui.json`), never in the session. Answers `{value}`.
    pub(crate) fn set_input_levels(&mut self, p: &serde_json::Value) -> Result<serde_json::Value, String> {
        let value = match p.get("value") {
            None | Some(serde_json::Value::Null) => !self.ui.input_levels,
            Some(v) => v.as_bool().ok_or("options.input_levels: value must be a boolean")?,
        };
        self.ui.input_levels = value;
        Ok(serde_json::json!({"value": value}))
    }

    /// An input menu opened: the picker meters the open input, so the configured input opens now
    /// if nothing has opened it yet, as arming a track opens it ([`Self::ensure_input`]; a failure
    /// is said once and not retried). Not without a device (`--no-audio`), on the silent fallback or
    /// on the no-hardware device (`--null-audio`), which have no inputs.
    pub(super) fn open_input_for_meters(&mut self) {
        self.mixer.input_levels.watched = true;
        if self.input_is_open() || self.input_levels_wait() || self.player.as_ref().is_some_and(|p| p.silent || p.null_device()) {
            return;
        }
        self.ensure_input();
        self.mixer.input_levels.opened = self.input_is_open();
    }

    fn input_is_open(&self) -> bool {
        self.recorder.is_some()
            || self.audio_devices.fake.as_ref().is_some_and(|f| f.input.is_some())
            || self.player.as_ref().and_then(|p| p.with_held_input(|_| ())).is_some()
    }

    /// The input is closed and the transport runs: the menu leaves the device alone.
    pub(super) fn input_levels_wait(&self) -> bool {
        self.transport_active() && !self.input_is_open()
    }

    /// Every step: closes the input an input menu opened once no menu is open. A track armed or monitored
    /// meanwhile has taken it, and it stays, as one opened for that track would.
    pub(crate) fn release_metered_input(&mut self) {
        let watched = std::mem::take(&mut self.mixer.input_levels.watched);
        if !self.mixer.input_levels.opened {
            return;
        }
        let is_taken = self.input_wanted() || self.engine.transport.recording || self.finalizing();
        if watched && !is_taken {
            return;
        }
        self.mixer.input_levels.opened = false;
        if is_taken {
            return;
        }
        match &mut self.audio_devices.fake {
            Some(f) => f.input = None,
            None => self.close_input(),
        }
    }

    /// The open input's device name, when the input picker can meter it: the running input, or a
    /// stand-in input with levels (`audio.fake_devices {input_levels}`).
    pub(super) fn metered_input(&self) -> Option<String> {
        let running = match &self.recorder {
            Some(r) => Some(r.device_name.clone()),
            None => self.player.as_ref().and_then(|p| p.with_held_input(|r| r.device_name.clone())),
        };
        running.or_else(|| {
            let fake = self.audio_devices.fake.as_ref().filter(|f| f.input.is_some() && !f.input_levels.is_empty())?;
            Some(fake.input_for(&self.ui.audio).map_or_else(|| "Input".to_owned(), |d| d.name.clone()))
        })
    }

    /// While an input menu is open: read the input's peaks since the last frame (which keeps the
    /// audio side measuring) and step the meters to frame time `now`.
    pub(super) fn step_input_levels(&mut self, now: f64) {
        let mut peaks = std::mem::take(&mut self.mixer.input_levels.peaks);
        let read = |r: &transit_playback::record::Recorder, peaks: &mut Vec<f32>| {
            let levels = r.monitor.levels();
            peaks.resize(levels.channels(), 0.0);
            levels.take(peaks);
        };
        let running = match &self.recorder {
            Some(r) => {
                read(r, &mut peaks);
                true
            }
            None => self.player.as_ref().and_then(|p| p.with_held_input(|r| read(r, &mut peaks))).is_some(),
        };
        if !running {
            peaks.clear();
            if let Some(f) = &self.audio_devices.fake {
                peaks.extend_from_slice(&f.input_levels);
            }
        }
        self.mixer.input_levels.step(&peaks, now);
        self.mixer.input_levels.peaks = peaks;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const FRAME: f64 = 1.0 / 60.0;

    /// Steps `view` `n` frames at 60 Hz from `t` with `peaks`; returns the time reached.
    fn run(view: &mut InputLevelsView, peaks: &[f32], mut t: f64, n: usize) -> f64 {
        for _ in 0..n {
            t += FRAME;
            view.step(peaks, t);
        }
        t
    }

    #[test]
    fn a_channel_jumps_to_its_peak_and_holds_it_while_the_bar_falls_off() {
        let mut v = InputLevelsView::default();
        let t = run(&mut v, &[0.0, 0.5, 0.0], 0.0, 1);
        let c = v.channel(1, t);
        assert!((c.shown_db - -6.0206).abs() < 0.01, "peak fall-off: an instant attack ({})", c.shown_db);
        assert_eq!(v.channel(0, t).shown_db, fader::FLOOR_DB, "a silent input stays at the floor");
        // Silence for 300 ms: the bar falls off (99 percent of the way to the floor), the hold stays.
        let t = run(&mut v, &[0.0; 3], t, 18);
        let c = v.channel(1, t);
        assert!(c.shown_db < -80.0, "fell off: {}", c.shown_db);
        assert!((c.hold_db - -6.0206).abs() < 0.01, "held: {}", c.hold_db);
        // Past the 2 s hold the mark falls 20 dB/s (here for about half a second), never below the bar.
        let t = run(&mut v, &[0.0; 3], t, 132);
        let c = v.channel(1, t);
        assert!(c.hold_db < -10.0 && c.hold_db > -22.0, "falling after the hold: {}", c.hold_db);
        let t = run(&mut v, &[0.0; 3], t, 600);
        assert_eq!(v.channel(1, t).hold_db, v.channel(1, t).shown_db, "the mark meets the bar");
    }

    #[test]
    fn a_menu_that_opens_again_starts_from_silence() {
        let mut v = InputLevelsView::default();
        let t = run(&mut v, &[1.0], 0.0, 3);
        assert_eq!(v.channel(0, t).hold_db, 0.0);
        assert_eq!(v.channel(0, t + FRAME), ChannelLevel::default(), "not stepped this frame: silence");
        // Half a second later (the menu was closed), a silent read: no stale hold from before.
        let t = t + 0.5;
        v.step(&[0.0], t);
        assert_eq!(v.channel(0, t), ChannelLevel::default());
        // A second step in the same frame changes nothing.
        v.step(&[1.0], t);
        assert_eq!(v.channel(0, t), ChannelLevel::default());
    }

    #[test]
    fn entries_meter_the_channels_their_route_reads() {
        let mut io = IoMap::for_device("ASIO", "Test", 8, 2);
        io.rename_path("In 5", "Guitar").unwrap();
        assert_eq!(entry_channels(&io, "In 3"), [2]);
        assert_eq!(entry_channels(&io, "In 3-4"), [2, 3]);
        assert_eq!(entry_channels(&io, "Guitar"), [4], "a named path by its channels");
        assert!(entry_channels(&io, "In 9").is_empty(), "past the open input");
        assert!(entry_channels(&io, "FX 1").is_empty(), "a bus");
        assert!(entry_channels(&io, "none").is_empty(), "No input");
    }
}
