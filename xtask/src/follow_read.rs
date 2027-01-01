//! `cargo xtask follow-read`: the audio callback's read of the follow slot, inspected in the linked release program.
//!
//! The read (`FollowSlot::read` in `crates/playback/src/player/audio/follow_slot.rs`) is what the audio callback does
//! once a block to learn what the followed clock last published. Its source promises sixteen attempts of plain loads
//! with a pause between them. This gate holds the machine code of the program that ships to that, on the processor
//! and system it runs on: an assembly listing of one crate is not what link-time optimization leaves.
//!
//! What it does:
//!
//! 1. builds `transit` in the release profile for the host, by the command of the release workflow and with
//!    `--features` as the release of that platform has them (or takes `--binary`). Where the linker leaves no symbols
//!    in the program (MSVC), the build is of `transit` alone and asks the linker for a map file beside the program,
//!    which changes no code; `--map` names one for a program given by `--binary`;
//! 2. finds the read by its symbol, in the program's symbol table or the map;
//! 3. disassembles it with the toolchain's own `llvm-objdump` (`rustup component add llvm-tools`) and applies
//!    [`rules`];
//! 4. checks that the source keeps the read out of line (`#[inline(never)]` on it), that the program holds one
//!    function of that name, and that some instruction of the program calls it directly.
//!
//! What that proves, and what it does not:
//!
//! - The function judged is the only copy of the read in the program. The attribute is what guarantees it: the
//!   compiler may not put the read inside a caller, where a copy could not be told from the code around it. The gate
//!   fails when the attribute is gone or when the program has no such function, or more than one.
//! - The function is in use: the program is disassembled whole and searched for a direct call of it or jump to it.
//! - Who calls it is known from the source, not from the program. `Follow::adopt` makes the read at a block boundary,
//!   and the compiler is free to build `adopt` into whatever calls it, so the gate does not ask for a caller by
//!   name. Where the symbols bound the function a call is in, that function must hold no pause hint of its own, as
//!   a second spinning loop beside the call would; where they do not, the gate says so and goes on.
//! - The attribute does not reach `read_over`, the loop the read is made of: only the source says the shipped program
//!   makes no other instance of it.
//!
//! It never starts the program.

mod listing;
mod rules;
#[cfg(test)]
mod tests;

use listing::{Arch, Flow, Instruction};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A function by the pieces of its path as symbols spell them (each name after its length, in both of the
/// compiler's manglings), and the names it may have.
struct Named {
    path: &'static [&'static str],
    names: &'static [&'static str],
}

const READ: Named = Named { path: &["16transit_playback", "6player", "5audio", "11follow_slot", "10FollowSlot"], names: &["4read"] };

/// Where the read is written, from the repository's root, and how its definition starts there.
const SOURCE: &str = "crates/playback/src/player/audio/follow_slot.rs";
const DEFINITION: &str = "pub fn read(&self)";
const OUT_OF_LINE: &str = "#[inline(never)]";

/// The most the read is disassembled for when no later symbol ends it sooner. The rules judge only what its entry
/// reaches.
const SPAN: u64 = 0x1000;
/// The most of a function that calls the read that is searched for a pause hint; a call further than this from the
/// symbol before it is in no function the symbols bound.
const CALLER_SPAN: u64 = 0x10000;

/// Whether `source` keeps the read out of line: it defines the read once, and the attribute is among the attributes
/// and comments right above that definition.
fn kept_out_of_line(source: &str) -> Result<(), String> {
    let lines: Vec<&str> = source.lines().map(str::trim).collect();
    let definitions: Vec<usize> = (0..lines.len()).filter(|&n| lines[n].starts_with(DEFINITION)).collect();
    let &[definition] = definitions.as_slice() else {
        return Err(format!("{SOURCE} defines the read ({DEFINITION}) {} times: this gate knows one", definitions.len()));
    };
    let above = lines[..definition].iter().rev().take_while(|line| line.starts_with("#[") || line.starts_with("//"));
    if above.into_iter().any(|line| *line == OUT_OF_LINE) {
        Ok(())
    } else {
        Err(format!(
            "{SOURCE}: the read is not marked {OUT_OF_LINE}. Without it the compiler may put the read inside its callers, where this gate cannot \
             judge it"
        ))
    }
}

impl Named {
    /// What follows the function's name in `symbol`, when `symbol` is of this path and one of these names.
    fn rest<'a>(&self, symbol: &'a str) -> Option<&'a str> {
        let mut rest = symbol;
        for piece in self.path {
            rest = rest.split_once(piece)?.1;
        }
        self.names.iter().find_map(|name| rest.strip_prefix(name))
    }

    /// The function itself: nothing follows its name but the older mangling's hash and the suffix link-time
    /// optimization gives a function it made visible to other units. A closure or an instance of it is not it.
    fn is(&self, symbol: &str) -> bool {
        let Some(rest) = self.rest(symbol) else { return false };
        let rest = rest.split_once(".llvm.").map_or(rest, |(before, _)| before);
        let hash =
            rest.strip_prefix("17h").and_then(|h| h.strip_suffix('E')).is_some_and(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()));
        rest.is_empty() || hash
    }
}

