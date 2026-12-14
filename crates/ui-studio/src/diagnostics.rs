//! The diagnostics report (#114): one plain-text block a tester attaches to an issue.
//!
//! The same text comes from the "Copy diagnostics" buttons (Audio Devices, Callback Telemetry) and
//! from `transit --report`. [`Report::render`] is a pure formatter over [`Report`]; [`Machine::probe`]
//! gathers the facts about this computer (OS, CPU, audio stack versions) and [`tail_log`] reads the
//! end of the log. Nothing here opens an audio stream: devices are only listed.
//!
//! Privacy: no session content is read. [`Redaction`] replaces the home folder with `~` and the
//! user name with `<user>` everywhere in the finished text, the log lines and the log folder path
//! included.

use std::path::{Path, PathBuf};
use transit_playback::devices::{AsioDescription, AudioConfig, AudioSystem};
use transit_playback::telemetry::CallbackTelemetry;

/// How many log lines the report ends with.
pub const LOG_LINES: usize = 200;
/// The log file's name (the app's `logging::LOG_FILE`).
pub const LOG_FILE: &str = "transit.log";
/// The most of the log file's end that is read (a runaway log stays cheap).
const LOG_TAIL_BYTES: u64 = 512 * 1024;
/// A helper program (`pipewire --version`, ...) that has not answered by then is reported as such.
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// Facts about this computer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Machine {
    pub os: String,
    pub kernel: String,
    pub cpu: String,
    pub cores: usize,
    /// `name: value` lines about the audio stack of this OS.
    pub stack: Vec<(String, String)>,
}

impl Machine {
    /// Reads the OS, CPU and audio stack by asking the system (files and short-lived helper
    /// programs, each with a timeout). Never opens an audio device.
    pub fn probe() -> Machine {
        let cores = std::thread::available_parallelism().map_or(0, usize::from);
        #[allow(unused_mut)]
        let mut m = Machine { cores, ..Machine::default() };
        #[cfg(target_os = "linux")]
        {
            m.os = linux_os_name();
            m.kernel = read_trim("/proc/sys/kernel/osrelease");
            m.cpu = linux_cpu();
            m.stack = linux_stack();
        }
        #[cfg(target_os = "windows")]
        {
            m.os = run("cmd", &["/C", "ver"]).unwrap_or_else(|e| format!("Windows ({e})"));
            m.kernel = std::env::var("OS").unwrap_or_default();
            m.cpu = std::env::var("PROCESSOR_IDENTIFIER").unwrap_or_default();
            m.stack = vec![
                ("WASAPI".into(), "Windows Audio Session API (always present)".into()),
                ("ASIO".into(), "installed drivers are listed under Audio devices".into()),
            ];
        }
        #[cfg(target_os = "macos")]
        {
            m.os = run("sw_vers", &["-productVersion"]).map_or_else(|e| format!("macOS ({e})"), |v| format!("macOS {v}"));
            m.kernel = run("uname", &["-r"]).unwrap_or_default();
            m.cpu = run("sysctl", &["-n", "machdep.cpu.brand_string"]).unwrap_or_default();
            m.stack = vec![("CoreAudio".into(), "system audio (always present)".into())];
        }
        if m.os.is_empty() {
            m.os = std::env::consts::OS.into();
        }
        m
    }
}

#[cfg(target_os = "linux")]
fn read_trim(path: &str) -> String {
    std::fs::read_to_string(path).map(|s| s.trim().to_owned()).unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn linux_os_name() -> String {
    let release = read_trim("/etc/os-release");
    release.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")).map_or_else(|| "Linux".into(), |v| v.trim_matches('"').to_owned())
}

#[cfg(target_os = "linux")]
fn linux_cpu() -> String {
    let info = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    info.lines()
        .find(|l| l.starts_with("model name") || l.starts_with("Model") || l.starts_with("Hardware"))
        .and_then(|l| l.split_once(':'))
        .map(|(_, v)| v.trim().to_owned())
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn linux_stack() -> Vec<(String, String)> {
    let first = |text: String| text.lines().next().unwrap_or_default().to_owned();
    let show = |r: Result<String, String>| r.map_or_else(|e| format!("not available ({e})"), first);
    let mut stack = vec![("pipewire".into(), show(run("pipewire", &["--version"])))];
    // The server's quantum and rate: the lines of `pw-cli info 0` that decide the buffer.
    let pw_info = match run("pw-cli", &["info", "0"]) {
        Ok(text) => {
            let keep: Vec<&str> = text.lines().map(str::trim).filter(|l| l.contains("clock.") || l.contains("quantum")).collect();
            if keep.is_empty() { "no quantum or rate lines".into() } else { keep.join("; ") }
        }
        Err(e) => format!("not available ({e})"),
    };
    stack.push(("pw-cli info 0".into(), pw_info));
    stack.push(("jackd".into(), show(run("jackd", &["--version"]))));
    let alsa = read_trim("/proc/asound/version");
    stack.push(("ALSA".into(), if alsa.is_empty() { "no /proc/asound/version".into() } else { first(alsa) }));
    let cards: Vec<String> = read_trim("/proc/asound/cards").lines().filter(|l| l.contains(']')).map(|l| l.trim().to_owned()).collect();
    stack.push(("ALSA cards".into(), if cards.is_empty() { "none".into() } else { cards.join("; ") }));
    stack
}

/// Runs a helper program and returns its trimmed standard output, or why it gave none. A program
/// that has not finished within [`PROBE_TIMEOUT`] is abandoned (its thread ends with it).
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let (program, args): (String, Vec<String>) = (program.into(), args.iter().map(|a| (*a).into()).collect());
    std::thread::Builder::new()
        .name("transit-diagnostics-probe".into())
        .spawn(move || {
            let mut command = std::process::Command::new(&program);
            command.args(&args).stdin(std::process::Stdio::null());
            // No console window flashes for the helper (Windows).
            #[cfg(windows)]
            std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // CREATE_NO_WINDOW
            let out = command.output().map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { "not installed".to_owned() } else { e.to_string() });
            let _ = tx.send(out);
        })
        .map_err(|e| e.to_string())?;
    match rx.recv_timeout(PROBE_TIMEOUT) {
        Ok(Ok(out)) if out.status.success() => Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned()),
        Ok(Ok(out)) => Err(format!("exit {}", out.status.code().map_or("signal".into(), |c| c.to_string()))),
        Ok(Err(e)) => Err(e),
        Err(_) => Err("no answer in time".into()),
    }
}

/// The audio systems this build can list without opening a stream: `devices::audio_systems()`
/// (native WASAPI on Windows, else cpal's; native JACK; the native ASIO driver names, none probed).
pub fn machine_systems() -> Vec<AudioSystem> {
    transit_playback::devices::audio_systems()
}

