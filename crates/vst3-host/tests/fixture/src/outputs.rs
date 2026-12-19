//! The multi-output instrument (feature `outputs`, ADR 0068 installment M3): "Fixture Multi Out", a
//! single-component instrument (the component is its own edit controller) like a hosted drum
//! instrument with several outputs.
//!
//! Its audio output buses: bus 0 "Main" (stereo, main), bus 1 "Snare" (mono, auxiliary), bus 2
//! "Hat" (stereo, auxiliary, flagged active by default) and bus 3 "Tom" (stereo, auxiliary); no
//! audio input, one event input. Every sample of an active bus is its level: Main 1, Snare 2,
//! Hat 3, Tom 4. Like instruments that do so, it returns the sound of every extra bus the host left
//! inactive to the main bus: Main plays 1 plus the levels of the inactive extra buses (10 with none
//! active), so a test reads off Main which buses the host activated.
//!
//! It holds the host to the contract, as the bus-limit classes do: `setBusArrangements` must carry
//! one arrangement per declared bus; one that asks an extra bus for another width than it declares
//! is a violation (the host must never change an extra output's width); `activateBus` while active
//! is a violation; `process` while inactive, with more buses than declared, without an activated
//! bus, or with a bus's channel count differing from its arrangement is a violation. After a
//! violation every `process` answers `kResultFalse` and writes nothing.
//!
//! Test controls, through the component state (`;`-separated commands in a `setState`):
//! `layout:<n>` keeps the first `n` extra buses (0 to 3) and asks the host to re-read its buses
//! (`restartComponent(kIoChanged)`); `refuse:<i>` refuses to activate bus `i` from then on;
//! `quiet:<i>` makes bus `i` write 9 into its buffers and flag every channel silent (the host must
//! read silence); `latency:<n>` reports `n` samples from the next activation. `getState` writes
//! `activations=<n>;active=<bits>;violation=<what or none>;`: how many times the host activated it,
//! the extra buses active now (bit per bus), and the first contract violation.

use super::*;
use std::sync::Mutex;

pub(crate) const MULTI_OUT_CID: TUID = uid(0x5C0A1F00, 0x11112222, 0x33334444, 0x55556666);

/// Each bus's name, width and level, in bus order.
const BUSES: [(&str, i32, f32); 4] = [("Main", 2, 1.0), ("Snare", 1, 2.0), ("Hat", 2, 3.0), ("Tom", 2, 4.0)];
/// Bus 2 carries `kDefaultActive` (transit activates by route, not by this flag).
const DEFAULT_ACTIVE: i32 = 2;

fn arrangement_of(channels: i32) -> SpeakerArrangement {
    if channels == 1 { SpeakerArr::kMono } else { SpeakerArr::kStereo }
}

struct State {
    active: bool,
    /// Audio output buses the host activated.
    on: [bool; 4],
    /// Extra buses declared (0 to 3).
    extra: usize,
    refuse: u32,
    quiet: u32,
    activations: u32,
    latency: u32,
    next_latency: u32,
    violation: Option<&'static str>,
}

pub(crate) struct MultiOut {
    state: Mutex<State>,
    handler: AtomicPtr<IComponentHandler>,
    _live: Live,
}

impl Class for MultiOut {
    type Interfaces = (IComponent, IAudioProcessor, IEditController);
}

pub(crate) fn create(cid: &TUID) -> Option<vst3::ComPtr<FUnknown>> {
    if *cid != MULTI_OUT_CID {
        return None;
    }
    let state = State { active: false, on: [false; 4], extra: 3, refuse: 0, quiet: 0, activations: 0, latency: 0, next_latency: 0, violation: None };
    ComWrapper::new(MultiOut { state: Mutex::new(state), handler: AtomicPtr::new(std::ptr::null_mut()), _live: Live::new(&OBJECTS) })
        .to_com_ptr::<FUnknown>()
}

impl MultiOut {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn outs(&self) -> i32 {
        1 + self.state().extra as i32
    }

    fn command(&self, line: &str) {
        let (verb, arg) = line.split_once(':').unwrap_or((line, ""));
        let n: u32 = arg.parse().unwrap_or(0);
        match verb {
            "layout" => {
                self.state().extra = (n as usize).min(3);
                if let Some(h) = unsafe { ComRef::from_raw(self.handler.load(Ordering::SeqCst)) } {
                    unsafe { h.restartComponent(RestartFlags_::kIoChanged as i32) };
                }
            }
            "refuse" => self.state().refuse |= 1 << n.min(31),
            "quiet" => self.state().quiet |= 1 << n.min(31),
            "latency" => self.state().next_latency = n,
            _ => {}
        }
    }
}

