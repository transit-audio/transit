//! The path table's contents for each route class of design section j.4, its classification, its
//! storage, its bounded enumeration and the interner's lifetime.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use transit_model::{ChannelFormat, Insert, SendSlot};

/// A session under construction.
struct S(Session);

impl S {
    fn new() -> S {
        S(Session::default())
    }

    fn track(&mut self, kind: TrackKind, output: Route) -> TrackId {
        let t = self.0.add_track(kind, ChannelFormat::Mono, None);
        self.0.track_mut(t).unwrap().mixer.output = output;
        t
    }

    fn bus(&mut self) -> BusId {
        let name = format!("b{}", self.0.busses.len());
        self.0.add_bus(&name, ChannelFormat::Mono)
    }

    /// An aux reading `input`, its output to `output`.
    fn aux(&mut self, input: BusId, output: Route) -> TrackId {
        let t = self.track(TrackKind::Aux, output);
        self.0.track_mut(t).unwrap().mixer.input = Route::Bus(input);
        t
    }

    fn send(&mut self, t: TrackId, to: Route, pre: bool) {
        let mut x = SendSlot::new(to);
        x.pre_fader = pre;
        let sends = &mut self.0.track_mut(t).unwrap().mixer.sends;
        match sends.iter_mut().find(|x| x.is_none()) {
            Some(slot) => *slot = Some(x),
            None => sends.push(Some(x)),
        }
    }

    fn rows(&self) -> Vec<usize> {
        crate::compile::render_order_rows(&self.0)
    }

    fn row(&self, t: TrackId) -> u16 {
        let i = self.0.tracks.iter().position(|x| x.id == t).unwrap();
        u16::try_from(self.rows().iter().position(|&r| r == i).unwrap()).unwrap()
    }

    /// The table with `sinks` resolved and `keys`, from a fresh interner.
    fn table(&self, sinks: &[&str], keys: &[KeySpec]) -> WritePaths {
        self.table_in(sinks, keys, &mut PathInterner::default())
    }

    fn table_in(&self, sinks: &[&str], keys: &[KeySpec], interner: &mut PathInterner) -> WritePaths {
        let names: Vec<String> = sinks.iter().map(|s| (*s).to_string()).collect();
        let sink = move |n: &str| names.iter().find(|x| x.eq_ignore_ascii_case(n)).cloned();
        build(&self.0, &self.rows(), &sink, keys, interner)
    }
}

/// Each path of `track`'s `stage`, as (track, edge) hop lists ending in its target.
fn hops(w: &WritePaths, track: TrackId, stage: StageKind) -> Vec<Vec<(TrackId, u16, Target)>> {
    let row = w.stage(track, stage).unwrap();
    let mut v: Vec<Vec<(TrackId, u16, Target)>> =
        row.paths.iter().map(|&id| w.path(id).unwrap().content.hops.iter().map(|h| (h.track, h.edge, h.to.clone())).collect()).collect();
    v.sort_by_key(|p| format!("{p:?}"));
    v
}

#[test]
fn the_output_and_a_post_fader_send_through_an_aux_are_two_paths() {
    let mut s = S::new();
    let bus = s.bus();
    let t = s.track(TrackKind::Audio, Route::Main);
    s.send(t, Route::Bus(bus), false);
    let x = s.aux(bus, Route::Main);
    let w = s.table(&[], &[]);
    assert_eq!(hops(&w, t, StageKind::Fader), vec![vec![(t, 0, Target::Main)], vec![(t, 1, Target::Bus(bus)), (x, 0, Target::Main)]]);
    assert_eq!(hops(&w, t, StageKind::Gate), hops(&w, t, StageKind::Fader), "no pre-fader send: the gate's paths are the fader's");
    let send = w.path(w.stage(t, StageKind::Fader).unwrap().paths[1]).unwrap();
    assert_eq!(send.sends.len(), 1, "one send hop");
    assert_eq!(w.stage(t, StageKind::Fader).unwrap().class, Class::Applicable);
}

