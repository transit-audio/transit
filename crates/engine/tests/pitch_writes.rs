//! Every change to a stored note's pitch goes through `transit_midi::ops::edit_notes` (#676: "Centralize
//! note pitch changes and associated polyphonic aftertouch handling in a shared editing operation.
//! Future editors must inherit the same correctness."), which moves the note's poly aftertouch with it.
//!
//! A source check, line-based and deliberately simple, over the non-test code of `crates/engine/src`
//! and `crates/midi/src`. It flags each line that can change a stored note:
//! (a) a pitch assignment: `.pitch =`, `.pitch +=`, `.pitch -=`;
//! (b) a mutable borrow of a note list: `&mut <expr>.notes`, `.notes.iter_mut(` (and `get_mut`,
//!     `last_mut`, `first_mut`, `as_mut_slice`, `split_at_mut`, `swap(`);
//! (c) an assignment into or over a note list: `.notes[..] =`, `.notes =`;
//! (d) a note built from another with a new pitch: `Note { pitch.. ..base }`.
//! Each flagged line carries a marker on the line or the line above: `// pitch: edit_notes` (the code
//! runs inside the closure `edit_notes` is given, or is a slice operation only called there) or
//! `// pitch: kept <reason>` (no stored note's pitch can change there; the reason is mandatory).
//! A new editor that writes notes directly fails here until it goes through `edit_notes` or says why
//! no pitch changes.

use std::path::{Path, PathBuf};

const BORROWS: &[&str] =
    &[".notes.iter_mut(", ".notes.get_mut(", ".notes.last_mut(", ".notes.first_mut(", ".notes.as_mut_slice(", ".notes.split_at_mut(", ".notes.swap("];

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if path.is_dir() {
            if name != "tests" {
                sources(&path, out);
            }
        } else if name.ends_with(".rs") && !name.contains("test") {
            out.push(path);
        }
    }
}

/// Whether `rest` (the text after a match) starts an assignment: `=` but not `==`, or `+=`, `-=`.
fn assigns(rest: &str) -> bool {
    let r = rest.trim_start();
    (r.starts_with('=') && !r.starts_with("==")) || r.starts_with("+=") || r.starts_with("-=")
}

/// The reason a line can change a stored note, if it can.
fn flagged(line: &str) -> Option<&'static str> {
    let code = line.split("//").next().unwrap_or("");
    if code.match_indices(".pitch").any(|(at, _)| assigns(&code[at + ".pitch".len()..])) {
        return Some("assigns a pitch");
    }
    if BORROWS.iter().any(|b| code.contains(b)) {
        return Some("borrows a note list mutably");
    }
    for (at, _) in code.match_indices("&mut ") {
        let expr: String = code[at + 5..].chars().take_while(|c| c.is_alphanumeric() || "_.()*".contains(*c)).collect();
        if expr.ends_with(".notes") {
            return Some("borrows a note list mutably");
        }
    }
    for (at, _) in code.match_indices(".notes[") {
        let rest = &code[at..];
        if let Some(close) = rest.find(']')
            && assigns(&rest[close + 1..])
        {
            return Some("assigns into a note list");
        }
    }
    if code.match_indices(".notes").any(|(at, _)| {
        let rest = &code[at + ".notes".len()..];
        !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_') && assigns(rest)
    }) {
        return Some("replaces a note list");
    }
    if let Some(at) = code.find("Note {")
        && let tail = &code[at..]
        && tail.contains("pitch")
        && tail.match_indices("..").any(|(i, _)| !tail[i + 2..].starts_with('='))
    {
        return Some("builds a note with a new pitch from another");
    }
    None
}

fn marked(line: &str) -> bool {
    line.find("// pitch:").is_some_and(|at| {
        let rest = line[at + "// pitch:".len()..].trim();
        rest.starts_with("edit_notes") || rest.strip_prefix("kept").is_some_and(|why| !why.trim().is_empty())
    })
}

/// The lines of `text` the check reads: an inline `#[cfg(test)] mod name {` block ends the file's code.
fn code_lines(text: &str) -> Vec<(usize, &str)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if line.trim() == "#[cfg(test)]"
            && let Some(next) = lines[i + 1..].iter().find(|l| !l.trim().starts_with("#["))
            && next.trim_start().starts_with("mod ")
            && next.trim_end().ends_with('{')
        {
            break;
        }
        out.push((i, *line));
    }
    out
}

fn unmarked(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    for dir in ["crates/engine/src", "crates/midi/src"] {
        sources(&root.join(dir), &mut files);
    }
    files.sort();
    let mut bad = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let lines = code_lines(&text);
        for (k, (i, line)) in lines.iter().enumerate() {
            let Some(why) = flagged(line) else { continue };
            let above = k.checked_sub(1).map(|j| lines[j].1);
            if !marked(line) && !above.is_some_and(marked) {
                bad.push(format!("{}:{}: {why}: {}", file.strip_prefix(root).unwrap().display(), i + 1, line.trim()));
            }
        }
    }
    bad
}

#[test]
fn every_change_to_a_stored_notes_pitch_goes_through_edit_notes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let bad = unmarked(&root);
    assert!(
        bad.is_empty(),
        "note writes outside `transit_midi::ops::edit_notes`: route them through it, or mark a line that changes no \
         pitch with `// pitch: kept <reason>`:\n{}",
        bad.join("\n")
    );
}

/// The rule's own cases: what it flags and what a marker clears.
#[test]
fn the_pitch_write_rule_flags_direct_note_writes_and_honors_its_markers() {
    for line in [
        "n.pitch = 61;",
        "note.pitch += 2;",
        "for n in seq.notes.iter_mut() {",
        "let n = seq.notes.get_mut(i)?;",
        "transit_midi::ops::transpose(&mut seq.notes, 2);",
        "sequence.notes[i] = moved;",
        "sequence.notes = rest;",
        "edits.push(Note { pitch, ..*old });",
    ] {
        assert!(flagged(line).is_some(), "{line}");
        assert!(marked(&format!("{line} // pitch: edit_notes")));
    }
    for line in [
        "if n.pitch == 60 {",
        "let notes = &seq.notes;",
        "seq.notes.push(n);",
        "Note { pitch: 60, velocity: 1, start: 0 }",
        "x.notes == y.notes",
        "let r = 0..=9;",
    ] {
        assert!(flagged(line).is_none(), "{line}");
    }
    assert!(!marked("n.pitch = 1; // pitch: kept"), "a kept marker needs its reason");
    assert!(marked("n.pitch = 1; // pitch: kept an import builds new notes"));
}
