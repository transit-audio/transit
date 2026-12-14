//! A device-free write pass rig for the write stamp tests: a plan engine playing a dc track whose
//! fader stage reads `latency` behind (a pass-through insert reporting it), its Volume named by a
//! write pass, rendered block by block with an optional loop.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::heard_tests::Latent;
use crate::tests::{PlanRig, add_dc_track};
use std::sync::atomic::AtomicUsize;
use transit_model::Insert;

const BLOCK: usize = 512;

pub(super) struct Rig {
    pub(super) rig: PlanRig,
    pub(super) s: Session,
    pub(super) t: TrackId,
    pub(super) rx: WriteStamps,
    /// The render ordinal of the next block (the render position too until a loop wraps).
    pub(super) k: i64,
    /// A loop's length: positions wrap to 0 there.
    pub(super) looped: Option<i64>,
    /// The block size.
    pub(super) n: usize,
    /// The position played at render ordinal 0 (Play from there).
    pub(super) start: i64,
    /// The insert's reported latency (a change applies at the next block).
    pub(super) latency: Arc<AtomicUsize>,
}

impl Rig {
    /// A dc track, its fader stage `latency` behind, its Volume named by a write pass.
    pub(super) fn new(latency: usize) -> Rig {
        Rig::sized(latency, BLOCK)
    }

    /// [`Rig::new`] in blocks of `n`.
    pub(super) fn sized(latency: usize, n: usize) -> Rig {
        let mut s = Session::default();
        s.edit.delay_compensation = true;
        s.edit.click = false;
        let t = add_dc_track(&mut s, 0.5, 400_000);
        let mut rig = PlanRig::new(n);
        let figure = Arc::new(AtomicUsize::new(latency));
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
        rig.fakes.push((t, 0, Box::new(Latent(Arc::clone(&figure)))));
        s.track_mut(t).unwrap().mixer.writing = vec![AutoParam::Volume];
        s.write_serial = 1;
        rig.publish(&s);
        let rx = rig.eng.write_stamps();
        Rig { rig, s, t, rx, k: 0, looped: None, n, start: 0, latency: figure }
    }

    pub(super) fn block(&mut self) {
        let pos = self.start + self.looped.map_or(self.k, |l| self.k % l);
        self.rig.render(pos);
        self.k += self.n as i64;
    }

    /// Blocks until the next block starts at render ordinal `k`.
    pub(super) fn run_to(&mut self, k: i64) {
        while self.k < k {
            self.block();
        }
        assert_eq!(self.k, k, "block-aligned");
    }

    /// A new write pass step: its snapshot reports at its first block.
    pub(super) fn step(&mut self) {
        self.s.write_serial += 1;
        let s = self.s.clone();
        self.rig.publish(&s);
    }

    /// One stopped block (the mix ends the play's runs there).
    pub(super) fn stopped_block(&mut self) {
        self.rig.eng.monitor_only = true;
        self.rig.render(0);
        self.rig.eng.monitor_only = false;
    }

    pub(super) fn drain(&mut self) -> Vec<WriteStamp> {
        let mut v = Vec::new();
        self.rx.drain(&mut v);
        v
    }
}