/// Every reader of a bus continues, in either track order; a reader with no output adds no path
/// but is storage.
#[test]
fn every_reader_of_a_bus_continues_in_either_order() {
    for silent_first in [true, false] {
        let mut s = S::new();
        let bus = s.bus();
        let t = s.track(TrackKind::Audio, Route::Bus(bus));
        let (a, b) = if silent_first {
            let a = s.aux(bus, Route::None);
            (a, s.aux(bus, Route::Main))
        } else {
            let b = s.aux(bus, Route::Main);
            (s.aux(bus, Route::None), b)
        };
        let w = s.table(&[], &[]);
        assert_eq!(hops(&w, t, StageKind::Fader), vec![vec![(t, 0, Target::Bus(bus)), (b, 0, Target::Main)]], "silent first: {silent_first}");
        let row = w.stage(t, StageKind::Fader).unwrap();
        assert_eq!(row.storage.len(), 3);
        assert!(row.storage.contains(&a) && row.storage.contains(&b));
        s.0.track_mut(a).unwrap().mixer.output = Route::Main;
        assert_eq!(hops(&s.table(&[], &[]), t, StageKind::Fader).len(), 2, "both readers reach Main");
    }
}

/// A pre-fader send is a path of the gate stage only; a track whose only route is one is no
/// consequence for its fader.
#[test]
fn a_pre_fader_send_is_a_gate_path_only() {
    let mut s = S::new();
    let bus = s.bus();
    let t = s.track(TrackKind::Audio, Route::None);
    s.send(t, Route::Bus(bus), true);
    let x = s.aux(bus, Route::Main);
    let w = s.table(&[], &[]);
    assert_eq!(hops(&w, t, StageKind::Fader), Vec::<Vec<(TrackId, u16, Target)>>::new());
    assert_eq!(w.stage(t, StageKind::Fader).unwrap().class, Class::NoConsequence);
    assert_eq!(hops(&w, t, StageKind::Gate), vec![vec![(t, 1, Target::Bus(bus)), (x, 0, Target::Main)]]);
    let p = w.path(w.stage(t, StageKind::Gate).unwrap().paths[0]).unwrap();
    assert!(p.content.hops[0].pre);
}

/// A resolved hardware output is a terminal; an unresolved name is not a path.
#[test]
fn a_resolved_hardware_output_is_a_terminal_and_an_unresolved_one_is_not() {
    let mut s = S::new();
    let t = s.track(TrackKind::Audio, Route::Hardware("Out 3-4".into()));
    s.send(t, Route::Hardware("Cue".into()), false);
    let w = s.table(&["out 3-4"], &[]);
    assert_eq!(hops(&w, t, StageKind::Fader), vec![vec![(t, 0, Target::Sink("out 3-4".into()))]]);
    let w = s.table(&[], &[]);
    assert_eq!(w.stage(t, StageKind::Fader).unwrap().class, Class::NoConsequence);
    let w = s.table(&["Out 3-4", "Cue"], &[]);
    assert_eq!(hops(&w, t, StageKind::Fader).len(), 2, "a live cue is a terminal too");
}

/// A feedback edge the render drops (into a bus whose reader renders first) is not a path.
#[test]
fn a_dropped_feedback_edge_is_not_a_path() {
    let mut s = S::new();
    let (b0, b1) = (s.bus(), s.bus());
    let t = s.track(TrackKind::Audio, Route::Bus(b0));
    let a = s.aux(b0, Route::Main);
    s.send(a, Route::Bus(b1), false);
    let c = s.aux(b1, Route::Main);
    s.send(c, Route::Bus(b0), false);
    let w = s.table(&[], &[]);
    let paths = hops(&w, t, StageKind::Fader);
    assert_eq!(paths.len(), 2, "{paths:?}");
    assert!(paths.iter().all(|p| !p.iter().any(|h| h.0 == c && h.1 == 1)), "the loop's feedback edge is dropped: {paths:?}");
}

/// Keys: a post-fader key from a track with no path makes it key-only; a bypassed key insert or
/// a pre-fader key is no consumer of its fader; beside a path the key is ignored (keyed, class A).
#[test]
fn a_key_only_route_is_classified_key_only() {
    let mut s = S::new();
    let t = s.track(TrackKind::Audio, Route::None);
    let k = s.track(TrackKind::Audio, Route::Main);
    s.0.track_mut(k).unwrap().mixer.inserts[0] = Some(Insert::new("compressor"));
    let key = |pre: bool| KeySpec { keyed: s.row(k), id: k, slot: 0, from: KeyEnd::Strip(s.row(t)), pre, ch: 1 };
    let (post, pre) = (key(false), key(true));
    let w = s.table(&[], &[post]);
    assert_eq!((w.stage(t, StageKind::Fader).unwrap().class, w.stage(t, StageKind::Fader).unwrap().keyed), (Class::KeyOnly, true));
    assert_eq!(s.table(&[], &[pre]).stage(t, StageKind::Fader).unwrap().class, Class::NoConsequence, "a pre-fader key");
    s.0.track_mut(k).unwrap().mixer.inserts[0].as_mut().unwrap().bypass = true;
    assert_eq!(s.table(&[], &[post]).stage(t, StageKind::Fader).unwrap().class, Class::NoConsequence, "a bypassed consumer");
    s.0.track_mut(k).unwrap().mixer.inserts[0].as_mut().unwrap().bypass = false;
    s.0.track_mut(t).unwrap().mixer.output = Route::Main;
    let row = s.table(&[], &[post]).stage(t, StageKind::Fader).cloned().unwrap();
    assert_eq!((row.class, row.keyed), (Class::Applicable, true));
}

