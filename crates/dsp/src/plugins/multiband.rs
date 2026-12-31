//! Multiband Dynamics (ADR 0053, #448): the built-in three-band dynamics insert that compresses in
//! both directions in each band. The DSP is `transit-multiband-dynamics`; this is its `Plugin` wrapper:
//! the parameter table and pages (decision 5), the per-parameter routing into the core, and the meter
//! hook (decision 6.2).
//!
//! Registered with the panel's first installment (ADR 0053 slice 3a), with the factory preset a fresh
//! insert is and names, "Neutral" ([`crate::builtin_default_preset`]; #816: a new instance applies no
//! dynamics, and "Over the top" is a separate factory preset, not yet tuned or qualified), and the
//! crossover spacing refusal of the insert commands ([`crate::builtin_check_param`]).

use crate::params::{Params, lin, log, toggle};
use crate::util::{sane_channels, sane_sr};
use crate::{BandMeters, Category, PageInfo, PageSlot, ParamInfo, Plugin, PluginInfo, Unit};
use transit_multiband_dynamics as core;
use transit_multiband_dynamics::{BAND_DEFAULTS, Control};

/// The bands' magnitudes for the panel's frequency strip (ADR 0053 amendment 2026-12-10, D5).
pub use transit_multiband_dynamics::band_response_db;
/// The used crossover pair (ADR 0053 2.4: clamped when used), for the panel's band headers.
pub use transit_multiband_dynamics::used_crossovers;

/// Whether the panel says the device is doing nothing and that raising Depth begins (#816; ADR 0053
/// amendment 2026-12-13, M1): the stored values (`value` by parameter id) select the dry path, Depth is
/// 0 % and raising it would apply dynamics. False once processing is requested or once raising Depth
/// would do nothing (every band off, or every direction disabled).
pub fn raise_depth_applies(value: impl Fn(&str) -> f32) -> bool {
    let v = |c: Control| Control::ALL.iter().position(|x| *x == c).and_then(|i| MULTIBAND_PARAMS.get(i)).map_or(c.default_value(), |p| value(p.id));
    v(Control::Depth) == 0.0 && core::selects_dry_path(v) && core::depth_would_act(v)
}

/// The table: the eight global parameters, then each band's nine with ids prefixed by the band name
/// (decision 5).
macro_rules! params_table {
    ($(($id:literal, $name:literal, $b:expr)),*) => {
        [
            lin("depth", "Depth", core::AMOUNT.min, core::AMOUNT.max, core::DEPTH_DEFAULT, Unit::Percent),
            // Time is a factor: `Unit::None` (generic display `1.00`); the panel prints `x1.00`.
            log("time", "Time", core::TIME.min, core::TIME.max, 1.0, Unit::None),
            lin("downward", "Downward", core::AMOUNT.min, core::AMOUNT.max, 100.0, Unit::Percent),
            lin("upward", "Upward", core::AMOUNT.min, core::AMOUNT.max, 100.0, Unit::Percent),
            lin("input", "Input", core::GAIN_DB.min, core::GAIN_DB.max, 0.0, Unit::Db),
            lin("output", "Output", core::GAIN_DB.min, core::GAIN_DB.max, 0.0, Unit::Db),
            log("xover_low", "Low · Mid", core::XOVER_LOW.min, core::XOVER_LOW.max, core::XOVER_LOW_DEFAULT, Unit::Hz),
            log("xover_high", "Mid · High", core::XOVER_HIGH.min, core::XOVER_HIGH.max, core::XOVER_HIGH_DEFAULT, Unit::Hz),
            $(
                lin(concat!($id, "_thr_down"), concat!($name, " Down Threshold"), core::THRESHOLD_DB.min, core::THRESHOLD_DB.max, BAND_DEFAULTS[$b].down_threshold_db, Unit::Db),
                lin(concat!($id, "_thr_up"), concat!($name, " Up Threshold"), core::THRESHOLD_DB.min, core::THRESHOLD_DB.max, BAND_DEFAULTS[$b].up_threshold_db, Unit::Db),
                log(concat!($id, "_ratio_down"), concat!($name, " Down Ratio"), core::DOWN_RATIO.min, core::DOWN_RATIO.max, BAND_DEFAULTS[$b].down_ratio, Unit::Ratio),
                log(concat!($id, "_ratio_up"), concat!($name, " Up Ratio"), core::UP_RATIO.min, core::UP_RATIO.max, BAND_DEFAULTS[$b].up_ratio, Unit::Ratio),
                log(concat!($id, "_attack"), concat!($name, " Attack"), core::ATTACK_MS.min, core::ATTACK_MS.max, BAND_DEFAULTS[$b].attack_ms, Unit::Ms),
                log(concat!($id, "_release"), concat!($name, " Release"), core::RELEASE_MS.min, core::RELEASE_MS.max, BAND_DEFAULTS[$b].release_ms, Unit::Ms),
                lin(concat!($id, "_gain"), concat!($name, " Gain"), core::GAIN_DB.min, core::GAIN_DB.max, 0.0, Unit::Db),
                toggle(concat!($id, "_solo"), concat!($name, " Solo"), false),
                toggle(concat!($id, "_on"), concat!($name, " On"), true),
            )*
        ]
    };
}

