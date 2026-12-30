//! The guard that keeps engine code off the file system (#25): every file a command reads or
//! writes by path goes through `io` (`read_file`, `write_file` and the other checked helpers
//! there), which check the roots. Engine code that reaches for the file system itself would bypass
//! them, so none may: every file under `src/` except `io.rs` and its `io/` submodules, the
//! gateway modules named below and test-only code. Audio is decoded into the session when it
//! enters it (import, open, sampler load), so playback and bounce read nothing from disk and need
//! no check of their own. Plug-in scans live in the host crates. The engine modules that read and
//! write a fixed folder are `autosave.rs`, `midi_journal.rs` and the kept-pass modules
//! (`kept_pass.rs` and its `kept_pass_check.rs` and `kept_pass_deps.rs`): crash-recovery copies,
//! take journals and kept recordings in the app's own data folders, which no command names, so
//! they are skipped too. (A kept pass's audio is still read through the checked access:
//! `check_read`, then `io::disk::probe`.)
//!
//! Test-only code is what `#[cfg(test)]` (or `#[cfg(all(test, ..))]`) gates: the item after the
//! attribute, wherever it is in the file, and every file a test-only module declaration names,
//! with the modules those files declare in turn, unless a production module also references
//! them. Everything else is scanned, also below a test item: a production item after a test
//! module is still production. This is a source heuristic, not exhaustive enforcement: it does
//! not expand macros, follow `include!`, or evaluate `cfg_attr`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// What the guard looks for on a line of production code (comments and literals left out).
const TOUCHES: [&str; 9] = ["std::fs", "fs::", "File::open", "File::create", "OpenOptions", ".is_file()", ".exists()", ".is_dir()", "canonicalize"];

/// `text` with every comment and the contents of every string and character literal blanked to
/// spaces (line breaks kept), so brackets, attributes and the words the guard looks for are only
/// ever code. One char in, one char out: positions agree with `text`.
fn code_only(text: &str) -> Vec<char> {
    let src: Vec<char> = text.chars().collect();
    let mut out = src.clone();
    let blank = |out: &mut Vec<char>, from: usize, to: usize| {
        for c in &mut out[from..to.min(src.len())] {
            if *c != '\n' {
                *c = ' ';
            }
        }
    };
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut i = 0;
    while i < src.len() {
        let next = src.get(i + 1).copied();
        match src[i] {
            '/' if next == Some('/') => {
                let end = src[i..].iter().position(|&c| c == '\n').map_or(src.len(), |n| i + n);
                blank(&mut out, i, end);
                i = end;
            }
            '/' if next == Some('*') => {
                // Block comments nest.
                let (mut depth, mut j) = (0usize, i);
                while j < src.len() {
                    if src[j] == '/' && src.get(j + 1) == Some(&'*') {
                        depth += 1;
                        j += 2;
                    } else if src[j] == '*' && src.get(j + 1) == Some(&'/') {
                        depth -= 1;
                        j += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        j += 1;
                    }
                }
                blank(&mut out, i, j);
                i = j;
            }
            'r' if (i == 0 || !ident(src[i - 1]) || (src[i - 1] == 'b' && (i == 1 || !ident(src[i - 2])))) && matches!(next, Some('"' | '#')) => {
                // A raw string, `r"..."` or `r#"..."#` (also after `b`).
                let hashes = src[i + 1..].iter().take_while(|&&c| c == '#').count();
                if src.get(i + 1 + hashes) != Some(&'"') {
                    i += 1;
                    continue;
                }
                let open = i + 2 + hashes;
                let mut j = open;
                while j < src.len() && !(src[j] == '"' && src[j + 1..].iter().take(hashes).filter(|&&c| c == '#').count() == hashes) {
                    j += 1;
                }
                blank(&mut out, open, j);
                i = j + 1 + hashes;
            }
            '"' => {
                let mut j = i + 1;
                while j < src.len() && src[j] != '"' {
                    j += if src[j] == '\\' { 2 } else { 1 };
                }
                blank(&mut out, i + 1, j);
                i = j + 1;
            }
            '\'' => {
                // A character literal (`'{'`, `'\n'`, `'\''`), or else a lifetime or label.
                let end = if next == Some('\\') {
                    src[i + 2..].iter().skip(1).position(|&c| c == '\'').map(|n| i + 3 + n)
                } else if src.get(i + 2) == Some(&'\'') {
                    Some(i + 2)
                } else {
                    None
                };
                match end {
                    Some(end) => {
                        blank(&mut out, i + 1, end);
                        i = end + 1;
                    }
                    None => i += 1,
                }
            }
            _ => i += 1,
        }
    }
    out
}