/// The class is structural: a send held fully off (level at the floor, muted) is still a path,
/// so a temporarily closed or moving route never makes its stage no consequence.
#[test]
fn a_closed_send_is_still_a_path() {
    let mut s = S::new();
    let bus = s.bus();
    let t = s.track(TrackKind::Audio, Route::None);
    s.send(t, Route::Bus(bus), false);
    s.0.track_mut(t).unwrap().mixer.sends[0].as_mut().unwrap().mute = true;
    s.aux(bus, Route::Main);
    let w = s.table(&[], &[]);
    assert_eq!(w.stage(t, StageKind::Fader).unwrap().class, Class::Applicable);
    assert_eq!(w.stage(t, StageKind::Fader).unwrap().paths.len(), 1);
}

/// A route into an aux with no output is storage, not a path: no consequence, the aux in storage.
#[test]
fn an_aux_without_output_is_storage_not_a_path() {
    let mut s = S::new();
    let bus = s.bus();
    let t = s.track(TrackKind::Audio, Route::Bus(bus));
    let x = s.aux(bus, Route::None);
    let w = s.table(&[], &[]);
    let row = w.stage(t, StageKind::Fader).unwrap();
    assert_eq!((row.class, row.paths.len()), (Class::NoConsequence, 0));
    assert_eq!((&*row.storage, &*row.links), (&[t, x][..], &[(0u16, 1u16)][..]));
}

/// VCAs: their live members' fader stages; a VCA with no live member is no consequence.
#[test]
fn a_vcas_row_lists_its_live_members() {
    let mut s = S::new();
    let v = s.track(TrackKind::Vca, Route::None);
    let empty = s.track(TrackKind::Vca, Route::None);
    let a = s.track(TrackKind::Audio, Route::Main);
    let b = s.track(TrackKind::Audio, Route::None);
    let off = s.track(TrackKind::Audio, Route::Main);
    for m in [a, b, off] {
        s.0.track_mut(m).unwrap().mixer.vca = Some(v.0);
    }
    s.0.track_mut(off).unwrap().inactive = true;
    let w = s.table(&[], &[]);
    let row = w.stage(v, StageKind::Vca).unwrap();
    let members: Vec<TrackId> = row.members.iter().map(|&k| w.stages[k as usize].track).collect();
    assert_eq!(members, vec![a, b]);
    assert!(row.members.iter().all(|&k| w.stages[k as usize].stage == StageKind::Fader));
    assert_eq!(row.class, Class::Applicable);
    assert_eq!(w.stage(empty, StageKind::Vca).unwrap().class, Class::NoConsequence);
}

/// An inactive VCA controls nothing (ADR 0058 decision 6, amended 2026-12-14): its row has no members
/// and no consequence, and active again it lists them.
#[test]
fn an_inactive_vcas_row_has_no_members() {
    let mut s = S::new();
    let v = s.track(TrackKind::Vca, Route::None);
    let a = s.track(TrackKind::Audio, Route::Main);
    s.0.track_mut(a).unwrap().mixer.vca = Some(v.0);
    for (inactive, members, class) in [(true, 0, Class::NoConsequence), (false, 1, Class::Applicable)] {
        s.0.track_mut(v).unwrap().inactive = inactive;
        let w = s.table(&[], &[]);
        let row = w.stage(v, StageKind::Vca).unwrap();
        assert_eq!((row.members.len(), row.class), (members, class), "inactive {inactive}");
    }
}

