//! What the diagnostics report and the MIDI Monitor log hide: the user name, the home folder and the computer's names
//! ([`Redaction`]), and where those names come from (the environment, `/etc/hostname`, and on macOS the system
//! preferences file).

/// What the finished text hides: the home folder, the user name and the computer's name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Redaction {
    pub home: Option<String>,
    pub user: Option<String>,
    /// The computer's host name (`<computer>`).
    pub host: Option<String>,
    /// The other names the computer goes by (macOS keeps three: the computer, host and local host names).
    pub aliases: Vec<String>,
    /// Owner names taken from the computer's names ("Alice" from "Alice's MacBook Pro"): replaced like the user name.
    pub owners: Vec<String>,
    /// macOS only: the system preferences held no computer name (a failed or binary read), whatever the environment gave.
    pub system_names_missing: bool,
}

impl Redaction {
    /// From the environment of this process.
    pub fn from_env() -> Redaction {
        let var = |names: &[&str]| names.iter().find_map(|n| std::env::var(n).ok()).filter(|v| !v.trim().is_empty());
        let host = var(&["COMPUTERNAME", "HOSTNAME"]).or_else(|| {
            ["/etc/hostname", "/proc/sys/kernel/hostname"]
                .iter()
                .find_map(|f| std::fs::read_to_string(f).ok())
                .map(|h| h.trim().to_owned())
                .filter(|h| !h.is_empty())
        });
        // macOS gives an app no HOSTNAME and has no /etc/hostname: the names live in a system preferences file anyone can
        // read (a plain file read, no process).
        let system = macos_computer_names();
        let missing = cfg!(target_os = "macos") && system.is_empty();
        let names: Vec<String> = host.into_iter().chain(system).collect();
        let mut r = Redaction::from_names(var(&["USERPROFILE", "HOME"]), var(&["USERNAME", "USER", "LOGNAME"]), names);
        r.system_names_missing = missing;
        r
    }

    /// The redaction for these account and computer names: the first computer name is the host, the others its aliases,
    /// and the owners found in them ("Alice" from "Alice's MacBook Pro") are replaced like the user name.
    pub fn from_names(home: Option<String>, user: Option<String>, names: Vec<String>) -> Redaction {
        let mut owners: Vec<String> = Vec::new();
        for owner in names.iter().filter_map(|n| owner_from_computer_name(n)) {
            if !owners.contains(&owner) {
                owners.push(owner);
            }
        }
        let mut names = names.into_iter();
        let host = names.next();
        Redaction { home, user, host, aliases: names.collect(), owners, system_names_missing: false }
    }

    /// `text` with every hidden name replaced: the home folder (either slash direction) by `~`, the user name, the owners
    /// and the profile folder's name by `<user>`, the computer's names by `<computer>`, all case-insensitively for ASCII.
    ///
    /// One pass over the ORIGINAL text, so no name is ever matched against text a placeholder has replaced and no order of
    /// names can leave a fragment: every name's matches are found first, matches that overlap are merged into one span,
    /// and each span is replaced once. A span takes the placeholder of the longest name inside it; on a tie the computer's
    /// name wins, then the home folder, then the user (a fixed rule, so the result does not depend on the order the names
    /// were given in). Text outside every span is copied unchanged.
    pub fn apply(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for span in self.spans(text) {
            out.push_str(&text[at..span.start]);
            out.push_str(span.label.placeholder());
            at = span.end;
        }
        out.push_str(&text[at..]);
        out
    }

