//! The rules of `cargo xtask follow-read` on listings kept as files, and each rule broken in one of them.
//!
//! `windows-x86_64.txt` is the read in a linked release program, as the gate printed it. The `probe-*` files are the
//! same loop over the library's single attempt compiled by itself for the other targets and disassembled from the
//! object file: they show how the disassembler prints each target, not what those programs hold.

use super::listing::{Arch, Instruction, arch_of, instructions};
use super::rules::{Shape, judge};
use super::{Options, READ, SOURCE, Symbols, call_of, kept_out_of_line, options, used};

const WINDOWS: &str = include_str!("../../tests/fixtures/follow_read/windows-x86_64.txt");
const LINUX_X86_64: &str = include_str!("../../tests/fixtures/follow_read/probe-x86_64-unknown-linux-gnu.txt");
const MACOS_X86_64: &str = include_str!("../../tests/fixtures/follow_read/probe-x86_64-apple-darwin.txt");
const LINUX_ARM64: &str = include_str!("../../tests/fixtures/follow_read/probe-aarch64-unknown-linux-gnu.txt");
const MACOS_ARM64: &str = include_str!("../../tests/fixtures/follow_read/probe-aarch64-apple-darwin.txt");

/// What the symbols of these tests call the addresses outside the listings.
fn name_of(address: u64) -> Option<String> {
    match address {
        0x1000 => Some("__chkstk".into()),
        0x2000 => Some("__aarch64_ldadd8_acq_rel".into()),
        0x3000 => Some("_RNvNtCs1_3std6thread9yield_now".into()),
        _ => None,
    }
}

fn judged(listing: &str) -> Result<Shape, Vec<String>> {
    let arch = arch_of(listing).unwrap();
    judge(arch, &instructions(arch, listing).unwrap(), &name_of)
}

/// `listing` with the one instruction `from` written as `to`. The address stays.
fn with(listing: &str, from: &str, to: &str) -> String {
    assert_eq!(listing.matches(from).count(), 1, "{from:?} is in the listing once");
    listing.replacen(from, to, 1)
}

#[test]
fn the_read_of_every_target_passes() {
    for (name, listing, arch, step) in [
        ("windows", WINDOWS, Arch::X86_64, "1415be7e0: decq %rbp"),
        ("linux x86-64", LINUX_X86_64, Arch::X86_64, "20: decl %edx"),
        ("macos x86-64", MACOS_X86_64, Arch::X86_64, "20: decl %edx"),
        ("linux arm64", LINUX_ARM64, Arch::Arm64, "c: subs w10, w10, #0x1"),
        ("macos arm64", MACOS_ARM64, Arch::Arm64, "c: subs w10, w10, #0x1"),
    ] {
        assert_eq!(arch_of(listing), Ok(arch), "{name}");
        let shape = judged(listing).unwrap_or_else(|problems| panic!("{name}: {problems:#?}"));
        assert_eq!((shape.step.as_str(), shape.pauses), (step, 1), "{name}");
        assert!(shape.in_loop > 10 && shape.in_loop < shape.reached, "{name}: {shape:?}");
    }
}