/// The program's symbols in code, by address.
#[derive(Debug, Default)]
struct Symbols(Vec<(u64, String)>);

impl Symbols {
    /// From `llvm-nm --defined-only`: `address type name`, code being of type `T`, `t`, `W` or `w`.
    fn from_nm(text: &str) -> Self {
        let lines = text.lines().filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (address, kind, name) = (fields.next()?, fields.next()?, fields.next()?);
            (["T", "t", "W", "w"].contains(&kind) && !name.starts_with('$')).then_some(())?;
            Some((u64::from_str_radix(address, 16).ok()?, name.to_string()))
        });
        Self::sorted(lines.collect())
    }

    /// From a map file of the MSVC linker: `section:offset name address ...`, the address being where the program
    /// is loaded by preference, which is what the disassembler prints too.
    fn from_map(text: &str) -> Self {
        let lines = text.lines().filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (place, name, address) = (fields.next()?, fields.next()?, fields.next()?);
            let (section, offset) = place.split_once(':')?;
            let hex = |s: &str, len: usize| s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit());
            (hex(section, 4) && section != "0000" && hex(offset, 8) && hex(address, 16)).then_some(())?;
            Some((u64::from_str_radix(address, 16).ok()?, name.to_string()))
        });
        Self::sorted(lines.collect())
    }

    fn sorted(mut symbols: Vec<(u64, String)>) -> Self {
        symbols.sort();
        symbols.dedup();
        Self(symbols)
    }

    fn matching(&self, wanted: impl Fn(&str) -> bool) -> Vec<(u64, &str)> {
        self.0.iter().filter(|(_, name)| wanted(name)).map(|(address, name)| (*address, name.as_str())).collect()
    }

    /// Where the symbol at `start` ends at the latest: the next symbol's address, or `span` on.
    fn end(&self, start: u64, span: u64) -> u64 {
        let next = self.0.iter().map(|(address, _)| *address).find(|address| *address > start);
        next.unwrap_or(u64::MAX).min(start.saturating_add(span))
    }

    fn name_at(&self, address: u64) -> Option<String> {
        self.0.iter().find(|(a, _)| *a == address).map(|(_, name)| name.clone())
    }

    /// The function `address` is in, as far as the symbols say: the last symbol at or before it, when `address` is
    /// within `span` of it.
    fn holding(&self, address: u64, span: u64) -> Option<(u64, &str)> {
        let (start, name) = self.0.iter().rev().find(|(a, _)| *a <= address)?;
        (address - start < span).then_some((*start, name.as_str()))
    }
}

/// The address of the instruction on `line` of a disassembly, when it calls, jumps or branches straight to one of
/// `targets`.
fn call_of(arch: Arch, line: &str, targets: &[u64]) -> Option<u64> {
    // Most lines of a program name none of them: look before reading the line as an instruction.
    if !targets.iter().any(|target| line.contains(&format!("0x{target:x}"))) {
        return None;
    }
    let code = listing::instructions(arch, line).ok()?;
    let [instruction] = code.as_slice() else { return None };
    match listing::flow(arch, instruction) {
        Ok(Flow::Call(Some(to)) | Flow::Jump(to) | Flow::Branch(to)) if targets.contains(&to) => Some(instruction.address),
        _ => None,
    }
}

/// The toolchain's own tools, from the `llvm-tools` component.
struct Tools {
    objdump: PathBuf,
    nm: PathBuf,
    /// The host triple.
    host: String,
}

