//! The Macro Oscillator's knob markers (#653), headless through the real panel: the panel reads its
//! instrument's tap once a frame and each routed knob draws the newest voice's modulated value on
//! its ring; the pointer stays at the set value; no marker without a route, without a voice, on an
//! inactive track or a bypassed device.

use super::test_rig::T;
use crate::widgets::knob;
use std::sync::Arc;
use transit_dsp::plugins::macro_osc::matrix::{dst, src};
use transit_dsp::{LiveMod, MOD_SLOTS};
use transit_model::TrackId;

/// A headless hub with the instrument's tap for `tr` (the panel switches it on when open).
fn tap(t: &mut T, tr: TrackId) -> Arc<transit_mix::ScopeTap> {
    let hub = Arc::new(transit_mix::ScopeHub::default());
    let tap = Arc::new(transit_mix::ScopeTap::new());
    hub.register(tr, transit_mix::INSTRUMENT_UID, &tap);
    t.app.builtin_editor.hub = Some(hub);
    t.frames(3);
    tap
}

/// The newest voice's sums, `now` for each `(destination, sum)`, routed to every destination given.
fn sums(pairs: &[(usize, f32)]) -> LiveMod {
    let mut m = LiveMod::default();
    for (d, x) in pairs {
        assert!(*d < MOD_SLOTS);
        m.dests |= 1 << d;
        (m.now[*d], m.lo[*d], m.hi[*d]) = (*x, *x, *x);
    }
    m
}

/// Row 1: Velocity to Harmonics at +50%.
fn route_harmonics(t: &mut T, tr: TrackId) {
    t.set(tr, "mod1_source", src::VELOCITY as f32);
    t.set(tr, "mod1_dest", dst::HARMONICS as f32);
    t.set(tr, "mod1_amount", 50.0);
}

fn marker(t: &T, tr: TrackId, param: &str) -> Option<knob::MarkerPaint> {
    t.panel(tr).knob(param).unwrap_or_else(|| panic!("a knob for {param}")).knob.marker
}

#[test]
fn a_routed_knob_draws_the_published_value_on_its_ring_and_the_pointer_stays() {
    for ppp in [1.0f32, 1.5] {
        let (mut t, tr) = T::open();
        t.ctx.set_pixels_per_point(ppp);
        t.set(tr, "harmonics", 40.0);
        route_harmonics(&mut t, tr);
        let tap = tap(&mut t, tr);
        assert!(tap.enabled(), "the open panel switches the instrument's tap on");
        let k = t.panel(tr).knob("harmonics").unwrap().knob.clone();
        assert!(k.mod_deg.is_some(), "{ppp}: the ring is drawn");
        assert_eq!(k.marker, None, "{ppp}: no voice yet, no marker");
        tap.push_live(Some(&sums(&[(dst::HARMONICS, 0.25)])));
        t.frames(1);
        let k = t.panel(tr).knob("harmonics").unwrap().knob.clone();
        let m = k.marker.expect("the marker");
        assert!((m.deg - knob::angle(0.65)).abs() < 1e-3, "{ppp}: base 40% plus 0.25: {}", m.deg);
        assert!((k.pointer_deg - knob::angle(0.4)).abs() < 1e-3, "{ppp}: the pointer keeps the set value");
        assert!(!m.clipped);
        // A sum past the top rests the marker at the stop.
        tap.push_live(Some(&sums(&[(dst::HARMONICS, 0.9)])));
        t.frames(1);
        let m = marker(&t, tr, "harmonics").unwrap();
        assert_eq!((m.deg, m.clipped), (135.0, true), "{ppp}: clipped at the top");
        // The voice ends: the marker goes, the ring stays.
        tap.push_live(None);
        t.frames(1);
        assert_eq!(marker(&t, tr, "harmonics"), None, "{ppp}: a silent device shows no marker");
        assert!(t.panel(tr).knob("harmonics").unwrap().knob.mod_deg.is_some(), "{ppp}: the ring stays");
    }
}

#[test]
fn an_unrouted_knob_draws_no_marker_whatever_the_tap_says() {
    let (mut t, tr) = T::open();
    route_harmonics(&mut t, tr);
    let tap = tap(&mut t, tr);
    // The tap claims Decay too; the panel has no route to it, so no ring and no marker.
    tap.push_live(Some(&sums(&[(dst::HARMONICS, 0.1), (dst::DECAY, 0.3)])));
    t.frames(1);
    assert!(marker(&t, tr, "harmonics").is_some(), "negative control: the routed knob shows it");
    assert_eq!(marker(&t, tr, "decay"), None);
    assert_eq!(t.panel(tr).knob("decay").unwrap().knob.mod_deg, None);
}

#[test]
fn an_inactive_track_or_a_bypassed_device_shows_no_marker() {
    let (mut t, tr) = T::open();
    route_harmonics(&mut t, tr);
    let tap = tap(&mut t, tr);
    tap.push_live(Some(&sums(&[(dst::HARMONICS, 0.2)])));
    t.frames(1);
    assert!(marker(&t, tr, "harmonics").is_some(), "negative control: active and playing");
    t.run("track.make_inactive", serde_json::json!({"tracks": [tr.0], "inactive": true}));
    assert_eq!(marker(&t, tr, "harmonics"), None, "an inactive track: the tap's last reading is not shown");
    t.run("track.make_inactive", serde_json::json!({"tracks": [tr.0], "inactive": false}));
    tap.push_live(Some(&sums(&[(dst::HARMONICS, 0.2)])));
    t.frames(1);
    assert!(marker(&t, tr, "harmonics").is_some(), "active again: the marker returns");
    // The instrument slot has no bypass control; the flag on the device is honored all the same.
    t.app.engine.session_mut().track_mut(tr).unwrap().instrument.as_mut().unwrap().bypass = true;
    t.frames(1);
    assert_eq!(marker(&t, tr, "harmonics"), None, "a bypassed device shows no moving marker");
}