/// A master's level stage: one path, Main after itself and the masters after it; a strip's Main
/// path names the whole chain.
#[test]
fn masters_have_one_path_each_and_main_paths_name_the_chain() {
    let mut s = S::new();
    let (m1, m2) = (s.track(TrackKind::Master, Route::None), s.track(TrackKind::Master, Route::None));
    let t = s.track(TrackKind::Audio, Route::Main);
    let w = s.table(&[], &[]);
    let chain = |m: TrackId| w.path(w.stage(m, StageKind::Master).unwrap().paths[0]).unwrap().content.masters.clone();
    assert_eq!((chain(m1), chain(m2)), (vec![m1, m2], vec![m2]));
    assert_eq!(w.path(w.stage(t, StageKind::Fader).unwrap().paths[0]).unwrap().content.masters, vec![m1, m2]);
}

/// The applicability table (design a.2): which stage each lane drives; inert lanes none.
#[test]
fn the_applicability_table() {
    let trim = AutoParam::Plugin { slot: u8::MAX, param: "trim".into() };
    for kind in [TrackKind::Audio, TrackKind::Instrument, TrackKind::Midi, TrackKind::Aux, TrackKind::Folder] {
        assert_eq!(stage_of(kind, &AutoParam::Volume), Some(StageKind::Fader));
        assert_eq!(stage_of(kind, &trim), Some(StageKind::Fader));
        assert_eq!(stage_of(kind, &AutoParam::Mute), Some(StageKind::Gate));
        assert_eq!(stage_of(kind, &AutoParam::Pan(0)), None);
    }
    assert_eq!(stage_of(TrackKind::Master, &AutoParam::Volume), Some(StageKind::Master));
    assert_eq!(stage_of(TrackKind::Vca, &AutoParam::Volume), Some(StageKind::Vca));
    for kind in [TrackKind::Master, TrackKind::Vca] {
        assert_eq!((stage_of(kind, &trim), stage_of(kind, &AutoParam::Mute)), (None, None), "inert");
    }
}

/// The hops a walk visiting only hops of emitted paths makes: per stage, the distinct prefixes of
/// its enumerated paths (each prefix is one hop the depth-first walk pushes).
fn walked(w: &WritePaths) -> usize {
    w.stages
        .iter()
        .map(|r| {
            let mut seen = std::collections::HashSet::new();
            for &id in r.paths.iter() {
                let hops = &w.path(id).unwrap().content.hops;
                for n in 1..=hops.len() {
                    seen.insert(hops[..n].to_vec());
                }
            }
            seen.len()
        })
        .sum()
}

/// Overflow fails closed: 33 paths overflow the stage (applicable, nothing enumerated, no walk).
#[test]
fn thirty_three_paths_overflow_without_a_walk() {
    for n in [32, 33] {
        let mut s = S::new();
        let bus = s.bus();
        let t = s.track(TrackKind::Audio, Route::Bus(bus));
        for _ in 0..n {
            s.aux(bus, Route::Main);
        }
        let w = s.table(&[], &[]);
        let row = w.stage(t, StageKind::Fader).unwrap();
        assert_eq!((row.overflow, row.class), (n > PATH_ENUM, Class::Applicable), "{n} paths");
        assert_eq!(row.paths.len(), if n > PATH_ENUM { 0 } else { n });
    }
}

/// The judge's enumeration counterexample (design j.3, `a_truncated_branch_stops_enumeration`): a
/// chain of auxes each reaching the next bus twice (output and a send), so the paths double at
/// every stage and run longer than DEPTH. The reverse pass decides the overflow; no walk runs.
#[test]
fn a_truncated_branch_stops_enumeration() {
    let mut s = S::new();
    let buses: Vec<BusId> = (0..21).map(|_| s.bus()).collect();
    let t = s.track(TrackKind::Audio, Route::Bus(buses[0]));
    for k in 0..20 {
        let a = s.aux(buses[k], Route::Bus(buses[k + 1]));
        s.send(a, Route::Bus(buses[k + 1]), false);
    }
    s.aux(buses[20], Route::Main);
    let w = s.table(&[], &[]);
    let row = w.stage(t, StageKind::Fader).unwrap();
    assert!(row.overflow && row.paths.is_empty());
    // Visits are exactly the hops of the stages that did enumerate (the last auxes of the chain,
    // with few enough paths): the overflowing stages, the writer's included, visited nothing.
    assert_eq!(w.visits, walked(&w));
    let over = w.stages.iter().filter(|r| r.overflow).count();
    assert!(over >= 2 * 15, "{over} overflowing stages");
}