fn stdout_of(command: &mut Command) -> Result<String, String> {
    let shown = format!("{command:?}");
    let out = command.output().map_err(|e| format!("{shown}: {e}"))?;
    if !out.status.success() {
        return Err(format!("{shown} failed ({}): {}", out.status, String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

impl Tools {
    fn find() -> Result<Self, String> {
        let rustc = || Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
        let version = stdout_of(rustc().arg("-vV"))?;
        let host = version.lines().find_map(|l| l.strip_prefix("host: ")).ok_or("rustc -vV names no host")?.trim().to_string();
        let bin = Path::new(stdout_of(rustc().args(["--print", "sysroot"]))?.trim()).join("lib").join("rustlib").join(&host).join("bin");
        let tool = |name: &str| {
            let path = bin.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
            if path.is_file() { Ok(path) } else { Err(format!("{} is missing: rustup component add llvm-tools", path.display())) }
        };
        Ok(Self { objdump: tool("llvm-objdump")?, nm: tool("llvm-nm")?, host })
    }

    fn disassembly(&self, binary: &Path, start: u64, end: u64) -> Result<String, String> {
        let range = [format!("--start-address=0x{start:x}"), format!("--stop-address=0x{end:x}")];
        stdout_of(Command::new(&self.objdump).args(["-d", "--no-show-raw-insn"]).args(range).arg(binary))
    }

    /// The addresses of the instructions of the whole program that call or jump straight to one of `targets`. The
    /// listing of a program is long, so it is read a line at a time and not kept.
    fn calls(&self, binary: &Path, arch: Arch, targets: &[u64]) -> Result<Vec<u64>, String> {
        let mut command = Command::new(&self.objdump);
        command.args(["-d", "--no-show-raw-insn"]).arg(binary).stdout(Stdio::piped());
        let shown = format!("{command:?}");
        let mut child = command.spawn().map_err(|e| format!("{shown}: {e}"))?;
        let mut lines = BufReader::new(child.stdout.take().ok_or("the disassembler has no output")?);
        let (mut found, mut line) = (Vec::new(), Vec::new());
        loop {
            line.clear();
            if lines.read_until(b'\n', &mut line).map_err(|e| format!("{shown}: {e}"))? == 0 {
                break;
            }
            found.extend(call_of(arch, &String::from_utf8_lossy(&line), targets));
        }
        let status = child.wait().map_err(|e| format!("{shown}: {e}"))?;
        if status.success() { Ok(found) } else { Err(format!("{shown} failed ({status})")) }
    }
}

/// `--binary`, `--map` and `--features`, each with its value.
#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    binary: Option<PathBuf>,
    map: Option<PathBuf>,
    features: Option<String>,
}

const USAGE: &str = "usage: cargo xtask follow-read [--features <features of the release>] [--binary <program> [--map <linker map>]]";

fn options(args: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let value = args.next().ok_or(USAGE)?;
        match arg.as_str() {
            "--binary" => options.binary = Some(value.into()),
            "--map" => options.map = Some(value.into()),
            "--features" => options.features = Some(value.clone()),
            _ => return Err(USAGE.into()),
        }
    }
    if options.map.is_some() && options.binary.is_none() || options.binary.is_some() && options.features.is_some() {
        return Err(USAGE.into());
    }
    Ok(options)
}

/// Builds the release program for the host and returns it, with the linker's map where the host has one.
fn build(cargo: &dyn Fn() -> Command, host: &str, features: Option<&str>) -> Result<(PathBuf, Option<PathBuf>), String> {
    let metadata = stdout_of(crate::for_reading(&mut cargo()).args(["metadata", "--locked", "--format-version", "1", "--no-deps"]))?;
    let metadata: serde_json::Value = serde_json::from_str(&metadata).map_err(|e| format!("cargo metadata: {e}"))?;
    let release = Path::new(metadata["target_directory"].as_str().ok_or("cargo metadata names no target directory")?).join("release");
    let binary = release.join(format!("transit{}", std::env::consts::EXE_SUFFIX));
    // The MSVC linker puts no symbols in the program, and the toolchain's tools do not read the debug file it writes.
    let map = host.ends_with("-msvc").then(|| release.join("transit.map"));
    let mut command = cargo();
    // The host's program: a target set for other commands would put another one somewhere else.
    command.env_remove("CARGO_BUILD_TARGET");
    if map.is_some() {
        // An argument for the linker needs `cargo rustc`, which builds one program. Cargo then resolves the
        // dependencies for `transit` alone; on Windows that is today the resolution of the release build.
        command.args(["rustc", "--locked", "--release", "-p", "transit", "--bin", "transit"]);
    } else {
        // As release.yml builds: the shipped programs in one call, so that Cargo gives their shared dependencies
        // the features the release has.
        command.args(["build", "--locked", "--release"]);
        command.args(crate::release_features::SHIPPED.iter().flat_map(|package| ["-p", package]));
    }
    if let Some(features) = features {
        command.args(["--features", features]);
    }
    if let Some(map) = &map {
        command.args(["--", "-C", &format!("link-arg=/MAP:{}", map.display())]);
    }
    let shown = format!("{command:?}");
    let status = command.status().map_err(|e| format!("{shown}: {e}"))?;
    if !status.success() {
        return Err(format!("{shown} failed ({status})"));
    }
    Ok((binary, map))
}

/// One function of the program, disassembled.
struct Function {
    arch: Arch,
    listing: String,
    code: Vec<Instruction>,
}

fn function(tools: &Tools, binary: &Path, symbols: &Symbols, start: u64, span: u64) -> Result<Function, String> {
    let listing = tools.disassembly(binary, start, symbols.end(start, span))?;
    let arch = listing::arch_of(&listing)?;
    let code = listing::instructions(arch, &listing)?;
    if code.first().map(|i| i.address) != Some(start) {
        return Err(format!("the disassembly does not start at {start:x}:\n{listing}"));
    }
    Ok(Function { arch, listing, code })
}

/// Whether the program uses the read as these rules can follow: `calls` of its instructions call the read, and of
/// the functions that hold them, each comes by its name and whether it has a pause hint of its own. Names the problem
/// when there is one.
fn used(calls: usize, callers: &[(&str, bool)]) -> Result<(), String> {
    if calls == 0 {
        return Err("no instruction of the program calls the read directly: it is not in use, or is reached in a way this gate cannot follow".into());
    }
    match callers.iter().find(|(_, pauses)| *pauses) {
        Some((name, _)) => {
            Err(format!("{name} calls the read and holds a pause hint of its own: a second spinning loop, which this gate does not judge"))
        }
        None => Ok(()),
    }
}

/// `cargo xtask follow-read`.
pub fn run(args: &[String], cargo: &dyn Fn() -> Command) -> Result<(), String> {
    let options = options(args)?;
    let source = crate::root().join(SOURCE);
    kept_out_of_line(&std::fs::read_to_string(&source).map_err(|e| format!("{}: {e}", source.display()))?)?;
    let tools = Tools::find()?;
    let (binary, map) = match options.binary {
        Some(binary) => (binary, options.map),
        None => build(cargo, &tools.host, options.features.as_deref())?,
    };
    let symbols = match &map {
        Some(map) => Symbols::from_map(&std::fs::read_to_string(map).map_err(|e| format!("{}: {e}", map.display()))?),
        None => Symbols::from_nm(&stdout_of(Command::new(&tools.nm).arg("--defined-only").arg(&binary))?),
    };
    let shown = binary.display().to_string().replace(std::path::MAIN_SEPARATOR, "/");
    println!("follow-read: {shown}, {} symbols in code", symbols.0.len());
    if symbols.0.is_empty() {
        return Err("the program has no symbols (stripped, or an MSVC program without --map)".into());
    }
    let mut reads = symbols.matching(|name| READ.is(name));
    reads.dedup_by_key(|(address, _)| *address);
    let &[(start, name)] = reads.as_slice() else {
        return Err(format!(
            "the program holds {} functions named as the read, and this gate judges exactly one. The source keeps it out of line, so this is a \
             change in how the program is built or how its symbols are spelled (see xtask/src/follow_read.rs)",
            if reads.is_empty() { "no".to_string() } else { reads.len().to_string() }
        ));
    };
    let mut problems = Vec::new();
    let read = function(&tools, &binary, &symbols, start, SPAN)?;
    println!("follow-read: {name} at {start:x}, {:?}\n{}", read.arch, read.listing.trim_end());
    match rules::judge(read.arch, &read.code, &|address| symbols.name_at(address)) {
        Ok(shape) => println!(
            "follow-read: {} instructions reached, {} in the one loop, count of {} stepped at [{}], {} pause hint(s)",
            shape.reached,
            shape.in_loop,
            rules::ATTEMPTS,
            shape.step,
            shape.pauses
        ),
        Err(found) => problems.extend(found),
    }
    // The read's own jumps are not calls of it.
    let own = start..symbols.end(start, SPAN);
    let calls: Vec<u64> = tools.calls(&binary, read.arch, &[start])?.into_iter().filter(|site| !own.contains(site)).collect();
    let holding: BTreeMap<u64, &str> = calls.iter().filter_map(|site| symbols.holding(*site, CALLER_SPAN)).collect();
    let unbounded = calls.iter().filter(|site| symbols.holding(**site, CALLER_SPAN).is_none()).count();
    let mut callers = Vec::new();
    for (&caller_start, &caller_name) in &holding {
        let caller = function(&tools, &binary, &symbols, caller_start, CALLER_SPAN)?;
        callers.push((caller_name, caller.code.iter().any(|i| listing::is_pause(caller.arch, i))));
    }
    match used(calls.len(), &callers) {
        Ok(()) => {
            let names: Vec<&str> = callers.iter().map(|(name, _)| *name).collect();
            println!("follow-read: {} direct call(s) of it in the program, none beside a pause hint; from {}", calls.len(), names.join(", "));
            if unbounded > 0 {
                println!("follow-read: {unbounded} of the calls are in no function the symbols bound, and what is around them was not searched");
            }
        }
        Err(problem) => problems.push(problem),
    }
    if problems.is_empty() {
        println!("follow-read: ok");
        return Ok(());
    }
    Err(format!(
        "follow-read: {} problem(s) in the read of the follow slot, see xtask/src/follow_read/rules.rs:\n{}",
        problems.len(),
        problems.join("\n")
    ))
}
