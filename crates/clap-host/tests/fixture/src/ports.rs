//! The port-limit plug-ins (feature `ports`, #298): strict contract fixtures for the host's audio
//! port tables.
//!
//! Each declares a fixed audio port layout (port 0 of each direction is the main one). Before it
//! dereferences any buffer, `process` checks what the host handed it against that layout: it is
//! active, the input and output port counts are the declared ones, and each port descriptor
//! carries the declared channel count and a channel table. A violation is answered with
//! `CLAP_PROCESS_ERROR` and nothing is read or written, so a host that hands it a shorter table is
//! caught as a failed block, never as memory corruption. When the contract holds, it writes
//! `port + 1` into every channel of each output port.

use super::*;
use std::sync::atomic::Ordering;

/// One direction of a layout: `ports` ports of `channels` channels, then (when `extra > 0`) one
/// more port of `extra` channels; or, when `table` is not empty, one port per entry of that many
/// channels, named by `names` (ADR 0068's multi-output fixture).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Dir {
    pub ports: u32,
    pub channels: u32,
    pub extra: u32,
    pub table: &'static [u32],
    pub names: &'static [&'static CStr],
}

impl Dir {
    const NONE: Dir = Dir { ports: 0, channels: 0, extra: 0, table: &[], names: &[] };
    const MAIN_STEREO: Dir = Dir { ports: 1, channels: 2, extra: 0, table: &[], names: &[] };

    pub(crate) fn count(self) -> u32 {
        if !self.table.is_empty() {
            return self.table.len() as u32;
        }
        self.ports + u32::from(self.extra > 0)
    }

    /// The name of port `index` when the layout names its ports.
    pub(crate) fn name_of(self, index: u32) -> Option<&'static CStr> {
        self.names.get(index as usize).copied()
    }

    /// The channels of port `index`; `None` past the last port.
    pub(crate) fn channels_of(self, index: u32) -> Option<u32> {
        if !self.table.is_empty() {
            return self.table.get(index as usize).copied();
        }
        if index < self.ports {
            Some(self.channels)
        } else if index == self.ports && self.extra > 0 {
            Some(self.extra)
        } else {
            None
        }
    }
}

/// A plug-in's audio ports in both directions.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Layout {
    pub ins: Dir,
    pub outs: Dir,
}

impl Layout {
    pub(crate) fn dir(self, is_input: bool) -> Dir {
        if is_input { self.ins } else { self.outs }
    }
}

const fn outs(ports: u32, channels: u32, extra: u32) -> Layout {
    Layout { ins: Dir::NONE, outs: Dir { ports, channels, extra, table: &[], names: &[] } }
}
const fn ins(ports: u32, channels: u32, extra: u32) -> Layout {
    Layout { ins: Dir { ports, channels, extra, table: &[], names: &[] }, outs: Dir::MAIN_STEREO }
}
const fn both(ports: u32, channels: u32) -> Layout {
    let d = Dir { ports, channels, extra: 0, table: &[], names: &[] };
    Layout { ins: d, outs: d }
}

/// ADR 0068's multi-output instrument: a stereo main output and three extra outputs (mono, stereo,
/// stereo), each carrying its own constant level (`port + 1`: 1, 2, 3 and 4).
const MULTI_OUT: Layout = Layout {
    ins: Dir::NONE,
    outs: Dir { ports: 0, channels: 0, extra: 0, table: &[2, 1, 2, 2], names: &[c"Main", c"Snare", c"Hat", c"Tom"] },
};

/// Every plug-in of the set: id, name and layout.
pub(crate) const PLUGINS: [(&CStr, &CStr, Layout); 12] = [
    (c"org.soundcraft.test.ports-32", c"Fixture Ports 32", outs(32, 2, 0)),
    (c"org.soundcraft.test.ports-64", c"Fixture Ports 64", outs(64, 2, 0)),
    (c"org.soundcraft.test.ports-65", c"Fixture Ports 65", outs(65, 2, 0)),
    (c"org.soundcraft.test.ports-in-65", c"Fixture Ports In 65", ins(65, 2, 0)),
    (c"org.soundcraft.test.port-65ch", c"Fixture Port 65 Channels", outs(1, 65, 0)),
    (c"org.soundcraft.test.port-in-65ch", c"Fixture Port In 65 Channels", ins(1, 65, 0)),
    (c"org.soundcraft.test.budget-1024", c"Fixture Budget 1024", outs(16, 64, 0)),
    (c"org.soundcraft.test.budget-1025", c"Fixture Budget 1025", outs(16, 64, 1)),
    (c"org.soundcraft.test.budget-in-1024", c"Fixture Budget In 1024", ins(16, 64, 0)),
    (c"org.soundcraft.test.budget-in-1025", c"Fixture Budget In 1025", ins(16, 64, 1)),
    // Two stereo ports each way; a port's information can be made unreadable (see `command`).
    (c"org.soundcraft.test.ports-query", c"Fixture Ports Query", both(2, 2)),
    (c"org.soundcraft.test.multi-out", c"Fixture Multi Out", MULTI_OUT),
];

