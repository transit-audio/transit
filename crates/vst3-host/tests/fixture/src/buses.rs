//! The bus-limit classes (feature `buses`, #298): strict contract fixtures for the host's audio
//! bus negotiation and tables.
//!
//! Each declares a fixed audio bus layout (bus 0 of each direction main, the stereo others
//! auxiliary),
//! one event input bus and no event output, and holds that layout: `setBusArrangements` is
//! accepted only with one arrangement per DECLARED bus (the VST3 contract) and only when every
//! arrangement asked is the one the bus already has; a call with other counts is recorded as a
//! violation and its arrays are not read. The `info` classes answer no `getBusArrangement`, so the
//! host must take their channel counts from `BusInfo` (one reports 65 channels, one -2).
//!
//! Before it dereferences any buffer, `process` checks what the host did: the component is
//! active, the negotiation was never broken, at most the declared buses are passed, every bus the
//! host left out was never activated, and each bus passed carries its declared channel count and a
//! channel table. A violation is answered with `kResultFalse` and nothing is read or written. When
//! the contract holds, it writes `bus + 1` into every channel of each output bus.
//!
//! Test controls, through the component state: a `setState` holds `;`-separated commands,
//! `fail:in:<i>` or `fail:out:<i>` (that audio bus answers neither `getBusArrangement` nor
//! `getBusInfo` from now on) and `readable` (every bus answers again); `getState` writes
//! `activations=<n>`, how many times the host called `setActive(1)`, so a test can tell a refusal
//! made before activation from a component that was activated.

use super::*;
use std::sync::Mutex;

/// One direction of a layout: `buses` buses of `channels` channels, then (when `extra != 0`) one
/// more bus of `extra` channels.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Dir {
    pub buses: i32,
    pub channels: i32,
    pub extra: i32,
}

impl Dir {
    const NONE: Dir = Dir { buses: 0, channels: 0, extra: 0 };
    const MAIN_STEREO: Dir = Dir { buses: 1, channels: 2, extra: 0 };

    fn count(self) -> i32 {
        self.buses + i32::from(self.extra != 0)
    }

    /// The channels of bus `index` (as `BusInfo` reports them); `None` past the last bus.
    fn channels_of(self, index: i32) -> Option<i32> {
        if (0..self.buses).contains(&index) {
            Some(self.channels)
        } else if index == self.buses && self.extra != 0 {
            Some(self.extra)
        } else {
            None
        }
    }
}

/// A class's audio buses in both directions; `info`: it answers no `getBusArrangement`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Layout {
    pub ins: Dir,
    pub outs: Dir,
    pub info: bool,
}

impl Layout {
    fn dir(self, dir: BusDirection) -> Dir {
        if dir == BusDirections_::kInput as BusDirection { self.ins } else { self.outs }
    }
}

const fn outs(buses: i32, channels: i32, extra: i32) -> Layout {
    Layout { ins: Dir::NONE, outs: Dir { buses, channels, extra }, info: false }
}
const fn ins(buses: i32, channels: i32, extra: i32) -> Layout {
    Layout { ins: Dir { buses, channels, extra }, outs: Dir::MAIN_STEREO, info: false }
}
const fn both(buses: i32, channels: i32) -> Layout {
    Layout { ins: Dir { buses, channels, extra: 0 }, outs: Dir { buses, channels, extra: 0 }, info: false }
}
const fn info_outs(channels: i32) -> Layout {
    Layout { ins: Dir::NONE, outs: Dir { buses: 1, channels, extra: 0 }, info: true }
}

const fn cid(n: u32) -> TUID {
    uid(0x5C0A1E00 + n, 0x11112222, 0x33334444, 0x55556666)
}

/// Every class of the set: class id, name and layout.
pub(crate) const CLASSES: [(TUID, &str, Layout); 13] = [
    (cid(0), "Fixture Buses 32", outs(32, 2, 0)),
    (cid(1), "Fixture Buses 64", outs(64, 2, 0)),
    (cid(2), "Fixture Buses 65", outs(65, 2, 0)),
    (cid(3), "Fixture Buses In 65", ins(65, 2, 0)),
    (cid(4), "Fixture Buses 1025", outs(1025, 0, 0)),
    (cid(5), "Fixture Budget 1024", outs(16, 64, 0)),
    (cid(6), "Fixture Budget 1025", outs(16, 64, 1)),
    (cid(7), "Fixture Budget In 1024", ins(16, 64, 0)),
    (cid(8), "Fixture Budget In 1025", ins(16, 64, 1)),
    (cid(9), "Fixture Info 64 Channels", info_outs(64)),
    (cid(10), "Fixture Info 65 Channels", info_outs(65)),
    (cid(11), "Fixture Info Negative Channels", info_outs(-2)),
    // Two stereo buses each way; a bus can be made unreadable (see the module docs).
    (cid(12), "Fixture Buses Query", both(2, 2)),
];

