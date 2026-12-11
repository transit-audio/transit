//! The plug-ins ADR 0064's scan probe is tested with (slice HM0), each set in a build of its own so
//! the default fixture and every test counting its plug-ins are unchanged:
//!
//! - feature `notes`: "Fixture Notes" (feature `instrument`: one stereo audio output port, an
//!   input note port with the CLAP and MIDI dialects, and two output note ports, port 0 MIDI 2
//!   only and port 1 CLAP and MIDI) and "Fixture Notes Silent" (`instrument`: one stereo audio
//!   output port, the same input note port, one output note port that speaks MIDI 2 only: no
//!   readable note output).
//! - feature `note-effects`: three zero-audio note effects, "Fixture Note Effect A", "B" and "C"
//!   (feature `note-effect`: one input and one output note port with the CLAP and MIDI dialects,
//!   no audio port, no GUI).
//! - feature `probe-failures`: "Fixture Notes" first, then a plug-in whose creation returns an
//!   error (the factory returns no instance, "Fixture Probe Error"), one that ends the process on
//!   creation ("Fixture Probe Crash"), one that never returns from creation ("Fixture Probe
//!   Block"), then "Fixture Notes Silent".
//! - feature `ports`: the port-limit plug-ins of `ports.rs` (feature `instrument`, an input note
//!   port with the CLAP and MIDI dialects, and the audio port layouts listed there; #298). They
//!   check the host's port tables before touching a buffer, and write `port + 1` into every
//!   channel of each output port.
//!
//! "Fixture Notes" and the note effects write scripted note output and record what the host does
//! (`generator.rs`, ADR 0064 slice HM1); the others but the `ports` set write nothing, and every
//! audio output buffer is silent. The blocking plug-in first writes `blocking.mark` into the process's working folder,
//! so a test can see that its probe child is inside the creation before it stops it.

// Each build lists one set, so the ids and descriptors of the other sets go unused in it.
#![allow(dead_code)]

use super::*;

struct Features2([*const c_char; 2]);
// SAFETY: pointers to static C strings, never written.
unsafe impl Sync for Features2 {}

static INSTRUMENT: Features2 = Features2([c"instrument".as_ptr(), std::ptr::null()]);
static NOTE_EFFECT: Features2 = Features2([c"note-effect".as_ptr(), std::ptr::null()]);
static EFFECT: Features2 = Features2([c"audio-effect".as_ptr(), std::ptr::null()]);

const fn desc(id: &'static CStr, name: &'static CStr, features: &'static Features2) -> clap_plugin_descriptor {
    clap_plugin_descriptor {
        clap_version: CLAP_VERSION,
        id: id.as_ptr(),
        name: name.as_ptr(),
        vendor: c"SoundCraft tests".as_ptr(),
        url: std::ptr::null(),
        manual_url: std::ptr::null(),
        support_url: std::ptr::null(),
        version: c"1.0.0".as_ptr(),
        description: std::ptr::null(),
        features: features.0.as_ptr(),
    }
}