/// Each line: the instruction to change, what it becomes and the problem that names it.
const X86_64_BROKEN: &[(&str, &str, &str)] = &[
    ("movq\t0x80(%rax), %r8", "callq\t0x3000 <.text+0x2000>", "a call, to _RNvNtCs1_3std6thread9yield_now"),
    ("movq\t0x80(%rax), %r8", "callq\t0x1000 <.text>", "a call, to __chkstk (a stack probe)"),
    ("movq\t0x80(%rax), %r8", "callq\t*%r8", "a call, to an address held in a register or memory"),
    ("movq\t0x80(%rax), %r8", "callq\t*0x1234(%rip)", "a call, to an address held in a register or memory"),
    // As the disassembler prints it: the prefix on a line of its own.
    ("movq\t0x80(%rax), %r8", "lock\n1415be7f2:     \tincq\t0x80(%rax)", "1415be7f1: lock incq 0x80(%rax): a locked instruction"),
    ("movq\t0x80(%rax), %r8", "lock\n1415be7f2:     \tcmpxchgq\t%r8, 0x80(%rax)", "a locked instruction"),
    ("movq\t0x80(%rax), %r8", "lock\t\tincq\t0x80(%rax)", "1415be7f1: lock incq 0x80(%rax): a locked instruction"),
    ("movq\t0x80(%rax), %r8", "cmpxchgq\t%r8, 0x80(%rax)", "a compare and exchange"),
    ("movq\t0x80(%rax), %r8", "xchgq\t%r8, 0x80(%rax)", "an exchange with memory"),
    ("movq\t0x80(%rax), %r8", "xchgq\t0x80(%rax,%rcx,8), %r8", "an exchange with memory"),
    ("movq\t0x80(%rax), %r8", "xchgq\t%r8, 0x1234", "1415be7f1: xchgq %r8, 0x1234: an exchange with memory"),
    ("movq\t0x80(%rax), %r8", "xchgq\t%r8, %fs:0x10", "an exchange with memory"),
    ("movq\t0x80(%rax), %r8", "hlt", "1415be7f1: hlt: a wait for something outside the read"),
    ("movq\t0x80(%rax), %r8", "mwait", "a wait for something outside the read"),
    ("movq\t0x80(%rax), %r8", "xaddq\t%r8, 0x80(%rax)", "an exchange and add"),
    ("movq\t0x80(%rax), %r8", "syscall", "a system call"),
    ("movq\t0x80(%rax), %r8", "rep\t\tmovsq\t(%rsi), %es:(%rdi)", "1415be7f1: rep movsq (%rsi), %es:(%rdi): a repeated string instruction"),
    (
        "movq\t0x80(%rax), %r8",
        "rep\n1415be7f2:     \tstosq\t%rax, %es:(%rdi)",
        "1415be7f1: rep stosq %rax, %es:(%rdi): a repeated string instruction",
    ),
    ("movq\t0x80(%rax), %r8", "repe\t\tcmpsb\t%es:(%rdi), (%rsi)", "a repeated string instruction"),
    ("movq\t0x80(%rax), %r8", "repne\t\tscasb\t%es:(%rdi), %al", "a repeated string instruction"),
    ("jmp\t0x1415be869 <.text+0x15bd869>", "jmp\t0x3000 <.text+0x2000>", "a jump out of the function, to _RNvNtCs1_3std6thread9yield_now"),
    ("je\t0x1415be941 <.text+0x15bd941>", "je\t0x1415be942 <.text+0x15bd942>", "a branch out of the function, to 1415be942"),
    ("jmp\t0x1415be869 <.text+0x15bd869>", "jmpq\t*%rax", "a jump through a register or memory"),
    ("movl\t$0x10, %ebp", "movl\t$0x11, %ebp", "the count does not start at 16 before the loop (starts found: [17])"),
    ("movl\t$0x10, %ebp", "xorl\t%ebp, %ebp", "the count does not start at 16 before the loop (starts found: [])"),
    ("pause", "nop", "no pause hint in the loop"),
    ("decq\t%rbp", "addq\t$0x1, %rbp", "a loop that no count ends"),
    ("je\t0x1415be859 <.text+0x15bd859>", "jb\t0x1415be859 <.text+0x15bd859>", "the count is not tested for zero right after its step"),
    ("movq\t0x20(%rax), %r13", "movq\t0x20(%rax), %rbp", "movq 0x20(%rax), %rbp: names the register of the count inside the loop"),
    ("movq\t0x20(%rax), %r13", "movl\t$0x10, %ebp", "movl $0x10, %ebp: names the register of the count inside the loop"),
];

