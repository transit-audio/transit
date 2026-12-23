//! The links `cargo xtask indexes --validate` and `--check` follow (ADR 0050), so that a renamed or deleted ADR,
//! escape record or known issue cannot leave a dead link behind:
//!
//! 1. every relative link written in a Markdown file under `docs/adr`, `docs/escapes` or `docs/known-issues`
//!    (outside the generated README blocks, which `main` regenerates after the merge);
//! 2. every relative link in any other Markdown file whose target lies in one of those folders;
//! 3. the `adr` values of `site/data/coming.toml`.
//!
//! A link is `[text](target)`, resolved from the folder of the file it is written in; a target may be a file or a
//! folder, and its name must match in case: Windows and most macOS disks ignore case, Linux does not. Absolute URLs,
//! anchors on the same page, addresses, targets that start with `/` or `<` and anything in a code fence or an inline
//! code span are not links to a file here.
//!
//! The files are the ones git lists (tracked, or new and not ignored, as `cargo xtask assets` counts them), without
//! the test fixtures and without vendored code, which `.gitattributes` marks `linguist-vendored`. A target exists
//! when git lists it too, so a file that only one machine holds satisfies no link.

use crate::indexes::{ADR_DIR, BEGIN, END, ESCAPES_DIR, KNOWN_DIR, normalize};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

/// Vendored trees keep their upstream links.
pub const NOT_VENDORED: &str = ":(exclude,attr:linguist-vendored)";
/// Fixtures hold broken links on purpose.
pub const FIXTURES: &str = "xtask/tests/fixtures/";
pub const COMING: &str = "site/data/coming.toml";

/// The files git lists for `pathspecs` (`/` separators, relative to `root`) and the working tree still holds, in order.
pub fn repository_files(root: &Path, pathspecs: &[&str]) -> Result<Vec<String>, String> {
    let deleted = git_files(root, &["--deleted"], pathspecs)?;
    let mut files = git_files(root, &["--cached", "--others", "--exclude-standard"], pathspecs)?;
    files.retain(|file| !deleted.contains(file));
    Ok(files.into_iter().collect())
}