static NOTES_DESC: clap_plugin_descriptor = desc(c"org.soundcraft.test.notes", c"Fixture Notes", &INSTRUMENT);
static NOTES_SILENT_DESC: clap_plugin_descriptor = desc(c"org.soundcraft.test.notes-silent", c"Fixture Notes Silent", &INSTRUMENT);
static EFFECT_A_DESC: clap_plugin_descriptor = desc(c"org.soundcraft.test.note-effect-a", c"Fixture Note Effect A", &NOTE_EFFECT);
static EFFECT_B_DESC: clap_plugin_descriptor = desc(c"org.soundcraft.test.note-effect-b", c"Fixture Note Effect B", &NOTE_EFFECT);
static EFFECT_C_DESC: clap_plugin_descriptor = desc(c"org.soundcraft.test.note-effect-c", c"Fixture Note Effect C", &NOTE_EFFECT);
static PROBE_ERROR_DESC: clap_plugin_descriptor = desc(c"org.soundcraft.test.probe-error", c"Fixture Probe Error", &EFFECT);
static PROBE_CRASH_DESC: clap_plugin_descriptor = desc(c"org.soundcraft.test.probe-crash", c"Fixture Probe Crash", &INSTRUMENT);
static PROBE_BLOCK_DESC: clap_plugin_descriptor = desc(c"org.soundcraft.test.probe-block", c"Fixture Probe Block", &EFFECT);
static PORT_64_DESC: clap_plugin_descriptor = desc(c"org.soundcraft.test.port-64", c"Fixture Port 64", &NOTE_EFFECT);
static PORT_UNREADABLE_DESC: clap_plugin_descriptor = desc(c"org.soundcraft.test.port-unreadable", c"Fixture Port Unreadable", &NOTE_EFFECT);
static PORTS_INCOMPLETE_DESC: clap_plugin_descriptor = desc(c"org.soundcraft.test.ports-incomplete", c"Fixture Ports Incomplete", &NOTE_EFFECT);
static PORT_FLOOD_DESC: clap_plugin_descriptor = desc(c"org.soundcraft.test.port-flood", c"Fixture Port Flood", &NOTE_EFFECT);
static PROBE_HELPER_DESC: clap_plugin_descriptor = desc(c"org.soundcraft.test.probe-helper", c"Fixture Probe Helper", &EFFECT);
static PROBE_ESCAPE_DESC: clap_plugin_descriptor = desc(c"org.soundcraft.test.probe-escape", c"Fixture Probe Escape", &EFFECT);
static PROBE_HELPER_CRASH_DESC: clap_plugin_descriptor = desc(c"org.soundcraft.test.probe-helper-crash", c"Fixture Probe Helper Crash", &EFFECT);
static PROBE_CHATTER_DESC: clap_plugin_descriptor = desc(c"org.soundcraft.test.probe-chatter", c"Fixture Probe Chatter", &EFFECT);
static PROBE_LONG_LINE_DESC: clap_plugin_descriptor = desc(c"org.soundcraft.test.probe-long-line", c"Fixture Probe Long Line", &EFFECT);
static PORTS_DESCS: [clap_plugin_descriptor; 12] = {
    let p = &crate::ports::PLUGINS;
    [
        desc(p[0].0, p[0].1, &INSTRUMENT),
        desc(p[1].0, p[1].1, &INSTRUMENT),
        desc(p[2].0, p[2].1, &INSTRUMENT),
        desc(p[3].0, p[3].1, &INSTRUMENT),
        desc(p[4].0, p[4].1, &INSTRUMENT),
        desc(p[5].0, p[5].1, &INSTRUMENT),
        desc(p[6].0, p[6].1, &INSTRUMENT),
        desc(p[7].0, p[7].1, &INSTRUMENT),
        desc(p[8].0, p[8].1, &INSTRUMENT),
        desc(p[9].0, p[9].1, &INSTRUMENT),
        desc(p[10].0, p[10].1, &INSTRUMENT),
        desc(p[11].0, p[11].1, &INSTRUMENT),
    ]
};