    /// The merged spans of `text` to replace, in order, each with the placeholder it takes.
    pub(crate) fn spans(&self, text: &str) -> Vec<Span> {
        // (start, end, name length, label): the longest name decides a merged span's label.
        let mut found: Vec<(usize, usize, usize, Label)> = Vec::new();
        let needles = self.needles();
        // `cover[b]` counts the hidden matches over byte `b`. Names that match anywhere in a word (the home folder, the
        // user, the owners) need no boundary: they are found first and cover their bytes for good.
        let mut cover = vec![0u32; text.len()];
        for needle in needles.iter().filter(|n| n.rule == Word::Any) {
            for (start, end) in raw_matches(text, &needle.text) {
                found.push((start, end, needle.text.len(), needle.label));
                cover[start..end].iter_mut().for_each(|c| *c += 1);
            }
        }
        // A computer name needs a word boundary, but a letter or digit beside it that lies inside a hidden match is no
        // blocker: it is a hidden name too ("alice" and "Batcave" in "aliceBatcave"), and left standing the computer name
        // would sit alone in the log. Computer names beside each other count for each other, so they are kept by the
        // GREATEST fixed point: every candidate starts kept, and one is dropped while a neighbor letter is covered by
        // nothing that is still kept; a plain letter at either end of a chain drops the chain, but names glued only to
        // each other all stay. Dropping only removes cover, so at most as many rounds run as there are candidates, the
        // result does not depend on the order candidates are visited, and every match is found in the ORIGINAL text.
        struct Candidate<'a> {
            start: usize,
            end: usize,
            needle: &'a Needle,
            /// The byte of a letter or digit beside the match that must be covered, on each side.
            left: Option<usize>,
            right: Option<usize>,
        }
        let mut candidates: Vec<Candidate> = Vec::new();
        for needle in needles.iter().filter(|n| n.rule != Word::Any) {
            for (start, end) in raw_matches(text, &needle.text) {
                let before = text[..start].chars().next_back().filter(|c| c.is_alphanumeric()).map(|c| start - c.len_utf8());
                let after = text[end..].chars().next().filter(|c| c.is_alphanumeric()).map(|_| end);
                // The rest of a longer name goes with a Prefix name: the letters and digits that follow it.
                let (end, right) = match needle.rule {
                    Word::Prefix => (end + text[end..].chars().take_while(|c| c.is_alphanumeric()).map(char::len_utf8).sum::<usize>(), None),
                    _ => (end, after),
                };
                cover[start..end].iter_mut().for_each(|c| *c += 1);
                candidates.push(Candidate { start, end, needle, left: before, right });
            }
        }
        let mut kept = vec![true; candidates.len()];
        loop {
            let mut dropped = false;
            for (k, c) in candidates.iter().enumerate() {
                if kept[k] && [c.left, c.right].into_iter().flatten().any(|at| cover[at] == 0) {
                    kept[k] = false;
                    cover[c.start..c.end].iter_mut().for_each(|n| *n -= 1);
                    dropped = true;
                }
            }
            if !dropped {
                break;
            }
        }
        for (c, _) in candidates.iter().zip(&kept).filter(|(_, kept)| **kept) {
            found.push((c.start, c.end, c.needle.text.len(), c.needle.label));
        }
        found.sort_by_key(|&(start, end, ..)| (start, end));
        let mut spans: Vec<Span> = Vec::new();
        let mut best = (0, Label::User);
        for (start, end, len, label) in found {
            let key = (len, label);
            match spans.last_mut() {
                Some(last) if start < last.end => {
                    last.end = last.end.max(end);
                    if key > best {
                        best = key;
                        last.label = label;
                    }
                }
                _ => {
                    best = key;
                    spans.push(Span { start, end, label });
                }
            }
        }
        spans
    }

    /// Every name this redaction hides, with how it matches and what replaces it.
    fn needles(&self) -> Vec<Needle> {
        let mut out = Vec::new();
        let home = self.home.as_deref().map(|h| h.trim_end_matches(['/', '\\'])).filter(|h| h.len() >= 2);
        if let Some(home) = home {
            for variant in [home.to_owned(), home.replace('\\', "/"), home.replace('/', "\\")] {
                out.push(Needle { text: variant, label: Label::Home, rule: Word::Any });
            }
        }
        // The computer's names match whole words only, so "mac" does not rewrite "Macro Oscillator". Windows keeps only
        // the first 15 characters of a longer name (the NetBIOS name): a 15-character name also takes the rest of the full
        // name, which a port can carry.
        for host in self.host.iter().chain(&self.aliases).map(|h| h.trim()).filter(|h| h.len() >= MIN_NAME) {
            let rule = if host.chars().count() == NETBIOS_NAME_LEN { Word::Prefix } else { Word::Whole };
            out.push(Needle { text: host.to_owned(), label: Label::Computer, rule });
        }
        // A user name, an owner's name read from a computer name and the profile folder's name (which differs from the
        // sign-in name on a renamed or Microsoft account) match anywhere in a word: missing an identity is worse than
        // damaging a gear name ("art" inside "Arturia" is the price). A folder name without a letter ("123" in a sandboxed
        // home) is skipped: it would rewrite every number.
        let folder = home.and_then(|h| h.rsplit(['/', '\\']).next()).filter(|f| f.chars().any(char::is_alphabetic));
        for user in self.user.iter().chain(&self.owners).map(String::as_str).chain(folder).map(str::trim).filter(|u| u.len() >= MIN_NAME) {
            out.push(Needle { text: user.to_owned(), label: Label::User, rule: Word::Any });
        }
        out
    }

    /// The header's "Hidden names" line: the kinds of names this redaction hides (the same ones `apply` hides, under the
    /// same length limits), never the names; the kinds too short to hide; and a sentence when the computer's name was not
    /// found.
    pub fn hidden_names_line(&self) -> String {
        let long = |v: &str| v.trim().len() >= MIN_NAME;
        let (mut hidden, mut short): (Vec<&str>, Vec<&str>) = (Vec::new(), Vec::new());
        let mut kind = |present: bool, hides: bool, name: &'static str| {
            if present {
                if hides { hidden.push(name) } else { short.push(name) }
            }
        };
        let user = self.user.as_deref().unwrap_or("");
        kind(!user.trim().is_empty(), long(user), "user name");
        let home = self.home.as_deref().map_or("", |h| h.trim_end_matches(['/', '\\']));
        kind(!home.trim().is_empty(), home.len() >= 2, "home folder");
        let names: Vec<&str> = self.host.iter().chain(&self.aliases).map(String::as_str).filter(|n| !n.trim().is_empty()).collect();
        kind(!names.is_empty(), names.iter().any(|n| long(n)), "computer name");
        kind(!self.owners.is_empty(), self.owners.iter().any(|o| long(o)), "owner's name");
        let mut line = format!("Hidden names: {}.", if hidden.is_empty() { "none".to_owned() } else { hidden.join(", ") });
        if !short.is_empty() {
            line += &format!(" Too short to hide: {}.", short.join(", "));
        }
        if names.is_empty() || self.system_names_missing {
            line += " The computer's name was not found: look through the port names for it before you share this log.";
        }
        line
    }
}

