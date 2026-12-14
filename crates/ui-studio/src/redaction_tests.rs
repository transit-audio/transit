//! Redaction in one pass over the original text: a name that contains another still hides whole, whatever order the
//! names come in.

use crate::redaction::Redaction;

#[test]
fn a_user_name_that_contains_the_computer_name_hides_whole() {
    // Windows allows a space in a user name: "Alice Smith" contains the host "ALICE".
    let r = Redaction::from_names(None, Some("Alice Smith".into()), vec!["ALICE".into()]);
    let out = r.apply("Alice Smith's Keystation, alice-pc");
    assert_eq!(out, "<user>'s Keystation, <computer>-pc");
    assert!(!out.to_lowercase().contains("smith"), "{out}");
}

#[test]
fn an_owner_that_contains_the_host_name_hides_whole() {
    let r = Redaction::from_names(None, None, vec!["alice".into(), "Alice Smith\u{2019}s MacBook Pro".into()]);
    let out = r.apply("Alice Smith\u{2019}s iPad, alice.local");
    assert_eq!(out, "<user>\u{2019}s iPad, <computer>.local");
    assert!(!out.to_lowercase().contains("smith"), "{out}");
}

#[test]
fn a_computer_name_glued_to_a_user_name_hides_too() {
    // The letters beside "Batcave" are themselves a hidden name, so they are a word boundary for it.
    let r = Redaction::from_names(None, Some("alice".into()), vec!["Batcave".into()]);
    assert_eq!(r.apply("aliceBatcave, Batcavealice"), "<user><computer>, <computer><user>");
    // Control: glued to letters that are not a hidden name, the computer name stays (the whole-word rule).
    assert_eq!(r.apply("xBatcave, Batcavex"), "xBatcave, Batcavex");
}

#[test]
fn computer_names_glued_only_to_each_other_are_all_hidden() {
    let r = Redaction::from_names(None, None, vec!["Batcave".into(), "Robin".into()]);
    assert_eq!(r.apply("BatcaveBatcave"), "<computer><computer>");
    assert_eq!(r.apply("BatcaveRobin, RobinBatcave"), "<computer><computer>, <computer><computer>");
    assert_eq!(r.apply("RobinBatcaveRobin"), "<computer><computer><computer>");
}

#[test]
fn a_chain_of_computer_names_with_a_plain_letter_at_one_end_is_kept_whole() {
    // Batcave's left neighbor x is a plain letter, so Batcave is dropped; then Robin's left neighbor (Batcave's e) is no
    // longer covered, so Robin is dropped too; the plain letter at either end drops the whole chain.
    let r = Redaction::from_names(None, None, vec!["Batcave".into(), "Robin".into()]);
    assert_eq!(r.apply("xBatcaveRobin, RobinBatcavex, xBatcave, Batcavex"), "xBatcaveRobin, RobinBatcavex, xBatcave, Batcavex");
    // A hidden user name beside the chain is a boundary, a plain letter on the far side is not.
    let user = Redaction::from_names(None, Some("alice".into()), vec!["Batcave".into()]);
    assert_eq!(user.apply("aliceBatcavex"), "<user>Batcavex");
}

#[test]
fn a_word_made_only_of_the_computer_name_is_hidden() {
    // The one other outcome the greatest fixed point changes: overlapping occurrences of one name cover each other.
    let r = Redaction::from_names(None, None, vec!["aaa".into()]);
    assert_eq!(r.apply("aaaaaa, aaab"), "<computer>, aaab");
}

#[test]
fn a_computer_alias_that_contains_the_first_name_hides_whole() {
    let r = Redaction::from_names(None, None, vec!["Batcave".into(), "batcave.smith-family.net".into()]);
    let out = r.apply("batcave.smith-family.net, Batcave");
    assert_eq!(out, "<computer>, <computer>");
}

#[test]
fn the_hidden_names_line_tells_the_truth_about_short_names_and_a_missing_system_name() {
    // Names under three characters are left alone by `apply`, so the line says they are not hidden.
    let short = Redaction::from_names(Some("/home/jo".into()), Some("jo".into()), vec!["pc".into()]);
    assert_eq!(short.apply("jo pc /home/jo"), "jo pc ~");
    assert_eq!(short.hidden_names_line(), "Hidden names: home folder. Too short to hide: user name, computer name.");
    // A Mac started with HOSTNAME exported hides that name, but the system's names were not read: the line says so.
    let env_only = Redaction { host: Some("envhost".into()), system_names_missing: true, ..Redaction::default() };
    assert_eq!(
        env_only.hidden_names_line(),
        "Hidden names: computer name. The computer's name was not found: look through the port names for it before you share this log."
    );
    // Control: with the system's names read the sentence is absent.
    let found = Redaction { host: Some("envhost".into()), ..Redaction::default() };
    assert_eq!(found.hidden_names_line(), "Hidden names: computer name.");
}