#[cfg(feature = "notes")]
pub(crate) static DESCS: [&clap_plugin_descriptor; 2] = [&NOTES_DESC, &NOTES_SILENT_DESC];
#[cfg(all(feature = "note-effects", not(feature = "notes")))]
pub(crate) static DESCS: [&clap_plugin_descriptor; 3] = [&EFFECT_A_DESC, &EFFECT_B_DESC, &EFFECT_C_DESC];
#[cfg(all(feature = "probe-failures", not(any(feature = "notes", feature = "note-effects"))))]
pub(crate) static DESCS: [&clap_plugin_descriptor; 5] = [&NOTES_DESC, &PROBE_ERROR_DESC, &PROBE_CRASH_DESC, &PROBE_BLOCK_DESC, &NOTES_SILENT_DESC];
#[cfg(all(feature = "edges", unix, not(any(feature = "notes", feature = "note-effects", feature = "probe-failures"))))]
pub(crate) static DESCS: [&clap_plugin_descriptor; 10] = [
    &PORT_64_DESC,
    &PORT_UNREADABLE_DESC,
    &PORTS_INCOMPLETE_DESC,
    &PORT_FLOOD_DESC,
    &PROBE_HELPER_DESC,
    &PROBE_ESCAPE_DESC,
    &PROBE_HELPER_CRASH_DESC,
    &PROBE_CHATTER_DESC,
    &PROBE_LONG_LINE_DESC,
    &NOTES_DESC,
];
#[cfg(all(feature = "edges", not(unix), not(any(feature = "notes", feature = "note-effects", feature = "probe-failures"))))]
pub(crate) static DESCS: [&clap_plugin_descriptor; 9] = [
    &PORT_64_DESC,
    &PORT_UNREADABLE_DESC,
    &PORTS_INCOMPLETE_DESC,
    &PORT_FLOOD_DESC,
    &PROBE_HELPER_DESC,
    &PROBE_HELPER_CRASH_DESC,
    &PROBE_CHATTER_DESC,
    &PROBE_LONG_LINE_DESC,
    &NOTES_DESC,
];

#[cfg(all(feature = "ports", not(any(feature = "notes", feature = "note-effects", feature = "probe-failures", feature = "edges"))))]
pub(crate) static DESCS: [&clap_plugin_descriptor; 12] = [
    &PORTS_DESCS[0],
    &PORTS_DESCS[1],
    &PORTS_DESCS[2],
    &PORTS_DESCS[3],
    &PORTS_DESCS[4],
    &PORTS_DESCS[5],
    &PORTS_DESCS[6],
    &PORTS_DESCS[7],
    &PORTS_DESCS[8],
    &PORTS_DESCS[9],
    &PORTS_DESCS[10],
    &PORTS_DESCS[11],
];

/// The ports a plug-in declares.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    /// Stereo audio out; note in; note out 0 MIDI 2 only, note out 1 CLAP and MIDI.
    Generator,
    /// Stereo audio out; note in; note out 0 MIDI 2 only.
    Silent,
    /// Note in, note out (CLAP and MIDI); no audio.
    Effect,
    /// Note in; note outs 0 to 63 MIDI 2 only, note out 64 CLAP and MIDI; no audio.
    Port64,
    /// Note in; one note out whose information cannot be read; no audio.
    PortUnreadable,
    /// `clap.note-ports` without `get`; no audio.
    PortsIncomplete,
    /// 5000 note outputs declared; no audio.
    PortFlood,
    /// A port-limit plug-in (`ports.rs`): its audio port layout; note in.
    Ports(crate::ports::Layout),
}

impl Shape {
    /// The channels of audio port `index` in one direction; `None` past the last port.
    fn audio_port(self, is_input: bool, index: u32) -> Option<u32> {
        match self {
            Shape::Generator | Shape::Silent if !is_input && index == 0 => Some(2),
            Shape::Ports(layout) => layout.dir(is_input).channels_of(index),
            _ => None,
        }
    }
    /// The audio ports it declares in one direction.
    fn audio_ports(self, is_input: bool) -> u32 {
        match self {
            Shape::Ports(layout) => layout.dir(is_input).count(),
            _ => u32::from(self.audio_port(is_input, 0).is_some()),
        }
    }
}

#[repr(C)]
pub(crate) struct Note {
    pub(crate) plugin: clap_plugin,
    pub(crate) shape: Shape,
    /// The host the plug-in was created with (alive as long as the plug-in).
    pub(crate) host: *const clap_host,
    /// The scripted generator's state (`generator.rs`; unused by the other shapes).
    pub(crate) gen_state: std::sync::Mutex<crate::generator::State>,
    /// Between `activate` and `deactivate` (the port-limit plug-ins check it in `process`).
    pub(crate) active: std::sync::atomic::AtomicBool,
    /// How many times the host called `activate` (the port-limit plug-ins report it).
    pub(crate) activations: std::sync::atomic::AtomicU32,
    /// The audio port whose information cannot be read, `(is_input, index)` (`ports.rs`).
    pub(crate) unreadable: std::sync::Mutex<Option<(bool, u32)>>,
}