/// Is the attribute `attr` (code, `#[...]`) one that compiles its item only for tests?
fn test_only(attr: &str) -> bool {
    let attr: String = attr.chars().filter(|c| !c.is_whitespace()).collect();
    attr == "#[cfg(test)]" || attr.starts_with("#[cfg(all(test,")
}

/// The index just past the bracket that closes the one opening at `open`.
fn closing(code: &[char], open: usize) -> usize {
    let mut depth = 0i64;
    for (j, &c) in code.iter().enumerate().skip(open) {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    return j + 1;
                }
            }
            _ => {}
        }
    }
    code.len()
}

/// The end of the item (or statement, or field) starting at `from`: past its `;` (or, for a
/// statement or field, its `,`), past the block that closes it, or at the bracket that closes what
/// holds it. An item (`fn`, `impl`, `mod`, ...) may have commas in its generics and `where` clause.
fn item_end(code: &[char], from: usize) -> usize {
    let head: String = code[from..].iter().take(80).collect();
    let words = head.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).take(6);
    let item = words
        .into_iter()
        .any(|w| matches!(w, "fn" | "impl" | "struct" | "enum" | "trait" | "mod" | "const" | "static" | "type" | "use" | "union" | "macro_rules"));
    let mut j = from;
    while j < code.len() {
        match code[j] {
            ';' => return j + 1,
            ',' if !item => return j + 1,
            '{' => return closing(code, j),
            '(' | '[' => j = closing(code, j),
            ')' | ']' | '}' => return j,
            _ => j += 1,
        }
    }
    code.len()
}

/// A module declared without a body (`mod name;`) in a file: its name, the `#[path]` it carries,
/// the inline modules it sits in, and whether it is test-only.
#[derive(Debug, PartialEq)]
struct Declared {
    name: String,
    path: Option<String>,
    inline: Vec<String>,
    test: bool,
}

/// What the guard reads of one file: its production lines (1-based number, code only) and the
/// modules it declares.
#[derive(Debug, Default)]
struct Scanned {
    lines: Vec<(usize, String)>,
    declared: Vec<Declared>,
}

/// Read the source `text` of one file.
fn scan(text: &str) -> Scanned {
    let src: Vec<char> = text.chars().collect();
    let code = code_only(text);
    let mut tested = vec![false; code.len()];
    let mut declared = Vec::new();
    // The inline modules open at a position: (name, the index of their closing brace).
    let mut inline: Vec<(String, usize)> = Vec::new();
    let mut i = 0;
    while i < code.len() {
        inline.retain(|(_, end)| *end > i);
        let starts_word = i == 0 || !(code[i - 1].is_alphanumeric() || code[i - 1] == '_');
        if code[i] == '#' && code.get(i + 1) == Some(&'[') {
            // An item's attributes, then the item.
            let (mut test, mut path, mut j) = (false, None, i);
            while code.get(j) == Some(&'#') && code.get(j + 1) == Some(&'[') {
                let end = closing(&code, j + 1);
                let attr: String = code[j..end].iter().collect();
                test |= test_only(&attr);
                let compact: String = attr.chars().filter(|c| !c.is_whitespace()).collect();
                if compact.starts_with("#[path=") {
                    let raw: String = src[j..end].iter().collect();
                    path = raw.split('"').nth(1).map(str::to_string);
                }
                j = end;
                while code.get(j).is_some_and(|c| c.is_whitespace()) {
                    j += 1;
                }
            }
            let end = item_end(&code, j);
            let item: String = code[j..end].iter().collect();
            if test {
                tested[i..end].iter_mut().for_each(|t| *t = true);
            }
            match module_declared(&item) {
                Some(name) => {
                    declared.push(Declared { name, path, inline: inline.iter().map(|(n, _)| n.clone()).collect(), test: tested[i] });
                    i = end;
                }
                // The item itself is read on: the modules a test-only one declares are test-only.
                None => i = j,
            }
            continue;
        }
        if starts_word && code[i..].starts_with(&['m', 'o', 'd', ' ']) {
            let end = item_end(&code, i);
            let item: String = code[i..end].iter().collect();
            if let Some(name) = module_declared(&item) {
                let within = tested[i];
                declared.push(Declared { name, path: None, inline: inline.iter().map(|(n, _)| n.clone()).collect(), test: within });
            } else if let Some(open) = code[i..end].iter().position(|&c| c == '{') {
                let name: String = code[i + 4..i + open].iter().collect::<String>().trim().to_string();
                inline.push((name, end.saturating_sub(1)));
            }
        }
        i += 1;
    }
    let mut lines = Vec::new();
    let (mut n, mut line, mut test_line) = (1, String::new(), true);
    for (k, &c) in code.iter().enumerate() {
        if c == '\n' {
            if !test_line {
                lines.push((n, std::mem::take(&mut line)));
            }
            (n, test_line) = (n + 1, true);
            line.clear();
        } else {
            line.push(c);
            test_line &= tested[k] || c.is_whitespace();
        }
    }
    if !test_line {
        lines.push((n, line));
    }
    Scanned { lines, declared }
}