#[test]
fn a_profile_folder_without_a_letter_is_not_a_name() {
    // A sandboxed home such as ~/snap/app/123 would turn every 123 in the log into a placeholder.
    let numeric = Redaction::from_names(Some("/home/123".into()), None, Vec::new());
    assert_eq!(numeric.apply("host_ns=1234 at /home/123/x"), "host_ns=1234 at ~/x");
    // Control: a folder with a letter in it is a user name.
    let lettered = Redaction::from_names(Some("/home/ab1".into()), None, Vec::new());
    assert_eq!(lettered.apply("host_ns=1234 and ab1"), "host_ns=1234 and <user>");
}

// ---- the property test: no order of names, no spelling of them, can leave a fragment ----

/// How the independent oracle matches a name (written apart from the production matcher, from the rules in the docs).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rule {
    Any,
    Whole,
    Prefix,
}

#[derive(Clone)]
struct Name {
    text: String,
    rule: Rule,
    /// `<computer>`, `~` or `<user>`.
    placeholder: &'static str,
    /// Wins a tie between names of one length: computer, then home, then user.
    rank: u8,
}

/// What a redaction hides, from its fields, by the documented rules.
fn names_of(r: &Redaction) -> Vec<Name> {
    let mut out = Vec::new();
    let home = r.home.as_deref().map(|h| h.trim_end_matches(['/', '\\'])).filter(|h| h.len() >= 2);
    if let Some(h) = home {
        for t in [h.to_owned(), h.replace('\\', "/"), h.replace('/', "\\")] {
            out.push(Name { text: t, rule: Rule::Any, placeholder: "~", rank: 1 });
        }
    }
    for n in r.host.iter().chain(&r.aliases) {
        let n = n.trim();
        if n.len() >= 3 {
            out.push(Name {
                text: n.to_owned(),
                rule: if n.chars().count() == 15 { Rule::Prefix } else { Rule::Whole },
                placeholder: "<computer>",
                rank: 2,
            });
        }
    }
    let folder = home.and_then(|h| h.rsplit(['/', '\\']).next()).filter(|f| f.chars().any(char::is_alphabetic));
    for n in r.user.iter().chain(&r.owners).map(String::as_str).chain(folder) {
        let n = n.trim();
        if n.len() >= 3 {
            out.push(Name { text: n.to_owned(), rule: Rule::Any, placeholder: "<user>", rank: 0 });
        }
    }
    out
}

/// Every occurrence of each name in `text`, as (name index, start, end) byte spans, found by comparing characters one at
/// a time. A name matched anywhere in a word is found as it stands. A computer name is a candidate wherever its letters
/// match; it needs a word boundary on each side (Prefix names: on the left), and a letter or digit beside it is no
/// blocker when it lies inside a hidden occurrence: an anywhere-name's, or another candidate that is itself kept. The
/// candidates are kept by the GREATEST fixed point: all start kept, and one is dropped while a neighbor letter stays
/// uncovered, until none is dropped. Two computer names glued only to each other therefore both stay hidden, and a plain
/// letter at either end of a chain drops the whole chain.
fn all_occurrences(text: &str, names: &[Name]) -> Vec<(usize, usize, usize)> {
    let cs: Vec<(usize, char)> = text.char_indices().collect();
    let mut hidden: Vec<(usize, usize, usize)> = Vec::new();
    // (name index, start byte, end byte, left neighbor, right neighbor to test), neighbors as char indices.
    let mut candidates: Vec<(usize, usize, usize, Option<usize>, Option<usize>)> = Vec::new();
    for (ni, name) in names.iter().enumerate() {
        let nc: Vec<char> = name.text.chars().collect();
        let ascii = name.text.is_ascii();
        for i in 0..cs.len() {
            if i + nc.len() > cs.len() {
                break;
            }
            if !(0..nc.len()).all(|k| if ascii { cs[i + k].1.eq_ignore_ascii_case(&nc[k]) } else { cs[i + k].1 == nc[k] }) {
                continue;
            }
            let mut after = i + nc.len();
            if name.rule == Rule::Any {
                hidden.push((ni, cs[i].0, cs.get(after).map_or(text.len(), |c| c.0)));
                continue;
            }
            let right = if name.rule == Rule::Whole { Some(after) } else { None };
            if name.rule == Rule::Prefix {
                while cs.get(after).is_some_and(|c| c.1.is_alphanumeric()) {
                    after += 1;
                }
            }
            candidates.push((ni, cs[i].0, cs.get(after).map_or(text.len(), |c| c.0), i.checked_sub(1), right));
        }
    }
    let mut alive = vec![true; candidates.len()];
    loop {
        let mut dropped = false;
        for k in 0..candidates.len() {
            if !alive[k] {
                continue;
            }
            let covered = |pos: usize| {
                hidden.iter().any(|h| h.1 <= pos && pos < h.2) || candidates.iter().zip(&alive).any(|(c, &a)| a && c.1 <= pos && pos < c.2)
            };
            let blocked = |idx: Option<usize>| idx.and_then(|j| cs.get(j)).is_some_and(|c| c.1.is_alphanumeric() && !covered(c.0));
            if blocked(candidates[k].3) || blocked(candidates[k].4) {
                alive[k] = false;
                dropped = true;
            }
        }
        if !dropped {
            break;
        }
    }
    for (c, a) in candidates.iter().zip(&alive) {
        if *a {
            hidden.push((c.0, c.1, c.2));
        }
    }
    hidden
}

