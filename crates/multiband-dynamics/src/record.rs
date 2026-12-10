//! Test seam (feature `testing`; ADR 0029, amendment for #742): the processor's state record.
//!
//! By exhaustive destructuring:
//! - **written**: the rate and the channel count, whether it is prepared, the sample clock, the stored
//!   crossovers, every smoother (value, target, coefficient), every band's settings (base attack and
//!   release, solo, on), ramps and steps, detector envelope, reduction and boost states, effective
//!   attack and release coefficients and detector fall, both crossovers' coefficients and every
//!   channel's split sections.
//! - **not written**: the per-channel scratch (overwritten before it is read in every sample) and the
//!   meter values (output only: nothing in the processing reads them).

use crate::processor::{Band, MultibandDynamics};
use crate::smooth::{Ramp, Smoother};
use crate::split::Coefs;
use transit_state_record::Writer;

fn smoother(w: &mut Writer<'_>, s: &Smoother) {
    let Smoother { cur, target, coef } = s;
    w.f32s(&[*cur, *target, *coef]);
}

fn ramp(w: &mut Writer<'_>, r: &Ramp) {
    let Ramp { cur, target } = r;
    w.f32s(&[*cur, *target]);
}

fn coefs(w: &mut Writer<'_>, c: &Coefs) {
    let Coefs { a1, a2, a3 } = c;
    w.f32s(&[*a1, *a2, *a3]);
}

fn band(w: &mut Writer<'_>, b: &Band) {
    let Band {
        down_thr,
        up_thr,
        down_ratio,
        up_ratio,
        gain,
        attack_ms,
        release_ms,
        solo,
        on,
        on_ramp,
        mute,
        on_step,
        mute_step,
        env,
        r,
        b,
        att,
        rel,
        fall,
    } = b;
    for s in [down_thr, up_thr, down_ratio, up_ratio, gain] {
        smoother(w, s);
    }
    w.f32s(&[*attack_ms, *release_ms]);
    w.bool(*solo);
    w.bool(*on);
    ramp(w, on_ramp);
    ramp(w, mute);
    w.f32s(&[*on_step, *mute_step, *env, *fall]);
    for v in [r, b, att, rel] {
        w.f64(*v);
    }
}

/// Writes the whole run state (see the module docs).
pub(crate) fn write(p: &MultibandDynamics, w: &mut Writer<'_>) {
    let MultibandDynamics {
        sr,
        channels,
        prepared,
        clock,
        xover,
        depth,
        downward,
        upward,
        input,
        output,
        f1,
        f2,
        time,
        bands,
        c1,
        c2,
        split,
        scratch: _,
        meters: _,
    } = p;
    w.f32(*sr);
    w.usize(*channels);
    w.bool(*prepared);
    w.u64(*clock);
    w.f32s(xover);
    for s in [depth, downward, upward, input, output, f1, f2, time] {
        smoother(w, s);
    }
    bands.iter().for_each(|b| band(w, b));
    coefs(w, c1);
    coefs(w, c2);
    w.usize(split.len());
    for ch in split {
        for s in &ch.s {
            w.f32s(&[s.ic1, s.ic2]);
        }
    }
}