impl IPluginBaseTrait for MultiOut {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for MultiOut {
    unsafe fn getControllerClassId(&self, _class_id: *mut TUID) -> tresult {
        kNotImplemented
    }
    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, media: MediaType, dir: BusDirection) -> i32 {
        let output = dir == BusDirections_::kOutput as BusDirection;
        if media == MediaTypes_::kAudio as MediaType {
            if output { self.outs() } else { 0 }
        } else {
            i32::from(media == MediaTypes_::kEvent as MediaType && !output)
        }
    }
    unsafe fn getBusInfo(&self, media: MediaType, dir: BusDirection, index: i32, bus: *mut BusInfo) -> tresult {
        // SAFETY: forwarded from the host's own call.
        if index < 0 || index >= unsafe { self.getBusCount(media, dir) } {
            return kInvalidArgument;
        }
        // SAFETY: the host passes a writable BusInfo.
        let b = unsafe { &mut *bus };
        b.mediaType = media;
        b.direction = dir;
        if media == MediaTypes_::kAudio as MediaType {
            let (name, channels, _) = BUSES[index as usize];
            b.channelCount = channels;
            copy_c16(name, &mut b.name);
            b.busType = if index == 0 { BusTypes_::kMain } else { BusTypes_::kAux } as BusType;
            b.flags = if index == 0 || index == DEFAULT_ACTIVE { BusInfo_::BusFlags_::kDefaultActive as u32 } else { 0 };
        } else {
            b.channelCount = 16;
            copy_c16("Notes In", &mut b.name);
            b.busType = BusTypes_::kMain as BusType;
            b.flags = BusInfo_::BusFlags_::kDefaultActive as u32;
        }
        kResultOk
    }
    unsafe fn getRoutingInfo(&self, _i: *mut RoutingInfo, _o: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn activateBus(&self, media: MediaType, dir: BusDirection, index: i32, state: TBool) -> tresult {
        if media != MediaTypes_::kAudio as MediaType {
            return kResultOk;
        }
        let outs = self.outs();
        let mut st = self.state();
        if st.active {
            st.violation.get_or_insert("activateBus while active");
            return kResultFalse;
        }
        if dir != BusDirections_::kOutput as BusDirection || index < 0 || index >= outs {
            st.violation.get_or_insert("activateBus past the declared buses");
            return kInvalidArgument;
        }
        if state != 0 && st.refuse & (1 << index) != 0 {
            return kResultFalse;
        }
        st.on[index as usize] = state != 0;
        kResultOk
    }
    unsafe fn setActive(&self, state: TBool) -> tresult {
        let mut st = self.state();
        st.active = state != 0;
        if state != 0 {
            st.activations += 1;
            st.latency = st.next_latency;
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
        let text = {
            let st = self.state();
            let bits = st.on.iter().enumerate().skip(1).filter(|(_, on)| **on).fold(0u32, |m, (i, _)| m | 1 << i);
            format!("activations={};active={bits};violation={};", st.activations, st.violation.unwrap_or("none"))
        };
        let mut bytes = text.into_bytes();
        let mut n = 0;
        // SAFETY: `bytes` is readable for its length; `n` is a local.
        unsafe { s.write(bytes.as_mut_ptr().cast(), bytes.len() as i32, &mut n) }
    }
}

impl IAudioProcessorTrait for MultiOut {
    unsafe fn setBusArrangements(&self, _inputs: *mut SpeakerArrangement, n_in: i32, outputs: *mut SpeakerArrangement, n_out: i32) -> tresult {
        let outs = self.outs();
        if n_in != 0 || n_out != outs || outputs.is_null() {
            // The arrays' lengths cannot be trusted: not read (`inputs` included).
            self.state().violation.get_or_insert("setBusArrangements without one arrangement per declared bus");
            return kResultFalse;
        }
        for i in 0..outs {
            // SAFETY: the host passes exactly the declared count (checked above).
            let asked = unsafe { *outputs.add(i as usize) };
            let own = arrangement_of(BUSES[i as usize].1);
            if asked != own {
                if i > 0 {
                    self.state().violation.get_or_insert("setBusArrangements asked an extra output for another width");
                }
                // The main bus holds its stereo layout: anything else keeps its own.
                return kResultFalse;
            }
        }
        kResultTrue
    }
    unsafe fn getBusArrangement(&self, dir: BusDirection, index: i32, arr: *mut SpeakerArrangement) -> tresult {
        if dir != BusDirections_::kOutput as BusDirection || index < 0 || index >= self.outs() {
            return kInvalidArgument;
        }
        // SAFETY: the host passes a writable SpeakerArrangement.
        unsafe { *arr = arrangement_of(BUSES[index as usize].1) };
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == SymbolicSampleSizes_::kSample32 as i32 { kResultOk } else { kNotImplemented }
    }
    unsafe fn getLatencySamples(&self) -> u32 {
        self.state().latency
    }
    unsafe fn setupProcessing(&self, _setup: *mut ProcessSetup) -> tresult {
        kResultOk
    }
    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        // SAFETY: the host passes a valid ProcessData for this call.
        let d = unsafe { &mut *data };
        let outs = self.outs();
        let mut st = self.state();
        let check = || -> Result<(), &'static str> {
            if !st.active {
                return Err("process while inactive");
            }
            if d.numOutputs < 0 || d.numOutputs > outs {
                return Err("more buses passed than declared");
            }
            if st.on.iter().take(outs as usize).skip(d.numOutputs as usize).any(|&on| on) {
                return Err("an activated bus is missing from the process data");
            }
            if d.numOutputs > 0 && d.outputs.is_null() {
                return Err("no bus table");
            }
            for i in 0..d.numOutputs {
                // SAFETY: index below the host's own count.
                let b = unsafe { &*d.outputs.add(i as usize) };
                if b.numChannels != BUSES[i as usize].1 {
                    return Err("channel count differs from the arrangement");
                }
                // SAFETY: plain union read of the pointer field the host set.
                if b.numChannels > 0 && unsafe { b.__field0.channelBuffers32 }.is_null() {
                    return Err("no channel table");
                }
            }
            Ok(())
        };
        if let Err(v) = check() {
            st.violation.get_or_insert(v);
        }
        if st.violation.is_some() {
            return kResultFalse;
        }
        let frames = d.numSamples.max(0) as usize;
        let returned: f32 = (1..outs as usize).filter(|&i| !st.on[i]).map(|i| BUSES[i].2).sum();
        for bus in 0..d.numOutputs.max(0) as usize {
            let level = if bus == 0 { BUSES[0].2 + returned } else { BUSES[bus].2 };
            let quiet = st.quiet & (1 << bus) != 0;
            // SAFETY: validated above: at most the declared buses, each with its declared channels
            // and a channel table of that many pointers to `frames` samples.
            let b = unsafe { &mut *d.outputs.add(bus) };
            for out in unsafe { channels(b, frames) } {
                out.fill(if quiet {
                    9.0
                } else if st.on[bus] || bus == 0 {
                    level
                } else {
                    0.0
                });
            }
            b.silenceFlags = if quiet { u64::MAX } else { 0 };
        }
        kResultOk
    }
    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}

impl IEditControllerTrait for MultiOut {
    unsafe fn setComponentState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getParameterCount(&self) -> i32 {
        0
    }
    unsafe fn getParameterInfo(&self, _index: i32, _info: *mut ParameterInfo) -> tresult {
        kInvalidArgument
    }
    unsafe fn getParamStringByValue(&self, _id: u32, _n: f64, _s: *mut String128) -> tresult {
        kInvalidArgument
    }
    unsafe fn getParamValueByString(&self, _id: u32, _s: *mut TChar, _v: *mut f64) -> tresult {
        kInvalidArgument
    }
    unsafe fn normalizedParamToPlain(&self, _id: u32, n: f64) -> f64 {
        n
    }
    unsafe fn plainParamToNormalized(&self, _id: u32, v: f64) -> f64 {
        v
    }
    unsafe fn getParamNormalized(&self, _id: u32) -> f64 {
        0.0
    }
    unsafe fn setParamNormalized(&self, _id: u32, _v: f64) -> tresult {
        kResultOk
    }
    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        self.handler.store(handler, Ordering::SeqCst);
        kResultOk
    }
    unsafe fn createView(&self, _name: FIDString) -> *mut IPlugView {
        std::ptr::null_mut()
    }
}
