//! What the status line says when loading a session had to put meter changes on bar lines (#877,
//! [`transit_time::MeterRepair`]), in bars and beats. The load notes before it have every change by
//! its tick, one each.

use transit_time::{BarBeat, MeterEvent, MeterRepair};

/// The most changes of one outcome named; past it, two are named and the rest are counted.
const NAMED: usize = 3;

const WHY: &str = "A meter change starts on a bar line, and each bar line holds one.";

/// Whether `note` is [`status_note`]'s: a surface that shows every load note leaves it out, since
/// the notes before it have every change.
pub fn is_meter_status_note(note: &str) -> bool {
    note.ends_with(WHY)
}

/// The one of the session load notes `notes` to show for corrected meter changes.
pub fn meter_note_to_show(notes: &[String]) -> Option<&String> {
    notes.iter().find(|n| is_meter_status_note(n))
}

/// The note to show for `repairs` (at least one): what was not applied, then what was moved. More
/// than one starts with how many and where all of them are, so a line cut to fit still says it.
pub(crate) fn status_note(repairs: &[MeterRepair]) -> String {
    let (mut lost, mut moved) = (Vec::new(), Vec::new());
    for r in repairs {
        match r {
            MeterRepair::Conflict { stays, not_applied, from } => {
                lost.push(format!("{} at {} ({} stays at the start of bar {})", signature(not_applied), place(from), signature(stays), from.bar))
            }
            MeterRepair::Moved { meter, from, .. } => {
                moved.push(format!("{} from {} to the start of bar {}", signature(meter), place(from), from.bar))
            }
        }
    }
    let said = [
        ("Meter change not applied", "Meter changes not applied", &lost),
        ("Meter change moved to a bar line", "Meter changes moved to bar lines", &moved),
    ]
    .into_iter()
    .filter(|(_, _, items)| !items.is_empty())
    .map(|(one, several, items)| match items.len() {
        1 => format!("{one}: {}. ", items.join("; ")),
        n if n > NAMED => format!("{several} ({n}): {} and {} more. ", items[..NAMED - 1].join("; "), n - (NAMED - 1)),
        n => format!("{several} ({n}): {}. ", items.join("; ")),
    })
    .collect::<String>();
    let lead = if repairs.len() > 1 { format!("{} meter changes corrected; the log lists every one. ", repairs.len()) } else { String::new() };
    format!("{lead}{said}{WHY}")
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
