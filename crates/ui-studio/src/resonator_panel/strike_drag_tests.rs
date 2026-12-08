//! The strike well during a pad drag (#778): every frame of a drag at a high Damping draws a whole
//! strike of a request the panel sent, never a render cut short, and the picture lands on the last
//! request once the drag ends.
//!
//! The strike renders on the real worker thread here (not inline): a probe holds the thread at the
//! first point each render asks whether to stop (once the spectrum's frames are in, 0.4 s into the
//! strike), so the test moves the pointer while a render is in hand and lets it go, a handshake per
//! step and no clock. What a frame draws is read from its painted outline and readouts and compared
//! with the same request rendered directly.

use super::test_rig::T;
use crate::instrument_editor::preview::{Probe, ProbeFn, Worker};
use crate::instrument_editor::strike_well::pixel_columns;
use egui::{Event, Modifiers, PointerButton, Pos2, pos2};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use transit_dsp::plugins::resonator::preview::{self, Request, Strike};
use transit_model::TrackId;

/// The probe: each request's first stop question says so and waits to be let go; later questions
/// pass; a stored result says which request it was.
struct Gate {
    seen: Mutex<Vec<Request>>,
    told: Mutex<Sender<(Probe, Request)>>,
    release: Mutex<Receiver<()>>,
}

fn gate() -> (ProbeFn<Request>, Receiver<(Probe, Request)>, Sender<()>) {
    let (told, events) = channel();
    let (release, release_rx) = channel();
    let g = Arc::new(Gate { seen: Mutex::new(Vec::new()), told: Mutex::new(told), release: Mutex::new(release_rx) });
    let probe: ProbeFn<Request> = Arc::new(move |p: Probe, req: &Request| {
        let first = p == Probe::Asked && {
            let mut seen = g.seen.lock().unwrap();
            let new = !seen.contains(req);
            if new {
                seen.push(req.clone());
            }
            new
        };
        if p == Probe::Stored || first {
            let _ = g.told.lock().unwrap().send((p, req.clone()));
        }
        if first {
            let _ = g.release.lock().unwrap().recv();
        }
    });
    (probe, events, release)
}

fn told(rx: &Receiver<(Probe, Request)>) -> (Probe, Request) {
    rx.recv().expect("the worker thread runs")
}

fn sent(t: &T, tr: TrackId) -> Request {
    t.app.builtin_editor.devices.strike.sent(t.window(tr).uid).expect("the well sent a request")
}

/// The strike outline's upper line as painted this frame: its points' heights.
fn painted_upper(t: &T, tr: TrackId) -> Vec<f32> {
    fn walk(shape: &egui::Shape, n: usize, out: &mut Vec<Vec<Pos2>>) {
        match shape {
            egui::Shape::Path(p) if !p.closed && p.points.len() == n => out.push(p.points.clone()),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, n, out)),
            _ => {}
        }
    }
    let s = t.panel(tr).strike.expect("the strike well");
    let mut lines = Vec::new();
    t.shapes.iter().for_each(|c| walk(&c.shape, s.columns, &mut lines));
    let inside = |q: &Pos2| q.x >= s.plot[0] && q.x <= s.plot[2] && q.y >= s.plot[1] - 0.01 && q.y <= s.plot[3] + 0.01;
    lines.retain(|l| l.iter().all(inside));
    lines.first().map(|l| l.iter().map(|q| q.y).collect()).unwrap_or_default()
}

/// The upper line the well draws for `s` in this frame's plot (the well's own mapping).
fn expected_upper(t: &T, tr: TrackId, s: &Strike) -> Vec<f32> {
    let p = t.panel(tr).strike.expect("the strike well").plot;
    let (top, bottom) = (p[1], p[3]);
    let mid = (top + bottom) / 2.0;
    let scale = if s.peak > 0.0 { (bottom - top) / 2.0 / s.peak } else { 0.0 };
    pixel_columns(&s.columns, (p[2] - p[0]).floor().max(1.0) as usize)
        .iter()
        .map(|c| if c[1].is_finite() { (mid - c[1] * scale).clamp(top, bottom) } else { mid })
        .collect()
}

/// Where the drawn outline last leaves the midline, seconds into the window.
fn drawn_until(t: &T, tr: TrackId, upper: &[f32], window_s: usize) -> f32 {
    let p = t.panel(tr).strike.unwrap().plot;
    let mid = (p[1] + p[3]) / 2.0;
    let last = upper.iter().rposition(|y| (mid - y).abs() > 0.5).map_or(0, |i| i + 1);
    window_s as f32 * last as f32 / upper.len().max(1) as f32
}

