//! What the read of the follow slot may be, judged on its instructions in the linked program.
//!
//! The audio callback makes this read once a block, so it has to end by itself: up to sixteen attempts, each a run of
//! plain loads and compares, a pause hint after an attempt that met a publication under way, and nothing that can
//! wait on another thread or enter the system. The rules:
//!
//! - no call, and no jump out of the function (a call by another name): a stack probe and an outlined atomic helper
//!   are calls, and are named as such;
//! - no jump through a register or memory, which these rules cannot follow;
//! - no locked instruction, exchange with memory, compare and exchange, exclusive load or store, or atomic
//!   read-modify-write, no system call, and no instruction that waits for an interrupt or an event;
//! - no repeated string instruction, which is a loop no count of these rules ends;
//! - one loop, whose every round passes one step that takes one from a count; the count is loaded with sixteen on
//!   every way into the loop and named by nothing between that load and the loop, is tested for zero right after the
//!   step, with one way of that test leaving the loop, and is named by nothing else in the loop;
//! - a pause hint in that loop.
//!
//! Only what the entry reaches is judged, so padding and a neighbor that has no symbol of its own do not count.
//!
//! What this does not see: which memory a plain store goes to (one to the shared slot reads like one to the result),
//! and how long an instruction takes.

use super::listing::{Arch, Flow, Instruction, counts_down, flow, forbidden, is_pause, loads_constant, registers, tests_for_zero};
use std::collections::BTreeMap;

/// The attempts the read may make (`TRIES` in the playback crate).
pub const ATTEMPTS: i64 = 16;

/// Longer than this is not the read: the whole function is a few hundred instructions.
const LONGEST: usize = 4096;

/// What was found in a read that passed, for the log.
#[derive(Debug, PartialEq, Eq)]
pub struct Shape {
    /// Instructions the entry reaches.
    pub reached: usize,
    /// Of those, the ones in the loop.
    pub in_loop: usize,
    pub pauses: usize,
    /// The step of the count, as listed.
    pub step: String,
}

/// The names of what a call or a jump out reaches that say what it is.
const PROBES: &[&str] = &["chkstk", "probestack", "alloca_probe"];
const OUTLINED_ATOMICS: &str = "__aarch64_";

fn destination(address: Option<u64>, name_of: &dyn Fn(u64) -> Option<String>) -> String {
    let Some(address) = address else { return "an address held in a register or memory".into() };
    let Some(name) = name_of(address) else { return format!("{address:x}") };
    let kind = if PROBES.iter().any(|p| name.contains(p)) {
        " (a stack probe)"
    } else if name.contains(OUTLINED_ATOMICS) {
        " (an outlined atomic helper)"
    } else {
        ""
    };
    format!("{name}{kind}")
}

/// The successors of every instruction by index, and the problems found on the way. `None` for an instruction that
/// could not be read.
fn successors(arch: Arch, code: &[Instruction], name_of: &dyn Fn(u64) -> Option<String>, problems: &mut BTreeMap<usize, String>) -> Vec<Vec<usize>> {
    let index: BTreeMap<u64, usize> = code.iter().enumerate().map(|(n, i)| (i.address, n)).collect();
    let mut out = Vec::with_capacity(code.len());
    for (n, i) in code.iter().enumerate() {
        let next = (n + 1 < code.len()).then_some(n + 1);
        let mut to = Vec::new();
        let mut inside = |address: u64, what: &str, problems: &mut BTreeMap<usize, String>| match index.get(&address) {
            Some(&target) => to.push(target),
            None => _ = problems.insert(n, format!("{}: {what} out of the function, to {}", i.text(), destination(Some(address), name_of))),
        };
        let mut falls_through = false;
        match flow(arch, i) {
            Err(e) => _ = problems.insert(n, e),
            Ok(Flow::Stop) => {}
            Ok(Flow::Next) => falls_through = true,
            Ok(Flow::Jump(address)) => inside(address, "a jump", problems),
            Ok(Flow::Branch(address)) => {
                inside(address, "a branch", problems);
                falls_through = true;
            }
            Ok(Flow::Call(address)) => {
                problems.insert(n, format!("{}: a call, to {}", i.text(), destination(address, name_of)));
                falls_through = true;
            }
            Ok(Flow::Indirect) => _ = problems.insert(n, format!("{}: a jump through a register or memory", i.text())),
        }
        if falls_through {
            match next {
                Some(next) => to.push(next),
                None => _ = problems.entry(n).or_insert_with(|| format!("{}: the listing ends here, before the function does", i.text())),
            }
        }
        if let Some(what) = forbidden(arch, i) {
            problems.insert(n, format!("{}: {what}", i.text()));
        }
        out.push(to);
    }
    out
}