/// The plug-in for one of this module's ids: `Some(null)` for the one whose creation fails,
/// `None` for an id that is not this module's. The crashing and blocking plug-ins never return.
pub(crate) fn create(id: &CStr, host: *const clap_host) -> Option<*const clap_plugin> {
    let (desc, shape) = if id == c"org.soundcraft.test.notes" {
        (&NOTES_DESC, Shape::Generator)
    } else if id == c"org.soundcraft.test.notes-silent" {
        (&NOTES_SILENT_DESC, Shape::Silent)
    } else if id == c"org.soundcraft.test.note-effect-a" {
        (&EFFECT_A_DESC, Shape::Effect)
    } else if id == c"org.soundcraft.test.note-effect-b" {
        (&EFFECT_B_DESC, Shape::Effect)
    } else if id == c"org.soundcraft.test.note-effect-c" {
        (&EFFECT_C_DESC, Shape::Effect)
    } else if id == c"org.soundcraft.test.probe-error" {
        return Some(std::ptr::null());
    } else if id == c"org.soundcraft.test.probe-crash" {
        crash()
    } else if id == c"org.soundcraft.test.probe-block" {
        block()
    } else if id == c"org.soundcraft.test.port-64" {
        (&PORT_64_DESC, Shape::Port64)
    } else if id == c"org.soundcraft.test.port-unreadable" {
        (&PORT_UNREADABLE_DESC, Shape::PortUnreadable)
    } else if id == c"org.soundcraft.test.ports-incomplete" {
        (&PORTS_INCOMPLETE_DESC, Shape::PortsIncomplete)
    } else if id == c"org.soundcraft.test.port-flood" {
        (&PORT_FLOOD_DESC, Shape::PortFlood)
    } else if let Some(i) = crate::ports::PLUGINS.iter().position(|&(pid, _, _)| id == pid) {
        (&PORTS_DESCS[i], Shape::Ports(crate::ports::PLUGINS[i].2))
    } else if id == c"org.soundcraft.test.probe-helper" {
        spawn_helper("helper", false);
        block()
    } else if id == c"org.soundcraft.test.probe-escape" {
        spawn_helper("escape", true);
        block()
    } else if id == c"org.soundcraft.test.probe-helper-crash" {
        spawn_helper("reaped", false);
        crash()
    } else if id == c"org.soundcraft.test.probe-chatter" {
        spawn_chatter("chatter", true);
        block()
    } else if id == c"org.soundcraft.test.probe-long-line" {
        long_line()
    } else {
        return None;
    };
    note_created();
    let mut plugin = clap_plugin {
        desc: desc as *const _,
        plugin_data: std::ptr::null_mut(),
        init: Some(init),
        destroy: Some(destroy),
        activate: Some(activate),
        deactivate: Some(deactivate),
        start_processing: Some(start_processing),
        stop_processing: Some(stop_processing),
        reset: Some(reset),
        process: Some(process),
        get_extension: Some(get_extension),
        on_main_thread: Some(on_main_thread),
    };
    if matches!(shape, Shape::Generator | Shape::Effect) {
        crate::generator::install(&mut plugin);
    }
    let b = Box::new(Note { plugin, shape, host, gen_state: std::sync::Mutex::new(crate::generator::State::default()),
        active: std::sync::atomic::AtomicBool::new(false),
        activations: std::sync::atomic::AtomicU32::new(0),
        unreadable: std::sync::Mutex::new(None),
    });
    let raw = Box::into_raw(b);
    // SAFETY: `raw` is the live box just leaked; it is freed in `destroy`.
    unsafe {
        (*raw).plugin.plugin_data = raw.cast::<c_void>();
        Some(&(*raw).plugin)
    }
}

