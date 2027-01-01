//! A stretch of a linked program as `llvm-objdump -d --no-show-raw-insn` prints it: the processor it is for and its
//! instructions. x86-64 is read in the disassembler's default syntax (source before destination, `%` before a
//! register, `$` before a constant), ARM64 in its own.

/// The processors the shipped programs are built for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Arm64,
}

/// One instruction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instruction {
    pub address: u64,
    /// What the disassembler prints before the mnemonic, x86-64 only: `lock`, `rep` and the like.
    pub prefixes: Vec<String>,
    pub mnemonic: String,
    /// Without the disassembler's comment.
    pub operands: String,
}

impl Instruction {
    /// As the listing has it, for a message.
    pub fn text(&self) -> String {
        let words: Vec<&str> = self.prefixes.iter().map(String::as_str).chain([self.mnemonic.as_str(), self.operands.as_str()]).collect();
        format!("{:x}: {}", self.address, words.join(" ").trim_end())
    }
}

/// What an x86-64 instruction can have in front of it, on its line or on lines of their own before it.
const PREFIXES: &[&str] = &[
    "lock", "rep", "repe", "repz", "repne", "repnz", "notrack", "bnd", "data16", "data32", "addr32", "cs", "ds", "es", "ss", "fs", "gs", "rex64",
    "xacquire", "xrelease",
];

/// The processor, from the line that names the file's format (`file format coff-x86-64`, `elf64-littleaarch64`,
/// `mach-o arm64` and so on).
pub fn arch_of(listing: &str) -> Result<Arch, String> {
    let format = listing.lines().find_map(|l| l.split_once("file format ")).map(|(_, f)| f.trim().to_ascii_lowercase());
    let Some(format) = format else { return Err("the disassembler named no file format".into()) };
    if format.contains("x86-64") || format.contains("x86_64") {
        Ok(Arch::X86_64)
    } else if format.contains("aarch64") || format.contains("arm64") {
        Ok(Arch::Arm64)
    } else {
        Err(format!("no rules for a program of format {format}"))
    }
}

/// The instructions of `listing`, in order. A line is one when it starts with an address and a colon; headers, symbol
/// lines and blank lines are not.
pub fn instructions(arch: Arch, listing: &str) -> Result<Vec<Instruction>, String> {
    let mut out = Vec::new();
    let mut waiting: Option<(u64, Vec<String>)> = None;
    for line in listing.lines() {
        let Some((address, rest)) = line.trim().split_once(':') else { continue };
        // A drive letter before a path is a hexadecimal digit before a colon too: white space follows an address.
        if address.is_empty() || !address.bytes().all(|b| b.is_ascii_hexdigit()) || !rest.starts_with(char::is_whitespace) {
            continue;
        }
        let address = u64::from_str_radix(address, 16).map_err(|e| format!("{line}: {e}"))?;
        let comment = match arch {
            Arch::X86_64 => rest.find('#'),
            Arch::Arm64 => rest.find("//").into_iter().chain(rest.find(';')).min(),
        };
        let mut rest = rest[..comment.unwrap_or(rest.len())].trim();
        if rest.is_empty() {
            return Err(format!("{line}: an address with no instruction"));
        }
        // The disassembler gives a prefix a line and an address of its own (`lock`, then `incq` on the next line).
        // The instruction is both, and starts where its first prefix does.
        let (address, mut prefixes) = waiting.take().unwrap_or((address, Vec::new()));
        let instruction = loop {
            let (word, after) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            if arch == Arch::X86_64 && PREFIXES.contains(&word) {
                prefixes.push(word.to_string());
                rest = after.trim();
                if rest.is_empty() {
                    break None;
                }
            } else {
                break Some((word, after));
            }
        };
        match instruction {
            None => waiting = Some((address, prefixes)),
            Some((mnemonic, operands)) => {
                let operands = operands.split_whitespace().collect::<Vec<_>>().join(" ");
                out.push(Instruction { address, prefixes, mnemonic: mnemonic.to_string(), operands });
            }
        }
    }
    match waiting {
        Some((address, prefixes)) => Err(format!("{address:x}: {} with no instruction after it", prefixes.join(" "))),
        None => Ok(out),
    }
}

/// Where control goes after an instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// On to the next instruction.
    Next,
    /// Nowhere: a return or a trap.
    Stop,
    /// To an address, always.
    Jump(u64),
    /// To an address or on to the next instruction.
    Branch(u64),
    /// To a function and back. No address when a register or memory holds it.
    Call(Option<u64>),
    /// To an address a register or memory holds.
    Indirect,
}