const ARM64_BROKEN: &[(&str, &str, &str)] = &[
    ("add\tx12, x9, #0x80", "bl\t0x2000 <__aarch64_ldadd8_acq_rel>", "a call, to __aarch64_ldadd8_acq_rel (an outlined atomic helper)"),
    ("add\tx12, x9, #0x80", "bl\t0x1000 <__chkstk>", "a call, to __chkstk (a stack probe)"),
    ("add\tx12, x9, #0x80", "blr\tx16", "a call, to an address held in a register or memory"),
    ("add\tx12, x9, #0x80", "ldxr\tx12, [x9]", "an exclusive or atomic read-modify-write instruction"),
    ("add\tx12, x9, #0x80", "ldaxr\tx12, [x9]", "an exclusive or atomic read-modify-write instruction"),
    ("add\tx12, x9, #0x80", "stxr\tw13, x12, [x9]", "an exclusive or atomic read-modify-write instruction"),
    ("add\tx12, x9, #0x80", "stlxr\tw13, x12, [x9]", "an exclusive or atomic read-modify-write instruction"),
    ("add\tx12, x9, #0x80", "casal\tx12, x13, [x9]", "an exclusive or atomic read-modify-write instruction"),
    ("add\tx12, x9, #0x80", "swpal\tx12, x13, [x9]", "an exclusive or atomic read-modify-write instruction"),
    ("add\tx12, x9, #0x80", "ldaddal\tx12, x13, [x9]", "an exclusive or atomic read-modify-write instruction"),
    ("add\tx12, x9, #0x80", "ldsetal\tx12, x13, [x9]", "an exclusive or atomic read-modify-write instruction"),
    ("add\tx12, x9, #0x80", "svc\t#0", "a system call"),
    ("add\tx12, x9, #0x80", "wfe", "20: wfe: a wait for something outside the read"),
    ("add\tx12, x9, #0x80", "wfi", "a wait for something outside the read"),
    ("b\t0xd0 <", "b\t0x2000 <", "a jump out of the function, to __aarch64_ldadd8_acq_rel (an outlined atomic helper)"),
    ("b\t0xd0 <", "br\tx16 <", "a jump through a register or memory"),
    ("mov\tw10, #0x10", "mov\tw10, #0x11", "the count does not start at 16 before the loop (starts found: [17])"),
    ("isb", "nop", "no pause hint in the loop"),
    ("subs\tw10, w10, #0x1", "adds\tw10, w10, #0x1", "a loop that no count ends"),
    ("b.eq\t0xc4 <", "b.lo\t0xc4 <", "the count is not tested for zero right after its step"),
    // A step that sets no flags, and a test that reads them.
    ("subs\tw10, w10, #0x1", "sub\tw10, w10, #0x1", "the count is not tested for zero right after its step"),
    ("add\tx12, x9, #0x80", "add\tx10, x9, #0x80", "add x10, x9, #0x80: names the register of the count inside the loop"),
];

fn breaks(listing: &str, broken: &[(&str, &str, &str)]) {
    for (from, to, problem) in broken {
        let problems = judged(&with(listing, from, to)).expect_err(&format!("{to} passed"));
        assert!(problems.iter().any(|p| p.contains(problem)), "{to}: {problems:#?}");
    }
}

#[test]
fn each_rule_broken_fails_on_x86_64() {
    breaks(WINDOWS, X86_64_BROKEN);
}

#[test]
fn each_rule_broken_fails_on_arm64() {
    breaks(LINUX_ARM64, ARM64_BROKEN);
}

/// A second loop beside the counted one: the way back after the pause no longer passes the step of the count.
#[test]
fn an_inner_loop_fails_on_both_processors() {
    let x86 = with(WINDOWS, "jmp\t0x1415be7e0 <.text+0x15bd7e0>", "jmp\t0x1415be850 <.text+0x15bd850>");
    let arm = with(LINUX_ARM64, "b\t0xc <", "b\t0xb8 <");
    for listing in [x86, arm] {
        let problems = judged(&listing).unwrap_err();
        assert!(problems.iter().any(|p| p.contains("a loop that no count ends")), "{problems:#?}");
    }
}