/// Appends a line to `created.log` in the working folder: a test sees that a plug-in was created
/// (that its child got as far as loading the plug-in).
fn note_created() {
    use std::io::Write as _;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open("created.log") {
        let _ = writeln!(f, "{}", std::process::id());
    }
}

/// Ends the process at once, as a plug-in that crashes in its constructor does. Windows: an exit
/// with the access-violation status, not an abort, so no error report or dialog is raised.
fn crash() -> ! {
    #[cfg(windows)]
    {
        unsafe extern "C" {
            fn _exit(status: i32) -> !;
        }
        // SAFETY: the C library's `_exit`; ends the process without running anything else.
        unsafe { _exit(0xC000_0005_u32 as i32) }
    }
    #[cfg(not(windows))]
    std::process::abort()
}

/// Does not return for 300 s, as a plug-in waiting on a dialog or a license server does. First it holds an
/// exclusive lock on `blocking.lock` (released only when the process ends, so a test can wait for
/// its end) and says it is blocking in `blocking.mark`, both in the working folder.
fn block() -> ! {
    let lock = std::fs::File::create("blocking.lock").and_then(|f| f.lock().map(|()| f));
    let _ = std::fs::write("blocking.mark", b"blocking in create_plugin");
    // Ends by itself after 300 s, saying so in `blocking.done`, so that a test of containment fails
    // (rather than passes) when nothing killed it, and nothing is left for good.
    std::thread::sleep(std::time::Duration::from_secs(300));
    let _ = std::fs::write("blocking.done", b"ended by itself");
    drop(lock);
    std::process::exit(0)
}

/// Starts a helper process that inherits this process's standard output (the scan's pipe), as a
/// plug-in that starts a license or update helper does: this program again with
/// `--hold-output <name>`, which locks `<name>.lock` and writes its process id to `<name>.ready`
/// once it holds the lock. Waits for that file (the helper's own start, not a clock budget: it
/// gives up after 3000 checks). `escape`: the helper starts in a process group of its own (Linux
/// and macOS), as a process that leaves its parent's group on purpose does.
fn spawn_helper(name: &str, escape: bool) {
    spawn_role("--hold-output", name, escape);
}

/// Starts this program with `--chatter <name>`: like a helper from [`spawn_helper`], and it also
/// writes a line to its standard output (inherited: the scan's pipe) every 10 ms until a write
/// fails, which ends it. `escape` as for [`spawn_helper`].
fn spawn_chatter(name: &str, escape: bool) {
    spawn_role("--chatter", name, escape);
}

/// Writes 5 MiB without a line end to standard output (the scan's pipe), then blocks.
fn long_line() -> ! {
    use std::io::Write as _;
    let _ = std::io::stdout().write_all(&vec![b'x'; 5 * 1024 * 1024]);
    let _ = std::io::stdout().flush();
    block()
}