/// The end of the log: at most `lines` lines of the file, oldest first. A missing file is an empty
/// list.
pub fn tail_log(path: &Path, lines: usize) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else { return Vec::new() };
    let len = file.metadata().map_or(0, |m| m.len());
    let start = len.saturating_sub(LOG_TAIL_BYTES);
    let mut bytes = Vec::new();
    if file.seek(SeekFrom::Start(start)).is_err() || file.read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut all: Vec<&str> = text.lines().collect();
    if start > 0 && !all.is_empty() {
        all.remove(0); // a cut-off first line
    }
    all[all.len().saturating_sub(lines)..].iter().map(|l| (*l).to_owned()).collect()
}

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
        let names: Vec<String> = host.into_iter().chain(macos_computer_names()).collect();
        Redaction::from_names(var(&["USERPROFILE", "HOME"]), var(&["USERNAME", "USER", "LOGNAME"]), names)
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
        Redaction { home, user, host, aliases: names.collect(), owners }
    }

    /// `text` with the home folder (either slash direction) replaced by `~` and the user name by
    /// `<user>`, case-insensitively. A user name shorter than three characters is left alone: it
    /// would damage ordinary words.
    pub fn apply(&self, text: &str) -> String {
        let mut out = text.to_owned();
        if let Some(home) = self.home.as_deref().map(|h| h.trim_end_matches(['/', '\\'])).filter(|h| h.len() >= 2) {
            out = replace_ci(&out, home, "~", Word::Any);
            out = replace_ci(&out, &home.replace('\\', "/"), "~", Word::Any);
            out = replace_ci(&out, &home.replace('/', "\\"), "~", Word::Any);
        }
        // The computer's names come first, whole words only, so "mac" does not rewrite "Macro Oscillator". They go before
        // the user and owner names: an owner's name sits inside a computer name ("Alice's Batcave"), and replacing it first
        // would leave the rest of the computer's name in the file.
        for host in self.host.iter().chain(&self.aliases).map(|h| h.trim()).filter(|h| h.len() >= 3) {
            // Windows keeps only the first 15 characters of a longer name (the NetBIOS name): the rest of the full name,
            // which a port can carry, goes with it.
            let rule = if host.chars().count() == NETBIOS_NAME_LEN { Word::Prefix } else { Word::Whole };
            out = replace_ci(&out, host, "<computer>", rule);
        }
        // A user name (and an owner's name read from a computer name, and the profile folder's name, which differs from
        // the sign-in name on a renamed or Microsoft account) matches anywhere in a word: missing an identity is worse
        // than damaging a gear name ("art" inside "Arturia" is the price). It also catches a person's name left inside a
        // computer name the whole-word rule skipped. The longest goes first, so "alicesm" is not cut to "<user>sm" by
        // "alice".
        let folder = self.home.as_deref().and_then(|h| h.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next());
        let mut users: Vec<&str> =
            self.user.iter().chain(&self.owners).map(String::as_str).chain(folder).map(str::trim).filter(|u| u.len() >= 3).collect();
        users.sort_by_key(|u| std::cmp::Reverse(u.len()));
        for user in users {
            out = replace_ci(&out, user, "<user>", Word::Any);
        }
        out
    }
}

impl Redaction {
    /// The header's "Hidden names" line: the kinds of names this redaction hides, never the names.
    pub fn hidden_names_line(&self) -> String {
        let set = |v: &Option<String>| v.as_deref().is_some_and(|v| !v.trim().is_empty());
        let mut kinds: Vec<&str> = Vec::new();
        if set(&self.user) {
            kinds.push("user name");
        }
        if set(&self.home) {
            kinds.push("home folder");
        }
        if set(&self.host) {
            kinds.push("computer name");
        }
        if !self.owners.is_empty() {
            kinds.push("owner's name");
        }
        let kinds = if kinds.is_empty() { "none".to_owned() } else { kinds.join(", ") };
        let missing =
            if set(&self.host) { "" } else { " The computer's name was not found: look through the port names for it before you share this log." };
        format!("Hidden names: {kinds}.{missing}")
    }
}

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

/// How `replace_ci` bounds a match.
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

/// ASCII case-insensitive replace of every `needle` (exact for a non-ASCII needle), bounded as `word` says.
fn replace_ci(text: &str, needle: &str, with: &str, word: Word) -> String {
    if needle.is_empty() {
        return text.to_owned();
    }
    let (haystack, needle) =
        if needle.is_ascii() { (text.to_ascii_lowercase(), needle.to_ascii_lowercase()) } else { (text.to_owned(), needle.to_owned()) };
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (i, _) in haystack.match_indices(needle.as_str()) {
        if i < at {
            continue;
        }
        let mut end = i + needle.len();
        let letter = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        if word != Word::Any && letter(text[..i].chars().next_back()) {
            continue;
        }
        match word {
            Word::Whole if letter(text[end..].chars().next()) => continue,
            Word::Prefix => end += text[end..].chars().take_while(|c| c.is_alphanumeric()).map(char::len_utf8).sum::<usize>(),
            _ => {}
        }
        out.push_str(&text[at..i]);
        out.push_str(with);
        at = end;
    }
    out.push_str(&text[at..]);
    out
}

/// A MIDI port in the report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MidiPort {
    /// The name the MIDI menus show.
    pub name: String,
    pub input: bool,
    /// Open now (`None`: not known, `transit --report` opens none).
    pub open: Option<bool>,
}

/// The MIDI side of the report (#127).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Midi {
    /// The ports present, inputs first.
    pub ports: Vec<MidiPort>,
    /// Why the ports are not listed or not complete (MIDI not running, a listing error).
    pub note: Option<String>,
    /// MIDI Learn mappings stored in the session (`None`: no session, `transit --report`).
    pub session_mappings: Option<usize>,
    /// MIDI Learn mappings in this machine's controller profile.
    pub profile_mappings: usize,
    /// Of both, the mappings in force (a session mapping overrides the profile's for one control;
    /// `None` where not resolved).
    pub in_force: Option<usize>,
    /// The port and channel (1 to 16; `None` for a system message) of the last input message heard
    /// (the header LED's: on a routed port, or on any open port while the MIDI Monitor is on; Clock
    /// and Active Sensing excluded); `Some(None)`: nothing heard yet; `None`: not tracked
    /// (`transit --report`).
    pub last_heard: Option<Option<(String, Option<u8>)>>,
}

impl Midi {
    /// The MIDI section's lines.
    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.ports.is_empty() {
            out.push("No MIDI ports listed.".into());
        }
        for p in &self.ports {
            let open = match p.open {
                Some(true) => " \u{b7} open",
                Some(false) => " \u{b7} not open",
                None => "",
            };
            out.push(format!("{}: {}{open}", if p.input { "Input" } else { "Output" }, p.name));
        }
        if let Some(note) = &self.note {
            out.push(format!("Note: {note}"));
        }
        let session = self.session_mappings.map_or("no session".to_owned(), |n| format!("{n} session"));
        let in_force = self.in_force.map_or(String::new(), |n| format!(" ({n} in force)"));
        out.push(format!("MIDI Learn mappings: {session}, {} controller profile{in_force}", self.profile_mappings));
        match &self.last_heard {
            Some(Some((port, Some(channel)))) => out.push(format!("Last heard: {port}, channel {channel}")),
            Some(Some((port, None))) => out.push(format!("Last heard: {port}, a system message")),
            Some(None) => out.push("Last heard: nothing yet (it counts routed ports, and every open port while the MIDI Monitor is on)".into()),
            None => {}
        }
        out
    }
}

