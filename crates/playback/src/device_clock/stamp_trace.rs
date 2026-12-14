//! The CSV text of a recorded stamp trace: one row per device callback, the format of the saved
//! Focusrite trace (`tests/focusrite_asio_trace.csv`) with columns appended. The first six
//! columns and the `#` comment lines are the saved trace's, so a reader of that file reads a new
//! one unchanged; the appended columns carry what a capture adds. Pure text: no I/O.

use super::{Direction, Quality, Stamp};

/// The saved trace's columns, in its order.
pub const SAVED_COLUMNS: &str = "open,direction,frames,backend_callback_ns,backend_frame_ns,host_callback_ns";
/// All columns: the saved trace's, then the callback's ordinal in its direction, the stream ordinal
/// of its first frame, the nominal rate in Hz, the stamp's quality and its offset uncertainty in
/// nanoseconds (`none` where the stamp claims none).
pub const COLUMNS: &str = "open,direction,frames,backend_callback_ns,backend_frame_ns,host_callback_ns,callback_index,first_frame,nominal_rate,quality,offset_uncertainty_ns";

/// One device callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    /// Which open of the stream the callback belongs to (a capture has one: 0).
    pub open: u64,
    pub direction: Direction,
    /// The callback's ordinal in its direction, counting callbacks a full ring dropped, so a gap
    /// in the indexes is a drop.
    pub index: u64,
    pub first_frame: u64,
    pub frames: u32,
    pub nominal_rate: u32,
    pub stamp: Stamp,
}

fn direction_name(direction: Direction) -> &'static str {
    if direction == Direction::Input { "input" } else { "output" }
}

fn quality_name(quality: Quality) -> &'static str {
    match quality {
        Quality::Invalid => "Invalid",
        Quality::Arrival => "Arrival",
        Quality::BackendEstimate => "BackendEstimate",
        Quality::Measured => "Measured",
    }
}

impl Row {
    /// The row as one CSV line, without a line end.
    pub fn line(&self) -> String {
        let uncertainty = self.stamp.offset_uncertainty_ns.map_or_else(|| "none".to_string(), |n| n.to_string());
        format!(
            "{},{},{},{},{},{},{},{},{},{},{}",
            self.open,
            direction_name(self.direction),
            self.frames,
            self.stamp.backend_callback_ns,
            self.stamp.backend_frame_ns,
            self.stamp.host_callback_ns,
            self.index,
            self.first_frame,
            self.nominal_rate,
            quality_name(self.stamp.quality),
            uncertainty
        )
    }

    /// Read one line of [`Row::line`]'s format.
    pub fn parse(line: &str) -> Result<Row, String> {
        let fields: Vec<&str> = line.split(',').collect();
        let [open, direction, frames, callback, frame, host, index, first_frame, rate, quality, uncertainty] = fields[..] else {
            return Err(format!("expected 11 columns, got {}", fields.len()));
        };
        let number = |name: &str, text: &str| text.parse::<u64>().map_err(|_| format!("{name}: `{text}` is not a count"));
        let signed = |name: &str, text: &str| text.parse::<i64>().map_err(|_| format!("{name}: `{text}` is not a number"));
        let direction = match direction {
            "input" => Direction::Input,
            "output" => Direction::Output,
            other => return Err(format!("direction: `{other}`")),
        };
        let quality = match quality {
            "Invalid" => Quality::Invalid,
            "Arrival" => Quality::Arrival,
            "BackendEstimate" => Quality::BackendEstimate,
            "Measured" => Quality::Measured,
            other => return Err(format!("quality: `{other}`")),
        };
        let offset_uncertainty_ns = if uncertainty == "none" { None } else { Some(number("offset_uncertainty_ns", uncertainty)?) };
        Ok(Row {
            open: number("open", open)?,
            direction,
            index: number("callback_index", index)?,
            first_frame: number("first_frame", first_frame)?,
            frames: u32::try_from(number("frames", frames)?).map_err(|_| "frames: too large".to_string())?,
            nominal_rate: u32::try_from(number("nominal_rate", rate)?).map_err(|_| "nominal_rate: too large".to_string())?,
            stamp: Stamp {
                host_callback_ns: number("host_callback_ns", host)?,
                backend_callback_ns: signed("backend_callback_ns", callback)?,
                backend_frame_ns: signed("backend_frame_ns", frame)?,
                quality,
                offset_uncertainty_ns,
            },
        })
    }
}

/// A `#` comment line: readers skip every line that starts with `#`.
pub fn comment(text: &str) -> String {
    format!("# {text}")
}

/// The column header line (a comment, as in the saved trace).
pub fn column_header() -> String {
    comment(COLUMNS)
}