/// The instructions the first one reaches, itself included.
fn reached(successors: &[Vec<usize>]) -> Vec<bool> {
    let mut seen = vec![false; successors.len()];
    let mut stack = vec![0];
    while let Some(n) = stack.pop() {
        if !std::mem::replace(&mut seen[n], true) {
            stack.extend(successors[n].iter().copied());
        }
    }
    seen
}

/// The instructions of `kept` that lie on a way round: what is left when those nothing kept leads to, and those that
/// lead to nothing kept, are taken away until none is. Empty when nothing repeats.
fn repeating(successors: &[Vec<usize>], kept: &[bool]) -> Vec<bool> {
    let mut left = kept.to_vec();
    loop {
        let mut entered = vec![false; left.len()];
        let mut leaves = vec![false; left.len()];
        for (n, to) in successors.iter().enumerate().filter(|(n, _)| left[*n]) {
            for &t in to.iter().filter(|&&t| left[t]) {
                entered[t] = true;
                leaves[n] = true;
            }
        }
        let mut changed = false;
        for n in 0..left.len() {
            if left[n] && !(entered[n] && leaves[n]) {
                left[n] = false;
                changed = true;
            }
        }
        if !changed {
            return left;
        }
    }
}

/// For every instruction before the loop: whether `counter` holds the count as loaded once the instruction is done,
/// on every way from the entry. A load of the count makes it so; any other instruction that names the register
/// undoes it. Starts from the best case and takes away until nothing changes.
fn loaded(arch: Arch, code: &[Instruction], successors: &[Vec<usize>], reached: &[bool], in_loop: &[bool], counter: &str) -> Vec<bool> {
    let before = |n: usize| reached[n] && !in_loop[n];
    let mut after = vec![true; code.len()];
    let mut arriving = vec![true; code.len()];
    arriving[0] = false;
    loop {
        let mut changed = false;
        for n in (0..code.len()).filter(|&n| before(n)) {
            let loads = loads_constant(arch, &code[n]).is_some_and(|(r, value)| r == counter && value == ATTEMPTS);
            let now = loads || arriving[n] && !registers(arch, &code[n]).iter().any(|r| r == counter);
            changed |= std::mem::replace(&mut after[n], now) != now;
            for &to in successors[n].iter().filter(|&&to| before(to) && !now) {
                changed |= std::mem::replace(&mut arriving[to], false);
            }
        }
        if !changed {
            return after;
        }
    }
}