/// What replaces a hidden name. The order is the tie-break between names of the same length: computer, then home, then user.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Label {
    User,
    Home,
    Computer,
}

impl Label {
    pub(crate) fn placeholder(self) -> &'static str {
        match self {
            Label::User => "<user>",
            Label::Home => "~",
            Label::Computer => "<computer>",
        }
    }
}

/// One stretch of the original text to replace.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Span {
    pub start: usize,
    pub end: usize,
    pub label: Label,
}

/// A name with how it matches and what replaces it.
struct Needle {
    text: String,
    label: Label,
    rule: Word,
}

/// A name shorter than this is left alone: it would damage ordinary words.
const MIN_NAME: usize = 3;

/// The owner in a computer name of the form "<Owner>'s <device>" (a straight or curly apostrophe).
pub fn owner_from_computer_name(name: &str) -> Option<String> {
    let at = ["'s ", "\u{2019}s "].iter().filter_map(|m| name.find(m)).min()?;
    let owner = name[..at].trim();
    (owner.chars().count() >= 3).then(|| owner.to_owned())
}

/// The computer's names from the macOS system preferences file; none on another system.
fn macos_computer_names() -> Vec<String> {
    #[cfg(target_os = "macos")]
    {
        use std::io::Read;
        const PATH: &str = "/Library/Preferences/SystemConfiguration/preferences.plist";
        // The file is tens of kilobytes; a megabyte bounds a surprise. A binary plist reads as lossy text and finds nothing.
        let mut bytes = Vec::new();
        match std::fs::File::open(PATH).and_then(|f| f.take(1 << 20).read_to_end(&mut bytes)) {
            Ok(_) => {
                let names = plist_computer_names(&String::from_utf8_lossy(&bytes));
                if names.is_empty() {
                    log::warn!("{PATH} was read but holds no computer name (a binary plist?): the computer name is not redacted in logs");
                }
                return names;
            }
            Err(e) => log::warn!("{PATH} could not be read ({e}): the computer name is not redacted in logs"),
        }
    }
    Vec::new()
}

