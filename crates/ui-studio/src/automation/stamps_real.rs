//! A real mix and the real interface, for #614's confirmed writes (review of steps 4.2 and 4.2b,
//! "the real-writer adapter"): a `MixEngine` renders the session the interface publishes, block by
//! block, at positions and block sizes the test chooses, with the writing track's stage `own`
//! samples behind its source (an insert reporting that latency) and Main's padding set by another
//! track's insert (`other`); the test presents output ordinals, discards them (a Locate) and stops
//! (the engine's reset) as a Player would; every published report goes to the interface's write
//! pass, which writes the lane. What the interface wrote is read at its write boundary
//! (`Stamps::written`, every successful point creation, unmerged) and in the lane's final curve.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::automation::stamps::PointId;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use transit_mix::{
    DeviceGeneration, MixEngine, PlanCompiler, PlanGeneration, PlanLimits, RenderTarget, StampKind, StampLane, WriteStamp, WriteStamps,
    create_instance,
};
use transit_model::Session;

/// The largest block.
pub(super) const MAXB: usize = 512;
/// The old curve's value everywhere (the pass writes other values).
pub(super) const OLD: f32 = -20.0;
/// The old curve's ends: one value between them.
pub(super) const FAR: i64 = 50_000_000;
const OWN: &str = "test.latent.own";
const OTHER: &str = "test.latent.other";

/// An insert that only reports a latency, read each block as the mix reads any insert's.
struct Fig(Arc<AtomicUsize>);

