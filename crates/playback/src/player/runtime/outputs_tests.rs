//! Issue #365 (ADR 0068): the outputs an instrument declares reach the host side that shows them
//! (the engine's table, the card's chip) once its plan plays, and follow the live instance after.
//!
//! Each frame mirrors the app: the control service (what `Player::idle` runs), then the UI's read
//! (`take_plugin_outputs_changed`, and on a change `plugin_outputs` for the instrument slot, as
//! `apply_editor_edits` does), then the audio side adopts what was published.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::*;
use crate::player::PluginTestHooks;
use std::time::{Duration, Instant};
use transit_dsp::{DeclaredOutputs, OutputDesc, Plugin, PluginInfo};
use transit_model::{ChannelFormat, Insert, TrackId, TrackKind};
use transit_plugin_host::{Config, Host};

const SLOT: usize = transit_mix::INSTRUMENT_SLOT;
/// The id the session names: a built-in, so nothing here can reach a real plug-in host or scan the
/// machine; every id goes to the test factory (`deferred`), which makes the fake for it.
const ID: &str = "macro_oscillator";

fn target() -> RenderTarget {
    RenderTarget { device: transit_mix::DeviceGeneration(1), sample_rate: 48_000, max_block: 512, out_channels: 0, in_channels: 0 }
}

fn outs(n: u32) -> Vec<OutputDesc> {
    (1..=n).map(|index| OutputDesc { index, id: None, name: format!("Track {index}"), channels: 2 }).collect()
}

/// An instrument that declares extra outputs: the built-in synth plays, the list is the test's.
/// `live`: it hands out its live list (a format whose layout can change after creation).
struct Multi {
    inner: Box<dyn Plugin>,
    declared: Arc<DeclaredOutputs>,
    live: bool,
}
impl Plugin for Multi {
    fn info(&self) -> &'static PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, rate: f32, frames: usize, channels: usize) {
        self.inner.prepare(rate, frames, channels);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        self.inner.set_param(id, value)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, data: &mut [Vec<f32>], frames: usize) {
        self.inner.process(data, frames);
    }
    fn outputs(&self) -> Vec<OutputDesc> {
        self.declared.get()
    }
    fn declared_outputs(&self) -> Option<Arc<DeclaredOutputs>> {
        self.live.then(|| Arc::clone(&self.declared))
    }
}

struct Rig {
    runtime: RuntimeControl<u8, u8>,
    ports: AudioPorts<u8, u8>,
    track: TrackId,
    /// What the UI's table holds for the track (the engine's `set_plugin_outputs`).
    table: Vec<OutputDesc>,
}

/// One instrument track whose instrument (made by the test factory on an inline host) declares what
/// `declared` holds when it is made.
fn rig(declared: &Arc<DeclaredOutputs>, live: bool) -> Rig {
    let mut session = Session::default();
    let track = session.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("drum machine"));
    let (mut runtime, mut ports) = RuntimeControl::<u8, u8>::new(Arc::new(session), None, target(), PlanLimits::default()).unwrap();
    runtime.service();
    ports.plans.service(&mut plan_bridge::callback_scope(), true);
    runtime.service();
    let made = Arc::clone(declared);
    runtime.set_plugin_test_hooks(PluginTestHooks {
        host: Host::new(Config { inline: true, ..Config::default() }),
        factory: Arc::new(move |spec| {
            let inner = transit_mix::create_instance("macro_oscillator", None, 48_000.0, 512, spec.ch.max(1))?.plugin;
            Some(NewInstance { plugin: Box::new(Multi { inner, declared: Arc::clone(&made), live }), refused_state: false })
        }),
        deferred: Arc::new(|_: &str| true),
        clock: Arc::new(Instant::now),
        slow_after: Duration::from_secs(3600),
    });
    let mut edited = (**runtime.requested_session()).clone();
    edited.track_mut(track).unwrap().instrument = Some(Insert::new(ID));
    runtime.update_session(Arc::new(edited)).unwrap();
    Rig { runtime, ports, track, table: Vec::new() }
}

impl Rig {
    /// One app frame (see the module docs).
    fn frame(&mut self) {
        self.runtime.service();
        if self.runtime.take_plugin_outputs_changed() {
            self.table = self.runtime.plugin_outputs(self.track, SLOT);
        }
        let _ = self.ports.plans.service(&mut plan_bridge::callback_scope(), true);
    }
    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame();
        }
    }
}

/// The defect: the instance is taken into a plan and the UI asks in the same frame, before the audio
/// side plays that plan; the answer must still reach the table once it does.
#[test]
fn an_instruments_outputs_reach_the_table_once_its_plan_plays() {
    let declared = Arc::new(DeclaredOutputs::default());
    declared.set(outs(9));
    let mut rig = rig(&declared, false);
    rig.frames(4);
    assert_eq!(rig.runtime.plugin_outputs(rig.track, SLOT), outs(9), "the live instance declares nine");
    assert_eq!(rig.table, outs(9), "the table the chip reads has them");
}

/// The instance changes its layout after it is made (a re-preparation, `kIoChanged`): the table
/// follows, also to none, and back.
#[test]
fn the_table_follows_a_layout_the_live_instance_changes() {
    let declared = Arc::new(DeclaredOutputs::default());
    let mut rig = rig(&declared, true);
    rig.frames(4);
    assert_eq!(rig.table, vec![], "made with none declared");
    declared.set(outs(9));
    rig.frames(2);
    assert_eq!(rig.table, outs(9), "declared after its first activation");
    declared.set(outs(3));
    rig.frames(2);
    assert_eq!(rig.table, outs(3), "a layout with fewer");
    declared.set(Vec::new());
    rig.frames(2);
    assert_eq!(rig.table, vec![], "none left");
}

/// Review N1: the plug-in host thread finishes an activation (a new layout) while the instance is
/// being taken in, between the two reads of its outputs. The table must end with the new layout,
/// never keep the old list as if it were current. The seam runs the publish at exactly that point.
#[test]
fn a_layout_published_while_the_instance_is_taken_in_is_not_lost() {
    let declared = Arc::new(DeclaredOutputs::default());
    declared.set(outs(9));
    let mut rig = rig(&declared, true);
    let late = Arc::clone(&declared);
    rig.runtime.handles.between_output_reads = Some(Box::new(move || late.set(outs(3))));
    rig.frames(6);
    assert_eq!(rig.runtime.plugin_outputs(rig.track, SLOT), outs(3), "the instance's own answer is its new layout");
    assert_eq!(rig.table, outs(3), "the table follows the layout published during the capture");
}