/// The 35 parameters in [`Control::ALL`]'s order (decision 5); ids are stable and saved.
pub static MULTIBAND_PARAMS: [ParamInfo; Control::COUNT] = params_table!(("low", "Low", 0), ("mid", "Mid", 1), ("high", "High", 2));

static PAGES: [PageInfo; 5] = [
    PageInfo {
        name: "Main",
        slots: &[
            PageSlot::new("depth"),
            PageSlot::new("time"),
            PageSlot::new("downward"),
            PageSlot::new("upward"),
            PageSlot::new("input"),
            PageSlot::new("output"),
            PageSlot::new("xover_low"),
            PageSlot::new("xover_high"),
        ],
    },
    PageInfo {
        name: "Bands",
        slots: &[
            PageSlot::new("low_gain"),
            PageSlot::new("mid_gain"),
            PageSlot::new("high_gain"),
            PageSlot::new("low_solo"),
            PageSlot::new("mid_solo"),
            PageSlot::new("high_solo"),
        ],
    },
    PageInfo {
        name: "Low",
        slots: &[
            PageSlot::new("low_thr_down"),
            PageSlot::new("low_thr_up"),
            PageSlot::new("low_ratio_down"),
            PageSlot::new("low_ratio_up"),
            PageSlot::new("low_attack"),
            PageSlot::new("low_release"),
            PageSlot::new("low_gain"),
            PageSlot::new("low_on"),
        ],
    },
    PageInfo {
        name: "Mid",
        slots: &[
            PageSlot::new("mid_thr_down"),
            PageSlot::new("mid_thr_up"),
            PageSlot::new("mid_ratio_down"),
            PageSlot::new("mid_ratio_up"),
            PageSlot::new("mid_attack"),
            PageSlot::new("mid_release"),
            PageSlot::new("mid_gain"),
            PageSlot::new("mid_on"),
        ],
    },
    PageInfo {
        name: "High",
        slots: &[
            PageSlot::new("high_thr_down"),
            PageSlot::new("high_thr_up"),
            PageSlot::new("high_ratio_down"),
            PageSlot::new("high_ratio_up"),
            PageSlot::new("high_attack"),
            PageSlot::new("high_release"),
            PageSlot::new("high_gain"),
            PageSlot::new("high_on"),
        ],
    },
];

/// The device (decision 1): an effect insert, offline-capable (stateless across a render's start,
/// no latency).
pub static MULTIBAND_INFO: PluginInfo = PluginInfo {
    id: "multiband_dynamics",
    name: "Multiband Dynamics",
    short_name: "MultiDyn",
    category: Category::Dynamics,
    params: &MULTIBAND_PARAMS,
    is_instrument: false,
    audiosuite: true,
    pages: &PAGES,
};

/// The Multiband Dynamics insert.
pub struct MultibandDynamics {
    p: Params,
    core: core::MultibandDynamics,
}

impl Default for MultibandDynamics {
    fn default() -> Self {
        Self::new()
    }
}

impl MultibandDynamics {
    /// An instance at the defaults, prepared for 48 kHz stereo (hosts prepare again).
    #[must_use]
    pub fn new() -> Self {
        let mut d = MultibandDynamics { p: Params::new(&MULTIBAND_PARAMS), core: core::MultibandDynamics::new() };
        d.prepare(48_000.0, 1024, 2);
        d
    }

    /// The core processor (read-only), for tests and the meter hook.
    #[must_use]
    pub fn core(&self) -> &core::MultibandDynamics {
        &self.core
    }
}

impl Plugin for MultibandDynamics {
    fn info(&self) -> &'static PluginInfo {
        &MULTIBAND_INFO
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let Some(i) = self.p.set(id, value) else { return false };
        if let Some(&c) = Control::ALL.get(i) {
            self.core.set(c, self.p.v(i));
        }
        true
    }

    fn param(&self, id: &str) -> Option<f32> {
        self.p.get(id)
    }

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.core.prepare(sane_sr(sample_rate), sane_channels(channels));
    }

    fn reset(&mut self) {
        self.core.reset();
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.core.process(io, frames);
    }

    fn latency(&self) -> usize {
        self.core.latency()
    }

    /// The block's largest applied reduction over the three bands (decision 6.2).
    fn gain_reduction_db(&self) -> f32 {
        self.core.meters().max_reduction_db()
    }

    fn band_meters(&self, out: &mut BandMeters) -> bool {
        let m = self.core.meters();
        out.bands = m.bands;
        out.io = m.io;
        true
    }

    /// The parameter values, then the core's whole run state (a partial record: not declared
    /// complete until the device is registered and the transplant witnesses cover it).
    #[cfg(feature = "testing")]
    fn fingerprint(&self, w: &mut transit_state_record::Writer<'_>) {
        self.p.record_state(w);
        self.core.fingerprint(w);
    }
}
