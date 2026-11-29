//! MIDI effect latency (ADR 0057, decision 7, slice P4): what a track's MIDI effect chain asks
//! for, and what a plan provisions for it.
//!
//! Each active, unbypassed stage may report a latency (`MidiEffect::latency`). The plan build
//! reads every stage's **requested** figure once ([`requested`]), uses that snapshot for planning
//! (Low Latency's selection, the delay lines' sizes) and provisions exactly it: the plan carries,
//! for each stage that asks for a latency, its uid and figure ([`Figures`], in the strip), and the
//! host gives each stage its **provisioned** figure before every block (`set_provisioned_latency`).
//! The provisioned sum is the chain's `L_midi` wherever audio is rendered or aligned: the strip's
//! compensation and key alignment count it, the note readers' alignment never does (the
//! accepted-note view is after the chain). A stage asks for nothing unless it reports a latency,
//! so a chain whose stages report none provisions nothing and plans as it did before.
//!
//! The figures are part of the plan's structure (`Desc`), so a plan whose figures differ always
//! brings new tables: a figure is never carried by a Session-only plan that leaves the strips'
//! tables (and their provisioning) as they were.
//!
//! A hosted stage (ADR 0064, decision 10.1) asks for its plug-in's reported latency. It is never
//! given `set_provisioned_latency` (a plug-in cannot be told to play an earlier figure): a
//! restart that changes its latency is observed after a block (`observe_raw`, which bumps
//! `raw_latency_revision`), the next plan requests the new figure, and until that plan is adopted
//! the strip stays compensated for the provisioned old one.

use transit_dsp::midi_fx::Builtin;
use transit_model::{MAX_MIDI_EFFECTS, Session, Track};

/// A chain's figures: (stage uid, samples) for each active, unbypassed stage that asks for a
/// latency, rack stages first, in chain order. Empty for a chain that asks for none.
pub(crate) type Figures = Box<[(u64, usize)]>;

/// The figure `uid`'s stage has in `figures` (0: none).
pub(crate) fn of(figures: &[(u64, usize)], uid: u64) -> usize {
    figures.iter().find(|(u, _)| *u == uid).map_or(0, |(_, l)| *l)
}

/// The chain's latency: the sum of `figures`.
pub(crate) fn sum(figures: &[(u64, usize)]) -> usize {
    figures.iter().fold(0usize, |a, (_, l)| a.saturating_add(*l))
}

/// The latency each active, unbypassed stage of `t`'s chain asks for (rack stages first, as the
/// host runs them), at `sample_rate`: read from a fresh built-in after the slot's stored
/// parameters and the sample rate are applied, as the host applies them before its first block,
/// so a new stage's first plan already knows its real figure. A built-in's latency is a function
/// of its parameters and the sample rate (decision 7, as amended for P4: this stored-parameter
/// figure is the one provisioned), so this equals the running stage's report only while the two
/// have identical effective parameters. An automation lane on a latency parameter can make them
/// differ (the running stage reads the lane; a parameter with neither a lane nor a stored value
/// returns to its default there, as in a fresh instance). The stage still plays the provisioned
/// figure; K2b must forbid automating a parameter that changes the latency.
///
/// A hosted stage of the track's own chain (ADR 0064, decision 10.1, slice HM6) asks for its
/// instance's figure, which `hosted` gives from the stage's position in `t.midi_effects` and its
/// uid: the plan compiler reads it from the instance (the running one's last observed report
/// for a moved stage, a fresh one's report once it is made). A hosted id on a rack's chain has
/// no instance (ADR 0064, 10.2) and asks for nothing, nor does an id this build does not know (it
/// passes events through). Control thread.
pub(crate) fn requested(s: &Session, t: &Track, sample_rate: f64, hosted: &dyn Fn(usize, u64) -> usize) -> Figures {
    let rack = t.folder.and_then(|_| s.rack_of(t)).map(|(r, _)| r);
    let rack_chain = rack.into_iter().flat_map(|r| r.midi_effects.iter().take(MAX_MIDI_EFFECTS)).map(|w| (None, w));
    let chain = rack_chain.chain(t.midi_effects.iter().take(MAX_MIDI_EFFECTS).enumerate().map(|(i, w)| (Some(i), w)));
    let mut out = Vec::new();
    for (own, w) in chain.filter(|(_, w)| !w.bypass) {
        if w.is_hosted() {
            let latency = own.map_or(0, |i| hosted(i, w.uid.get()));
            if latency > 0 {
                out.push((w.uid.get(), latency));
            }
            continue;
        }
        let Some(mut b) = Builtin::new(&w.plugin) else { continue };
        let fx = b.effect();
        for p in fx.info().params {
            if let Some(v) = w.params.get(p.id) {
                fx.set_param(p.id, *v);
            }
        }
        fx.set_sample_rate(sample_rate);
        let latency = fx.latency();
        if latency > 0 {
            out.push((w.uid.get(), latency));
        }
    }
    out.into_boxed_slice()
}
