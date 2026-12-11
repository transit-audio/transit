//! The displayed tempo (ADR 0043 amendment 2026-12-10 (2), item 2.7): for the tempo field, the
//! hover pane's Tempo row and the MIDI Monitor, nothing else. Storage is reserved when the port
//! attaches; an update allocates nothing.

use super::fit::{bpm_of, line};

/// Points the display window holds at most.
pub const DISPLAY_POINTS: usize = 2048;
/// Arrival time the display window covers.
pub const DISPLAY_SPAN_NS: u64 = 8_000_000_000;
/// Arrival time between two display updates.
pub const UPDATE_NS: u64 = 250_000_000;
/// Points the display window needs before its own line is used.
pub const LONG_MIN: usize = 25;

/// Which source the shown value came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DisplayState {
    /// No valid fit in the current counting run: the shown value, if any, is the provisional
    /// tempo (this device's last measured tempo), labeled `(last measured)`.
    #[default]
    Waiting,
    /// A valid fit; the display window has fewer than 25 points: the control window's line,
    /// labeled `(measuring)`.
    Measuring,
    /// The display window's own line.
    Steady,
    /// A persistent deviation: the control window's line, the display window reset at each update
    /// that still deviates.
    Tracking,
}

#[derive(Clone, Copy, Debug, Default)]
struct Point {
    c: i64,
    h: u64,
}

pub struct Display {
    points: Box<[Point]>,
    /// Index of the oldest point and the number held.
    start: usize,
    len: usize,
    /// The arrival index (within the counting run) of the newest point added.
    last_added: u64,
    last_update: Option<u64>,
    tracking: bool,
    /// Consecutive deviating updates of one sign while steady, and that sign.
    deviations: u32,
    sign: i8,
    /// Consecutive updates without deviation while tracking.
    agree: u32,
    shown: Option<f64>,
    state: DisplayState,
}

impl Default for Display {
    fn default() -> Self {
        Self {
            points: vec![Point::default(); DISPLAY_POINTS].into_boxed_slice(),
            start: 0,
            len: 0,
            last_added: 0,
            last_update: None,
            tracking: false,
            deviations: 0,
            sign: 0,
            agree: 0,
            shown: None,
            state: DisplayState::Waiting,
        }
    }
}

impl Display {
    /// The value shown (rounded to 0.1 BPM) and its state. The value survives a new counting run,
    /// as the last measured tempo, until a new valid fit replaces it.
    #[must_use]
    pub fn view(&self) -> (Option<f64>, DisplayState) {
        (self.shown, self.state)
    }

    /// A new counting run: nothing of the old run's window survives; the shown value stays as the
    /// last measured tempo.
    pub fn reset_run(&mut self) {
        self.clear_window();
        self.last_added = 0;
        self.last_update = None;
        self.tracking = false;
        self.deviations = 0;
        self.sign = 0;
        self.agree = 0;
        self.state = DisplayState::Waiting;
    }

    /// A restart of the control window (item 2.4) resets the display window.
    pub fn clear_window(&mut self) {
        self.start = 0;
        self.len = 0;
    }

    /// Keeps only the newest `n` points.
    fn keep_newest(&mut self, n: usize) {
        if self.len > n {
            self.start = (self.start + self.len - n) % DISPLAY_POINTS;
            self.len = n;
        }
    }

    fn point(&self, i: usize) -> Point {
        self.points.get((self.start + i) % DISPLAY_POINTS).copied().unwrap_or_default()
    }

    /// Adds a point the control fit accepted, `arrival` its index in the counting run. A point is
    /// added once, in arrival order; then the window drops what is older than 8 s of arrival time
    /// and what exceeds 2048 points.
    pub fn add(&mut self, arrival: u64, c: i64, h: u64) {
        if arrival <= self.last_added {
            return;
        }
        self.last_added = arrival;
        if self.len == DISPLAY_POINTS {
            self.start = (self.start + 1) % DISPLAY_POINTS;
            self.len -= 1;
        }
        let at = (self.start + self.len) % DISPLAY_POINTS;
        if let Some(slot) = self.points.get_mut(at) {
            *slot = Point { c, h };
            self.len += 1;
        }
        while self.len > 0 && h.saturating_sub(self.point(0).h) > DISPLAY_SPAN_NS {
            self.start = (self.start + 1) % DISPLAY_POINTS;
            self.len -= 1;
        }
    }

    /// `B_long`: the least-squares line over the display window, from 25 points.
    fn long(&self) -> Option<f64> {
        if self.len < LONG_MIN {
            return None;
        }
        let newest = self.point(self.len - 1);
        let points = (0..self.len).map(|i| {
            let p = self.point(i);
            ((p.c - newest.c) as f64, p.h as f64 - newest.h as f64)
        });
        let (slope, _) = line(points)?;
        (slope > 0.0).then(|| bpm_of(slope))
    }

    /// One arrival at `h`. `line_bpm` is `B_line` (the control window's accepted points), `None`
    /// before a valid fit exists in the counting run. Updates run every 250 ms of arrival time.
    pub fn update(&mut self, h: u64, line_bpm: Option<f64>) {
        let Some(line_bpm) = line_bpm else {
            self.state = DisplayState::Waiting;
            return;
        };
        if self.last_update.is_some_and(|t| h.saturating_sub(t) < UPDATE_NS) {
            return;
        }
        self.last_update = Some(h);
        let long = self.long();
        let deviates = long.is_some_and(|long| (line_bpm - long).abs() >= 0.005 * long);
        if self.tracking {
            if deviates {
                self.keep_newest(LONG_MIN);
                self.agree = 0;
            } else {
                self.agree += 1;
                if self.agree >= 3 {
                    self.tracking = false;
                    self.deviations = 0;
                    self.sign = 0;
                }
            }
        } else {
            if let (true, Some(long)) = (deviates, long) {
                let sign = if line_bpm > long { 1 } else { -1 };
                self.deviations = if self.sign == sign { self.deviations + 1 } else { 1 };
                self.sign = sign;
            } else {
                self.deviations = 0;
                self.sign = 0;
            }
            if self.deviations >= 3 {
                self.tracking = true;
                self.keep_newest(LONG_MIN);
                self.agree = 0;
            }
        }
        let long = self.long();
        let (source, state) = match (self.tracking, long) {
            (true, _) => (line_bpm, DisplayState::Tracking),
            (false, Some(long)) => (long, DisplayState::Steady),
            (false, None) => (line_bpm, DisplayState::Measuring),
        };
        self.state = state;
        if self.shown.is_none_or(|shown| (source - shown).abs() >= 0.08) {
            self.shown = Some((source * 10.0).round() / 10.0);
        }
    }
}