/// Judges the function that starts at the first instruction of `code`. `name_of` names the function at an address
/// outside it, where the program's symbols know one.
pub fn judge(arch: Arch, code: &[Instruction], name_of: &dyn Fn(u64) -> Option<String>) -> Result<Shape, Vec<String>> {
    if code.is_empty() || code.len() > LONGEST {
        return Err(vec![format!("{} instructions: not the read", code.len())]);
    }
    let mut found = BTreeMap::new();
    let successors = successors(arch, code, name_of, &mut found);
    let reached = reached(&successors);
    let mut problems: Vec<String> = found.into_iter().filter(|(n, _)| reached[*n]).map(|(_, problem)| problem).collect();

    let in_loop = repeating(&successors, &reached);
    let count = |set: &[bool]| set.iter().filter(|&&s| s).count();
    let pauses = (0..code.len()).filter(|&n| in_loop[n] && is_pause(arch, &code[n])).count();
    let mut step_text = String::new();
    if count(&in_loop) == 0 {
        problems.push(format!("no loop: the read makes up to {ATTEMPTS} counted attempts"));
    } else {
        // The step of the count is the one instruction every way round passes: without it nothing repeats.
        let steps = (0..code.len()).filter(|&n| in_loop[n]).filter_map(|n| Some((n, counts_down(arch, &code[n])?)));
        let step = steps.into_iter().find(|(n, _)| {
            let without: Vec<bool> = (0..code.len()).map(|m| in_loop[m] && m != *n).collect();
            count(&repeating(&successors, &without)) == 0
        });
        match step {
            None => problems.push("a loop that no count ends: some way round passes no step that takes one from a register".into()),
            Some((n, counter)) => {
                step_text = code[n].text();
                let tested = code.get(n + 1).is_some_and(|after| tests_for_zero(arch, &code[n], after, &counter));
                if !tested {
                    problems.push(format!("{step_text}: the count is not tested for zero right after its step"));
                } else if successors[n + 1].iter().all(|&to| in_loop[to]) {
                    // A test whose two ways both stay in the loop ends nothing: the count would be decoration.
                    problems.push(format!("{}: a loop the count does not end: both ways from its test stay in the loop", code[n + 1].text()));
                }
                // The test itself may name the register: on ARM64 a step that sets no flags is tested that way.
                let test = if tested { Some(n + 1) } else { None };
                for other in (0..code.len()).filter(|&m| in_loop[m] && m != n && Some(m) != test && registers(arch, &code[m]).contains(&counter)) {
                    problems.push(format!("{}: names the register of the count inside the loop", code[other].text()));
                }
                let starts: Vec<i64> = (0..code.len())
                    .filter(|&m| reached[m] && !in_loop[m])
                    .filter_map(|m| loads_constant(arch, &code[m]).filter(|(r, _)| *r == counter).map(|(_, value)| value))
                    .collect();
                if !starts.contains(&ATTEMPTS) {
                    problems.push(format!("{step_text}: the count does not start at {ATTEMPTS} before the loop (starts found: {starts:?})"));
                } else {
                    // The load has to be what the loop gets: nothing names the register between the two.
                    let fresh = loaded(arch, code, &successors, &reached, &in_loop, &counter);
                    for from in (0..code.len()).filter(|&m| reached[m] && !in_loop[m] && !fresh[m] && successors[m].iter().any(|&to| in_loop[to])) {
                        problems.push(format!("{}: enters the loop with a count that is not the {ATTEMPTS} loaded before it", code[from].text()));
                    }
                }
            }
        }
        if pauses == 0 {
            problems.push("no pause hint in the loop".into());
        }
    }
    if problems.is_empty() { Ok(Shape { reached: count(&reached), in_loop: count(&in_loop), pauses, step: step_text }) } else { Err(problems) }
}

/// The addresses of `code`'s direct calls and jumps that `code` does not hold, and whether it holds a pause hint:
/// what shows whether a function calls the read or carries a copy of it.
pub fn leaving(arch: Arch, code: &[Instruction]) -> (Vec<u64>, bool) {
    let inside = |address: &u64| code.binary_search_by_key(address, |i| i.address).is_ok();
    let targets = code.iter().filter_map(|i| match flow(arch, i) {
        Ok(Flow::Call(Some(address)) | Flow::Jump(address) | Flow::Branch(address)) => Some(address),
        _ => None,
    });
    (targets.filter(|address| !inside(address)).collect(), code.iter().any(|i| is_pause(arch, i)))
}