/// The channel (1 to 16) of a channel message's status byte, `None` for a system message.
pub fn midi_channel(status: u8) -> Option<u8> {
    (0x80..0xF0).contains(&status).then_some((status & 0x0F) + 1)
}

/// An ASIO device's line when its listing has no channels for it
/// ([`transit_playback::devices::asio_description`]); `None` for one that was probed with
/// channels (it prints like any device). `open` is the ASIO driver this process runs, if any.
fn asio_state(description: AsioDescription, open: Option<&str>, input: bool) -> Option<String> {
    match description {
        AsioDescription::Probed => None,
        AsioDescription::NoChannels => Some(format!("0 ch (the driver has no {})", if input { "inputs" } else { "outputs" })),
        AsioDescription::ProbeFailed => Some("probe failed (see the note below)".into()),
        AsioDescription::NotProbed => Some(match open {
            Some(driver) => format!("not probed (ASIO drivers are probed one at a time; the open driver is {driver})"),
            None => "not probed".into(),
        }),
    }
}

/// Everything the report prints.
#[derive(Debug, Clone, Default)]
pub struct Report {
    /// When the report was made, seconds since the Unix epoch (printed as UTC).
    pub generated: u64,
    pub version: String,
    /// `<short sha> <date>`, or empty when the build has none.
    pub build: String,
    pub machine: Machine,
    pub systems: Vec<AudioSystem>,
    /// Why no audio system is listed, when that is not a failure (a run with audio off).
    pub devices_note: Option<String>,
    pub settings: AudioConfig,
    /// The lines the Audio Devices window shows for what is open (output, input, backend, reopen,
    /// and the requested-versus-running note).
    pub opened: Vec<String>,
    /// "Preview playing: ..." (#211): the browser preview plays outside the plan; `None` in
    /// `transit --report`, which runs no preview.
    pub preview: Option<String>,
    /// Counters of the running output, or `None` when no stream is open.
    pub telemetry: Option<CallbackTelemetry>,
    pub path_latency: Option<String>,
    pub midi: Midi,
    /// The ASIO driver this process runs (the native backend's), for the not-probed lines.
    pub open_asio_driver: Option<String>,
    /// The session's strips by track index, for naming the strip of the longest callback (#162).
    pub strips: Vec<crate::telemetry::StripName>,
    /// The plug-in host's lines (issue #205): a call a host thread is stuck in, naming the
    /// plug-in; empty while every host thread responds.
    pub plugin_host: Vec<String>,
    /// How many times request servicing or an editor idle waited for a host call into plug-in
    /// code to return (issue #205, `transit_dsp::host_call::deferred`).
    pub deferred_services: u64,
    /// Note events dropped by a full note view since transit started, summed over the tracks
    /// (#246, `transit_mix::note_view_dropped_total`).
    /// `None` in report mode, where no engine runs.
    pub note_view_dropped: Option<u64>,
    /// Recorded takes the session could not place (#192): the file and what it holds.
    pub unplaced_takes: Vec<String>,
    /// The render measurement's table, rows and acceptance lines (#174); empty without a run.
    pub render_measurement: Vec<String>,
    pub log_dir: Option<PathBuf>,
    pub log_lines: Vec<String>,
    /// The last status-bar message and when it appeared (seconds since the Unix epoch), kept
    /// after the status bar has aged it out (#203).
    pub last_status: Option<(u64, String)>,
}

fn or_unknown(s: &str) -> &str {
    if s.is_empty() { "unknown" } else { s }
}

impl Report {
    /// The plain text, redacted with `redaction`.
    pub fn render(&self, redaction: &Redaction) -> String {
        self.render_on(redaction, self.backend_is_wasapi(cfg!(windows)))
    }

    /// Whether the backend in use is WASAPI: only on Windows, and not when the selected audio
    /// system is another one (ASIO, say). The untouched default system on Windows is WASAPI (#163).
    fn backend_is_wasapi(&self, windows: bool) -> bool {
        // The audio system decides, not the saved backend: a native ASIO backend saved with the
        // WASAPI system opens native WASAPI (the crossed configuration, ADR 0046).
        windows && self.settings.system.as_deref().is_none_or(|s| transit_playback::devices::is_wasapi_system(Some(s)))
    }