/// The occurrences of one name alone.
fn occurrences(text: &str, name: &Name) -> Vec<(usize, usize)> {
    all_occurrences(text, std::slice::from_ref(name)).into_iter().map(|(_, s, e)| (s, e)).collect()
}

/// The spans the redaction must replace and their placeholders, by the documented rule: overlapping occurrences merge,
/// the longest name inside decides (a tie goes to the computer, then the home folder).
fn expected_spans(r: &Redaction, text: &str) -> Vec<(usize, usize, &'static str)> {
    let names = names_of(r);
    let all: Vec<(usize, usize, usize, u8, &'static str)> = {
        let mut v: Vec<_> =
            all_occurrences(text, &names).into_iter().map(|(ni, s, e)| (s, e, names[ni].text.len(), names[ni].rank, names[ni].placeholder)).collect();
        v.sort_by_key(|a| (a.0, a.1));
        v
    };
    let mut out: Vec<(usize, usize, &'static str)> = Vec::new();
    let mut best = (0usize, 0u8);
    for (s, e, len, rank, ph) in all {
        match out.last_mut() {
            Some(last) if s < last.1 => {
                last.1 = last.1.max(e);
                if (len, rank) > best {
                    best = (len, rank);
                    last.2 = ph;
                }
            }
            _ => {
                best = (len, rank);
                out.push((s, e, ph));
            }
        }
    }
    out
}

/// A seeded generator (xorshift): the same seed gives the same case on every machine.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

const PIECES: [&str; 20] = [
    "alice", "Smith", "bat", "cave", "ba", "x", "\u{e9}", "\u{fc}", "1", "7", "-", ".", "'", "\u{2019}", "studio", "pc", "ALICE", "Mac", "book", "d",
];

/// A random name of 2 to 20 characters: pieces joined, or a slice, a case change or an extension of an earlier name, so
/// names share prefixes and suffixes and one contains another.
fn make_name(rng: &mut Rng, earlier: &[String]) -> String {
    let text = if !earlier.is_empty() && rng.below(2) == 0 {
        let base = rng.pick(earlier).clone();
        let chars: Vec<char> = base.chars().collect();
        match rng.below(6) {
            0 => {
                let a = rng.below(chars.len());
                let b = a + 1 + rng.below(chars.len() - a);
                chars[a..b].iter().collect()
            }
            1 => base.to_uppercase(),
            2 => format!("{base}{}", rng.pick(&PIECES)),
            3 => format!("{}{base}", rng.pick(&PIECES)),
            // A longer name that holds this one as a word: "Alice Smith" around "Alice", "batcave.smith-family.net".
            4 => format!("{base}{}{}", rng.pick(&[" ", "-", "."]), rng.pick(&PIECES)),
            _ => format!("{}{}{base}", rng.pick(&PIECES), rng.pick(&[" ", "-", "."])),
        }
    } else {
        let mut t = String::new();
        for _ in 0..1 + rng.below(4) {
            t += rng.pick(&PIECES);
            if rng.below(6) == 0 {
                t += " ";
            }
        }
        t
    };
    let t = text.trim().to_owned();
    let n = t.chars().count();
    if (2..=20).contains(&n) { t } else { t.chars().take(20).collect::<String>().trim().to_owned() }
}

/// A redaction from random names, and a text that carries them in random cases among other words.
fn make_case(seed: u64) -> (Vec<String>, Option<String>, Option<String>, String) {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    for _ in 0..5 {
        rng.next();
    }
    let mut made: Vec<String> = Vec::new();
    for _ in 0..2 + rng.below(5) {
        let n = make_name(&mut rng, &made);
        // A name a placeholder contains would be matched in the output; they are not realistic names either.
        let low = n.to_lowercase();
        if n.chars().count() >= 2 && !"<computer>".contains(&low) && !"<user>".contains(&low) {
            made.push(n);
        }
    }
    if made.is_empty() {
        made.push("zzz".into());
    }
    let user = (rng.below(5) != 0).then(|| rng.pick(&made).clone());
    let computers: Vec<String> = (0..rng.below(4)).map(|_| rng.pick(&made).clone()).collect();
    let home = (rng.below(5) < 2).then(|| {
        let folder = rng.pick(&made).clone();
        if rng.below(2) == 0 { format!("/home/{folder}") } else { format!("C:\\Users\\{folder}") }
    });
    let seps = [" ", "-", ".", "'s ", "\u{2019}s ", "_", "2", "", " "];
    let words = ["Macro", "Arturia", "midi", "KeyStep", "usb", "Studio 68c"];
    let mut text = String::new();
    for _ in 0..6 + rng.below(10) {
        match rng.below(5) {
            0..=2 => {
                let n = rng.pick(&made).clone();
                text += &match rng.below(3) {
                    0 => n,
                    1 => n.to_uppercase(),
                    _ => n.to_lowercase(),
                };
            }
            3 => text += rng.pick(&seps),
            _ => text += rng.pick(&words),
        }
    }
    (computers, user, home, text)
}

/// What a property check found wrong with one case.
type Verdict = Result<(), String>;

/// The three properties for one case, for any function that redacts a text.
fn check(seed: u64, redact: &dyn Fn(&Redaction, &str) -> String) -> Verdict {
    let (computers, user, home, text) = make_case(seed);
    let build = |names: &[String]| Redaction::from_names(home.clone(), user.clone(), names.to_vec());
    let r = build(&computers);
    let out = redact(&r, &text);
    // (a) No character of any name's occurrence survives, whole or as a fragment: with the placeholders taken out, the
    // output is exactly the text outside every occurrence.
    let mut covered = vec![false; text.len()];
    let names = names_of(&r);
    for (_, s, e) in all_occurrences(&text, &names) {
        covered[s..e].iter_mut().for_each(|c| *c = true);
    }
    let kept: String = text.char_indices().filter(|(i, _)| !covered[*i]).map(|(_, c)| c).collect();
    let bare = out.replace("<computer>", "").replace("<user>", "").replace('~', "");
    if bare != kept {
        return Err(format!("seed {seed}: a fragment of a name survives: {out:?} keeps {bare:?}, not {kept:?} (from {text:?})"));
    }
    // (a2) The plain check on the output, apart from the spans: no name of 3 bytes or more occurs in it under its own match
    // rule. That means: a name matched anywhere in a word does not occur at all; a computer name does not occur with word
    // boundaries on every side its rule tests, where a letter lying inside another surviving occurrence is no blocker (the
    // greatest fixed point, as in `all_occurrences`). A computer name glued to a plain letter does not occur by that rule:
    // that is the accepted whole-word trade-off, the one outcome this check cannot see.
    if let Some(&(ni, ..)) = all_occurrences(&out, &names).first() {
        return Err(format!("seed {seed}: {:?} still occurs in the output {out:?} (from {text:?})", names[ni].text));
    }
    // (b) Each merged span is replaced once, by the placeholder of its longest name; everything else is copied unchanged.
    if out != expected_output(&r, &text) {
        return Err(format!("seed {seed}: the spans differ: {out:?} against {:?} (from {text:?})", expected_output(&r, &text)));
    }
    // (c) The names' order changes nothing.
    let mut rng = Rng(seed | 1);
    for _ in 0..3 {
        let mut shuffled = computers.clone();
        for i in (1..shuffled.len()).rev() {
            shuffled.swap(i, rng.below(i + 1));
        }
        let other = redact(&build(&shuffled), &text);
        if other != out {
            return Err(format!("seed {seed}: order matters: {out:?} against {other:?} (from {text:?})"));
        }
    }
    Ok(())
}

/// The documented result, built from the oracle's spans: text outside them copied, each span one placeholder.
fn expected_output(r: &Redaction, text: &str) -> String {
    let mut out = String::new();
    let mut at = 0;
    for (s, e, ph) in expected_spans(r, text) {
        out += &text[at..s];
        out += ph;
        at = e;
    }
    out + &text[at..]
}

/// The old design, kept here as the control: names replaced one after another in order of kind, each in the text the
/// last one left.
fn sequential(r: &Redaction, text: &str) -> String {
    fn replace_all(text: &str, n: &Name) -> String {
        let mut out = String::new();
        let mut at = 0;
        for (s, e) in occurrences(text, n) {
            if s >= at {
                out += &text[at..s];
                out += n.placeholder;
                at = e;
            }
        }
        out + &text[at..]
    }
    let mut names = names_of(r);
    // Home first, then the computer's names in the order given, then the user's longest first.
    let users = {
        let mut u: Vec<Name> = names.iter().filter(|n| n.placeholder == "<user>").cloned().collect();
        u.sort_by_key(|n| std::cmp::Reverse(n.text.len()));
        u
    };
    names.retain(|n| n.placeholder != "<user>");
    names.extend(users);
    names.sort_by_key(|n| match n.placeholder {
        "~" => 0,
        "<computer>" => 1,
        _ => 2,
    });
    names.iter().fold(text.to_owned(), |t, n| replace_all(&t, n))
}

const SEEDS: u64 = 2000;

#[test]
fn every_seed_hides_every_name_whatever_order_they_come_in() {
    let mut spans_seen = 0;
    // What the generator really produced: cases with a 15-character computer name, names of two kinds inside one another
    // and a non-ASCII name.
    let (mut prefix_names, mut nested, mut non_ascii) = (0, 0, 0);
    for seed in 1..=SEEDS {
        check(seed, &|r, t| r.apply(t)).unwrap_or_else(|e| panic!("{e}"));
        // The production spans are the oracle's, with the same placeholders.
        let (computers, user, home, text) = make_case(seed);
        let r = Redaction::from_names(home, user, computers);
        let ours: Vec<(usize, usize, &str)> = r.spans(&text).iter().map(|s| (s.start, s.end, s.label.placeholder())).collect();
        assert_eq!(ours, expected_spans(&r, &text), "seed {seed}: {text:?}");
        spans_seen += ours.len();
        let names = names_of(&r);
        prefix_names += usize::from(names.iter().any(|n| n.rule == Rule::Prefix));
        non_ascii += usize::from(names.iter().any(|n| !n.text.is_ascii()));
        // A user or owner name and a computer name, one strictly inside the other (the home path and its own folder do not
        // count: that nesting is always there).
        let people: Vec<&String> = r.user.iter().chain(&r.owners).collect();
        let computers: Vec<&String> = r.host.iter().chain(&r.aliases).collect();
        let inside = |a: &str, b: &str| a != b && a.to_lowercase().contains(&b.to_lowercase());
        nested += usize::from(people.iter().any(|p| computers.iter().any(|c| inside(p, c) || inside(c, p))));
    }
    assert!(spans_seen > SEEDS as usize / 2, "the generator makes cases that match: {spans_seen} spans in {SEEDS} seeds");
    println!(
        "generator coverage over {SEEDS} seeds: 15-character computer name {prefix_names}, user and computer names nested {nested}, non-ASCII name {non_ascii}"
    );
    assert!(prefix_names >= 20, "seeds with a 15-character computer name: {prefix_names}");
    assert!(nested >= 100, "seeds with a user or owner name and a computer name inside one another: {nested}");
    assert!(non_ascii >= 100, "seeds with a non-ASCII name: {non_ascii}");
}

#[test]
fn the_old_order_of_kinds_fails_each_property_the_new_pass_keeps() {
    let (mut fragment, mut spans, mut ordered) = (0, 0, 0);
    for seed in 1..=SEEDS {
        match check(seed, &sequential) {
            Err(e) if e.contains("fragment") => fragment += 1,
            Err(e) if e.contains("spans differ") => spans += 1,
            Err(e) if e.contains("order matters") => ordered += 1,
            _ => {}
        }
    }
    assert!(fragment > 0, "(a) the sequential design leaves a fragment of a name in some seed");
    assert!(spans > 0, "(b) it replaces other spans than the merged ones in some seed (order matters is checked after it)");
    assert!(ordered > 0, "(c) it depends on the order of names in some seed");
}
