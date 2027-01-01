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
//! 4. checks that the callback's side calls that function: `Follow::adopt` makes the read, and it or `Follow::step`,
//!    which it is compiled into, must hold a call to it and no pause hint of its own.
//!
//! It fails when the read has no function of its own, that is when the compiler has put it inside its callers: a
//! copy inside a larger function cannot be told from the code around it by these rules. Nothing in the source keeps
//! it out of line, because an attribute for this gate would change what ships. The remedy then is a decision, not a
//! change to this file alone.
//!
//! It never starts the program.

mod listing;
mod rules;
#[cfg(test)]
mod tests;

use listing::{Arch, Instruction};
use std::path::{Path, PathBuf};
use std::process::Command;

/// A function by the pieces of its path as symbols spell them (each name after its length, in both of the
/// compiler's manglings), and the names it may have.
struct Named {
    path: &'static [&'static str],
    names: &'static [&'static str],
}

const READ: Named = Named { path: &["16transit_playback", "6player", "5audio", "11follow_slot", "10FollowSlot"], names: &["4read"] };
/// `adopt` makes the read at a block boundary; `step` is the callback's entry to the follower and the only caller of
/// `adopt`.
const CALLBACK: Named = Named { path: &["16transit_playback", "6player", "5audio", "6follow", "6Follow"], names: &["5adopt", "4step"] };

/// The most the read is disassembled for when no later symbol ends it sooner. The rules judge only what its entry
/// reaches.
const SPAN: u64 = 0x1000;
/// The most of a function of the callback's side that is searched for its call of the read.
const CALLER_SPAN: u64 = 0x10000;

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

    /// The function, an instance of it or a closure in it.
    fn within(&self, symbol: &str) -> bool {
        self.rest(symbol).is_some()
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

/// Whether the callback's side calls one of `reads`, from what each of its functions holds: the addresses its direct
/// calls and jumps leave for, and whether it has a pause hint. Names the problem when it does not.
fn callback_calls(reads: &[u64], callers: &[(&str, Vec<u64>, bool)]) -> Result<(), String> {
    let copy = "the callback may run a copy of the read inside a larger function, which this gate cannot judge";
    if let Some((name, ..)) = callers.iter().find(|(_, _, pauses)| *pauses) {
        return Err(format!("{name} holds a pause hint of its own: {copy}"));
    }
    if callers.iter().any(|(_, leaving, _)| leaving.iter().any(|address| reads.contains(address))) {
        return Ok(());
    }
    let names: Vec<&str> = callers.iter().map(|(name, ..)| *name).collect();
    Err(if names.is_empty() {
        format!("no symbol of Follow::adopt or Follow::step in the program: {copy}")
    } else {
        format!("no call of the read in {}: {copy}", names.join(", "))
    })
}

/// `cargo xtask follow-read`.
pub fn run(args: &[String], cargo: &dyn Fn() -> Command) -> Result<(), String> {
    let options = options(args)?;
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
    let reads = symbols.matching(|name| READ.is(name));
    if reads.is_empty() {
        return Err("the read has no function of its own in this program: the compiler put it inside its callers, where this gate cannot judge it \
                    (see xtask/src/follow_read.rs)"
            .into());
    }
    let mut problems = Vec::new();
    for (start, name) in &reads {
        let read = function(&tools, &binary, &symbols, *start, SPAN)?;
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
    }
    let mut callers = Vec::new();
    for (start, name) in symbols.matching(|name| CALLBACK.within(name)) {
        let caller = function(&tools, &binary, &symbols, start, CALLER_SPAN)?;
        let (leaving, pauses) = rules::leaving(caller.arch, &caller.code);
        callers.push((name, leaving, pauses));
    }
    let read_addresses: Vec<u64> = reads.iter().map(|(address, _)| *address).collect();
    match callback_calls(&read_addresses, &callers) {
        Ok(()) => println!("follow-read: the callback's side calls it ({} function(s) searched)", callers.len()),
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