/// What the strict `process` found wrong, before touching any buffer; `None` when the host kept
/// the contract.
///
/// # Safety
/// `pr` is the host's process struct for this call; each descriptor array holds at least the
/// count the host put beside it (the only thing taken on trust: it is the host's own claim).
unsafe fn violation(layout: Layout, active: bool, pr: &clap_process) -> Option<&'static str> {
    if !active {
        return Some("process while inactive");
    }
    for (is_input, count, table) in [(true, pr.audio_inputs_count, pr.audio_inputs), (false, pr.audio_outputs_count, pr.audio_outputs.cast_const())] {
        let dir = layout.dir(is_input);
        if count != dir.count() {
            return Some("port count differs from the declared one");
        }
        if count > 0 && table.is_null() {
            return Some("no port table");
        }
        for i in 0..count {
            // SAFETY: index below the host's own count (checked equal to the declared one).
            let b = unsafe { &*table.add(i as usize) };
            if Some(b.channel_count) != dir.channels_of(i) {
                return Some("channel count differs from the declared one");
            }
            if b.channel_count > 0 && b.data32.is_null() {
                return Some("no channel table");
            }
        }
    }
    None
}

/// `process` for this set (see the module docs).
///
/// # Safety
/// The host passes a live plug-in of this module with a ports layout and a valid process struct.
pub(crate) unsafe fn process(n: &super::notes::Note, layout: Layout, pr: &clap_process) -> clap_process_status {
    // SAFETY: caller contract.
    if unsafe { violation(layout, n.active.load(Ordering::Relaxed), pr) }.is_some() {
        return CLAP_PROCESS_ERROR;
    }
    for i in 0..pr.audio_outputs_count as usize {
        // SAFETY: validated above: the declared number of ports, each with its declared channels
        // and a channel table of that many pointers to `frames_count` samples.
        unsafe {
            let out = &*pr.audio_outputs.add(i);
            for c in 0..out.channel_count as usize {
                std::slice::from_raw_parts_mut(*out.data32.add(c), pr.frames_count as usize).fill((i + 1) as f32);
            }
        }
    }
    CLAP_PROCESS_CONTINUE
}

/// The test controls of this set, through `clap.state`: a load is `;`-separated commands,
/// `fail:in:<i>` or `fail:out:<i>` (the information of that port cannot be read from now on: its
/// `get` fails) and `readable` (every port readable again); a save writes `activations=<n>`, how
/// many times the host called `activate`, so a test can tell a refusal made before `activate`
/// from a plug-in that was activated and failed.
fn command(n: &super::notes::Note, line: &str) {
    let mut unreadable = n.unreadable.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    match line.split(':').collect::<Vec<_>>().as_slice() {
        ["readable"] => *unreadable = None,
        ["fail", dir @ ("in" | "out"), index] => {
            if let Ok(i) = index.parse() {
                *unreadable = Some((*dir == "in", i));
            }
        }
        _ => {}
    }
}

/// The port whose information cannot be read: `(is_input, index)`.
pub(crate) fn unreadable(n: &super::notes::Note) -> Option<(bool, u32)> {
    *n.unreadable.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

unsafe extern "C" fn state_save(p: *const clap_plugin, stream: *const clap_ostream) -> bool {
    // SAFETY: the host passes a live plug-in of this module and a valid stream.
    let (n, s) = unsafe { (super::notes::note(p), &*stream) };
    let text = format!("activations={}", n.activations.load(Ordering::Relaxed));
    // SAFETY: the stream's own write, with a buffer of `len` readable bytes.
    let w = s.write.map_or(-1, |f| unsafe { f(stream, text.as_ptr().cast(), text.len() as u64) });
    w == text.len() as i64
}

unsafe extern "C" fn state_load(p: *const clap_plugin, stream: *const clap_istream) -> bool {
    // SAFETY: the host passes a live plug-in of this module and a valid stream.
    let (n, s) = unsafe { (super::notes::note(p), &*stream) };
    let mut text = Vec::new();
    let mut buf = [0u8; 256];
    loop {
        // SAFETY: the stream's own read, into a writable buffer of its length.
        let r = s.read.map_or(-1, |f| unsafe { f(stream, buf.as_mut_ptr().cast(), buf.len() as u64) });
        if r <= 0 {
            break;
        }
        text.extend_from_slice(&buf[..r as usize]);
    }
    for line in String::from_utf8_lossy(&text).split(';') {
        command(n, line.trim());
    }
    true
}

pub(crate) static STATE: clap_plugin_state = clap_plugin_state { save: Some(state_save), load: Some(state_load) };