fn spawn_role(role: &str, name: &str, escape: bool) {
    let Ok(exe) = std::env::current_exe() else { return };
    let mut c = std::process::Command::new(exe);
    c.arg(role).arg(name).stdin(std::process::Stdio::null());
    #[cfg(unix)]
    if escape {
        use std::os::unix::process::CommandExt as _;
        c.process_group(0);
    }
    #[cfg(not(unix))]
    let _ = escape;
    if c.spawn().is_err() {
        return;
    }
    let ready = format!("{name}.ready");
    for _ in 0..3000 {
        if std::fs::metadata(&ready).is_ok_and(|m| m.len() > 0) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// # Safety
/// `p` is a plug-in this module made and has not destroyed.
pub(crate) unsafe fn note<'a>(p: *const clap_plugin) -> &'a Note {
    // SAFETY: caller contract; `plugin_data` is the plug-in's own box.
    unsafe { &*((*p).plugin_data as *const Note) }
}

unsafe extern "C" fn init(_p: *const clap_plugin) -> bool {
    true
}
unsafe extern "C" fn destroy(p: *const clap_plugin) {
    // SAFETY: the host destroys a live plug-in once; its box is freed here.
    drop(unsafe { Box::from_raw((*p).plugin_data as *mut Note) });
}
unsafe extern "C" fn activate(p: *const clap_plugin, _sr: f64, _min: u32, _max: u32) -> bool {
    // SAFETY: the host passes a live plug-in of this module.
    let n = unsafe { note(p) };
    n.activations.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    n.active.store(true, std::sync::atomic::Ordering::Relaxed);
    true
}
unsafe extern "C" fn deactivate(p: *const clap_plugin) {
    // SAFETY: the host passes a live plug-in of this module.
    unsafe { note(p) }.active.store(false, std::sync::atomic::Ordering::Relaxed);
}
unsafe extern "C" fn start_processing(_p: *const clap_plugin) -> bool {
    true
}
unsafe extern "C" fn stop_processing(_p: *const clap_plugin) {}
unsafe extern "C" fn reset(_p: *const clap_plugin) {}
unsafe extern "C" fn on_main_thread(_p: *const clap_plugin) {}

unsafe extern "C" fn process(p: *const clap_plugin, pr: *const clap_process) -> clap_process_status {
    // SAFETY: the host passes a live plug-in of this module and a valid process struct for this call.
    let (n, pr) = unsafe { (note(p), &*pr) };
    if let Shape::Ports(layout) = n.shape {
        // SAFETY: the same contract; the strict check reads nothing past the host's own counts.
        return unsafe { crate::ports::process(n, layout, pr) };
    }
    for i in 0..pr.audio_outputs_count as usize {
        // SAFETY: `audio_outputs_count` buffers, each with `channel_count` channels of
        // `frames_count` samples, owned by the host for this call.
        unsafe {
            let out = &*pr.audio_outputs.add(i);
            for c in 0..out.channel_count as usize {
                std::slice::from_raw_parts_mut(*out.data32.add(c), pr.frames_count as usize).fill(0.0);
            }
        }
    }
    CLAP_PROCESS_CONTINUE
}

unsafe extern "C" fn audio_count(p: *const clap_plugin, is_input: bool) -> u32 {
    // SAFETY: the host passes a live plug-in of this module.
    unsafe { note(p) }.shape.audio_ports(is_input)
}

unsafe extern "C" fn audio_get(p: *const clap_plugin, index: u32, is_input: bool, info: *mut clap_audio_port_info) -> bool {
    // SAFETY: the host passes a live plug-in of this module.
    let n = unsafe { note(p) };
    let Some(channels) = n.shape.audio_port(is_input, index) else { return false };
    if crate::ports::unreadable(n) == Some((is_input, index)) {
        return false;
    }
    // SAFETY: the host passes a writable clap_audio_port_info.
    let info = unsafe { &mut *info };
    info.id = index + if is_input { 1000 } else { 1 };
    let named = match n.shape {
        Shape::Ports(layout) => layout.dir(is_input).name_of(index),
        _ => None,
    };
    write_name(&mut info.name, named.unwrap_or(if is_input { c"in" } else { c"out" }));
    info.flags = if index == 0 { CLAP_AUDIO_PORT_IS_MAIN } else { 0 };
    info.channel_count = channels;
    info.port_type = if channels == 2 { CLAP_PORT_STEREO.as_ptr() } else { std::ptr::null() };
    info.in_place_pair = clap_sys::id::CLAP_INVALID_ID;
    true
}

pub(crate) static AUDIO: clap_plugin_audio_ports = clap_plugin_audio_ports { count: Some(audio_count), get: Some(audio_get) };

/// The dialects of note port `index` in one direction; `None` past the last port.
fn dialects(shape: Shape, index: u32, is_input: bool) -> Option<u32> {
    let readable = CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI;
    match (shape, is_input, index) {
        (Shape::PortFlood, false, i) if i < 5000 => Some(CLAP_NOTE_DIALECT_MIDI2),
        (Shape::PortUnreadable, false, 0) => Some(0),
        (Shape::Port64, false, i) if i < 64 => Some(CLAP_NOTE_DIALECT_MIDI2),
        (Shape::Port64, false, 64) => Some(readable),
        (_, true, 0) => Some(readable),
        (Shape::Effect, false, 0) => Some(readable),
        (Shape::Generator | Shape::Silent, false, 0) => Some(CLAP_NOTE_DIALECT_MIDI2),
        (Shape::Generator, false, 1) => Some(readable),
        _ => None,
    }
}

unsafe extern "C" fn note_count(p: *const clap_plugin, is_input: bool) -> u32 {
    // SAFETY: the host passes a live plug-in of this module.
    let shape = unsafe { note(p) }.shape;
    (0..).take_while(|&i| dialects(shape, i, is_input).is_some()).count() as u32
}

unsafe extern "C" fn note_get(p: *const clap_plugin, index: u32, is_input: bool, info: *mut clap_note_port_info) -> bool {
    // SAFETY: the host passes a live plug-in of this module.
    let shape = unsafe { note(p) }.shape;
    let Some(mut supported) = dialects(shape, index, is_input) else { return false };
    // ADR 0064 slice HM1: a generator told to drop the CLAP dialect of its input port does so
    // from its next activation.
    // SAFETY: the host passes a live plug-in of this module.
    if is_input && index == 0 && crate::generator::input_midi_only(unsafe { note(p) }) {
        supported = CLAP_NOTE_DIALECT_MIDI;
    }
    if shape == Shape::PortUnreadable && !is_input {
        return false;
    }
    // SAFETY: the host passes a writable clap_note_port_info.
    let info = unsafe { &mut *info };
    info.id = index + if is_input { 0 } else { 10 };
    info.supported_dialects = supported;
    info.preferred_dialect = if supported & CLAP_NOTE_DIALECT_CLAP != 0 { CLAP_NOTE_DIALECT_CLAP } else { supported };
    write_name(&mut info.name, if is_input { c"notes in" } else { c"notes out" });
    true
}

pub(crate) static NOTE_PORTS: clap_plugin_note_ports = clap_plugin_note_ports { count: Some(note_count), get: Some(note_get) };

static NOTE_PORTS_WITHOUT_GET: clap_plugin_note_ports = clap_plugin_note_ports { count: Some(note_count), get: None };

unsafe extern "C" fn get_extension(p: *const clap_plugin, id: *const c_char) -> *const c_void {
    // SAFETY: the host passes a NUL-terminated extension id.
    let id = unsafe { CStr::from_ptr(id) };
    if id == CLAP_EXT_AUDIO_PORTS {
        &AUDIO as *const _ as *const c_void
    // SAFETY: the host passes a live plug-in of this module (made by `create`, not destroyed).
    } else if id == CLAP_EXT_NOTE_PORTS && unsafe { note(p) }.shape == Shape::PortsIncomplete {
        &NOTE_PORTS_WITHOUT_GET as *const _ as *const c_void
    } else if id == CLAP_EXT_NOTE_PORTS {
        &NOTE_PORTS as *const _ as *const c_void
    // SAFETY: as above.
    } else if id == CLAP_EXT_STATE && matches!(unsafe { note(p) }.shape, Shape::Ports(_)) {
        &crate::ports::STATE as *const _ as *const c_void
    } else {
        std::ptr::null()
    }
}

/// When the working folder holds `record-loads` (only the containment test creates it), appends
/// "<process id> <what>" to `loaded.log` there: the module was entered or its factory fetched, so
/// that process loaded the plug-in file. Elsewhere it does nothing (no stray files from the many
/// in-process loads of other tests).
pub(crate) fn note_loaded(what: &str) {
    use std::io::Write as _;
    if !std::path::Path::new("record-loads").exists() {
        return;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open("loaded.log") {
        let _ = writeln!(f, "{} {what}", std::process::id());
    }
}