/// The module `item` declares without a body (`mod name;`, `pub(crate) mod name;`), if it does.
fn module_declared(item: &str) -> Option<String> {
    let item = item.trim();
    let rest = item.strip_suffix(';')?.trim();
    let rest = rest.strip_prefix("pub").map_or(rest, |r| r.trim_start().strip_prefix("(").map_or(r, |r| r.split_once(')').map_or(r, |(_, r)| r)));
    let name = rest.trim().strip_prefix("mod ")?.trim();
    name.chars().all(|c| c.is_alphanumeric() || c == '_').then(|| name.to_string())
}

/// The files `declared`, in the file `file`, can be. A `#[path]` is relative to the file's folder
/// (inside inline modules, to the folder they make). Without one, the module's own file or its
/// `mod.rs` in the folder of the declaring module: the file's own folder for `lib.rs`, `mod.rs`
/// and a file loaded through `#[path]` (`by_path`), else the folder named after the file.
fn module_files(file: &Path, d: &Declared, by_path: bool) -> Vec<PathBuf> {
    let dir = file.parent().unwrap_or(Path::new(""));
    let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let mut base = dir.to_path_buf();
    if !by_path && !matches!(stem, "lib" | "main" | "mod") {
        base.push(stem);
    }
    base.extend(&d.inline);
    match &d.path {
        Some(p) if d.inline.is_empty() => vec![dir.join(p)],
        Some(p) => vec![base.join(p)],
        None => vec![base.join(format!("{}.rs", d.name)), base.join(&d.name).join("mod.rs")],
    }
}

/// Every production line under `src` that touches the file system, as `path:line: code`, except
/// in the `gateway` files and files referenced only by test-only modules.
fn offenders(src: &Path, gateway: impl Fn(&Path) -> bool) -> Vec<String> {
    fn walk(dir: &Path, files: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, files);
            } else if path.extension().is_some_and(|e| e == "rs") {
                files.push(path);
            }
        }
    }
    let mut files = vec![];
    walk(src, &mut files);
    let scanned: Vec<(PathBuf, Scanned)> = files.into_iter().map(|f| (f.clone(), scan(&std::fs::read_to_string(&f).unwrap()))).collect();
    // The files loaded through a `#[path]` of their parent's.
    let by_path: BTreeSet<PathBuf> =
        scanned.iter().flat_map(|(file, s)| s.declared.iter().filter(|d| d.path.is_some()).flat_map(|d| module_files(file, d, false))).collect();
    // Test-only files, and the files they declare in turn.
    let mut test_files: BTreeSet<PathBuf> = BTreeSet::new();
    loop {
        let before = test_files.len();
        for (file, s) in &scanned {
            let whole = test_files.contains(file);
            for d in s.declared.iter().filter(|d| d.test || whole) {
                test_files.extend(module_files(file, d, by_path.contains(file)));
            }
        }
        if test_files.len() == before {
            break;
        }
    }
    // A production reference wins, including for descendants of a shared file. Start with
    // files not reached through test-only declarations, then follow their production modules.
    let mut production: BTreeSet<PathBuf> = scanned.iter().filter(|(file, _)| !test_files.contains(file)).map(|(file, _)| file.clone()).collect();
    loop {
        let before = production.len();
        for (file, s) in &scanned {
            if production.contains(file) {
                for d in s.declared.iter().filter(|d| !d.test) {
                    production.extend(module_files(file, d, by_path.contains(file)));
                }
            }
        }
        if production.len() == before {
            break;
        }
    }
    let mut out = vec![];
    for (file, s) in &scanned {
        if gateway(file) || !production.contains(file) {
            continue;
        }
        for (n, line) in &s.lines {
            let line = line.trim();
            if TOUCHES.iter().any(|w| line.contains(w)) {
                out.push(format!("{}:{n}: {line}", file.display()));
            }
        }
    }
    out
}

#[test]
fn commands_do_not_touch_the_file_system_themselves() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    assert!(src.join("lib.rs").is_file() && src.join("cmd/file.rs").is_file());
    // `io` and `file_access` are the checked gateway; `autosave`, `midi_journal` and the
    // kept-pass modules write the app's own folders.
    let gateway = |path: &Path| {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let top = path.parent() == Some(src.as_path())
            && matches!(
                name,
                "io.rs"
                    | "file_access.rs"
                    | "autosave.rs"
                    | "autosave_journal.rs"
                    | "midi_journal.rs"
                    | "kept_pass.rs"
                    | "kept_pass_check.rs"
                    | "kept_pass_deps.rs"
            );
        // `io/` holds submodules of `io.rs` (the bounce writers), behind the same checks.
        top || path.starts_with(src.join("io"))
    };
    let found = offenders(&src, gateway);
    assert!(found.is_empty(), "use the checked helpers in crate::io (read_file, write_file, ...): {found:#?}");
}