/// ARM64 may step the count without setting flags and test its register: that test may name the count. A test of
/// another register, and a count that goes up, are not accepted.
#[test]
fn a_count_tested_by_its_register_passes_on_arm64() {
    let sub = with(LINUX_ARM64, "subs\tw10, w10, #0x1", "sub\tw10, w10, #0x1");
    let leaves_at_zero = with(&sub, "b.eq\t0xc4 <", "cbz\tw10, 0xc4 <");
    let shape = judged(&leaves_at_zero).unwrap_or_else(|problems| panic!("{problems:#?}"));
    assert_eq!((shape.step.as_str(), shape.pauses), ("c: sub w10, w10, #0x1", 1));

    let stays_while_not = "a:\tfile format elf64-littleaarch64\n   0:\tmov\tw10, #0x10 // =16\n   4:\tldr\tx11, [x0]\n   8:\ttbz\tw11, #0x0, 0x1c <f+0x1c>\n   \
                           c:\tisb\n  10:\tsub\tw10, w10, #0x1\n  14:\tcbnz\tw10, 0x4 <f+0x4>\n  18:\tret\n  1c:\tret\n";
    assert!(judged(stays_while_not).is_ok());

    let other_register = judged(&with(&sub, "b.eq\t0xc4 <", "cbz\tw11, 0xc4 <")).unwrap_err();
    assert!(other_register.iter().any(|p| p.contains("the count is not tested for zero right after its step")), "{other_register:#?}");
    let upward = "a:\tfile format elf64-littleaarch64\n   0:\tmov\tw10, wzr\n   4:\tldr\tx11, [x0]\n   8:\ttbz\tw11, #0x0, 0x20 <f+0x20>\n   c:\tisb\n  \
                  10:\tadd\tw10, w10, #0x1\n  14:\tcmp\tw10, #0x10\n  18:\tb.ne\t0x4 <f+0x4>\n  1c:\tret\n  20:\tret\n";
    assert!(judged(upward).unwrap_err().iter().any(|p| p.contains("a loop that no count ends")));
}

/// The count is loaded with sixteen, and then overwritten before the loop has it.
#[test]
fn a_count_overwritten_before_the_loop_fails() {
    let x86 = with(WINDOWS, "jmp\t0x1415be7e5 <.text+0x15bd7e5>", "movq\t(%rdx), %rbp");
    let arm = with(LINUX_ARM64, "b\t0x14 <", "ldr\tx10, [x9] // <");
    // One way into the loop loads the count and the other does not.
    let one_way = "a:\tfile format elf64-littleaarch64\n   0:\tcbz\tx1, 0x8 <f+0x8>\n   4:\tmov\tw10, #0x10 // =16\n   8:\tldr\tx11, [x0]\n   \
                   c:\ttbz\tw11, #0x0, 0x20 <f+0x20>\n  10:\tisb\n  14:\tsubs\tw10, w10, #0x1\n  18:\tb.ne\t0x8 <f+0x8>\n  1c:\tret\n  20:\tret\n";
    for listing in [x86.as_str(), arm.as_str(), one_way] {
        let problems = judged(listing).unwrap_err();
        assert!(problems.iter().any(|p| p.contains("enters the loop with a count that is not the 16 loaded before it")), "{problems:#?}");
    }
    // The same small loop with the load on the only way in.
    assert!(judged(&one_way.replace("cbz\tx1, 0x8 <f+0x8>", "nop")).is_ok());
}

/// An exchange of two registers touches no memory and no other thread.
#[test]
fn an_exchange_of_two_registers_is_allowed() {
    assert!(judged(&with(WINDOWS, "movq\t0x80(%rax), %r8", "xchgq\t%r8, %r9")).is_ok());
}