/// Checks that this frame draws `req`'s whole strike (or nothing before the first render): the
/// outline point for point and the window readout.
fn assert_draws(t: &T, tr: TrackId, req: Option<&Request>, frame: &str) {
    let upper = painted_upper(t, tr);
    let s = t.panel(tr).strike.unwrap();
    let Some(req) = req else {
        assert!(upper.is_empty(), "{frame}: nothing rendered yet, nothing drawn");
        return;
    };
    let want = preview::render(req);
    let expected = expected_upper(t, tr, &want);
    let window = s.right.split(" · ").nth(1).unwrap_or_default().to_string();
    assert_eq!(window, format!("{:.1} s window", want.window_s as f32), "{frame}: the window readout is the drawn request's");
    assert_eq!(s.ticks.len(), want.window_s + 1, "{frame}: the time axis is the drawn request's window");
    assert_eq!(s.bars.len(), want.partials.len(), "{frame}: the partials are the drawn request's");
    let same = upper.len() == expected.len() && upper.iter().zip(&expected).all(|(a, b)| (a - b).abs() < 1e-3);
    assert!(
        same,
        "{frame}: the well draws a strike that is not the whole render of a request it sent: drawn up to {:.2} s of a {} s window, \
         the request's whole strike rings to {:.2} s",
        drawn_until(t, tr, &upper, want.window_s),
        want.window_s,
        drawn_until(t, tr, &expected, want.window_s),
    );
}

#[test]
fn every_frame_of_a_pad_drag_at_a_high_damping_draws_a_whole_strike_and_the_last_one_lands() {
    // The maintainer's case: Modal, Brightness 71 %, Damping 72 %: a strike that rings past the
    // four-second window; the pointer moves up and right while renders are in hand.
    let mut t = T::new();
    let tr = t.instrument_track();
    t.set(tr, "brightness", 71.0);
    t.set(tr, "damping", 72.0);
    let (probe, events, release) = gate();
    t.app.builtin_editor.devices.strike = Worker::probed(probe);
    t.open_card(0);
    let (p, mut in_hand) = told(&events);
    assert_eq!((p, &in_hand), (Probe::Asked, &sent(&t, tr)), "the first request renders on the thread");
    let mut stored: Option<Request> = None;
    assert_draws(&t, tr, None, "editor open, first render in hand");

    // Lets the render in hand go when a newer request waits: it is stored, and the newer one
    // renders and holds at its first stop question.
    let step = |t: &T, in_hand: &mut Request, stored: &mut Option<Request>| {
        if sent(t, tr) == *in_hand {
            return;
        }
        release.send(()).expect("the render waits");
        let (p, done) = told(&events);
        assert_eq!((p, &done), (Probe::Stored, &*in_hand), "the render in hand is stored");
        let (p, next) = told(&events);
        assert_eq!((p, &next), (Probe::Asked, &sent(t, tr)), "the newest request renders next");
        *stored = Some(done);
        *in_hand = next;
    };

    t.in_view(tr, |p| p.hero.pad);
    let dot = t.panel(tr).hero.pad_point;
    let press = pos2(dot[0], dot[1]);
    t.frame_with(vec![Event::PointerMoved(press)]);
    t.frame_with(vec![Event::PointerButton { pos: press, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }]);
    for k in 1..=8 {
        let to = pos2(press.x + 2.0 * k as f32, press.y - k as f32);
        t.frame_with(vec![Event::PointerMoved(to)]);
        assert_draws(&t, tr, stored.as_ref(), &format!("drag move {k}"));
        step(&t, &mut in_hand, &mut stored);
        t.frame_with(Vec::new());
        assert_draws(&t, tr, stored.as_ref(), &format!("drag move {k}, the render in hand stored"));
    }
    let end = pos2(press.x + 16.0, press.y - 8.0);
    t.frame_with(vec![Event::PointerButton { pos: end, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }]);
    step(&t, &mut in_hand, &mut stored);
    assert!(t.param(tr, "damping") > 72.0, "the drag moved Damping up: {}", t.param(tr, "damping"));

    // The pointer is up: the last request is the newest and renders whole.
    assert_eq!(in_hand, sent(&t, tr));
    release.send(()).expect("the last render waits");
    let (p, done) = told(&events);
    assert_eq!((p, &done), (Probe::Stored, &in_hand), "the last request is stored");
    t.frames(3);
    assert_draws(&t, tr, Some(&in_hand), "after the drag");
    let s = t.panel(tr).strike.unwrap();
    assert!(s.outline[0] < s.outline[1] - 20.0, "the settled strike has height: {:?}", s.outline);
}
