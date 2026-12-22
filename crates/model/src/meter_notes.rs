//! What the musician is told when loading a session had to put meter changes on bar lines (#877,
//! [`transit_time::MeterRepair`]).

use transit_time::{BarBeat, MeterEvent, MeterRepair};

/// The most changes of one outcome named in the note shown; past it, two are named and the rest
/// are counted.
const NAMED: usize = 3;

const WHY: &str = "A meter change starts on a bar line, and each bar line holds one.";

/// What the shown note starts with, after their number, when there is more than one change: how many
/// and where all of them are come before the names, so a line cut to fit still says it.
const LEAD: &str = "meter changes corrected; the log lists every one.";

/// Whether `note` is the status line's form ([`LEAD`]) of the note before it, which has every
/// change: a surface that shows every load note leaves it out.
pub fn is_meter_status_note(note: &str) -> bool {
    note.split_once(' ').is_some_and(|(_, rest)| rest.starts_with(LEAD))
}

/// The one of the session load notes `notes` to show for corrected meter changes.
pub fn meter_note_to_show(notes: &[String]) -> Option<&String> {
    notes.iter().find(|n| is_meter_status_note(n)).or_else(|| notes.iter().find(|n| n.starts_with("Meter change") && n.ends_with(WHY)))
}

/// The load notes for `repairs`: one naming every change, what was not applied, then what was moved;
/// after it, when there is more than one change, the one to show ([`LEAD`]), which past [`NAMED`] of
/// an outcome names only some.
pub(crate) fn load_notes(repairs: &[MeterRepair]) -> Vec<String> {
    if repairs.is_empty() {
        return Vec::new();
    }
    let (mut lost, mut moved) = (Vec::new(), Vec::new());
    for r in repairs {
        match r {
            MeterRepair::Conflict { stays, not_applied, from } => {
                lost.push(format!("{} at {} ({} stays at the start of bar {})", signature(not_applied), place(from), signature(stays), from.bar))
            }
            MeterRepair::Moved { meter, from } => moved.push(format!("{} from {} to the start of bar {}", signature(meter), place(from), from.bar)),
        }
    }
    let said = |named: usize| {
        [
            ("Meter change not applied", "Meter changes not applied", &lost),
            ("Meter change moved to a bar line", "Meter changes moved to bar lines", &moved),
        ]
        .into_iter()
        .filter(|(_, _, items)| !items.is_empty())
        .map(|(one, several, items)| match items.len() {
            1 => format!("{one}: {}. ", items.join("; ")),
            n if n > named => format!("{several} ({n}): {} and {} more. ", items[..named - 1].join("; "), n - (named - 1)),
            n => format!("{several} ({n}): {}. ", items.join("; ")),
        })
        .collect::<String>()
    };
    let shown = format!("{}{WHY}", said(NAMED));
    if repairs.len() == 1 {
        return vec![shown];
    }
    let every =
        if lost.len().max(moved.len()) > NAMED { format!("Every corrected meter change. {}", said(usize::MAX).trim_end()) } else { shown.clone() };
    vec![every, format!("{} {LEAD} {shown}", repairs.len())]
}

fn signature(m: &MeterEvent) -> String {
    format!("{}/{}", m.numerator, m.denominator)
}

/// "bar 2, beat 3", with the tick when it is between two beats.
fn place(at: &BarBeat) -> String {
    match at.tick {
        0 => format!("bar {}, beat {}", at.bar, at.beat),
        tick => format!("bar {}, beat {}, tick {tick}", at.bar, at.beat),
    }
}