/// A count whose test stays in the loop both ways ends nothing, however it is stepped.
#[test]
fn a_count_whose_test_never_leaves_the_loop_fails() {
    let x86 = with(WINDOWS, "je\t0x1415be859 <.text+0x15bd859>", "je\t0x1415be7e5 <.text+0x15bd7e5>");
    let arm = with(LINUX_ARM64, "b.eq\t0xc4 <", "b.eq\t0x14 <");
    // The test goes back when the count is not zero, and the next instruction goes back when it is.
    let both_back = "a:\tfile format elf64-littleaarch64\n   0:\tmov\tw10, #0x10 // =16\n   4:\tldr\tx11, [x0]\n   8:\ttbz\tw11, #0x0, 0x20 <f+0x20>\n   \
                     c:\tisb\n  10:\tsubs\tw10, w10, #0x1\n  14:\tb.ne\t0x4 <f+0x4>\n  18:\tb\t0x4 <f+0x4>\n  1c:\tret\n  20:\tret\n";
    for listing in [x86.as_str(), arm.as_str(), both_back] {
        let problems = judged(listing).unwrap_err();
        assert!(problems.iter().any(|p| p.contains("a loop the count does not end: both ways from its test stay in the loop")), "{problems:#?}");
    }
    // The same small loop with the way out in place.
    assert!(judged(&both_back.replace("  18:\tb\t0x4 <f+0x4>\n", "  18:\tret\n")).is_ok());
}

#[test]
fn a_read_with_no_loop_fails() {
    let once = with(WINDOWS, "je\t0x1415be7e0 <.text+0x15bd7e0>", "je\t0x1415be859 <.text+0x15bd859>");
    let problems = judged(&with(&once, "jmp\t0x1415be7e0 <.text+0x15bd7e0>", "jmp\t0x1415be859 <.text+0x15bd859>")).unwrap_err();
    assert!(problems.iter().any(|p| p.contains("no loop")), "{problems:#?}");
}

/// A read-modify-write whose result is discarded, under the store name the disassembler gives it.
#[test]
fn the_atomic_store_aliases_of_arm64_fail() {
    for alias in ["stadd", "stclr", "steor", "stset", "stsmax", "stsmin", "stumax", "stumin"] {
        for suffix in ["", "l", "b", "lb", "h", "lh"] {
            let listing = with(LINUX_ARM64, "add\tx12, x9, #0x80", &format!("{alias}{suffix}\tw12, [x9]"));
            let problems = judged(&listing).expect_err(&format!("{alias}{suffix} passed"));
            assert!(problems.iter().any(|p| p.contains("an exclusive or atomic read-modify-write instruction")), "{alias}{suffix}: {problems:#?}");
        }
    }
    // The ordered plain store is none of them.
    assert!(judged(&with(LINUX_ARM64, "add\tx12, x9, #0x80", "stlr\tx12, [x9]")).is_ok());
}

/// The ordered loads of ARM64 are plain loads; only their exclusive and read-modify-write relatives are refused.
#[test]
fn the_ordered_loads_of_arm64_are_allowed() {
    assert!(judged(&with(LINUX_ARM64, "ldar\tx11, [x11]", "ldapr\tx11, [x11]")).is_ok());
}

/// What follows the function in the listing is not the function: the entry does not reach it.
#[test]
fn only_what_the_entry_reaches_is_judged() {
    let neighbor = format!(
        "{WINDOWS}\n1415be960:\tcallq\t0x3000 <.text+0x2000>\n1415be965:\tlock\n1415be966:\tincq\t(%rax)\n1415be969:\tjmp\t0x1415be960 <.text+0x15bd960>\n"
    );
    assert!(judged(&neighbor).is_ok());
    // The same instruction where the entry reaches it.
    assert!(judged(&with(WINDOWS, "movq\t0x80(%rax), %r8", "lock\n1415be7f2:     \tincq\t(%rax)")).is_err());
}

#[test]
fn a_listing_that_ends_before_the_function_fails() {
    let cut = WINDOWS.split("1415be941:").next().unwrap();
    let problems = judged(cut).unwrap_err();
    assert!(problems.iter().any(|p| p.contains("out of the function")), "{problems:#?}");
    let cut = WINDOWS.split("1415be95c:").next().unwrap();
    let problems = judged(cut).unwrap_err();
    assert!(problems.iter().any(|p| p.contains("the listing ends here, before the function does")), "{problems:#?}");
}