/// The computer's names in a macOS `preferences.plist` (`ComputerName`, then `HostName`, then `LocalHostName`), with the XML entities and numeric character references decoded. An empty or missing value is skipped.
pub fn plist_computer_names(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    for key in ["ComputerName", "HostName", "LocalHostName"] {
        let marker = format!("<key>{key}</key>");
        let mut rest = text;
        while let Some((_, after)) = rest.split_once(marker.as_str()) {
            rest = after;
            let Some((between, tail)) = after.split_once("<string>") else { break };
            // The value must be this key's own: only whitespace sits between the key and its string.
            if !between.trim().is_empty() {
                continue;
            }
            let Some((value, _)) = tail.split_once("</string>") else { break };
            let value = decode_xml_entities(value);
            let value = value.trim();
            if !value.is_empty() && !names.iter().any(|n: &String| n == value) {
                names.push(value.to_owned());
            }
        }
    }
    names
}

/// `text` with the five XML entities and numeric character references (`&#8217;`, `&#x2019;`) decoded in one pass; a
/// reference it cannot read stays as written.
fn decode_xml_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let decoded = rest.find(';').filter(|&end| end <= 10).and_then(|end| {
            let body = &rest[1..end];
            let c = match body {
                "amp" => Some('&'),
                "apos" => Some('\''),
                "quot" => Some('"'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                _ => body
                    .strip_prefix('#')
                    .and_then(|n| match n.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok(),
                        None => n.parse().ok(),
                    })
                    .and_then(char::from_u32),
            };
            c.map(|c| (c, end + 1))
        });
        match decoded {
            Some((c, len)) => {
                out.push(c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// How a name's match is bounded.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Word {
    /// Anywhere, inside words too.
    Any,
    /// Only where the characters on both sides are not letters or digits.
    Whole,
    /// Starting a word, and taking the letters and digits that follow it too (the rest of a longer name).
    Prefix,
}

/// The longest name a Windows `COMPUTERNAME` holds (the NetBIOS limit).
const NETBIOS_NAME_LEN: usize = 15;

/// Every place `needle` occurs in `text` as `(start, end)` byte offsets, overlapping occurrences included: ASCII needles
/// match case-insensitively, others exactly.
fn raw_matches(text: &str, needle: &str) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    if needle.is_empty() {
        return found;
    }
    let (haystack, needle) =
        if needle.is_ascii() { (text.to_ascii_lowercase(), needle.to_ascii_lowercase()) } else { (text.to_owned(), needle.to_owned()) };
    let mut from = 0;
    while let Some(found_at) = haystack[from..].find(needle.as_str()) {
        let start = from + found_at;
        // The next search starts one character on, so an occurrence overlapping this one is found too.
        from = start + haystack[start..].chars().next().map_or(1, char::len_utf8);
        found.push((start, start + needle.len()));
    }
    found
}