    /// [`Self::render`] with `wasapi` saying the backend is WASAPI: the Settings section prints
    /// the shared-device setting only where it means something (#146, #163).
    fn render_on(&self, redaction: &Redaction, wasapi: bool) -> String {
        let mut o = String::new();
        let section = |o: &mut String, name: &str| {
            o.push_str("\n== ");
            o.push_str(name);
            o.push_str(" ==\n");
        };
        o.push_str("transit diagnostics report\n");
        o.push_str(&format!("Generated: {}\n", generated_text(self.generated)));
        section(&mut o, "transit");
        o.push_str(&format!("Version: {}\n", self.version));
        o.push_str(&format!("Build: {}\n", or_unknown(&self.build)));
        section(&mut o, "System");
        o.push_str(&format!("OS: {}\n", self.machine.os));
        o.push_str(&format!("Kernel: {}\n", or_unknown(&self.machine.kernel)));
        o.push_str(&format!("Architecture: {}\n", std::env::consts::ARCH));
        o.push_str(&format!("CPU: {}\n", or_unknown(&self.machine.cpu)));
        o.push_str(&format!("Cores: {}\n", self.machine.cores));
        section(&mut o, "Audio stack");
        for (name, value) in &self.machine.stack {
            o.push_str(&format!("{name}: {value}\n"));
        }
        section(&mut o, "Audio devices");
        if self.systems.is_empty() {
            o.push_str(&format!("{}\n", self.devices_note.as_deref().unwrap_or("No audio systems listed.")));
        }
        for s in &self.systems {
            o.push_str(&format!("{}{}\n", s.name, if s.is_default { " (default system)" } else { "" }));
            o.push_str(&format!("  Listed by: {}\n", transit_playback::devices::enumerator_of(&s.name)));
            // An ASIO driver without channels in a direction says why (the Audio Devices window
            // marks the same ones): its rate list is the standard choices, not what it offers.
            for (label, devices) in [("Output", &s.outputs), ("Input", &s.inputs)] {
                if devices.is_empty() {
                    o.push_str(&format!("  {label}: none\n"));
                }
                for d in devices {
                    let described = transit_playback::devices::asio_description(s, d);
                    if let Some(state) = described.and_then(|a| asio_state(a, self.open_asio_driver.as_deref(), label == "Input")) {
                        let default = if d.is_default { " (default)" } else { "" };
                        o.push_str(&format!("  {label}: {}{default} \u{b7} {state}\n", d.name));
                        continue;
                    }
                    let rates: Vec<String> = d.sample_rates.iter().map(u32::to_string).collect();
                    let buffer = match (d.buffer_min, d.buffer_max) {
                        (Some(a), Some(b)) if b != u32::MAX => format!("{a}-{b}"),
                        _ => "not reported".into(),
                    };
                    o.push_str(&format!(
                        "  {label}: {}{} \u{b7} {} ch \u{b7} rates {} \u{b7} buffer {buffer}\n",
                        d.name,
                        if d.is_default { " (default)" } else { "" },
                        d.max_channels,
                        if rates.is_empty() { "none".into() } else { rates.join(" ") },
                    ));
                }
            }
            for d in &s.diagnostics {
                o.push_str(&format!("  Note: {d}\n"));
            }
        }
        section(&mut o, "Settings");
        let c = &self.settings;
        let some = |v: &Option<String>| v.clone().unwrap_or_else(|| "default".into());
        o.push_str(&format!("Audio system: {}\n", some(&c.system)));
        o.push_str(&format!("Backend: {:?}\n", c.backend));
        o.push_str(&format!("Output device: {}\n", some(&c.output)));
        o.push_str(&format!("Input device: {}\n", some(&c.input)));
        o.push_str(&format!("Sample rate: {}\n", c.sample_rate.map_or("default".into(), |r| format!("{r} Hz"))));
        o.push_str(&format!("Buffer size: {}\n", c.buffer_size.map_or("default".into(), |b| format!("{b} samples"))));
        if wasapi {
            o.push_str(&format!("Shared device (WASAPI): {}\n", c.share_device));
        }
        section(&mut o, "Open devices");
        if self.opened.is_empty() {
            o.push_str("No stream is open (report mode opens none).\n");
        }
        for line in &self.opened {
            o.push_str(line);
            o.push('\n');
        }
        if let Some(line) = &self.path_latency {
            o.push_str(line);
            o.push('\n');
        }
        if let Some(line) = &self.preview {
            o.push_str(line);
            o.push('\n');
        }
        section(&mut o, "Callback telemetry");
        match &self.telemetry {
            Some(t) => {
                for row in
                    crate::telemetry::detail_rows_named(t, &self.strips).into_iter().chain(crate::telemetry::longest_callback_lines(t, &self.strips))
                {
                    o.push_str(&row);
                    o.push('\n');
                }
            }
            None => o.push_str("No output stream, so no counters.\n"),
        }
        match self.note_view_dropped {
            Some(n) => o.push_str(&format!("Note view events dropped (inserts that read notes): {n}\n")),
            None => o.push_str("Note view events dropped (inserts that read notes): not measured in report mode\n"),
        }
        section(&mut o, "MIDI");
        for line in self.midi.lines() {
            o.push_str(&line);
            o.push('\n');
        }
        section(&mut o, "Plug-in host");
        if self.plugin_host.is_empty() {
            o.push_str("Every plug-in host thread is responding.\n");
        }
        for line in &self.plugin_host {
            o.push_str(line);
            o.push('\n');
        }
        o.push_str(&format!("Request servicing deferred until a plug-in call returned: {}\n", self.deferred_services));
        if !self.unplaced_takes.is_empty() {
            section(&mut o, "Unplaced takes");
            o.push_str("Recorded takes that were never placed in this session (the files are kept):\n");
            for take in &self.unplaced_takes {
                o.push_str(take);
                o.push('\n');
            }
        }
        if !self.render_measurement.is_empty() {
            section(&mut o, "Render measurement");
            for line in &self.render_measurement {
                o.push_str(line);
                o.push('\n');
            }
        }
        section(&mut o, "Log");
        match &self.log_dir {
            Some(dir) => o.push_str(&format!("Log folder: {}\n", dir.display())),
            None => o.push_str("Log folder: none (preferences are off in this run)\n"),
        }
        match &self.last_status {
            Some((at, text)) => o.push_str(&format!("Last status message ({}): {text}\n", generated_text(*at))),
            None => o.push_str("Last status message: none\n"),
        }
        o.push_str(&format!("Last {LOG_LINES} lines of {LOG_FILE}:\n"));
        if self.log_lines.is_empty() {
            o.push_str("(no log lines)\n");
        }
        for line in &self.log_lines {
            o.push_str(line);
            o.push('\n');
        }
        redaction.apply(&o)
    }
}

/// Seconds since the Unix epoch, now.
pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// `YYYY-MM-DD HH:MM UTC`.
pub fn generated_text(epoch_secs: u64) -> String {
    let (y, mo, d, h, mi) = civil(epoch_secs);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02} UTC")
}

/// `transit-report-<YYYYMMDD-HHMM>.txt` for the given seconds since the Unix epoch (UTC).
pub fn report_file_name(epoch_secs: u64) -> String {
    let (y, mo, d, h, mi) = civil(epoch_secs);
    format!("transit-report-{y:04}{mo:02}{d:02}-{h:02}{mi:02}.txt")
}

/// Year, month, day, hour, minute (UTC) of a Unix time.
fn civil(epoch_secs: u64) -> (i64, i64, i64, u64, u64) {
    let days = (epoch_secs / 86_400) as i64;
    let rem = epoch_secs % 86_400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day, rem / 3600, rem % 3600 / 60)
}

impl crate::StudioApp {
    /// The MIDI section from the running app: the Player's ports, which are open (inputs the
    /// Player has open, outputs a track's destination has connected), the mapping counts and the
    /// header LED's last message. Without a Player, MIDI is not running: the worker lists the ports
    /// ([`Self::request_diagnostics`]).
    pub(crate) fn diagnostics_midi(&self) -> Midi {
        let (session, profile, in_force) = crate::midi_learn::mapping_counts(self);
        #[allow(unused_mut)]
        let mut midi = Midi { session_mappings: Some(session), profile_mappings: profile, in_force: Some(in_force), ..Midi::default() };
        match &self.player {
            Some(player) => match player.midi_status() {
                Ok(status) => {
                    for p in &status.inputs {
                        midi.ports.push(MidiPort { name: p.display_name.clone(), input: true, open: Some(status.open_input_ports.contains(&p.key)) });
                    }
                    let connected = crate::debug_log::connected_ports(&status.output.tracks);
                    for p in &status.output.ports {
                        midi.ports.push(MidiPort { name: p.display_name.clone(), input: false, open: Some(connected.contains(&p.key.to_string())) });
                    }
                    midi.note = status.error.clone().or_else(|| status.output.error.clone()).map(|e| format!("last MIDI error: {e}"));
                    let (activity, port) = player.midi_activity();
                    let port = if port.is_empty() { "an input that is closed now".to_owned() } else { port };
                    midi.last_heard = Some((activity.count > 0).then(|| (port, midi_channel(activity.bytes[0]))));
                }
                Err(e) => midi.note = Some(format!("MIDI status unavailable: {e}")),
            },
            None => midi.note = Some(NO_PLAYER_MIDI.into()),
        }
        midi
    }
}

/// The report's device list in a run with audio off (#363).
pub const NO_AUDIO_DEVICES: &str = "Audio is off in this run (--no-audio): the audio devices were not listed, and no driver was loaded.";
/// The same for a `--null-audio` run: the silent device plays, nothing else is listed or loaded.
pub const NULL_AUDIO_DEVICES: &str =
    "The silent device runs in this run (--null-audio): the audio devices were not listed, and no driver was loaded.";