/// The address a direct branch names: its last operand, before the disassembler's `<symbol+offset>`.
fn target(i: &Instruction) -> Result<u64, String> {
    let operands = i.operands.split_once('<').map_or(i.operands.as_str(), |(before, _)| before);
    let last = operands.rsplit(',').next().unwrap_or("").trim();
    let digits = last.strip_prefix("0x").unwrap_or(last);
    u64::from_str_radix(digits, 16).map_err(|_| format!("{}: the branch names no address", i.text()))
}

pub fn flow(arch: Arch, i: &Instruction) -> Result<Flow, String> {
    let m = i.mnemonic.as_str();
    Ok(match arch {
        Arch::X86_64 => {
            let indirect = i.operands.starts_with('*');
            if m.starts_with("ret") || m.starts_with("iret") || ["int3", "ud2", "hlt"].contains(&m) {
                Flow::Stop
            } else if m.starts_with("call") {
                Flow::Call(if indirect { None } else { Some(target(i)?) })
            } else if m.starts_with("jmp") {
                if indirect { Flow::Indirect } else { Flow::Jump(target(i)?) }
            } else if m.starts_with('j') || m.starts_with("loop") {
                Flow::Branch(target(i)?)
            } else {
                Flow::Next
            }
        }
        Arch::Arm64 => {
            if m.starts_with("ret") || ["eret", "udf", "brk"].contains(&m) {
                Flow::Stop
            } else if m == "bl" {
                Flow::Call(Some(target(i)?))
            } else if m.starts_with("blr") {
                Flow::Call(None)
            } else if m == "b" {
                Flow::Jump(target(i)?)
            } else if m.starts_with("br") && m != "brk" {
                Flow::Indirect
            } else if m.starts_with("b.") || m.starts_with("bc.") || ["cbz", "cbnz", "tbz", "tbnz"].contains(&m) {
                Flow::Branch(target(i)?)
            } else {
                Flow::Next
            }
        }
    })
}

/// ARM64 mnemonics that start an exclusive load or store, or an atomic read-modify-write of memory. The plain and
/// the ordered loads (`ldr`, `ldar`, `ldapr`) start none of them. The `st` names are what the disassembler prints for
/// a read-modify-write whose result is discarded (`stadd` for `ldadd` and so on).
const ARM64_ATOMIC: &[&str] = &[
    "ldxr", "ldxp", "ldaxr", "ldaxp", "stxr", "stxp", "stlxr", "stlxp", "cas", "swp", "ldadd", "ldclr", "ldeor", "ldset", "ldsmax", "ldsmin",
    "ldumax", "ldumin", "stadd", "stclr", "steor", "stset", "stsmax", "stsmin", "stumax", "stumin",
];

/// What an instruction is, when the read may not hold it. Calls and jumps are judged where they go.
pub fn forbidden(arch: Arch, i: &Instruction) -> Option<&'static str> {
    let m = i.mnemonic.as_str();
    match arch {
        Arch::X86_64 => {
            if i.prefixes.iter().any(|p| p == "lock") {
                Some("a locked instruction")
            } else if i.prefixes.iter().any(|p| p.starts_with("rep")) {
                Some("a repeated string instruction, a loop of its own")
            } else if m.starts_with("cmpxchg") {
                Some("a compare and exchange")
            } else if m.starts_with("xadd") {
                Some("an exchange and add")
            } else if m.starts_with("xchg") && operands(i).iter().any(|o| register(arch, o).is_none()) {
                // Memory is whatever is not a register, an absolute address included.
                Some("an exchange with memory")
            } else if ["syscall", "sysenter", "int"].contains(&m) {
                Some("a system call")
            } else if ["hlt", "mwait", "mwaitx", "umwait", "tpause"].contains(&m) {
                Some("a wait for something outside the read")
            } else {
                None
            }
        }
        Arch::Arm64 => {
            if ARM64_ATOMIC.iter().any(|a| m.starts_with(a)) {
                Some("an exclusive or atomic read-modify-write instruction")
            } else if ["svc", "hvc", "smc"].contains(&m) {
                Some("a system call")
            } else if ["wfe", "wfi", "wfet", "wfit"].contains(&m) {
                Some("a wait for something outside the read")
            } else {
                None
            }
        }
    }
}

/// The hint a spinning reader gives the processor.
pub fn is_pause(arch: Arch, i: &Instruction) -> bool {
    match arch {
        Arch::X86_64 => i.mnemonic == "pause",
        Arch::Arm64 => i.mnemonic == "isb" || i.mnemonic == "yield",
    }
}

