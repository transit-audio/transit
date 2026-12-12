//! Every change to a stored note goes through `transit_midi::ops::edit_notes` (#676: "Centralize note
//! pitch changes and associated polyphonic aftertouch handling in a shared editing operation. Future
//! editors must inherit the same correctness."), which moves the note's poly aftertouch with it.
//!
//! The compiler holds most of the rule: `Sequence::notes` is a `transit_midi::Notes`, readable as a
//! slice, with no `DerefMut` and no mutable iterator, so the only `&mut [Note]` of a stored sequence
//! is the one `edit_notes` lends. What the type cannot see is a note list replaced WHOLE: a new list
//! built from edited copies and assigned over the stored one, or the stored one taken out, edited as
//! a plain `Vec` and put back. This source check, line-based and deliberately simple, flags those two
//! shapes in the non-test code of every crate and app:
//! (a) an assignment over a `notes` field: `x.notes = ...`;
//! (b) a `notes` field taken out, swapped or overwritten in place: `std::mem::take(&mut x.notes)`,
//!     `mem::replace`, `mem::swap`, `x.notes.clone_from(..)`;
//! (c) a destructured `notes` binding written through: `*notes = ...`.
//! A line that rustfmt splits (`x` / `.notes` / ` = ...`) is joined to the line before it first. Each
//! flagged line carries `// pitch: kept <reason>` on the line or the line above (the reason is
//! mandatory): the list it writes is not a sequence's notes, or no stored note's pitch or time changes
//! (a split moving notes out whole). A new editor that rewrites notes as a whole list fails here until
//! it goes through `edit_notes` or says why nothing it writes changes a stored note.

use std::path::{Path, PathBuf};

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if path.is_dir() {
            if name != "tests" && name != "target" {
                sources(&path, out);
            }
        } else if name.ends_with(".rs") && !name.contains("test") {
            out.push(path);
        }
    }
}

/// Whether `rest` (the text after a match) starts an assignment: `=` but not `==`.
fn assigns(rest: &str) -> bool {
    let r = rest.trim_start();
    r.starts_with('=') && !r.starts_with("==")
}

/// The reason a line can replace a note list whole, if it can.
fn flagged(line: &str) -> Option<&'static str> {
    let code = line.split("//").next().unwrap_or("");
    if code.match_indices(".notes").any(|(at, _)| {
        let rest = &code[at + ".notes".len()..];
        !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_') && assigns(rest)
    }) {
        return Some("replaces a note list whole");
    }
    if code.contains(".notes.clone_from(") {
        return Some("overwrites a note list from another");
    }
    if code.match_indices("*notes").any(|(at, _)| {
        let rest = &code[at + "*notes".len()..];
        !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_') && assigns(rest)
    }) {
        return Some("writes a note list through a binding");
    }
    for call in ["mem::take(&mut ", "mem::replace(&mut ", "mem::swap(&mut "] {
        for (at, _) in code.match_indices(call) {
            let expr: String = code[at + call.len()..].chars().take_while(|c| c.is_alphanumeric() || "_.()*".contains(*c)).collect();
            if expr.trim_end_matches(')').ends_with(".notes") {
                return Some("takes a note list out");
            }
        }
    }
    None
}

fn marked(line: &str) -> bool {
    line.find("// pitch:").is_some_and(|at| line[at + "// pitch:".len()..].trim().strip_prefix("kept").is_some_and(|why| !why.trim().is_empty()))
}

/// The code lines of `text`, a line that starts with `.` joined to the one before it; an inline
/// `#[cfg(test)] mod name {` block ends the file's code. Each keeps the number of its first line.
fn code_lines(text: &str) -> Vec<(usize, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<(usize, String)> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if line.trim() == "#[cfg(test)]"
            && let Some(next) = lines[i + 1..].iter().find(|l| !l.trim().starts_with("#["))
            && next.trim_start().starts_with("mod ")
            && next.trim_end().ends_with('{')
        {
            break;
        }
        match out.last_mut() {
            Some((_, prev)) if line.trim_start().starts_with('.') => prev.push_str(line.trim()),
            _ => out.push((i, (*line).to_string())),
        }
    }
    out
}

fn unmarked(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    for group in ["crates", "apps"] {
        let Ok(entries) = std::fs::read_dir(root.join(group)) else { continue };
        for entry in entries {
            sources(&entry.unwrap().path().join("src"), &mut files);
        }
    }
    files.sort();
    let mut bad = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let lines = code_lines(&text);
        for (k, (i, line)) in lines.iter().enumerate() {
            let Some(why) = flagged(line) else { continue };
            let above = k.checked_sub(1).map(|j| lines[j].1.as_str());
            if !marked(line) && !above.is_some_and(marked) {
                bad.push(format!("{}:{}: {why}: {}", file.strip_prefix(root).unwrap().display(), i + 1, line.trim()));
            }
        }
    }
    bad
}

#[test]
fn no_code_replaces_a_stored_note_list_whole_without_saying_why() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let bad = unmarked(&root);
    assert!(
        bad.is_empty(),
        "a note list replaced whole outside `transit_midi::ops::edit_notes`: edit the notes through it, or mark a line \
         that changes no stored note with `// pitch: kept <reason>`:\n{}",
        bad.join("\n")
    );
}

/// The rule's own cases: what it flags, what a marker clears, and a chain rustfmt splits.
#[test]
fn the_note_list_rule_flags_whole_replacements_and_honors_its_markers() {
    for line in [
        "sequence.notes = moved.into();",
        "let old = std::mem::take(&mut seq.notes);",
        "std::mem::swap(&mut a.notes, &mut b);",
        "seq.notes.clone_from(&edited);",
        "*notes = edited.into();",
    ] {
        assert!(flagged(line).is_some(), "{line}");
        assert!(marked(&format!("{line} // pitch: kept a split moves notes out whole")));
    }
    for line in ["if a.notes == b.notes {", "let notes = &seq.notes;", "seq.notes.push(n);", "let n = seq.notes.len();", "if *notes == other {"] {
        assert!(flagged(line).is_none(), "{line}");
    }
    assert!(!marked("seq.notes = v.into(); // pitch: kept"), "a kept marker needs its reason");
    // Only the joined line shows the take: `&mut sequence` on one line, `.notes);` on the next.
    let split = code_lines("fn f() {\n    let old = std::mem::take(&mut sequence\n        .notes);\n}\n");
    assert!(split.iter().any(|(_, l)| flagged(l).is_some()), "{split:?}");
}