/// The MIDI note of a report made without a Player (no audio device): MIDI runs with the audio.
pub const NO_PLAYER_MIDI: &str = "MIDI is not running (no audio device is open): the ports are listed, none is open";

/// The ports present as the report lists them, from [`transit_playback::devices::midi_ports`]
/// (enumeration only); `open` is what the caller knows of them. An error is the note.
pub fn list_midi_ports(open: Option<bool>) -> Result<Vec<MidiPort>, String> {
    transit_playback::devices::midi_ports().map(|ports| ports.into_iter().map(|(name, input)| MidiPort { name, input, open }).collect())
}

/// The Copy diagnostics button's state: the collection in flight, and when "Copied" stops showing.
#[derive(Default)]
pub struct DiagState {
    pending: Option<std::sync::mpsc::Receiver<String>>,
    /// egui time until which the buttons say "Copied".
    copied_until: f64,
    /// The text last put on the clipboard (tests read it).
    pub copied: String,
    /// Stands in for [`Machine::probe`] so a test never runs helper programs.
    #[cfg(test)]
    pub machine: Option<Machine>,
}

/// How long "Copied" shows.
pub const COPIED_SECS: f64 = 2.0;

impl crate::StudioApp {
    /// The plug-in host section (issue #205): each call a host thread is stuck in, naming the
    /// plug-in and the call.
    pub(crate) fn plugin_host_lines(&self) -> Vec<String> {
        let Some(p) = &self.player else { return Vec::new() };
        p.plugin_host_stuck().into_iter().map(|s| s.line()).collect()
    }

    /// Starts collecting the report for the clipboard. The helper programs run on a worker thread;
    /// [`Self::poll_diagnostics`] copies the text when it is ready. One collection at a time.
    pub(crate) fn request_diagnostics(&mut self, now: f64) {
        if self.diag.pending.is_some() {
            return;
        }
        let mut report = self.diagnostics_report(now);
        report.generated = now_secs();
        // Not listed yet (the Audio Devices window never opened): the worker lists, so the UI
        // thread does not wait on the drivers. Nothing is opened either way.
        // Never without a player (`--no-audio`, #363): the report says the devices were not listed.
        let unlisted = report.systems.is_empty() && self.audio_devices.systems.is_none() && self.audio_devices.fake.is_none();
        let list_here = unlisted && self.may_list_machine();
        if report.systems.is_empty() && self.player.is_none() && self.audio_devices.fake.is_none() {
            report.devices_note = Some(NO_AUDIO_DEVICES.into());
        }
        if report.systems.is_empty() && self.null_audio {
            report.devices_note = Some(NULL_AUDIO_DEVICES.into());
        }
        // No Player, no MIDI side to ask: the worker lists the ports (enumeration, nothing opened).
        let list_midi = self.player.is_none() && self.audio_devices.fake.is_none();
        let redaction = Redaction::from_env();
        let log_file = report.log_dir.as_ref().map(|d| d.join(LOG_FILE));
        #[cfg(test)]
        if let Some(machine) = self.diag.machine.clone() {
            report.machine = machine;
            let (tx, rx) = std::sync::mpsc::channel();
            let _ = tx.send(report.render(&redaction));
            self.diag.pending = Some(rx);
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new().name("transit-diagnostics".into()).spawn(move || {
            report.machine = Machine::probe();
            if list_here {
                report.systems = machine_systems();
            }
            if list_midi {
                match list_midi_ports(Some(false)) {
                    Ok(ports) => report.midi.ports = ports,
                    Err(e) => report.midi.note = Some(format!("{NO_PLAYER_MIDI}; the ports could not be listed: {e}")),
                }
            }
            report.log_lines = log_file.map(|f| tail_log(&f, LOG_LINES)).unwrap_or_default();
            let _ = tx.send(report.render(&redaction));
        });
        match spawned {
            Ok(_) => self.diag.pending = Some(rx),
            Err(e) => self.status.set(format!("Diagnostics could not be collected: {e}")),
        }
    }

    /// Puts a finished report on the clipboard. Called every frame by both windows.
    pub(crate) fn poll_diagnostics(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.diag.pending else { return };
        match rx.try_recv() {
            Ok(text) => {
                ctx.copy_text(text.clone());
                self.diag.copied = text;
                self.diag.copied_until = ctx.input(|i| i.time) + COPIED_SECS;
                self.diag.pending = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(50)),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.diag.pending = None;
                self.status.set("Diagnostics could not be collected.");
            }
        }
    }

    /// Draws the "Copy diagnostics" button and, for two seconds after a copy, "Copied". Returns the
    /// button's rect (for the layout) and whether it was clicked.
    pub(crate) fn diagnostics_button(&self, ui: &mut egui::Ui, help: crate::help::Id) -> (egui::Rect, bool) {
        ui.horizontal(|ui| self.diagnostics_widgets(ui, help)).inner
    }