/// `a_dead_branch_graph_is_walked_in_bounded_work`: a bus read by 30 auxes with no output and one
/// to Main, each dead aux also sending to another dead bus: the walk visits exactly the hops of
/// the enumerated paths.
#[test]
fn a_dead_branch_graph_is_walked_in_bounded_work() {
    let mut s = S::new();
    let (bus, dead) = (s.bus(), s.bus());
    let t = s.track(TrackKind::Audio, Route::Bus(bus));
    for _ in 0..30 {
        let a = s.aux(bus, Route::None);
        s.send(a, Route::Bus(dead), false);
    }
    s.aux(dead, Route::None);
    s.aux(bus, Route::Main);
    let w = s.table(&[], &[]);
    assert_eq!(hops(&w, t, StageKind::Fader).len(), 1);
    assert_eq!(w.visits, walked(&w), "visits are the enumerated hops");
    assert_eq!(w.visits, 2 * 2 + 2, "the writer's two stages (two hops each) and the live aux's two (one hop each)");
}

/// The interner holds at most the previous table; an unchanged path keeps its id across
/// adoptions; a path removed and later returned is new; a send's generation changes with its
/// target.
#[test]
fn the_interner_holds_at_most_two_plans() {
    let mut s = S::new();
    let (b0, b1) = (s.bus(), s.bus());
    let t = s.track(TrackKind::Audio, Route::Main);
    s.send(t, Route::Bus(b0), false);
    s.aux(b0, Route::Main);
    s.aux(b1, Route::Main);
    let mut interner = PathInterner::default();
    let first = s.table_in(&[], &[], &mut interner);
    let ids = |w: &WritePaths| w.stage(t, StageKind::Fader).unwrap().paths.to_vec();
    let gen0 = first.paths.iter().find_map(|p| p.sends.first().copied()).unwrap().generation;
    for _ in 0..50 {
        let again = s.table_in(&[], &[], &mut interner);
        assert_eq!(ids(&again), ids(&first));
        assert!(interner.len() <= again.paths.len(), "{} entries", interner.len());
    }
    s.0.track_mut(t).unwrap().mixer.sends[0].as_mut().unwrap().target = Route::Bus(b1);
    let moved = s.table_in(&[], &[], &mut interner);
    let gen1 = moved.paths.iter().find_map(|p| p.sends.first().copied()).unwrap().generation;
    assert_ne!(gen0, gen1, "a retargeted send is a new edge generation");
    s.0.track_mut(t).unwrap().mixer.sends[0].as_mut().unwrap().target = Route::Bus(b0);
    let back = s.table_in(&[], &[], &mut interner);
    assert_eq!(ids(&back)[0], ids(&first)[0], "the output's path never left");
    assert_ne!(ids(&back)[1], ids(&first)[1], "a path that left and returned is a new path");
}

/// A path with more than SEND_HOPS send hops is unsupported.
#[test]
fn a_path_through_five_sends_is_unsupported() {
    let mut s = S::new();
    let buses: Vec<BusId> = (0..5).map(|_| s.bus()).collect();
    let t = s.track(TrackKind::Audio, Route::None);
    s.send(t, Route::Bus(buses[0]), false);
    for k in 0..5 {
        let a = s.aux(buses[k], if k == 4 { Route::Main } else { Route::None });
        if k < 4 {
            s.send(a, Route::Bus(buses[k + 1]), false);
        }
    }
    let w = s.table(&[], &[]);
    let p = w.path(w.stage(t, StageKind::Fader).unwrap().paths[0]).unwrap();
    assert_eq!((p.sends.len(), p.unsupported), (5, true));
}

/// The table's bytes are charged before it is made: the charge covers the table's own sizes.
#[test]
fn the_charge_bounds_the_table() {
    let mut s = S::new();
    let bus = s.bus();
    let t = s.track(TrackKind::Audio, Route::Bus(bus));
    s.send(t, Route::Hardware("Cue".into()), false);
    for _ in 0..8 {
        s.aux(bus, Route::Main);
    }
    let charged = bytes(&s.0).unwrap();
    let w = s.table(&["Cue"], &[]);
    let made = w.stages.len() * size_of::<StageRow>()
        + w.paths.iter().map(|p| size_of::<PathRow>() + p.content.hops.len() * size_of::<Hop>()).sum::<usize>();
    assert!(charged >= made && made > 0, "charged {charged}, made {made}");
}