fn git_files(root: &Path, which: &[&str], pathspecs: &[&str]) -> Result<BTreeSet<String>, String> {
    let out = Command::new("git")
        .current_dir(root)
        .args(["ls-files", "-z"])
        .args(which)
        .arg("--")
        .args(pathspecs)
        .output()
        .map_err(|e| format!("git ls-files: {e}"))?;
    if !out.status.success() {
        return Err(format!("git ls-files failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    Ok(String::from_utf8_lossy(&out.stdout).split('\0').filter(|p| !p.is_empty()).map(str::to_string).collect())
}

/// `path` and every folder above it, longest first.
fn with_folders(path: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(path), |path| path.rsplit_once('/').map(|(folder, _)| folder))
}

/// Whether `path` is an index folder or lies in one, in any case: a link written `docs/ADR/` means the folder and is
/// checked, and the check then finds that no such folder exists.
pub fn in_index_folder(path: &str) -> bool {
    with_folders(path).any(|folder| [ADR_DIR, ESCAPES_DIR, KNOWN_DIR].iter().any(|dir| folder.eq_ignore_ascii_case(dir)))
}

/// A link as written (without a title) and its line, counted from 1.
#[derive(Debug, PartialEq)]
pub struct Link {
    pub line: usize,
    pub target: String,
}

impl Link {
    /// The target without its query and fragment, when it is a relative path to a file.
    pub fn path(&self) -> Option<&str> {
        if self.target.starts_with('<') || !crate::indexes::is_relative(&self.target) {
            return None;
        }
        self.target.split(['#', '?']).next().filter(|path| !path.is_empty())
    }
}

/// Every `[text](target)` in `text` outside code, in order.
pub fn links(text: &str) -> Vec<Link> {
    let text = without_code(&normalize(text));
    let mut out = Vec::new();
    let (mut line, mut rest) = (1, text.as_str());
    while let Some(at) = rest.find("](") {
        line += rest[..at].matches('\n').count();
        rest = &rest[at + 2..];
        let mut depth = 0i32;
        let end = rest.find(|c: char| {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            depth < 0
        });
        let Some(end) = end else { continue };
        if let Some(target) = rest[..end].split_whitespace().next() {
            out.push(Link { line, target: target.to_string() });
        }
    }
    out
}

/// `text` with every character in a code fence or an inline code span replaced by a space; the lines stay.
fn without_code(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut fence: Option<(char, usize)> = None;
    let mut block = String::new();
    for line in text.split_inclusive('\n') {
        let start = line.trim_start_matches([' ', '\t', '>']);
        let mark = start.chars().next().unwrap_or(' ');
        let run = start.chars().take_while(|c| *c == mark).count();
        let after = &start[run * mark.len_utf8()..];
        let fences = matches!(mark, '`' | '~') && run >= 3;
        match fence {
            Some((open, length)) => {
                blank(line, &mut out);
                if fences && mark == open && run >= length && after.trim().is_empty() {
                    fence = None;
                }
            }
            None if fences && (mark == '~' || !after.contains('`')) => {
                flush(&mut block, &mut out);
                blank(line, &mut out);
                fence = Some((mark, run));
            }
            None => {
                // A code span ends with its paragraph, so an unmatched backtick hides nothing after it.
                if starts_block(start) {
                    flush(&mut block, &mut out);
                }
                block.push_str(line);
                if start.starts_with('#') {
                    flush(&mut block, &mut out);
                }
            }
        }
    }
    flush(&mut block, &mut out);
    out
}

fn blank(text: &str, out: &mut String) {
    out.extend(text.chars().map(|c| if c == '\n' { '\n' } else { ' ' }));
}

/// Whether a line without its indentation is blank or starts a heading, a table row or a list item.
fn starts_block(line: &str) -> bool {
    let item = line.trim_start_matches(|c: char| c.is_ascii_digit());
    let numbered = item.len() < line.len() && (item.starts_with(". ") || item.starts_with(") "));
    line.trim().is_empty() || numbered || ["#", "|", "- ", "* ", "+ "].iter().any(|mark| line.starts_with(mark))
}

/// Moves one paragraph to `out` with its code spans blanked: a run of backticks up to the next run of the same length.
fn flush(block: &mut String, out: &mut String) {
    let mut rest = block.as_str();
    while let Some(at) = rest.find(['`', '\\']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if rest.starts_with('\\') {
            let escaped = 1 + rest[1..].chars().next().map_or(0, char::len_utf8);
            out.push_str(&rest[..escaped]);
            rest = &rest[escaped..];
            continue;
        }
        let run = rest.len() - rest.trim_start_matches('`').len();
        let end = closing_run(&rest[run..], run).map_or(run, |end| run + end);
        if end > run {
            blank(&rest[..end], out);
        } else {
            out.push_str(&rest[..run]);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    block.clear();
}

/// The end of the first run of exactly `length` backticks in `text`.
fn closing_run(text: &str, length: usize) -> Option<usize> {
    let mut from = 0;
    while let Some(at) = text[from..].find('`') {
        let start = from + at;
        let run = text[start..].len() - text[start..].trim_start_matches('`').len();
        from = start + run;
        if run == length {
            return Some(from);
        }
    }
    None
}

/// `target` written in a file in the folder `from`, as a path from the root; `None` when it leaves the repository.
/// The root itself is `.`.
pub fn resolve(from: &str, target: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in from.split('/').chain(target.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(if parts.is_empty() { ".".to_string() } else { parts.join("/") })
}

/// `text` of the page `file` with the lines of a generated index block blanked.
fn hand_written(file: &str, text: &str) -> String {
    let text = normalize(text);
    if !(in_index_folder(file) && file.ends_with("/README.md")) {
        return text;
    }
    match (text.find(BEGIN), text.find(END)) {
        (Some(begin), Some(end)) if begin < end => {
            let mut out = text[..begin].to_string();
            blank(&text[begin..end], &mut out);
            out + &text[end..]
        }
        _ => text,
    }
}

/// A link the index check follows.
pub struct Checked {
    pub file: String,
    pub link: Link,
    /// The path from the root the link means; `None` when it leaves the repository.
    pub resolved: Option<String>,
}

/// Every link of rules 1 and 2, by file and line.
pub fn checked_links(root: &Path) -> Result<Vec<Checked>, String> {
    let mut out = Vec::new();
    for file in repository_files(root, &["*.md", NOT_VENDORED])? {
        if file.starts_with(FIXTURES) {
            continue;
        }
        let text = fs::read_to_string(root.join(&file)).map_err(|e| format!("{file}: {e}"))?;
        let folder = file.rsplit_once('/').map_or("", |(folder, _)| folder);
        for link in links(&hand_written(&file, &text)) {
            let Some(target) = link.path() else { continue };
            let resolved = resolve(folder, target);
            if in_index_folder(&file) || resolved.as_deref().is_some_and(in_index_folder) {
                out.push(Checked { file: file.clone(), link, resolved });
            }
        }
    }
    Ok(out)
}

#[derive(serde::Deserialize)]
struct Coming {
    #[serde(default)]
    item: Vec<Item>,
}

#[derive(serde::Deserialize)]
struct Item {
    adr: Option<toml::Spanned<String>>,
}

/// The `adr` values of `site/data/coming.toml` with their lines; none when the file does not exist.
pub fn coming_adrs(root: &Path) -> Result<Vec<Link>, String> {
    let path = root.join(COMING);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(&path).map_err(|e| format!("{COMING}: {e}"))?;
    let coming: Coming = toml::from_str(&text).map_err(|e| format!("{COMING}: {e}"))?;
    let line = |at: usize| 1 + text[..at].matches('\n').count();
    Ok(coming.item.into_iter().filter_map(|item| item.adr).map(|adr| Link { line: line(adr.span().start), target: adr.into_inner() }).collect())
}

/// Fails with one line per broken link: its file, its line, the target as written and where that points.
pub fn check(root: &Path) -> Result<(), String> {
    let files = repository_files(root, &[])?;
    // Compared by name, never on the disk, which may ignore case.
    let present: BTreeSet<&str> = files.iter().flat_map(|file| with_folders(file)).chain(["."]).collect();
    let mut problems = Vec::new();
    for Checked { file, link: Link { line, target }, resolved } in checked_links(root)? {
        match resolved {
            Some(path) if present.contains(path.as_str()) => {}
            Some(path) => problems.push(format!(
                "{file}:{line}: the link `{target}` points at {path}, which git does not list under exactly that name (a link is written from its file's own folder)"
            )),
            None => problems.push(format!("{file}:{line}: the link `{target}` points outside the repository")),
        }
    }
    for Link { line, target } in coming_adrs(root)? {
        if !files.contains(&target) {
            problems.push(format!(
                "{COMING}:{line}: the adr `{target}` is not a file git lists under exactly that name (it is a path from the repository root)"
            ));
        }
    }
    if problems.is_empty() { Ok(()) } else { Err(problems.join("\n")) }
}
