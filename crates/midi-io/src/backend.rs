//! The seam between port bookkeeping and an actual MIDI API: midir on the system, a fake in tests.

use crate::MidiIoError;
use crate::port::{BackendId, Direction, PortKey, RawPort, resolve};
use crate::ring::InputSink;

/// An open input connection. Dropping it closes the port; after the drop returns, the backend
/// calls the sink no more and has dropped it.
pub(crate) trait InputConnection: Send {}

/// An open output connection. Dropping it closes the port.
pub(crate) trait OutputConnection: Send {
    fn send(&mut self, message: &[u8]) -> Result<(), MidiIoError>;
}

/// A MIDI API. Every method is control side and may allocate, lock and block.
pub(crate) trait Backend: Send + Sync {
    fn id(&self) -> BackendId;
    /// The namespace its port identities live in: 0 for an operating system's ports (one per
    /// process), a unique value for each in-process fake.
    fn domain(&self) -> u64 {
        0
    }
    /// Ports in enumeration order, with their stable ids where the backend has them.
    fn ports(&self, direction: Direction) -> Result<Vec<RawPort>, MidiIoError>;
    /// Opens the input `key` names and hands it the sink; the backend calls `sink.push` from its
    /// callback thread until the connection drops. Returns the key completed with the port's id.
    fn open_input(&self, key: &PortKey, sink: InputSink) -> Result<(PortKey, Box<dyn InputConnection>), MidiIoError>;
    /// Opens the output `key` names; returns the key completed with the port's id.
    fn open_output(&self, key: &PortKey) -> Result<(PortKey, Box<dyn OutputConnection>), MidiIoError>;
}

/// midir with this platform's default API.
pub(crate) struct Midir {
    pub(crate) client_name: String,
}

struct MidirInput(#[allow(dead_code)] midir::MidiInputConnection<InputSink>);
impl InputConnection for MidirInput {}

struct MidirOutput(midir::MidiOutputConnection);
impl OutputConnection for MidirOutput {
    fn send(&mut self, message: &[u8]) -> Result<(), MidiIoError> {
        self.0.send(message).map_err(|e| MidiIoError::Send(e.to_string()))
    }
}

impl Midir {
    fn input(&self) -> Result<midir::MidiInput, MidiIoError> {
        let mut input = midir::MidiInput::new(&self.client_name).map_err(|e| MidiIoError::Backend(e.to_string()))?;
        // Everything reaches the sink, which filters and counts (SysEx, active sensing).
        input.ignore(midir::Ignore::None);
        Ok(input)
    }

    fn output(&self) -> Result<midir::MidiOutput, MidiIoError> {
        midir::MidiOutput::new(&self.client_name).map_err(|e| MidiIoError::Backend(e.to_string()))
    }
}

/// Ports in order, and each one's index into midir's list; a port whose name cannot be read (it
/// vanished mid-enumeration) is skipped. Ids are only trusted on WinMM, where midir's id is the
/// interface path; elsewhere (ALSA `client:port` changes between runs) they are left empty and
/// identity falls back to name plus ordinal. midir's WinMM ids carry a trailing NUL from the
/// driver's buffer, trimmed here; the software synth has an empty id and so uses the fallback.
fn raw_of<P>(ports: &[P], name: impl Fn(&P) -> Option<String>, id: impl Fn(&P) -> String) -> (Vec<RawPort>, Vec<usize>) {
    let stable = BackendId::system() == BackendId::WinMm;
    let mut raw = Vec::with_capacity(ports.len());
    let mut indices = Vec::with_capacity(ports.len());
    for (i, p) in ports.iter().enumerate() {
        if let Some(name) = name(p) {
            raw.push(RawPort { name, id: if stable { id(p).trim_end_matches('\0').to_owned() } else { String::new() } });
            indices.push(i);
        }
    }
    (raw, indices)
}

/// The key `key` names, completed with the id of the port it resolved to.
fn completed(key: &PortKey, raw: Option<&RawPort>) -> PortKey {
    PortKey { id: raw.map(|r| r.id.clone()).unwrap_or_default(), ..key.clone() }
}

impl Backend for Midir {
    fn id(&self) -> BackendId {
        BackendId::system()
    }

    fn ports(&self, direction: Direction) -> Result<Vec<RawPort>, MidiIoError> {
        Ok(match direction {
            Direction::Input => {
                let input = self.input()?;
                raw_of(&input.ports(), |p| input.port_name(p).ok(), midir::MidiInputPort::id).0
            }
            Direction::Output => {
                let output = self.output()?;
                raw_of(&output.ports(), |p| output.port_name(p).ok(), midir::MidiOutputPort::id).0
            }
        })
    }

    fn open_input(&self, key: &PortKey, sink: InputSink) -> Result<(PortKey, Box<dyn InputConnection>), MidiIoError> {
        let input = self.input()?;
        let ports = input.ports();
        let (raw, indices) = raw_of(&ports, |p| input.port_name(p).ok(), midir::MidiInputPort::id);
        let at = resolve(&raw, key).ok_or_else(|| MidiIoError::PortNotFound(key.clone()))?;
        let port = indices.get(at).and_then(|&i| ports.get(i)).ok_or_else(|| MidiIoError::PortNotFound(key.clone()))?;
        let full = completed(key, raw.get(at));
        let connection = input
            .connect(port, &self.client_name, |time_us, bytes, sink: &mut InputSink| sink.push(time_us, bytes), sink)
            .map_err(|e| MidiIoError::Open { key: key.clone(), reason: e.to_string() })?;
        Ok((full, Box::new(MidirInput(connection))))
    }

    fn open_output(&self, key: &PortKey) -> Result<(PortKey, Box<dyn OutputConnection>), MidiIoError> {
        let output = self.output()?;
        let ports = output.ports();
        let (raw, indices) = raw_of(&ports, |p| output.port_name(p).ok(), midir::MidiOutputPort::id);
        let at = resolve(&raw, key).ok_or_else(|| MidiIoError::PortNotFound(key.clone()))?;
        let port = indices.get(at).and_then(|&i| ports.get(i)).ok_or_else(|| MidiIoError::PortNotFound(key.clone()))?;
        let full = completed(key, raw.get(at));
        let connection = output.connect(port, &self.client_name).map_err(|e| MidiIoError::Open { key: key.clone(), reason: e.to_string() })?;
        Ok((full, Box::new(MidirOutput(connection))))
    }
}