/// A fixture crate under a scratch folder: `files` as (path under `src`, text).
fn fixture(name: &str, files: &[(&str, &str)]) -> (transit_test_support::TestDir, PathBuf) {
    let dir = transit_test_support::TestDir::new(&format!("file-access-guard-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    let src = dir.join("src");
    for (path, text) in files {
        let path = src.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    (dir, src)
}

/// The fixture's offenders as `file:line`.
fn found(src: &Path) -> Vec<String> {
    offenders(src, |_| false)
        .iter()
        .map(|o| {
            let rel = o.strip_prefix(&src.display().to_string()).unwrap_or(o).trim_start_matches(['/', '\\']);
            rel.splitn(3, ':').take(2).collect::<Vec<_>>().join(":").replace('\\', "/")
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

#[test]
fn file_access_after_a_test_item_is_caught() {
    let lib = r#"mod cmd;

pub fn ok() {}

#[cfg(test)]
mod tests {
    #[test]
    fn t() {
        let _ = std::fs::read("fixture");
    }
}

pub fn later() -> bool {
    std::path::Path::new("x").exists()
}

#[cfg(test)]
fn helper() {
    let _ = std::fs::File::open("x");
}

pub fn last() {
    let _ = std::fs::write("y", b"");
}
"#;
    let cmd = "pub fn run() {}\n#[cfg(test)]\nmod tests;\n#[cfg(not(test))]\npub fn real() { let _ = std::fs::remove_file(\"z\"); }\n";
    let cmd_tests = "fn t() { let _ = std::fs::read(\"fixture\"); }\n";
    let (dir, src) = fixture("after-test", &[("lib.rs", lib), ("cmd.rs", cmd), ("cmd/tests.rs", cmd_tests)]);
    assert_eq!(found(&src), vec!["cmd.rs:5", "lib.rs:14", "lib.rs:23"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn nested_test_modules_and_the_files_they_declare_are_test_only() {
    let lib = r#"#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;

pub mod outer {
    #[cfg(all(test, unix))]
    mod inner {
        mod deeper {
            fn f() { let _ = std::fs::read("a"); }
        }
    }
    pub fn g() { let _ = std::fs::read("b"); }
}
"#;
    let lib_tests = "mod more;\nfn t() { let _ = std::fs::read(\"c\"); }\n";
    let more = "fn u() { let _ = std::fs::read(\"d\"); }\n";
    let (dir, src) = fixture("nested", &[("lib.rs", lib), ("lib_tests.rs", lib_tests), ("more.rs", more)]);
    assert_eq!(found(&src), vec!["lib.rs:12"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn comments_and_literals_neither_hide_nor_fake_an_item_boundary() {
    let lib = r##"pub fn a() -> char { '{' }
// std::fs in a comment is not code
pub fn b() -> &'static str { "}}} std::fs::read" }
pub fn c() -> &'static str { r#"{ #[cfg(test)] mod x { "# }
/* #[cfg(test)] { */
pub fn d() { let _ = std::fs::read("e"); }
#[cfg(test)]
const T: &str = "}";
pub fn f() { let _ = std::fs::read("g"); }
"##;
    let (dir, src) = fixture("literals", &[("lib.rs", lib)]);
    assert_eq!(found(&src), vec!["lib.rs:6", "lib.rs:9"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn raw_byte_strings_do_not_fake_code_or_hide_later_code() {
    let plain = r#"const A: &[u8] = br"\";
pub fn real() { let _ = std::fs::read("x"); }
"#;
    let hashed = r##"const B: &[u8] = br#"" std::fs::read #[cfg(test)] mod fake { "#;
pub fn real() { let _ = std::fs::read("x"); }
"##;
    for (name, lib) in [("raw-bytes", plain), ("raw-bytes-hashed", hashed)] {
        let (_dir, src) = fixture(name, &[("lib.rs", lib)]);
        assert_eq!(found(&src), vec!["lib.rs:2"], "{name}");
    }
}

#[test]
fn files_shared_by_test_and_production_modules_are_scanned_with_their_children() {
    let lib = r#"#[cfg(test)]
#[path = "shared.rs"]
mod tests;
#[path = "shared.rs"]
mod production;
"#;
    let shared = "mod child;\nfn f() { let _ = std::fs::read(\"x\"); }\n";
    let child = "fn g() { let _ = std::fs::read(\"y\"); }\n";
    let (_dir, src) = fixture("shared", &[("lib.rs", lib), ("shared.rs", shared), ("child.rs", child)]);
    assert_eq!(found(&src), vec!["child.rs:1", "shared.rs:2"]);
}