#[test]
fn a_listing_is_read_line_by_line() {
    // The second and third lines are a locked add as the disassembler printed it from a linked program: the prefix
    // has a line and an address of its own.
    let text = "C:/a/transit.exe:\tfile format coff-x86-64\n\nDisassembly of section .text:\n\n0000000140001000 <.text>:\n\
                14152f430:     \tmovq\t%rcx, (%rsp)\n14152f434:     \tlock\n14152f435:     \tincq\t0x2005404(%rip)         # 0x143534840\n\
                14152f43c:     \tlock\t\tcmpxchgq\t%rcx, (%rdx)\n";
    let code = instructions(Arch::X86_64, text).unwrap();
    let shown: Vec<String> = code.iter().map(Instruction::text).collect();
    assert_eq!(shown, ["14152f430: movq %rcx, (%rsp)", "14152f434: lock incq 0x2005404(%rip)", "14152f43c: lock cmpxchgq %rcx, (%rdx)"]);
    assert_eq!((code[1].prefixes.as_slice(), code[1].mnemonic.as_str()), (["lock".to_string()].as_slice(), "incq"));
    assert!(instructions(Arch::X86_64, "14152f434:     \tlock\n").unwrap_err().contains("lock with no instruction after it"));

    let arm = "       4:      \tmov\tw10, #0x10              // =16\n       8:      \tmov\tw10, #0x10              ; =16\n";
    let shown: Vec<String> = instructions(Arch::Arm64, arm).unwrap().iter().map(Instruction::text).collect();
    assert_eq!(shown, ["4: mov w10, #0x10", "8: mov w10, #0x10"]);

    for (format, arch) in [
        ("coff-x86-64", Some(Arch::X86_64)),
        ("elf64-x86-64", Some(Arch::X86_64)),
        ("mach-o 64-bit x86-64", Some(Arch::X86_64)),
        ("elf64-littleaarch64", Some(Arch::Arm64)),
        ("mach-o arm64", Some(Arch::Arm64)),
        ("coff-arm64", Some(Arch::Arm64)),
        ("elf32-littlearm", None),
    ] {
        assert_eq!(arch_of(&format!("a:\tfile format {format}\n")).ok(), arch, "{format}");
    }
    assert!(arch_of("no such line").is_err());
}

/// The read by its symbol, in both manglings, on every system; and what is not the read.
#[test]
fn the_read_is_found_by_its_symbol() {
    let v0 = "_RNvMs2_NtNtNtCshOnipcXAQi1_16transit_playback6player5audio11follow_slotNtB5_10FollowSlot4read";
    let legacy = "_ZN16transit_playback6player5audio11follow_slot10FollowSlot4read17h0123456789abcdefE";
    for symbol in [v0.to_string(), format!("_{v0}"), format!("{v0}.llvm.10078235722989276482"), legacy.to_string(), format!("_{legacy}")] {
        assert!(READ.is(&symbol), "{symbol}");
    }
    for symbol in [
        "_RNvMs2_NtNtNtCshOnipcXAQi1_16transit_playback6player5audio11follow_slotNtB5_10FollowSlot8rendered",
        "_RNvMs2_NtNtNtCshOnipcXAQi1_16transit_playback6player5audio11follow_slotNtB5_10FollowSlot9read_over",
        // A closure in it.
        "_RNCNvMs2_NtNtNtCshOnipcXAQi1_16transit_playback6player5audio11follow_slotNtB7_10FollowSlot4read0Bb_",
        "_ZN16transit_playback6player5audio11follow_slot10FollowSlot4read28_$u7b$$u7b$closure$u7d$$u7d$17h0123456789abcdefE",
        "_RNvMs0_NtNtNtCshOnipcXAQi1_16transit_playback6player5audio11follow_slotNtB5_12FollowWriter7publish",
        // Another module's.
        "_RNvMs2_NtNtNtCshOnipcXAQi1_16transit_playback6player6follow11follow_slotNtB5_10FollowSlot4read",
    ] {
        assert!(!READ.is(symbol), "{symbol}");
    }
}