/// The speaker arrangement of `channels` channels: one bit per speaker (stereo is L and R).
fn arrangement_of(channels: i32) -> SpeakerArrangement {
    match u32::try_from(channels) {
        Ok(c) if c < 64 => (1u64 << c) - 1,
        Ok(_) => u64::MAX,
        Err(_) => 0,
    }
}

#[derive(Default)]
struct State {
    active: bool,
    /// A host call that broke the contract (the first one), reported by every later `process`.
    violation: Option<&'static str>,
    /// Audio buses the host activated, per direction (inputs, outputs).
    on: [Vec<bool>; 2],
    /// The audio bus that answers no layout query: `(side, index)` (0 inputs, 1 outputs).
    unreadable: Option<(usize, i32)>,
    /// `setActive(1)` calls.
    activations: u32,
}

pub(crate) struct Buses {
    layout: Layout,
    state: Mutex<State>,
    _live: Live,
}

impl Class for Buses {
    type Interfaces = (IComponent, IAudioProcessor);
}

/// The object for one of this set's classes; `None` for any other class id.
pub(crate) fn create(id: &TUID) -> Option<vst3::ComPtr<FUnknown>> {
    let &(_, _, layout) = CLASSES.iter().find(|(c, _, _)| c == id)?;
    let n = |d: Dir| vec![false; usize::try_from(d.count()).unwrap_or(0)];
    let state = State { on: [n(layout.ins), n(layout.outs)], ..State::default() };
    ComWrapper::new(Buses { layout, state: Mutex::new(state), _live: Live::new(&OBJECTS) }).to_com_ptr::<FUnknown>()
}

fn side(dir: BusDirection) -> usize {
    usize::from(dir != BusDirections_::kInput as BusDirection)
}

impl Buses {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn violate(&self, what: &'static str) {
        self.state().violation.get_or_insert(what);
    }

    /// Audio bus `index` of `dir` answers no layout query (a test control).
    fn unreadable(&self, dir: BusDirection, index: i32) -> bool {
        self.state().unreadable == Some((side(dir), index))
    }

    fn command(&self, line: &str) {
        let mut st = self.state();
        match line.split(':').collect::<Vec<_>>().as_slice() {
            ["readable"] => st.unreadable = None,
            ["fail", dir @ ("in" | "out"), index] => {
                if let Ok(i) = index.parse() {
                    st.unreadable = Some((usize::from(*dir == "out"), i));
                }
            }
            _ => {}
        }
    }

    /// The contract check of `process` (see the module docs), before any buffer is touched.
    ///
    /// # Safety
    /// Each bus array of `d` holds at least the count the host put beside it (the host's own claim,
    /// the only thing taken on trust).
    unsafe fn check(&self, d: &ProcessData) -> Result<(), &'static str> {
        let st = self.state();
        if let Some(v) = st.violation {
            return Err(v);
        }
        if !st.active {
            return Err("process while inactive");
        }
        for (dir, num, table) in [(BusDirections_::kInput, d.numInputs, d.inputs), (BusDirections_::kOutput, d.numOutputs, d.outputs)] {
            let layout = self.layout.dir(dir as BusDirection);
            if num < 0 || num > layout.count() {
                return Err("more buses passed than declared");
            }
            if st.on[side(dir as BusDirection)].iter().skip(num as usize).any(|&on| on) {
                return Err("an activated bus is missing from the process data");
            }
            if num > 0 && table.is_null() {
                return Err("no bus table");
            }
            for i in 0..num {
                // SAFETY: index below the host's own count.
                let b = unsafe { &*table.add(i as usize) };
                if Some(b.numChannels) != layout.channels_of(i) {
                    return Err("channel count differs from the declared one");
                }
                // SAFETY: plain union read of the pointer field the host set.
                if b.numChannels > 0 && unsafe { b.__field0.channelBuffers32 }.is_null() {
                    return Err("no channel table");
                }
            }
        }
        Ok(())
    }
}