    /// [`Self::diagnostics_button`] for a panel's top-right corner: the button sits on the right edge
    /// of `ui` and "Copied" shows to its left. Lay it out in a right-to-left ui.
    pub(crate) fn diagnostics_button_right(&self, ui: &mut egui::Ui, help: crate::help::Id) -> (egui::Rect, bool) {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| self.diagnostics_widgets(ui, help)).inner
    }

    fn diagnostics_widgets(&self, ui: &mut egui::Ui, help: crate::help::Id) -> (egui::Rect, bool) {
        let now = ui.input(|i| i.time);
        let b = ui
            .add_enabled(self.diag.pending.is_none(), egui::Button::new("Copy diagnostics"))
            .on_hover_text("Copy a report of this computer's audio setup, the device list and the log's last lines.");
        crate::help::hover(ui, &b, help);
        if now < self.diag.copied_until {
            ui.label(egui::RichText::new("Copied").color(crate::theme::TOKENS.text_dim).size(11.5));
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(self.diag.copied_until - now));
        }
        (b.rect, b.clicked())
    }

    /// Whether the buttons are saying "Copied" at `now`.
    pub fn diagnostics_copied(&self, now: f64) -> bool {
        now < self.diag.copied_until
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use transit_playback::devices::DeviceInfo;

    fn fake() -> Report {
        let dev = |name: &str| DeviceInfo {
            name: name.into(),
            is_default: true,
            max_channels: 2,
            sample_rates: vec![44100, 48000],
            buffer_min: Some(32),
            buffer_max: Some(4096),
            channel_names: Vec::new(),
        };
        Report {
            generated: 1_700_000_000,
            version: "9.9.9".into(),
            build: "abc1234 2026-10-25".into(),
            machine: Machine {
                os: "Test OS 1".into(),
                kernel: "6.1.0".into(),
                cpu: "Fake CPU".into(),
                cores: 8,
                stack: vec![("pipewire".into(), "pipewire 1.0.0".into()), ("ALSA".into(), "Kernel 6.1".into())],
            },
            systems: vec![AudioSystem {
                name: "ALSA".into(),
                is_default: true,
                outputs: vec![dev("Speakers")],
                inputs: Vec::new(),
                diagnostics: vec!["driver X: busy".into()],
                virtual_inputs: Vec::new(),
            }],
            devices_note: None,
            settings: AudioConfig {
                system: Some("ALSA".into()),
                output: Some("Speakers".into()),
                sample_rate: Some(48000),
                buffer_size: Some(128),
                ..Default::default()
            },
            path_latency: None,
            opened: vec![
                "Output open: Speakers \u{b7} 48000 Hz \u{b7} 2 ch \u{b7} 256-sample buffer".into(),
                "Requested 128 \u{b7} running at 256".into(),
            ],
            preview: Some("Preview playing: Kick 01.wav (playing)".into()),
            telemetry: Some(CallbackTelemetry { callbacks: 42, ..Default::default() }),
            midi: Midi {
                ports: vec![
                    MidiPort { name: "Keystation 49".into(), input: true, open: Some(true) },
                    MidiPort { name: "loopMIDI Port".into(), input: true, open: Some(false) },
                    MidiPort { name: "Model 12".into(), input: false, open: Some(true) },
                ],
                note: None,
                session_mappings: Some(2),
                profile_mappings: 5,
                in_force: Some(6),
                last_heard: Some(Some(("Keystation 49".into(), Some(10)))),
            },
            open_asio_driver: None,
            strips: Vec::new(),
            plugin_host: vec!["Plug-in host: Tape Hiss Pro stuck in a window message (its editor or a dialog it opened) for 240 s".into()],
            deferred_services: 3,
            note_view_dropped: Some(7),
            unplaced_takes: Vec::new(),
            render_measurement: Vec::new(),
            log_dir: Some(PathBuf::from("/home/alice/.config/transit/logs")),
            last_status: None,
            log_lines: vec!["INFO opened /home/alice/Music/song.transit".into(), "WARN something".into()],
        }
    }

    #[test]
    fn the_render_measurement_has_a_section_only_with_lines() {
        let without = fake().render(&Redaction::default());
        assert!(!without.contains("== Render measurement =="));
        let lines = vec!["| run | tail |".to_owned(), "Verdict: no pair measured yet".to_owned()];
        let text = Report { render_measurement: lines, ..fake() }.render(&Redaction::default());
        let at = text.find("== Render measurement ==").expect("the section");
        assert!(text[at..].starts_with("== Render measurement ==\n| run | tail |\nVerdict: no pair measured yet\n"));
        assert!(at < text.find("== Log ==").expect("the log section"));
    }

    #[test]
    fn unplaced_takes_have_a_section_only_when_there_are_some_issue_192() {
        let none = fake().render(&Redaction::default());
        assert!(!none.contains("Unplaced takes"), "{none}");
        let report = Report { unplaced_takes: vec!["/rec/Loopback_01.wav (8.0 h of mono at 48 kHz)".into()], ..fake() };
        let text = report.render(&Redaction::default());
        assert!(text.contains("== Unplaced takes ==") && text.contains("/rec/Loopback_01.wav (8.0 h of mono at 48 kHz)"), "{text}");
        assert!(text.find("== Unplaced takes ==").unwrap() < text.find("== Log ==").unwrap());
    }

    #[test]
    fn a_linux_shaped_report_has_no_wasapi_setting_and_one_jack_note() {
        let dev = |name: &str| DeviceInfo {
            name: name.into(),
            is_default: false,
            max_channels: 2,
            sample_rates: vec![48000],
            buffer_min: Some(128),
            buffer_max: Some(128),
            channel_names: Vec::new(),
        };
        let note = transit_playback::backend::native::jack_note("PipeWire 1.0.7", 48_000, 128);
        let jack = AudioSystem {
            name: "JACK".into(),
            is_default: false,
            outputs: vec![dev("system"), dev("Scarlett"), dev("Monitor")],
            inputs: vec![dev("system"), dev("Scarlett"), dev("Monitor")],
            diagnostics: vec![note],
            virtual_inputs: Vec::new(),
        };
        let report = Report { systems: vec![jack], ..fake() };
        let text = report.render_on(&Redaction::default(), false);
        assert!(!text.contains("Shared device"), "{text}");
        assert!(report.render_on(&Redaction::default(), true).contains("Shared device (WASAPI): "));
        // The flag follows the backend, not the platform (#163).
        let on = |system: Option<&str>, backend| {
            let r = Report { settings: AudioConfig { system: system.map(Into::into), backend, ..Default::default() }, ..fake() };
            r.backend_is_wasapi(true)
        };
        use transit_playback::devices::Backend;
        assert!(on(None, Backend::NativeAsio) && on(Some("WASAPI"), Backend::NativeAsio));
        assert!(on(Some("WASAPI"), Backend::NativeWasapi) && on(None, Backend::Auto) && on(Some("WASAPI"), Backend::Cpal));
        assert!(!on(Some("ASIO"), Backend::NativeAsio) && !on(Some("ASIO"), Backend::Cpal));
        assert!(!fake().backend_is_wasapi(false));
        assert_eq!(text.matches("Native JACK (PipeWire 1.0.7) runs at 48000 Hz").count(), 1, "{text}");
        assert_eq!(text.matches("To pin one instead").count(), 1, "{text}");
        let heading = text.find("\nJACK\n").expect("the JACK heading");
        let note_at = text.find("  Note: Native JACK").expect("the note");
        assert!(note_at > text.rfind("  Output: Monitor").unwrap() && note_at > heading, "after the list: {text}");
    }

    #[test]
    fn report_has_every_section_and_the_window_lines() {
        let text = fake().render(&Redaction::default());
        for header in [
            "== transit ==",
            "== System ==",
            "== Audio stack ==",
            "== Audio devices ==",
            "== Settings ==",
            "== Open devices ==",
            "== Callback telemetry ==",
            "== MIDI ==",
            "== Plug-in host ==",
            "== Log ==",
        ] {
            assert!(text.contains(header), "missing {header}\n{text}");
        }
        let at = |h: &str| text.find(h).expect(h);
        assert!(at("== Callback telemetry ==") < at("== MIDI ==") && at("== MIDI ==") < at("== Log =="), "MIDI comes before the log");
        for want in [
            "Version: 9.9.9",
            "Build: abc1234 2026-10-25",
            "Kernel: 6.1.0",
            "CPU: Fake CPU",
            "Cores: 8",
            "pipewire: pipewire 1.0.0",
            "Output: Speakers (default) \u{b7} 2 ch \u{b7} rates 44100 48000 \u{b7} buffer 32-4096",
            "ALSA (default system)\n  Listed by: cpal\n",
            "Note: driver X: busy",
            "Audio system: ALSA",
            "Buffer size: 128 samples",
            "Output open: Speakers \u{b7} 48000 Hz \u{b7} 2 ch \u{b7} 256-sample buffer",
            "Requested 128 \u{b7} running at 256",
            "Preview playing: Kick 01.wav (playing)",
            "Callbacks: 42",
            "Log folder: /home/alice/.config/transit/logs",
            "WARN something",
            "Plug-in host: Tape Hiss Pro stuck in a window message (its editor or a dialog it opened) for 240 s",
            "Request servicing deferred until a plug-in call returned: 3",
            "Note view events dropped (inserts that read notes): 7",
        ] {
            assert!(text.contains(want), "missing {want:?}\n{text}");
        }
    }

    fn asio_device(name: &str, channels: u16) -> DeviceInfo {
        DeviceInfo {
            name: name.into(),
            is_default: false,
            max_channels: channels,
            sample_rates: if channels == 0 { transit_playback::devices::STANDARD_RATES.to_vec() } else { vec![48000] },
            buffer_min: (channels > 0).then_some(64),
            buffer_max: (channels > 0).then_some(1024),
            channel_names: Vec::new(),
        }
    }

    fn asio(devices: &[DeviceInfo]) -> AudioSystem {
        AudioSystem {
            name: transit_playback::devices::ASIO_SYSTEM.into(),
            is_default: false,
            outputs: devices.to_vec(),
            inputs: devices.to_vec(),
            diagnostics: Vec::new(),
            virtual_inputs: Vec::new(),
        }
    }

    #[test]
    fn unprobed_asio_drivers_say_so_instead_of_0_ch_and_the_standard_rates() {
        let open = asio(&[asio_device("Focusrite USB ASIO", 2), asio_device("Model Mixer ASIO Driver", 0)]);
        let report = Report { systems: vec![open], open_asio_driver: Some("Focusrite USB ASIO".into()), ..Default::default() };
        let text = report.render(&Redaction::default());
        assert!(text.contains("  Output: Focusrite USB ASIO \u{b7} 2 ch \u{b7} rates 48000 \u{b7} buffer 64-1024\n"), "{text}");
        let why = "not probed (ASIO drivers are probed one at a time; the open driver is Focusrite USB ASIO)";
        assert!(text.contains(&format!("  Output: Model Mixer ASIO Driver \u{b7} {why}\n")), "{text}");
        assert!(text.contains(&format!("  Input: Model Mixer ASIO Driver \u{b7} {why}\n")), "{text}");
        assert!(!text.contains("0 ch"), "{text}");
        assert!(!text.contains("176400"), "no unmeasured rate list: {text}");
        // Probed in report mode's listing but nothing runs in this process: no reason is made up.
        let text = Report { open_asio_driver: None, ..report }.render(&Redaction::default());
        assert!(text.contains("  Output: Model Mixer ASIO Driver \u{b7} not probed\n"), "{text}");
        // A probed output-only driver (its input re-added as unlisted) and a failed probe.
        let mut system = asio(&[asio_device("Out Only ASIO", 2), asio_device("Broken ASIO", 0)]);
        system.inputs = vec![asio_device("Out Only ASIO", 0), asio_device("Broken ASIO", 0)];
        system.diagnostics = vec!["Broken ASIO: ASIOInit failed".into()];
        let text = Report { systems: vec![system.clone()], open_asio_driver: Some("Out Only ASIO".into()), ..Default::default() }
            .render(&Redaction::default());
        assert!(text.contains("  Input: Out Only ASIO \u{b7} 0 ch (the driver has no inputs)\n"), "{text}");
        assert!(text.contains("  Output: Broken ASIO \u{b7} probe failed (see the note below)\n"), "{text}");
        assert!(text.contains("  Note: Broken ASIO: ASIOInit failed\n"), "{text}");
        // The window's "updates after Apply" and the report read the same rule.
        use transit_playback::devices::asio_description;
        let states: Vec<_> = system.inputs.iter().map(|d| asio_description(&system, d)).collect();
        assert_eq!(states, [Some(AsioDescription::NoChannels), Some(AsioDescription::ProbeFailed)]);
        // Another system's device without channels is printed as it is (not an ASIO probe).
        let mut other = asio(&[asio_device("Dummy", 0)]);
        other.name = "ALSA".into();
        let text = Report { systems: vec![other], ..Default::default() }.render(&Redaction::default());
        assert!(text.contains("  Output: Dummy \u{b7} 0 ch"), "{text}");
    }

    #[test]
    fn the_midi_section_lists_ports_open_state_mappings_and_the_last_source() {
        let text = fake().render(&Redaction::default());
        let midi = &text[text.find("== MIDI ==").expect("section")..text.find("== Plug-in host ==").expect("the next section")];
        assert_eq!(
            midi,
            "== MIDI ==\nInput: Keystation 49 \u{b7} open\nInput: loopMIDI Port \u{b7} not open\nOutput: Model 12 \u{b7} open\n\
             MIDI Learn mappings: 2 session, 5 controller profile (6 in force)\nLast heard: Keystation 49, channel 10\n\n"
        );
        let report_mode = Midi {
            ports: vec![MidiPort { name: "Keystation 49".into(), input: true, open: None }],
            note: Some("report mode opens no MIDI port, so none is shown open".into()),
            profile_mappings: 3,
            ..Midi::default()
        };
        assert_eq!(
            report_mode.lines(),
            [
                "Input: Keystation 49",
                "Note: report mode opens no MIDI port, so none is shown open",
                "MIDI Learn mappings: no session, 3 controller profile",
            ]
        );
        let quiet = Midi { session_mappings: Some(0), in_force: Some(0), last_heard: Some(None), ..Midi::default() };
        assert_eq!(
            quiet.lines(),
            [
                "No MIDI ports listed.",
                "MIDI Learn mappings: 0 session, 0 controller profile (0 in force)",
                "Last heard: nothing yet (it counts routed ports, and every open port while the MIDI Monitor is on)"
            ]
        );
        let clock = Midi { last_heard: Some(Some(("Clock Box".into(), None))), ..Midi::default() };
        assert_eq!(clock.lines().last().map(String::as_str), Some("Last heard: Clock Box, a system message"));
        assert_eq!(
            (midi_channel(0x90), midi_channel(0x8F), midi_channel(0xE0), midi_channel(0xF8), midi_channel(0x40)),
            (Some(1), Some(16), Some(1), None, None)
        );
    }

    #[test]
    fn report_without_devices_or_stream_still_has_every_section() {
        let text = Report::default().render(&Redaction::default());
        assert!(text.contains("No audio systems listed."));
        assert!(text.contains("No output stream, so no counters."));
        assert!(text.contains("== Plug-in host ==\nEvery plug-in host thread is responding.\n"), "{text}");
        assert!(text.contains("== Log =="));
    }

    #[test]
    fn redaction_hides_the_home_folder_and_user_name_everywhere() {
        let r = Redaction { home: Some("/home/alice".into()), user: Some("alice".into()), host: None, ..Redaction::default() };
        let text = fake().render(&r);
        assert!(!text.to_lowercase().contains("alice"), "{text}");
        assert!(text.contains("Log folder: ~/.config/transit/logs"));
        assert!(text.contains("INFO opened ~/Music/song.transit"));
        let win = Redaction { home: Some(r"C:\Users\Alice".into()), user: Some("Alice".into()), host: None, ..Redaction::default() };
        assert_eq!(win.apply(r"C:\Users\Alice\AppData and C:/users/alice/x by ALICE"), r"~\AppData and ~/x by <user>");
        let short = Redaction { home: None, user: Some("al".into()), host: None, ..Redaction::default() };
        assert_eq!(short.apply("alone"), "alone", "a short name is not replaced");
    }

    #[test]
    fn the_macos_preferences_plist_names_the_computer_three_ways() {
        let plist = "<plist><dict><key>System</key><dict><key>System</key><dict>            <key>ComputerName</key>
<string>Alice&apos;s MacBook Pro</string>            <key>HostName</key><string>alices-mbp.example</string>            <key>LocalHostName</key><string>Alices-MacBook-Pro</string></dict></dict></dict></plist>";
        assert_eq!(plist_computer_names(plist), ["Alice's MacBook Pro", "alices-mbp.example", "Alices-MacBook-Pro"]);
        assert!(plist_computer_names("<plist><dict><key>ComputerName</key><string>  </string></dict></plist>").is_empty());
        assert!(plist_computer_names("not a plist").is_empty());
        let r = Redaction { aliases: plist_computer_names(plist), ..Redaction::default() };
        assert_eq!(r.apply("Alices-MacBook-Pro and ALICE'S MACBOOK PRO"), "<computer> and <computer>");
    }

    #[test]
    fn the_macos_plist_decodes_numeric_character_references() {
        let plist = "<key>ComputerName</key><string>Alice&#8217;s Mac</string><key>LocalHostName</key><string>Alice&#x2019;s&#xZZ;</string>";
        assert_eq!(plist_computer_names(plist), ["Alice\u{2019}s Mac", "Alice\u{2019}s&#xZZ;"]);
    }

    #[test]
    fn the_owner_is_the_name_in_front_of_the_possessive() {
        assert_eq!(owner_from_computer_name("Alice's MacBook Pro").as_deref(), Some("Alice"));
        assert_eq!(owner_from_computer_name("Alice\u{2019}s iPad").as_deref(), Some("Alice"));
        assert_eq!(owner_from_computer_name("Mary Ann's Mac").as_deref(), Some("Mary Ann"));
        assert_eq!(owner_from_computer_name("MacBook Pro"), None);
        assert_eq!(owner_from_computer_name("'s Mac"), None);
        assert_eq!(owner_from_computer_name("Al's Mac"), None, "under three characters is not replaced anywhere");
    }

    #[test]
    fn an_owner_hides_in_other_devices_named_after_the_person() {
        let r = Redaction { owners: vec!["Alice".into()], ..Redaction::default() };
        assert_eq!(r.apply("Alice's iPad, ALICE, malice"), "<user>'s iPad, <user>, m<user>");
        // Control: without the owner the iPad's name goes through.
        assert_eq!(Redaction::default().apply("Alice's iPad"), "Alice's iPad");
    }

    #[test]
    fn a_computer_name_matches_whole_words_but_a_user_name_matches_anywhere() {
        let host = Redaction { host: Some("mac".into()), aliases: vec!["Studio".into()], ..Redaction::default() };
        assert_eq!(
            host.apply("Macro Oscillator, mac, MAC-usb, Studio 68c, Studios"),
            "Macro Oscillator, <computer>, <computer>-usb, <computer> 68c, Studios"
        );
        // A user name keeps the substring rule: missing an identity is worse than damaging a gear name.
        let user = Redaction { user: Some("art".into()), ..Redaction::default() };
        assert_eq!(user.apply("Arturia KeyStep"), "<user>uria KeyStep");
    }

    #[test]
    fn a_macs_computer_names_and_its_owner_are_all_hidden_whatever_order_they_come_in() {
        // Built the way `from_env` builds it on a Mac: the computer names and the owner found in them, together.
        let r = Redaction::from_names(None, None, vec!["Alice\u{2019}s Batcave".into(), "Alices-Batcave".into()]);
        assert_eq!(r.owners, ["Alice"]);
        let out = r.apply("Alice\u{2019}s Batcave Bluetooth, Alices-Batcave.local, Alice's iPad, ALICE iPhone");
        assert_eq!(out, "<computer> Bluetooth, <computer>.local, <user>'s iPad, <user> iPhone");
        assert!(!out.to_lowercase().contains("batcave"), "{out}");
        // Control: the owner's name alone, without the computer names, leaves the machine's own name in place.
        let owner_only = Redaction { owners: vec!["Alice".into()], ..Redaction::default() };
        assert!(owner_only.apply("Alices-Batcave.local").to_lowercase().contains("batcave"));
    }

    #[test]
    fn a_windows_computer_name_cut_at_fifteen_characters_also_hides_the_rest_of_the_full_name() {
        // COMPUTERNAME is the NetBIOS name, cut at 15 characters: a longer DNS name still reaches the log in full.
        let r = Redaction::from_names(None, None, vec!["STUDIO-WORKSTAT".into()]);
        assert_eq!(r.apply("STUDIO-WORKSTATION-usb, studio-workstat, xSTUDIO-WORKSTAT"), "<computer>-usb, <computer>, xSTUDIO-WORKSTAT");
        // Control: a shorter name still has to end at a word boundary.
        let short = Redaction::from_names(None, None, vec!["STUDIO-WORKST".into()]);
        assert_eq!(short.apply("STUDIO-WORKSTATION"), "STUDIO-WORKSTATION");
    }

    #[test]
    fn the_profile_folders_name_is_a_user_name_when_the_account_name_differs() {
        // A renamed or Microsoft account: the folder is not the sign-in name.
        let r = Redaction::from_names(Some(r"C:\Users\alicesm".into()), Some("Alice".into()), Vec::new());
        assert_eq!(r.apply(r"C:\Users\alicesm\keys, alicesm's keys, Alice"), r"~\keys, <user>'s keys, <user>");
        // Control: with no home folder there is no folder name to hide.
        let none = Redaction::from_names(None, Some("Bobby".into()), Vec::new());
        assert_eq!(none.apply("alicesm's keys"), "alicesm's keys");
        // A folder name under three characters is left alone, like a short user name.
        let short = Redaction::from_names(Some("/home/ab".into()), None, Vec::new());
        assert_eq!(short.apply("ab keys"), "ab keys");
    }

    #[test]
    fn log_tail_keeps_the_last_lines_in_order() {
        let dir = transit_test_support::TestDir::new("diag-tail");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("transit.log");
        std::fs::write(&path, (0..300).map(|i| format!("line {i}\n")).collect::<String>()).expect("write");
        let tail = tail_log(&path, LOG_LINES);
        assert_eq!((tail.len(), tail[0].as_str(), tail[199].as_str()), (200, "line 100", "line 299"));
        assert!(tail_log(&dir.join("missing.log"), 5).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_file_name_is_the_utc_date_and_minute() {
        assert_eq!(report_file_name(0), "transit-report-19700101-0000.txt");
        assert_eq!(report_file_name(1_700_000_000), "transit-report-20231114-2213.txt");
        assert_eq!(generated_text(1_700_000_000), "2023-11-14 22:13 UTC");
        let text = Report { generated: 1_700_000_000, ..Default::default() }.render(&Redaction::default());
        assert!(text.contains("\nGenerated: 2023-11-14 22:13 UTC\n"), "{text}");
    }
}