impl transit_dsp::Plugin for Fig {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        &transit_dsp::plugins::texture::TEXTURE_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, _: &mut [Vec<f32>], _: usize) {}
    fn latency(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

/// One rendered block: its render ordinals, the position it played, the figures in force and the
/// session it rendered (its tempo map, the lanes it names), and the values the test rode into it.
#[derive(Clone)]
pub(super) struct Blk {
    pub(super) k0: i64,
    pub(super) n: usize,
    pub(super) pos: i64,
    pub(super) own: usize,
    pub(super) other: usize,
    pub(super) s: Arc<Session>,
    pub(super) vol: f32,
    pub(super) mute: bool,
}

impl Blk {
    pub(super) fn names(&self, w: TrackId, p: &AutoParam) -> bool {
        self.s.track(w).is_some_and(|t| t.mixer.writing.contains(p))
    }
}

/// A real mix fed the interface's published session, with the writing track `w`.
pub(super) struct Real {
    pub(super) eng: MixEngine,
    comp: PlanCompiler,
    issued: u64,
    rx: WriteStamps,
    published: Option<Arc<Session>>,
    /// The render ordinal of the next block.
    pub(super) k: i64,
    /// Every report published, in order.
    pub(super) got: Vec<WriteStamp>,
    pub(super) own: Arc<AtomicUsize>,
    pub(super) other: Arc<AtomicUsize>,
    pub(super) w: TrackId,
    pub(super) blocks: Vec<Blk>,
    /// The presentation frontier, and the frontier when each block was rendered.
    pub(super) presented: i64,
    pub(super) presenting: Vec<(i64, i64)>,
    /// The output ordinals discarded by Locates `[from, to)`.
    pub(super) discards: Vec<(i64, i64)>,
    /// The frontier at the Stop, once stopped.
    pub(super) stopped: Option<i64>,
    vol: f32,
    mute: bool,
    /// Every ride touches Volume (Latch and Touch modes).
    touch_volume: bool,
}

impl Real {
    /// The interface plays a Write pass on a new audio track W from the heard sample `floor`
    /// (ordinal and position), with an old curve of [`OLD`] on its Volume and muted on its Mute (a pass's points differ from both);
    /// another track C carries the padding insert. Every interface seam that would stop at a second
    /// write, a refusal or a boundary below its run counts instead (they are measured).
    pub(super) fn new(t: &mut T, floor: i64, ticks: bool) -> Real {
        Real::with_mode(t, floor, ticks, "write", &[])
    }

    /// [`Real::new`] in automation `mode` ("write", "latch" or "touch"; outside Write every ride
    /// touches Volume, as a held fader does), with the extra old Volume points `old` on the curve
    /// before the pass.
    pub(super) fn with_mode(t: &mut T, floor: i64, ticks: bool, mode: &str, old: &[(i64, f32)]) -> Real {
        let st = &mut t.app.auto.stamps;
        st.seam = true;
        st.seam_again = true;
        st.seam_refuse = true;
        st.seam_behind = true;
        t.app.ui.thin_after_write = false;
        let w = t.track("audio", "W");
        let c = t.track("audio", "C");
        {
            let s = t.app.engine.session_mut();
            s.edit.delay_compensation = true;
            s.edit.click = false;
            s.track_mut(w).unwrap().mixer.inserts[0] = Some(transit_model::Insert::new(OWN));
            s.track_mut(c).unwrap().mixer.inserts[0] = Some(transit_model::Insert::new(OTHER));
            s.track_mut(w).unwrap().ticks_timebase = ticks;
        }
        for at in [1, FAR] {
            set_point(t, w, at, OLD);
            t.app.run("automation.set_point", json!({"track": w.0, "param": "mute", "at": at, "value": 1.0})).unwrap();
        }
        for &(at, v) in old {
            set_point(t, w, at, v);
        }
        t.app.heard.seam =
            Some(crate::host::heard::Heard { position: floor, time: floor, approximate: false, playing: true, generation: 1, ordinal: Some(floor) });
        t.app.run("mix.automation_mode", json!({"tracks": [w.0], "mode": mode})).unwrap();
        t.frames(2);
        t.key("Space");
        assert!(t.app.is_playing());
        t.still(1);
        assert_eq!(t.app.engine.session().write_floor, floor);
        let target = RenderTarget { device: DeviceGeneration(1), sample_rate: 48_000, max_block: MAXB as u32, out_channels: 0, in_channels: 0 };
        let mut eng = MixEngine::realtime(target);
        let rx = eng.write_stamps();
        eng.confirm_write_stamps(true);
        Real {
            eng,
            comp: PlanCompiler::new(target, PlanLimits::default()),
            issued: 0,
            rx,
            published: None,
            k: 0,
            got: Vec::new(),
            own: Arc::default(),
            other: Arc::default(),
            w,
            blocks: Vec::new(),
            presented: 0,
            presenting: Vec::new(),
            discards: Vec::new(),
            stopped: None,
            vol: 0.0,
            mute: false,
            touch_volume: mode != "write",
        }
    }

    /// Compiles and adopts `s` when it is not the session last adopted.
    fn publish(&mut self, s: Arc<Session>) {
        if self.published.as_ref().is_some_and(|p| Arc::ptr_eq(p, &s)) {
            return;
        }
        self.issued += 1;
        let sr = s.sample_rate.as_f64() as f32;
        let (own, other) = (Arc::clone(&self.own), Arc::clone(&self.other));
        let mut make = |spec: &transit_mix::InstanceSpec, _: transit_mix::SlotGen| {
            let fig = match spec.id.as_str() {
                OWN => &own,
                OTHER => &other,
                _ => return create_instance(&spec.id, spec.state.as_deref(), sr, MAXB, spec.ch),
            };
            Some(transit_mix::NewInstance { plugin: Box::new(Fig(Arc::clone(fig))), refused_state: false })
        };
        let mut env = self.comp.compile(Arc::clone(&s), self.comp.active(), PlanGeneration::from_raw(self.issued), &mut make).unwrap();
        assert_eq!(self.eng.adopt_plan(&mut env), transit_mix::Adoption::Adopted);
        self.comp.reclaim(env);
        self.published = Some(s);
    }

    /// The interface's move before a block: W's Volume to `vol` dB and, when `mute` is given, its
    /// Mute touched and set (a Write pass names a control while it is touched). The Volume move
    /// goes through the mixer's merged value path, as the fader's drag does in the application
    /// (`set_value_merged`: it joins the running pass's undo step); a plain `mix.volume` command
    /// would end the pass's undo gesture at every block (r13, the Undo finding). The Mute press is
    /// the strip's M button's own command (`app.run`), as the application sends it.
    pub(super) fn ride(&mut self, t: &mut T, vol: f32, mute: Option<bool>) {
        t.app.set_value_merged(crate::fine::Target::Fader(self.w), vol, None).unwrap();
        self.vol = vol;
        if self.touch_volume {
            t.app.auto.stamps.seam_touch.push((self.w, Lane::Volume));
        }
        if let Some(m) = mute {
            t.app.run("mix.mute", json!({"tracks": [self.w.0], "value": m})).unwrap();
            t.app.auto.stamps.seam_touch.push((self.w, Lane::Mute));
            self.mute = m;
        }
        t.still(1);
    }

    /// Whether the session the next block will render names `p` on W.
    pub(super) fn will_name(&self, t: &T, p: &AutoParam) -> bool {
        t.app.engine.session().track(self.w).is_some_and(|x| x.mixer.writing.contains(p))
    }

    /// One block of `n` frames of the interface's session at position `pos`.
    pub(super) fn render(&mut self, t: &mut T, n: usize, pos: i64) {
        let s = t.app.engine.session_arc();
        self.publish(Arc::clone(&s));
        let mut out = vec![vec![0.0f32; n]; self.eng.main_channels().max(2)];
        self.eng.render_active(pos, n, &mut out);
        self.presenting.push((self.k, self.presented));
        let (own, other) = (self.own.load(Ordering::Relaxed), self.other.load(Ordering::Relaxed));
        self.blocks.push(Blk { k0: self.k, n, pos, own, other, s, vol: self.vol, mute: self.mute });
        self.k += n as i64;
    }

    /// The device took the output ordinals below `q`.
    pub(super) fn present(&mut self, q: i64) {
        self.eng.presented_to(q);
        self.presented = self.presented.max(q);
    }

    /// The end of a callback: the decided reports are released and the interface takes them.
    pub(super) fn deliver(&mut self, t: &mut T) {
        self.eng.release_write_stamps();
        let mut v = Vec::new();
        self.rx.drain(&mut v);
        assert_eq!(self.rx.dropped(), 0, "nothing dropped");
        for x in v {
            self.got.push(x);
            t.app.auto.stamps.deliver(x);
        }
        t.still(1);
    }

    /// A converter restart (a Locate): what was rendered past the frontier is discarded.
    pub(super) fn locate(&mut self) {
        if self.presented < self.k {
            self.discards.push((self.presented, self.k));
        }
        self.eng.discard_unpresented();
    }

    /// The Stop: the interface stops the transport and the engine resets (the play ends, what was
    /// not presented never will be); the last reports are released and taken.
    pub(super) fn stop(&mut self, t: &mut T) {
        t.app.run("transport.stop", json!({})).unwrap();
        self.eng.reset();
        self.stopped = Some(self.presented);
        self.deliver(t);
        t.still(3);
    }

    /// A tempo edit on the document and its live adoption (ADR 0066 section 7): the plan with the
    /// new map is adopted and re-anchored where the old one would play next (`was`). Returns the
    /// position the new map plays there.
    pub(super) fn tempo(&mut self, t: &mut T, bpm: f64, was: i64) -> i64 {
        let old = Arc::clone(self.published.as_ref().unwrap());
        t.app.run("event.tempo", json!({"bpm": bpm, "at": 0})).unwrap();
        t.still(1);
        let s = t.app.engine.session_arc();
        self.publish(Arc::clone(&s));
        let at = transit_engine::retime::Conversion::new(&old.tempo, &s.tempo, s.sample_rate).at(was);
        self.eng.re_anchor(&old, was, at);
        at
    }

    /// The block that read source ordinal `k` (the strip reads `k` at render ordinal `k`).
    pub(super) fn block_of(&self, k: i64) -> Option<&Blk> {
        self.blocks.iter().find(|b| b.k0 <= k && k < b.k0 + b.n as i64)
    }

    /// Where the document has source ordinal `k` now: the position its block played there, moved
    /// from the map the block rendered under to the document's (a ticks-timebase track).
    pub(super) fn position(&self, t: &T, k: i64) -> Option<i64> {
        let b = self.block_of(k)?;
        let raw = b.pos + (k - b.k0);
        let s = t.app.engine.session();
        let ticks = s.track(self.w).is_some_and(|x| x.ticks_timebase);
        Some(if ticks && b.s.tempo != s.tempo { transit_engine::retime::Conversion::new(&b.s.tempo, &s.tempo, s.sample_rate).at(raw) } else { raw })
    }

    /// The position source ordinal `k` was played at, in the map its block rendered under.
    pub(super) fn raw(&self, k: i64) -> Option<i64> {
        self.block_of(k).map(|b| b.pos + (k - b.k0))
    }

    /// Every successful point creation of W's `lane` at application `r`, in order (positions).
    pub(super) fn writes(&self, t: &T, lane: StampLane, r: i64) -> Vec<i64> {
        t.app.auto.stamps.written.iter().filter(|(id, _)| id.at() == (self.w, lane, r)).map(|(_, at)| *at).collect()
    }

    /// The applications of W written more than once: (lane, r, positions).
    pub(super) fn again(&self, t: &T) -> Vec<(StampLane, i64, Vec<i64>)> {
        let mut ids: Vec<PointId> = t.app.auto.stamps.written.iter().map(|(id, _)| *id).filter(|id| id.at().0 == self.w).collect();
        ids.sort_by_key(|id| (id.play(), id.at().2));
        ids.dedup();
        ids.into_iter()
            .filter_map(|id| {
                let at: Vec<i64> = t.app.auto.stamps.written.iter().filter(|(x, _)| *x == id).map(|(_, p)| *p).collect();
                (at.len() > 1).then(|| (id.at().1, id.at().2, at))
            })
            .collect()
    }

    /// W's published reports (not Stopped), compactly: (kind, lane, k, r, q, unheard).
    pub(super) fn trace(&self) -> Vec<(StampKind, StampLane, i64, i64, i64, bool)> {
        self.got
            .iter()
            .filter(|x| x.track == self.w && x.kind != StampKind::Stopped)
            .map(|x| (x.kind, x.lane, x.ordinal.get(), x.app.r, x.output.get(), x.unheard))
            .collect()
    }

    /// The `unsettled` omissions the writer counted (r13 measurement and adapter).
    pub(super) fn unsettled_count(&self) -> u64 {
        self.rx.unsettled()
    }

    /// The omissions the writer counted (a cut it could not make, a failed fill).
    pub(super) fn omitted(&self) -> u64 {
        self.rx.omitted()
    }

    /// The value of W's `p` lane in the document at `at`.
    pub(super) fn value(&self, t: &T, p: &AutoParam, at: i64) -> Option<f32> {
        t.app.engine.session().track(self.w)?.lane(p).map(|l| l.value_at(at, OLD))
    }
}

#[path = "stamps_review_tests.rs"]
mod review;

#[path = "stamps_property.rs"]
mod property;

#[path = "stamps_r12_tests.rs"]
mod r12;

#[path = "stamps_r15_tests.rs"]
mod r15;