impl IPluginBaseTrait for Buses {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for Buses {
    unsafe fn getControllerClassId(&self, _class_id: *mut TUID) -> tresult {
        kNotImplemented
    }
    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, media: MediaType, dir: BusDirection) -> i32 {
        if media == MediaTypes_::kAudio as MediaType {
            self.layout.dir(dir).count()
        } else {
            i32::from(media == MediaTypes_::kEvent as MediaType && dir == BusDirections_::kInput as BusDirection)
        }
    }
    unsafe fn getBusInfo(&self, media: MediaType, dir: BusDirection, index: i32, bus: *mut BusInfo) -> tresult {
        // SAFETY: forwarded from the host's own call.
        if index < 0 || index >= unsafe { self.getBusCount(media, dir) } {
            return kInvalidArgument;
        }
        if media == MediaTypes_::kAudio as MediaType && self.unreadable(dir, index) {
            return kResultFalse;
        }
        // SAFETY: the host passes a writable BusInfo.
        let b = unsafe { &mut *bus };
        b.mediaType = media;
        b.direction = dir;
        if media == MediaTypes_::kAudio as MediaType {
            b.channelCount = self.layout.dir(dir).channels_of(index).unwrap_or(0);
            copy_c16(if index == 0 { "Main" } else { "Aux" }, &mut b.name);
            // Auxiliary buses are stereo; a wider extra bus is reported main, so the host finds no
            // sidechain to negotiate among the budget layouts' buses.
            let aux = index > 0 && b.channelCount == 2;
            b.busType = if aux { BusTypes_::kAux } else { BusTypes_::kMain } as BusType;
        } else {
            b.channelCount = 16;
            copy_c16("Notes In", &mut b.name);
            b.busType = BusTypes_::kMain as BusType;
        }
        b.flags = 0;
        kResultOk
    }
    unsafe fn getRoutingInfo(&self, _i: *mut RoutingInfo, _o: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn activateBus(&self, media: MediaType, dir: BusDirection, index: i32, state: TBool) -> tresult {
        if media != MediaTypes_::kAudio as MediaType {
            return kResultOk;
        }
        let mut st = self.state();
        if st.active {
            st.violation.get_or_insert("activateBus while active");
            return kResultFalse;
        }
        match usize::try_from(index).ok().and_then(|i| st.on[side(dir)].get_mut(i)) {
            Some(on) => {
                *on = state != 0;
                kResultOk
            }
            None => {
                st.violation.get_or_insert("activateBus past the declared buses");
                kInvalidArgument
            }
        }
    }
    unsafe fn setActive(&self, state: TBool) -> tresult {
        let mut st = self.state();
        st.active = state != 0;
        if state != 0 {
            st.activations += 1;
        }
        kResultOk
    }
    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        // SAFETY: the host's stream, live for this call.
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else { return kInvalidArgument };
        let mut text = Vec::new();
        let mut buf = [0u8; 256];
        loop {
            let mut n = 0;
            // SAFETY: `buf` is writable for its length; `n` is a local.
            if unsafe { s.read(buf.as_mut_ptr().cast(), buf.len() as i32, &mut n) } != kResultOk || n <= 0 {
                break;
            }
            text.extend_from_slice(&buf[..n as usize]);
        }
        for line in String::from_utf8_lossy(&text).split(';') {
            self.command(line.trim());
        }
        kResultOk
    }
    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        // SAFETY: the host's stream, live for this call.
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else { return kInvalidArgument };
        let mut text = format!("activations={}", self.state().activations).into_bytes();
        let mut n = 0;
        // SAFETY: `text` is readable for its length; `n` is a local.
        unsafe { s.write(text.as_mut_ptr().cast(), text.len() as i32, &mut n) }
    }
}

impl IAudioProcessorTrait for Buses {
    unsafe fn setBusArrangements(&self, inputs: *mut SpeakerArrangement, n_in: i32, outputs: *mut SpeakerArrangement, n_out: i32) -> tresult {
        let l = self.layout;
        if n_in != l.ins.count() || n_out != l.outs.count() {
            // The arrays' lengths cannot be trusted: not read.
            self.violate("setBusArrangements without one arrangement per declared bus");
            return kResultFalse;
        }
        for (table, d) in [(inputs, l.ins), (outputs, l.outs)] {
            if d.count() > 0 && table.is_null() {
                self.violate("setBusArrangements without an arrangement table");
                return kResultFalse;
            }
            for i in 0..d.count() {
                // SAFETY: the host passes exactly the declared count (checked above).
                let asked = unsafe { *table.add(i as usize) };
                // It holds its layout: anything else keeps its own (kResultFalse, as the SDK allows).
                if l.info || asked != arrangement_of(d.channels_of(i).unwrap_or(0)) {
                    return kResultFalse;
                }
            }
        }
        kResultTrue
    }
    unsafe fn getBusArrangement(&self, dir: BusDirection, index: i32, arr: *mut SpeakerArrangement) -> tresult {
        let Some(c) = self.layout.dir(dir).channels_of(index).filter(|_| !self.layout.info && !self.unreadable(dir, index)) else {
            return kResultFalse;
        };
        // SAFETY: the host passes a writable SpeakerArrangement.
        unsafe { *arr = arrangement_of(c) };
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == SymbolicSampleSizes_::kSample32 as i32 { kResultOk } else { kNotImplemented }
    }
    unsafe fn getLatencySamples(&self) -> u32 {
        0
    }
    unsafe fn setupProcessing(&self, _setup: *mut ProcessSetup) -> tresult {
        kResultOk
    }
    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        // SAFETY: the host passes a valid ProcessData for this call.
        let d = unsafe { &*data };
        // SAFETY: the same contract; the check reads nothing past the host's own counts.
        if unsafe { self.check(d) }.is_err() {
            return kResultFalse;
        }
        let frames = d.numSamples.max(0) as usize;
        for bus in 0..d.numOutputs.max(0) as usize {
            // SAFETY: validated above: at most the declared buses, each with its declared channels
            // and a channel table of that many pointers to `frames` samples.
            for out in unsafe { channels(&*d.outputs.add(bus), frames) } {
                out.fill((bus + 1) as f32);
            }
        }
        kResultOk
    }
    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}