#[test]
fn symbols_are_read_from_a_symbol_listing_and_from_a_linker_map() {
    let nm = "0000000000401000 T main\n0000000000401040 t _RNvCs1_1a4read\n                 U malloc\n0000000000404000 D DATA\n\
              0000000000401040 t $x.1\n0000000000401100 W weak\n";
    let symbols = Symbols::from_nm(nm);
    assert_eq!(symbols.0, [(0x40_1000, "main".to_string()), (0x40_1040, "_RNvCs1_1a4read".to_string()), (0x40_1100, "weak".to_string())]);
    assert_eq!((symbols.end(0x40_1040, 0x1000), symbols.end(0x40_1040, 0x80), symbols.end(0x40_1100, 0x1000)), (0x40_1100, 0x40_10c0, 0x40_2100));
    assert_eq!((symbols.name_at(0x40_1000).as_deref(), symbols.name_at(0x40_1001)), (Some("main"), None));

    let map = " transit\n\n Timestamp is 6b3753b3 (Fri Jan  1 02:20:19 2027)\n\n Preferred load address is 0000000140000000\n\n \
               Start         Length     Name                   Class\n 0001:00000000 027be890H .text                   CODE\n\n  \
               Address         Publics by Value              Rva+Base               Lib:Object\n\n \
               0000:00000000       __guard_flags              0000000000010500     <absolute>\n \
               0001:015bd7c0       read_symbol 00000001415be7c0 f   a.o\n 0001:015bd960       rendered 00000001415be960 f   a.o\n\n \
               entry point at        0001:02812460\n\n Static symbols\n\n 0001:015bd900       local 00000001415be900 f   a.o\n";
    let symbols = Symbols::from_map(map);
    let expected = [(0x1_415b_e7c0, "read_symbol".to_string()), (0x1_415b_e900, "local".to_string()), (0x1_415b_e960, "rendered".to_string())];
    assert_eq!(symbols.0, expected);
    assert_eq!(symbols.end(0x1_415b_e7c0, 0x1000), 0x1_415b_e900);
}

/// The program has to call the read, and a function that does may hold no pause hint of its own. A call in no
/// function the symbols bound counts as a call and brings no function to search.
#[test]
fn the_program_must_call_the_read_and_no_caller_may_pause() {
    assert_eq!(used(1, &[("step", false)]), Ok(()));
    assert_eq!(used(2, &[("step", false), ("service", false)]), Ok(()));
    assert_eq!(used(1, &[]), Ok(()));
    assert!(used(0, &[]).unwrap_err().starts_with("no instruction of the program calls the read directly"));
    let pausing = used(2, &[("step", false), ("service", true)]).unwrap_err();
    assert!(pausing.starts_with("service calls the read and holds a pause hint of its own"), "{pausing}");
}

/// A call of the read in a line of the program's listing: a call, a jump in place of one, on both processors, and
/// what only names the address.
#[test]
fn a_call_of_the_read_is_found_in_a_line_of_the_program() {
    let read = [0x1_415b_e7c0];
    for (arch, line, site) in [
        (Arch::X86_64, "1415b39c0:     \tcallq\t0x1415be7c0 <.text+0x15bd7c0>", Some(0x1_415b_39c0)),
        (Arch::X86_64, "1415b39c0:     \tjmp\t0x1415be7c0 <.text+0x15bd7c0>", Some(0x1_415b_39c0)),
        (Arch::X86_64, "1415b39c0:     \tjne\t0x1415be7c0 <.text+0x15bd7c0>", Some(0x1_415b_39c0)),
        (Arch::X86_64, "1415b39c0:     \tcallq\t0x1415be7c00 <.text+0x15bd7c00>", None),
        (Arch::X86_64, "1415b39c0:     \tcallq\t0x1415be7c4 <.text+0x15bd7c4>", None),
        (Arch::X86_64, "1415b39c0:     \tcallq\t*0x1415be7c0", None),
        (Arch::X86_64, "1415b39c0:     \tleaq\t0x1234(%rip), %rax       # 0x1415be7c0 <.text+0x15bd7c0>", None),
        (Arch::X86_64, "1415b39c0:     \tmovabsq\t$0x1415be7c0, %rax", None),
        (Arch::X86_64, "00000001415be7c0 <.text+0x15bd7c0>:", None),
        (Arch::Arm64, "  4039c0:      \tbl\t0x1415be7c0 <_read>", Some(0x40_39c0)),
        (Arch::Arm64, "  4039c0:      \tb\t0x1415be7c0 <_read>", Some(0x40_39c0)),
        (Arch::Arm64, "  4039c0:      \tadr\tx0, 0x1415be7c0 <_read>", None),
        (Arch::Arm64, "  4039c0:      \tblr\tx16", None),
    ] {
        assert_eq!(call_of(arch, line, &read), site, "{line}");
    }
}