/// One name for a register at every width (`%rbp`, `%ebp`, `%bpl`; `x10`, `w10`), or nothing for another word.
fn register(arch: Arch, word: &str) -> Option<String> {
    match arch {
        Arch::X86_64 => {
            let name = word.strip_prefix('%')?;
            if let Some(numbered) = name.strip_prefix('r').filter(|n| n.starts_with(|c: char| c.is_ascii_digit())) {
                return Some(format!("r{}", numbered.trim_end_matches(['d', 'w', 'b', 'l'])));
            }
            let core = name.strip_prefix(['r', 'e']).filter(|c| c.len() == 2).unwrap_or(name);
            Some(
                match core {
                    "ax" | "al" | "ah" => "a",
                    "bx" | "bl" | "bh" => "b",
                    "cx" | "cl" | "ch" => "c",
                    "dx" | "dl" | "dh" => "d",
                    "si" | "sil" => "si",
                    "di" | "dil" => "di",
                    "bp" | "bpl" => "bp",
                    "sp" | "spl" => "sp",
                    _ => return None,
                }
                .to_string(),
            )
        }
        Arch::Arm64 => {
            let number = word.strip_prefix(['x', 'w'])?;
            (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())).then(|| number.to_string())
        }
    }
}

/// The registers an instruction names.
pub fn registers(arch: Arch, i: &Instruction) -> Vec<String> {
    i.operands.split(|c: char| !(c.is_ascii_alphanumeric() || c == '%')).filter_map(|word| register(arch, word)).collect()
}

/// A constant operand: `$0x10`, `$-0x1`, `#0x10`, `#16`.
fn constant(arch: Arch, word: &str) -> Option<i64> {
    let word = word.trim().strip_prefix(match arch {
        Arch::X86_64 => '$',
        Arch::Arm64 => '#',
    })?;
    let (sign, digits) = word.strip_prefix('-').map_or((1, word), |d| (-1, d));
    let value = match digits.strip_prefix("0x") {
        Some(hex) => i64::from_str_radix(hex, 16).ok()?,
        None => digits.parse().ok()?,
    };
    Some(sign * value)
}

fn operands(i: &Instruction) -> Vec<&str> {
    i.operands.split(',').map(str::trim).collect()
}

/// The register an instruction takes one from, and nothing else: `decq %rbp`, `subl $0x1, %edx`,
/// `subs w10, w10, #0x1`.
pub fn counts_down(arch: Arch, i: &Instruction) -> Option<String> {
    let m = i.mnemonic.as_str();
    let o = operands(i);
    match (arch, o.as_slice()) {
        (Arch::X86_64, [r]) if m.starts_with("dec") => register(arch, r),
        (Arch::X86_64, [by, r]) if m.starts_with("sub") && constant(arch, by) == Some(1) => register(arch, r),
        (Arch::X86_64, [by, r]) if m.starts_with("add") && constant(arch, by) == Some(-1) => register(arch, r),
        (Arch::Arm64, [to, from, by]) if (m == "subs" || m == "sub") && constant(arch, by) == Some(1) => {
            register(arch, to).filter(|r| register(arch, from).as_ref() == Some(r))
        }
        _ => None,
    }
}

/// The register an instruction loads with a constant, and the constant: `movl $0x10, %ebp`, `mov w10, #0x10`.
pub fn loads_constant(arch: Arch, i: &Instruction) -> Option<(String, i64)> {
    if !i.mnemonic.starts_with("mov") {
        return None;
    }
    let o = operands(i);
    let (r, value) = match (arch, o.as_slice()) {
        (Arch::X86_64, [value, r]) => (r, value),
        (Arch::Arm64, [r, value]) => (r, value),
        _ => return None,
    };
    Some((register(arch, r)?, constant(arch, value)?))
}

/// Whether `branch`, the instruction after the step `step` of the count in `counter`, leaves or stays by whether the
/// count reached zero.
pub fn tests_for_zero(arch: Arch, step: &Instruction, branch: &Instruction, counter: &str) -> bool {
    let m = branch.mnemonic.as_str();
    match arch {
        Arch::X86_64 => ["je", "jne", "jz", "jnz"].contains(&m),
        // `subs` sets the flags `b.eq` reads; `sub` sets none, so the branch has to name the register.
        Arch::Arm64 if step.mnemonic == "subs" => m == "b.eq" || m == "b.ne",
        Arch::Arm64 => (m == "cbz" || m == "cbnz") && operands(branch).first().and_then(|r| register(arch, r)).as_deref() == Some(counter),
    }
}
