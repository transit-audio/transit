//! What the musician is told when loading a session had to put meter changes on bar lines (#877,
//! [`transit_time::MeterRepair`]).

use transit_time::{BarBeat, MeterEvent, MeterRepair};

/// The most changes of one outcome named in the note shown; past it, two are named and the rest
/// are counted, and a note with the full list goes before it, for the log.
const NAMED: usize = 3;

const WHY: &str = "A meter change starts on a bar line, and each bar line holds one.";

/// What the shown note starts with when it names only some of the changes: where all of them are
/// comes before the names, so a line cut to fit still says it.
const SHORTENED: &str = "Meter changes corrected; the log lists every one.";

/// Whether `note` repeats, shortened for the status line, the full list in the note before it: a
/// surface that shows every load note leaves it out.
pub fn is_shortened_meter_note(note: &str) -> bool {
    note.starts_with(SHORTENED)
}

/// Whether `note`, a session load note, is the one to show for corrected meter changes (never the
/// full list that goes before it).
pub fn is_meter_note(note: &str) -> bool {
    note.starts_with("Meter change") && note.ends_with(WHY)
}

/// The load notes for `repairs`: one note naming what was not applied, then what was moved; before
/// it, when that note names only some of the changes, one that names all of them. The outcomes and
/// their counts come before the names, so nothing that shortens the line hides that there were more.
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
    let shown = said(NAMED);
    if lost.len().max(moved.len()) > NAMED {
        vec![format!("Every corrected meter change. {}", said(usize::MAX).trim_end()), format!("{SHORTENED} {shown}{WHY}")]
    } else {
        vec![format!("{shown}{WHY}")]
    }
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