/// The function a call is in is the one whose symbol is the last before it, when that is near enough.
#[test]
fn a_call_is_in_the_function_whose_symbol_is_before_it() {
    let symbols = Symbols::from_nm("0000000000401000 T main\n0000000000401040 t step\n0000000000500000 t far\n");
    assert_eq!(symbols.holding(0x40_1040, 0x1_0000), Some((0x40_1040, "step")));
    assert_eq!(symbols.holding(0x40_2000, 0x1_0000), Some((0x40_1040, "step")));
    assert_eq!(symbols.holding(0x41_1040, 0x1_0000), None);
    assert_eq!(symbols.holding(0x40_0fff, 0x1_0000), None);
}

/// The attribute has to be on the read, and the read of this repository has it.
#[test]
fn the_source_must_keep_the_read_out_of_line() {
    let marked = "impl S {\n    /// The read.\n    //\n    // Why.\n    #[inline(never)]\n    pub fn read(&self) -> u8 {\n        0\n    }\n}\n";
    assert_eq!(kept_out_of_line(marked), Ok(()));
    assert_eq!(kept_out_of_line(&marked.replace("    #[inline(never)]\n    pub fn", "    #[inline(never)]\n    #[must_use]\n    pub fn")), Ok(()));
    let unmarked = kept_out_of_line(&marked.replace("    #[inline(never)]\n", "")).unwrap_err();
    assert!(unmarked.contains("the read is not marked #[inline(never)]"), "{unmarked}");
    // The attribute of another function above it is not the read's.
    let another = "    #[inline(never)]\n    fn other(&self) {}\n\n    /// The read.\n    pub fn read(&self) -> u8 {\n        0\n    }\n";
    assert!(kept_out_of_line(another).is_err());
    assert!(kept_out_of_line(&marked.replace("#[inline(never)]", "#[inline]")).is_err());
    assert!(kept_out_of_line("fn other() {}\n").unwrap_err().contains("0 times"));
    assert!(kept_out_of_line(&format!("{marked}{marked}")).unwrap_err().contains("2 times"));

    let source = std::fs::read_to_string(crate::root().join(SOURCE)).unwrap();
    assert_eq!(kept_out_of_line(&source), Ok(()));
}

#[test]
fn the_options_are_read() {
    let of = |args: &[&str]| options(&args.iter().map(ToString::to_string).collect::<Vec<_>>());
    assert_eq!(of(&[]), Ok(Options::default()));
    assert_eq!(of(&["--features", "transit/native-jack"]), Ok(Options { features: Some("transit/native-jack".into()), ..Options::default() }));
    assert_eq!(of(&["--binary", "a", "--map", "b"]), Ok(Options { binary: Some("a".into()), map: Some("b".into()), features: None }));
    for refused in [&["--map", "b"][..], &["--binary"], &["--binary", "a", "--features", "f"], &["--other", "x"], &["a"]] {
        assert!(of(refused).is_err(), "{refused:?}");
    }
}
