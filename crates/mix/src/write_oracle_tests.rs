//! The oracle on the design's worked numbers (#614 design b.6 and e), computed by propagation
//! alone: the converted Locate `[1098, 1115)` under each set of delays, the Stop table, the
//! earlier discard that still matters, the latent aux with no output, the repeated passage
//! through one path, the crossfade's final sample, a frozen node, the witness, and [`check`]
//! itself.
use super::*;

/// The converted Locate fixture: output `[1098, 1115)` discarded, the play goes on.
const LOCATE: (i64, i64) = (1_098, 1_115);

/// A writer reaching Main at each of `delays`: the first through its output, the others each
/// through a post-fader send into its own bus read by a node of that latency with an output to
/// Main.
fn paths(delays: &[i64]) -> Vec<Node> {
    let mut first = vec![Edge::out(To::Main, delays[0])];
    let mut readers = Vec::new();
    for (b, &d) in delays.iter().enumerate().skip(1) {
        first.push(Edge::send(To::Bus(b - 1), 0, false));
        readers.push(Node::new(Some(b - 1), d, vec![Edge::out(To::Main, 0)]));
    }
    let mut v = vec![Node::new(None, 0, first)];
    v.extend(readers);
    v
}

fn unheard(apps: &[App]) -> Vec<i64> {
    apps.iter().filter(|a| !a.heard).map(|a| a.r).collect()
}

fn span(a: i64, b: i64) -> Vec<i64> {
    (a..b).collect()
}

#[test]
fn the_oracles_crossfade_is_the_renders() {
    assert_eq!(XFADE as usize, crate::delay_line::XFADE);
}

/// b.6, first table: the applications each set of delays loses at the converted Locate.
#[test]
fn the_converted_locate_loses_what_no_path_presented() {
    let at = |delays: &[i64]| {
        let mut s = Scenario::new(paths(delays), 2_100, 2_300);
        s.discards = vec![LOCATE];
        // Applications from 1,200 on are beyond this fixture's question (the 960 path presents
        // them after the frontier).
        unheard(&run(&s)).into_iter().filter(|&r| r < 1_200).collect::<Vec<_>>()
    };
    assert_eq!(at(&[960]), span(138, 155));
    assert_eq!(at(&[0]), span(1_098, 1_115));
    assert_eq!(at(&[0, 960]), Vec::<i64>::new(), "the union loses nothing while playback continues through 2,074");
    assert_eq!(at(&[0, 5]), span(1_098, 1_110));
}

/// The alternate path's survival, by its occurrences: 1,100 is carried at 1,100 (discarded) and at
/// 2,060 (presented); 140 at once.
#[test]
fn application_1100_is_heard_at_2060_through_the_alternate_path() {
    let mut s = Scenario::new(paths(&[0, 960]), 2_100, 2_300);
    s.discards = vec![LOCATE];
    let apps = run(&s);
    assert_eq!(apps[1_100].reached, vec![(To::Main, 1_100), (To::Main, 2_060)]);
    assert!(apps[1_100].heard && apps[140].heard);
    assert!(!apps[1_100].uncertain, "nothing changed: no legitimate uncertainty");
}

/// b.6, the Stop table: the last application heard is `P - 1 - d_min`.
#[test]
fn a_stop_ends_the_heard_set_at_the_frontier_less_the_shortest_delay() {
    let last = |delays: &[i64], p: i64| {
        let mut s = Scenario::new(paths(delays), p, p);
        s.stop = true;
        run(&s).iter().filter(|a| a.heard).map(|a| a.r).max()
    };
    assert_eq!(last(&[0], 1_098), Some(1_097));
    assert_eq!(last(&[960], 1_098), Some(137));
    assert_eq!(last(&[0, 960], 1_098), Some(1_097));
    assert_eq!(last(&[960], 1_024), Some(63));
    assert_eq!(last(&[0, 960], 1_024), Some(1_023));
}

/// b.6, "Earlier discards still matter": {0, 960}, the Locate, then Stop at `P = 2,060`: written
/// End 1,099, Start 1,115, End 2,059.
#[test]
fn locate_then_stop_leaves_the_earlier_hole() {
    let mut s = Scenario::new(paths(&[0, 960]), 2_200, 2_060);
    s.discards = vec![LOCATE];
    s.stop = true;
    s.end = 2_200;
    let apps = run(&s);
    let written: Vec<bool> = apps.iter().map(|a| a.heard).collect();
    assert_eq!(boundaries(s.len, &written), vec![(false, 1_099), (true, 1_115), (false, 2_059)]);
}

/// b.6, "Latent aux, no output": the application parked in a 2,048-sample insert with no route
/// has no consequence; a Stop inside its storage finds it stored; an adoption connecting the aux
/// to Main while it is stored gives it a consequence and makes it legitimately uncertain.
#[test]
fn a_latent_aux_without_output_stores_and_a_connection_carries_it() {
    let nodes = || vec![Node::new(None, 0, vec![Edge::out(To::Bus(0), 0)]), Node::new(Some(0), 2_048, Vec::new())];
    let mut s = Scenario::new(nodes(), 10_001, 10_500);
    s.end = 10_500;
    s.stop = true;
    let a = &run(&s)[10_000];
    assert!(!a.consequence() && a.stored && !a.heard);
    let mut s = Scenario::new(nodes(), 10_001, 13_000);
    let a = &run(&s)[10_000];
    assert!(!a.consequence() && !a.stored && !a.uncertain, "drained with nothing changed: no consequence");
    assert_eq!(a.resident, 12_048);
    s.nodes[1].edges.push(Edge { exists: vec![(10_500, i64::MAX)], ..Edge::out(To::Main, 0) });
    let a = &run(&s)[10_000];
    assert_eq!(a.reached, vec![(To::Main, 12_048)]);
    assert!(a.heard && a.uncertain, "connected while stored");
}

/// b.6, "Repeated passage through the same path": a sole post-fader send (64, a 2,048 line), its
/// own factor closed at application 10,000's first passage (10,064); the tap moves to 960 at
/// 10,500 with the send open, so 10,000 passes again at 10,960, Open, and a Locate discards it.
/// The model: a consequence, never heard, uncertain (the read changed while it was resident).
#[test]
fn a_repeated_passage_through_the_same_path_is_a_consequence_and_uncertain() {
    let mut send = Edge::send(To::Bus(0), 64, false);
    send.delay.push((10_500, 960));
    send.closed = vec![(0, 10_500)];
    let mut s = Scenario::new(vec![Node::new(None, 0, vec![send]), Node::new(Some(0), 0, vec![Edge::out(To::Main, 0)])], 10_001, 13_000);
    s.discards = vec![(10_900, 11_000)];
    let a = &run(&s)[10_000];
    assert_eq!(a.reached, vec![(To::Main, 10_960)]);
    assert!(a.consequence() && !a.heard && a.uncertain);
}

/// A crossfade carries both taps' tags until its final sample (`done = XFADE - 1`), and only the
/// new tap's from `done = XFADE`.
#[test]
fn a_crossfade_carries_both_tags_through_its_final_sample() {
    let mut out = Edge::out(To::Main, 10);
    out.delay.push((1_000, 64));
    let s = Scenario::new(vec![Node::new(None, 0, vec![out])], 1_400, 1_400);
    let apps = run(&s);
    let at = |q: i64| apps.iter().filter(|a| a.reached.contains(&(To::Main, q))).map(|a| a.r).collect::<Vec<_>>();
    assert_eq!(at(999), vec![989]);
    assert_eq!(at(1_000), vec![990], "done 0: the old tap only");
    assert_eq!(at(1_001), vec![937, 991]);
    assert_eq!(at(1_255), vec![1_191, 1_245], "the final crossfade sample still reads the old tap");
    assert_eq!(at(1_256), vec![1_192]);
}

/// An idle line holds nothing: a delay asked of a line nothing read delayed starts from silence at
/// once (no crossfade), as the render zeroes it.
#[test]
fn an_idle_line_starts_from_silence() {
    let mut out = Edge::out(To::Main, 0);
    out.delay.push((1_000, 64));
    let s = Scenario::new(vec![Node::new(None, 0, vec![out])], 1_400, 1_400);
    let apps = run(&s);
    let at = |q: i64| apps.iter().filter(|a| a.reached.contains(&(To::Main, q))).map(|a| a.r).collect::<Vec<_>>();
    assert_eq!(at(999), vec![999]);
    assert_eq!(at(1_000), Vec::<i64>::new());
    assert_eq!(at(1_063), Vec::<i64>::new());
    assert_eq!(at(1_064), vec![1_000]);
}

/// A frozen node keeps what its insert holds: 950 enters a 100-sample insert, the node is skipped
/// from 1,000 to 1,300, and 950 emerges after 100 executed samples, at 1,350.
#[test]
fn a_frozen_node_holds_its_contents_until_it_has_executed_its_latency() {
    let mut x = Node::new(Some(0), 100, vec![Edge::out(To::Main, 0)]);
    x.frozen = vec![(1_000, 1_300)];
    let s = Scenario::new(vec![Node::new(None, 0, vec![Edge::out(To::Bus(0), 0)]), x], 1_000, 2_000);
    let apps = run(&s);
    assert_eq!(apps[950].reached, vec![(To::Main, 1_350)]);
    assert_eq!(apps[899].reached, vec![(To::Main, 999)]);
    assert!(apps[950].uncertain, "the freeze falls in its passage window");
}

/// The witness is the send's own factor; the gate's application rides a pre-fader send's strip
/// factor at its own render sample; a closed send carries nothing.
#[test]
fn the_send_witness_and_the_gate_on_a_pre_fader_send() {
    let mut cue = Edge::send(To::Sink(0), 30, true);
    cue.closed = vec![(500, 600)];
    let mut s = Scenario::new(vec![Node::new(None, 0, vec![Edge::out(To::Main, 10), cue])], 1_000, 1_000);
    let fader = run(&s);
    assert_eq!(fader[100].reached, vec![(To::Main, 110)], "the fader's tag never rides the pre-fader line");
    s.stage = Stage::Gate;
    let gate = run(&s);
    assert_eq!(gate[100].reached, vec![(To::Sink(0), 100), (To::Main, 110)], "the strip factor at r, after the delayed read");
    assert_eq!(gate[550].reached, vec![(To::Main, 560)], "closed by its own factor");
}

/// `r` and `k` apart: the point of `r` goes at `r - Δ(r)`.
#[test]
fn the_point_goes_at_the_source_ordinal() {
    let mut s = Scenario::new(paths(&[0]), 3_000, 3_000);
    s.delta = vec![(0, 960), (2_048, 1_200)];
    let apps = run(&s);
    assert_eq!((apps[2_047].k, apps[2_048].k), (1_087, 848));
}

/// [`check`] on a correct outcome and on each kind of wrong one.
#[test]
fn the_check_names_each_violation() {
    let mut s = Scenario::new(paths(&[0]), 20, 20);
    s.discards = vec![(5, 8)];
    // The pressure variant: the capacity cases below report events.
    s.shrunk = true;
    let truth = run(&s);
    let right = |s: &Scenario| {
        let mut o = Outcome::default();
        for a in &truth {
            o.decided.push((a.r, (!a.heard).then_some(Omit::Unheard)));
            if a.heard {
                o.points.push((a.r, a.k));
            }
        }
        o.cuts = boundaries(s.len, &truth.iter().map(|a| a.heard).collect::<Vec<_>>());
        o
    };
    assert_eq!(check(&s, &truth, &right(&s)), Vec::new());
    assert_eq!(right(&s).cuts, vec![(false, 4), (true, 8)]);
    let mut o = right(&s);
    o.points.push((6, 6));
    assert_eq!(check(&s, &truth, &o)[0], Violation::WrittenUnheard(6));
    let mut o = right(&s);
    o.points.push((3, 3));
    assert_eq!(check(&s, &truth, &o)[0], Violation::Duplicate(3));
    // Application `r` not written for `why`: its decision, no point, the cuts of what is written.
    let omit = |r: i64, why: Omit| {
        let mut o = right(&s);
        o.decided[r as usize].1 = Some(why);
        o.points.retain(|p| p.0 != r);
        let mut w = vec![false; s.len as usize];
        o.points.iter().for_each(|p| w[p.0 as usize] = true);
        o.cuts = boundaries(s.len, &w);
        o
    };
    let o = omit(3, Omit::Unheard);
    assert_eq!(check(&s, &truth, &o), vec![Violation::HeardNotWritten(3)]);
    let mut o = omit(3, Omit::Unconfirmed);
    assert_eq!(check(&s, &truth, &o), vec![Violation::HeardNotWritten(3)], "a capacity reason needs a capacity event");
    o.capacity = vec![Event { kind: Capacity::Hull, range: (3, 4) }];
    o.counted = vec![(Capacity::Hull, 1)];
    assert_eq!(check(&s, &truth, &o), Vec::new());
    let mut o = right(&s);
    o.decided[6].1 = Some(Omit::Unsettled);
    assert_eq!(check(&s, &truth, &o), vec![Violation::Unjustified(6, Omit::Unsettled)], "movement needs a change");
    let o = omit(3, Omit::Unrouted);
    assert_eq!(check(&s, &truth, &o), vec![Violation::HeardNotWritten(3)], "today's unrouted reason never excuses a heard application");
    // Completeness (review B2): an application never decided, one decided twice, a write decision
    // with no point, a point with no write decision.
    let mut o = right(&s);
    o.decided.remove(9);
    assert_eq!(check(&s, &truth, &o), vec![Violation::Undecided(9), Violation::Unpaired { r: 9, point: true }, Violation::HeardNotWritten(9)]);
    let mut o = right(&s);
    o.decided.push((19, None));
    assert_eq!(check(&s, &truth, &o), vec![Violation::DecidedTwice(19)]);
    let mut o = right(&s);
    o.points.retain(|p| p.0 != 3);
    assert_eq!(
        check(&s, &truth, &o)[..2],
        [
            Violation::Cuts { want: vec![(false, 2), (true, 4), (false, 4), (true, 8)], got: o.cuts.clone() },
            Violation::Unpaired { r: 3, point: false }
        ]
    );
    assert!(check(&s, &truth, &o).contains(&Violation::HeardNotWritten(3)), "a write decision without its point loses the application");
    let mut o = right(&s);
    o.decided[6].1 = None;
    assert_eq!(check(&s, &truth, &o), vec![Violation::Unpaired { r: 6, point: false }]);
    let mut o = right(&s);
    o.decided.swap(1, 2);
    assert_eq!(check(&s, &truth, &o), vec![Violation::Order(1)]);
}

/// A point or a decision for an application outside the scenario's range is a violation of its
/// own (review of #614 paths, step 4.0, hole 1): an End or GlideEnd point invented one past the
/// last application (an off-by-one at a Stop), or one before the first, never passes silently.
/// Red before the check named them: an invented point at `len` or `-1` passed.
#[test]
fn a_point_or_decision_outside_the_applications_is_a_violation() {
    let s = Scenario::new(paths(&[0]), 20, 20);
    let truth = run(&s);
    let right = || {
        let mut o = Outcome::default();
        for a in &truth {
            o.decided.push((a.r, None));
            o.points.push((a.r, a.k));
        }
        o
    };
    assert_eq!(check(&s, &truth, &right()), Vec::new());
    let mut o = right();
    o.points.push((20, 20));
    assert_eq!(check(&s, &truth, &o), vec![Violation::NoSuchApplication(20)], "a point one past the last application");
    let mut o = right();
    o.points.insert(0, (-1, -1));
    assert_eq!(check(&s, &truth, &o), vec![Violation::NoSuchApplication(-1)], "a point before the first application");
    let mut o = right();
    o.decided.push((20, Some(Omit::Unheard)));
    assert_eq!(check(&s, &truth, &o), vec![Violation::NoSuchApplication(20)], "a decision one past the last application");
}

/// Capacity is not self-certified (review of #614 paths, step 4.0, hole 2): at the default
/// capacities no capacity event is permitted, so one counted event over the whole range no longer
/// excuses every heard application as `unconfirmed`. Only the capacity-pressure variant (tables
/// shrunk) accepts events, one per counter increment: a counter that rose by three (a failed fill
/// counts the ENTRIES it dropped) with one event reported is miscounted.
/// Red before the check named them: the default-size outcome passed with no violation.
#[test]
fn one_counted_event_over_the_whole_range_excuses_nothing_at_default_sizes() {
    let mut s = Scenario::new(paths(&[0]), 20, 20);
    let truth = run(&s);
    let mut o = Outcome {
        decided: (0..s.len).map(|r| (r, Some(Omit::Unconfirmed))).collect(),
        capacity: vec![Event { kind: Capacity::Hull, range: (0, 20) }],
        counted: vec![(Capacity::Hull, 1)],
        ..Outcome::default()
    };
    let found = check(&s, &truth, &o);
    assert_eq!(found.first(), Some(&Violation::CapacityAtDefault { events: 1, counted: 1 }), "{found:?}");
    assert!(found.contains(&Violation::HeardNotWritten(0)) && found.contains(&Violation::HeardNotWritten(19)), "{found:?}");
    let c = Outcome {
        decided: (0..s.len).map(|r| (r, None)).collect(),
        points: truth.iter().map(|a| (a.r, a.k)).collect(),
        counted: vec![(Capacity::Store, 2)],
        ..Outcome::default()
    };
    assert_eq!(
        check(&s, &truth, &c),
        vec![Violation::Uncounted { kind: Capacity::Store, events: 0, counted: 2 }, Violation::CapacityAtDefault { events: 0, counted: 2 }],
        "a loss counted at default sizes"
    );
    s.shrunk = true;
    assert_eq!(check(&s, &truth, &o), Vec::new(), "the pressure variant: the oracle cannot know whether the table filled");
    o.counted = vec![(Capacity::Hull, 3)];
    assert_eq!(check(&s, &truth, &o)[0], Violation::Uncounted { kind: Capacity::Hull, events: 1, counted: 3 }, "one event per counter increment");
}

/// The oracle's history wait (F05, as `EdgeTap::step` executes it): an edge at 100 asked for 1,000
/// at 300, on a line live since 0. It keeps reading at 100 until the line holds 1,000 samples of
/// history (render ordinal 1,000), then crossfades: every Main sample from 100 on carries an
/// application (no silence the line never held), application 600 is carried at 700 by the old
/// delay, and at 1,050 the crossfade carries both 950 and 50. The waiting interval is a change
/// (legitimately uncertain). Negative control: the wait removed (the crossfade at 300 reads
/// history the line never held: samples 556 to 999 carry nothing).
#[test]
fn a_growing_delay_waits_for_history() {
    let mut e = Edge::out(To::Main, 100);
    e.delay.push((300, 1_000));
    let s = Scenario::new(vec![Node::new(None, 0, vec![e])], 2_000, 4_000);
    let apps = run(&s);
    let mut carried = vec![false; 4_000];
    for a in &apps {
        for &(_, q) in &a.reached {
            carried[q as usize] = true;
        }
    }
    let silent: Vec<usize> = (100..3_000).filter(|&n| !carried[n]).collect();
    assert!(silent.is_empty(), "silent samples: {} from {:?}", silent.len(), silent.first());
    assert!(apps[600].reached.contains(&(To::Main, 700)));
    assert!(apps[950].reached.contains(&(To::Main, 1_050)) && apps[50].reached.contains(&(To::Main, 1_050)));
    assert!(apps[600].uncertain && apps[880].uncertain, "the wait is a change");
}

/// A change on the stage's storage never excuses an application with a surviving confirmation
/// (the regression of the review of #614 paths, kept under the judging round's ruling (c); it was
/// `uncertainty_is_scoped_to_the_nodes_an_application_passed_through`). The writer's output waits
/// 100 (its line holds every application for its 2,048 samples); a post-fader send, closed by its
/// own factor below 250, feeds a 64-sample reader on Main; a reader of a bus nobody writes changes
/// its latency at 300, and so does the first reader. The first reader is in the stage's storage set
/// (closed routes included), so its change is movement for every application still resident,
/// 100 and 260 alike; the reader of the unwritten bus is not in it. But 100 and 260 were each
/// presented through the writer's output, whose route never changed: a surviving positive proof,
/// so an `unsettled` omission of 100 loses a heard application.
/// Negative control: an `unsettled` omission accepted on movement alone (the confirmation ignored).
#[test]
fn a_change_on_the_stages_storage_never_excuses_a_surviving_confirmation() {
    let mut send = Edge::send(To::Bus(0), 0, false);
    send.closed = vec![(0, 250)];
    let mut reader = Node::new(Some(0), 64, vec![Edge::out(To::Main, 0)]);
    reader.latency.push((300, 128));
    let mut stranger = Node::new(Some(1), 64, vec![Edge::out(To::Main, 0)]);
    stranger.latency.push((300, 128));
    let nodes = vec![Node::new(None, 0, vec![Edge::out(To::Main, 100), send]), reader, stranger];
    let s = Scenario::new(nodes.clone(), 400, 3_000);
    let apps = run(&s);
    assert!(apps[100].heard && apps[100].resident >= 300, "heard and resident when the readers change");
    assert!(apps[100].moved && apps[100].confirmed, "the stage's storage moved while it was resident; its own route presented it steadily");
    assert!(apps[260].moved && apps[260].stretched && apps[260].confirmed, "its reader's route moved under it; the output's did not");
    let mut quiet = nodes;
    quiet[1].latency.truncate(1);
    assert!(!run(&Scenario::new(quiet, 400, 3_000))[260].uncertain, "a reader outside the stage's storage is not its uncertainty");
    let mut o = Outcome::default();
    let written: Vec<bool> = apps.iter().map(|a| a.r != 100).collect();
    for a in &apps {
        o.decided.push((a.r, (a.r == 100).then_some(Omit::Unsettled)));
        if a.r != 100 {
            o.points.push((a.r, a.k));
        }
    }
    o.cuts = boundaries(s.len, &written);
    assert_eq!(check(&s, &apps, &o), vec![Violation::HeardNotWritten(100)], "an unsettled omission despite a surviving confirmation");
}

/// An outcome that writes every truly heard application, omits `unsettled` the listed ones, and
/// gives every other application the proven-discard reason.
fn writes_heard(s: &Scenario, apps: &[App], unsettled: &[i64]) -> Outcome {
    let mut o = Outcome::default();
    let mut written = vec![false; s.len as usize];
    for a in apps {
        let omit = if unsettled.contains(&a.r) { Some(Omit::Unsettled) } else { (!a.heard).then_some(Omit::Unheard) };
        o.decided.push((a.r, omit));
        if omit.is_none() {
            o.points.push((a.r, a.k));
            written[a.r as usize] = true;
        }
    }
    o.cuts = boundaries(s.len, &written);
    o
}

/// The coordinator's ruling on a skipped writing strip (2026-12-16, the review of #614 r8 (c)'s
/// open question): a strip that did not process a block applied nothing there and nothing was heard
/// from it; a step that became due then is reported at its next processed block. The writer node
/// is skipped over `[64, 128)` (blocks of 64, everything presented): its skipped applications are
/// neither written nor counted as omissions (a proven discard, no `unsettled`), the run ends at the
/// last processed application (End 63) and resumes at the next (Start 128). Writing them is
/// rejected. (The oracle also accepts an `unsettled` omission of them: a skip is movement on the
/// writer's own route, design h.1. The ruling's outcome is the uncounted one.)
/// Negative control: the oracle runs the writer through its skip: 64 to 127 heard.
#[test]
fn a_skipped_writing_strip_writes_and_counts_nothing_for_its_skipped_applications() {
    let mut w = Node::new(None, 0, vec![Edge::out(To::Main, 0)]);
    w.frozen = vec![(64, 128)];
    let mut s = Scenario::new(vec![w], 300, 600);
    s.blocks = Blocks::Every(64);
    let apps = run(&s);
    assert!(apps[64..128].iter().all(|a| !a.heard && !a.consequence()), "nothing applied, nothing heard");
    assert!(apps[..64].iter().chain(&apps[128..]).all(|a| a.heard), "every processed application is heard");
    let o = writes_heard(&s, &apps, &[]);
    assert_eq!(o.cuts, vec![(false, 63), (true, 128)], "the run ends at 63 and resumes at 128");
    assert_eq!(check(&s, &apps, &o), Vec::new());
    // Writing them is rejected: nothing of them was heard.
    let mut written = writes_heard(&s, &apps, &[]);
    written.decided.iter_mut().for_each(|d| d.1 = None);
    written.points = apps.iter().map(|a| (a.r, a.k)).collect();
    written.cuts = Vec::new();
    let v = check(&s, &apps, &written);
    assert!(span(64, 128).iter().all(|r| v.contains(&Violation::WrittenUnheard(*r))), "{:?}", v.iter().take(4).collect::<Vec<_>>());
}

/// The ruling's first separating fixture (the judging round on the oracle's uncertainty scope,
/// rule (c)): the writer reaches Main through its output at 64 (its post-fader line live, 2,048
/// samples), and through a post-fader send, closed by its own factor over every application, into a
/// bus read by X (a 300-sample insert, onto Main); X is skipped from 600 to 700; Main steady;
/// output `[560, 570)` discarded. Application 500 (its only occurrence, 564, discarded) is
/// resident in the stage's storage when X freezes: an `unsettled` omission of it is accepted with
/// no point. Application 510 was presented at 574 on a route that never changed: it must be
/// written exactly once, and `unsettled` is a heard application lost. This separates the
/// passed-through rule (500 never entered X: rejected) from the design, and catches a blanket
/// stage-wide excuse (510).
/// Negative controls: the confirmation ignored (510's omission passes); movement only on the
/// writer's own node (500's omission is unjustified).
#[test]
fn a_closed_siblings_freeze_excuses_a_discarded_application_never_a_presented_one() {
    let mut send = Edge::send(To::Bus(0), 0, false);
    send.closed = vec![(0, 1_000)];
    let mut x = Node::new(Some(0), 300, vec![Edge::out(To::Main, 0)]);
    x.frozen = vec![(600, 700)];
    let mut s = Scenario::new(vec![Node::new(None, 0, vec![Edge::out(To::Main, 64), send]), x], 1_000, 3_000);
    s.discards = vec![(560, 570)];
    let apps = run(&s);
    let (a, b) = (&apps[500], &apps[510]);
    assert_eq!((a.reached.clone(), b.reached.clone()), (vec![(To::Main, 564)], vec![(To::Main, 574)]));
    assert!(!a.heard && a.moved && !a.confirmed, "500: discarded, resident in the stage's storage when X froze");
    assert!(b.heard && b.moved && b.confirmed, "510: presented on a route that never changed");
    assert_eq!(check(&s, &apps, &writes_heard(&s, &apps, &[500])), Vec::new(), "Unsettled(500), no point");
    assert_eq!(check(&s, &apps, &writes_heard(&s, &apps, &[500, 510])), vec![Violation::HeardNotWritten(510)]);
    let mut twice = writes_heard(&s, &apps, &[500]);
    twice.points.push((510, b.k));
    assert_eq!(check(&s, &apps, &twice), vec![Violation::Duplicate(510)], "exactly one point at k(510)");
}

/// The ruling's second separating fixture: one steady zero-delay route through X to Main (idle
/// lines, no insert latency; 10-sample blocks). Application 500 renders normally and has left all
/// storage at once. X is skipped from the block at 510 while the frontier in effect is 495 (the
/// converter's reach makes it lag); presentation later passes 500 with no discard. The path's
/// stretch opens at `min(510, 495 - 0) = 495` and covers 500 although its storage lifetime ended:
/// an `unsettled` omission of 500 is accepted. With the frontier at 501 when X is skipped, 500 was
/// already presented on a steady route: the point is required. This separates a static `[r, r + H]`
/// window from the design's frontier-aware stretch.
/// Negative control: the stretch measured against the render position instead of the frontier in
/// effect (500 is not stretched; its omission is a heard application lost).
#[test]
fn a_lagging_frontier_stretches_a_route_beyond_its_storage() {
    let at = |p: i64| {
        let mut x = Node::new(Some(0), 0, vec![Edge::out(To::Main, 0)]);
        x.frozen = vec![(510, 520)];
        let mut s = Scenario::new(vec![Node::new(None, 0, vec![Edge::out(To::Bus(0), 0)]), x], 1_000, 2_000);
        s.blocks = Blocks::Every(10);
        s.presenting = vec![(510, p)];
        s
    };
    let s = at(495);
    let apps = run(&s);
    let a = &apps[500];
    assert!(a.heard && a.resident == 500 && !a.moved, "heard at 500, gone from every storage at once");
    assert!(a.stretched && !a.confirmed, "the route moved before the frontier passed 500");
    assert_eq!(check(&s, &apps, &writes_heard(&s, &apps, &[500])), Vec::new(), "Unsettled(500) accepted");
    let s = at(501);
    let apps = run(&s);
    assert!(apps[500].confirmed && !apps[500].stretched, "presented before the route moved");
    assert_eq!(check(&s, &apps, &writes_heard(&s, &apps, &[500])), vec![Violation::HeardNotWritten(500)]);
    assert_eq!(check(&s, &apps, &writes_heard(&s, &apps, &[])), Vec::new(), "the confirmed point written");
}

/// A route through a skipped reader is not steady while the reader is skipped (design a.6,
/// participation; b.1 step 2): an application whose tag reached the reader's input while it was
/// skipped was dropped there, never presented, and its occurrence on that route is uncertain, so
/// an `unsettled` omission of it is accepted, as the design decides UNPROVEN, even though no
/// terminal sample carries it and no storage holds it. The writer's zero-delay output feeds a
/// bus read by X (no latency, its edge to Main idle); X is skipped from 64 to 128 (64-sample
/// blocks). Application 100 is dropped; application 200 is presented on a route that never moved
/// while it was in flight and must be written.
/// Red before the oracle counted a dropped tag: `Unjustified(100, Unsettled)`.
#[test]
fn a_tag_dropped_by_a_skipped_reader_is_an_uncertain_occurrence() {
    let mut x = Node::new(Some(0), 0, vec![Edge::out(To::Main, 0)]);
    x.frozen = vec![(64, 128)];
    let mut s = Scenario::new(vec![Node::new(None, 0, vec![Edge::out(To::Bus(0), 0)]), x], 300, 600);
    s.blocks = Blocks::Every(64);
    let apps = run(&s);
    assert!(apps[100].reached.is_empty() && apps[100].resident == 100, "dropped, never stored");
    assert_eq!(check(&s, &apps, &writes_heard(&s, &apps, &[100])), Vec::new(), "Unsettled(100) accepted");
    assert!(apps[200].heard && apps[200].confirmed);
    assert_eq!(check(&s, &apps, &writes_heard(&s, &apps, &[100, 200])), vec![Violation::HeardNotWritten(200)]);
}

/// A skip is movement for as long as it lasts (design h.1: a skipped strip makes every path
/// through it unsteady for each skipped sub-block; h.2: the resident uncertainty range keeps
/// widening until the term is steady again), not only at its first and last sample. The writer
/// feeds A (a 50-sample insert), which feeds X, skipped from 100 to the end of the play; a Stop at
/// 300 with the frontier at 250. Application 280 sits in A's insert when the Stop clears it,
/// resident while X is still skipped: an `unsettled` omission of it is accepted, as the design
/// decides UNPROVEN (step 5 before step 7).
/// Red while a skip counted only at its two edges: `Unjustified(280, Unsettled)`.
#[test]
fn a_skip_is_movement_for_as_long_as_it_lasts() {
    let a = Node::new(Some(0), 50, vec![Edge::out(To::Bus(1), 0)]);
    let mut x = Node::new(Some(1), 0, vec![Edge::out(To::Main, 0)]);
    x.frozen = vec![(100, 1_000)];
    let mut s = Scenario::new(vec![Node::new(None, 0, vec![Edge::out(To::Bus(0), 0)]), a, x], 300, 250);
    s.stop = true;
    s.end = 300;
    let apps = run(&s);
    assert!(!apps[280].heard && apps[280].stored && apps[280].resident >= 300, "stored upstream of the skipped reader at the Stop");
    assert_eq!(check(&s, &apps, &writes_heard(&s, &apps, &[280])), Vec::new(), "Unsettled(280) accepted");
}

/// F1 (coordination/codex-judge-614-f1-f2.md, the narrower rule): an executed unsteady term covers
/// the whole of its last affected render block, on the actual schedule. The writer's zero-delay
/// output feeds a bus read by X, skipped over `[64, 128)` (64-sample blocks): X resumes in the
/// block `[128, 192)`, unsteady through its end (revision 5), so application 130, carried only
/// through X, omitted `unsettled` is accepted; the next block is steady (192's omission loses a
/// heard application). With an independent steady direct output to Main also carrying 130 and
/// presented, its confirmation survives: the omission is a heard application lost.
/// Red before F1: `[HeardNotWritten(130)]` for the sole route.
#[test]
fn an_executed_skip_is_unsteady_through_the_block_it_resumes_in() {
    let at = |direct: bool| {
        let mut x = Node::new(Some(0), 0, vec![Edge::out(To::Main, 0)]);
        x.frozen = vec![(64, 128)];
        let mut out = vec![Edge::out(To::Bus(0), 0)];
        if direct {
            out.push(Edge::out(To::Main, 0));
        }
        let mut s = Scenario::new(vec![Node::new(None, 0, out), x], 300, 600);
        s.blocks = Blocks::Every(64);
        s
    };
    let s = at(false);
    let apps = run(&s);
    assert!(apps[130].heard && apps[130].uncertain && !apps[130].confirmed, "130: through X's resume block only");
    assert_eq!(check(&s, &apps, &writes_heard(&s, &apps, &[130])), Vec::new(), "Unsettled(130) accepted");
    assert_eq!(check(&s, &apps, &writes_heard(&s, &apps, &[192])), vec![Violation::HeardNotWritten(192)], "the next block is steady");
    let s = at(true);
    let apps = run(&s);
    assert!(apps[130].confirmed, "130: presented on the direct route, which never moved");
    assert_eq!(check(&s, &apps, &writes_heard(&s, &apps, &[130])), vec![Violation::HeardNotWritten(130)], "a surviving confirmation");
}

/// F1's negative control against blanket rounding (codex-judge-614-f1-f2.md (b)): an idle line
/// that restarts at its new delay executes no crossfade; its nominal delay-change span is not
/// rounded to the block's end. The writer's output to Main is idle (delay 0) and asks 600 from
/// 2,880 (96-sample blocks): application 3,140, past the nominal span `[2,880, 3,136)` and
/// presented at 3,740, must be written exactly once; `unsettled` is a heard application lost
/// (rounding the nominal span to 3,168 would excuse it).
#[test]
fn an_idle_line_restart_is_not_rounded_into_uncertainty() {
    let mut e = Edge::out(To::Main, 0);
    e.delay = vec![(0, 0), (2_880, 600)];
    let mut s = Scenario::new(vec![Node::new(None, 0, vec![e])], 4_000, 5_000);
    s.blocks = Blocks::Every(96);
    let apps = run(&s);
    let a = &apps[3_140];
    assert_eq!(a.reached, vec![(To::Main, 3_740)]);
    assert!(a.heard && a.confirmed && !a.uncertain, "steady at its new delay");
    assert_eq!(check(&s, &apps, &writes_heard(&s, &apps, &[3_140])), vec![Violation::HeardNotWritten(3_140)]);
    assert_eq!(check(&s, &apps, &writes_heard(&s, &apps, &[])), Vec::new(), "the point written once");
    let mut twice = writes_heard(&s, &apps, &[]);
    twice.points.push((3_140, a.k));
    assert_eq!(check(&s, &apps, &twice), vec![Violation::Duplicate(3_140)], "exactly one point at k(3,140)");
}

/// `unconfirmed` is accepted only for a capacity event the implementation counted (review of #614
/// paths: "accept Unconfirmed only for capacity events the adapter observes"): application 3 of a
/// plain path, heard, omitted `unconfirmed`. With no event, or an event whose kind the
/// implementation did not count as often as events of it were reported, or a count with no event,
/// it is a heard application lost; an event outside the applications is a violation of its own;
/// with an event the implementation counted, the omission stands.
/// Negative control: events accepted whatever the counters say (the old rule).
#[test]
fn an_unconfirmed_omission_needs_a_counted_capacity_event() {
    // The pressure variant: at the default capacities no event is accepted at all.
    let s = Scenario { shrunk: true, ..Scenario::new(paths(&[0]), 20, 20) };
    let truth = run(&s);
    let omitted = |capacity: Vec<Event>, counted: Vec<(Capacity, u64)>| {
        let mut o = Outcome::default();
        let written: Vec<bool> = (0..s.len).map(|r| r != 3).collect();
        for a in &truth {
            o.decided.push((a.r, (a.r == 3).then_some(Omit::Unconfirmed)));
            if a.r != 3 {
                o.points.push((a.r, a.k));
            }
        }
        o.cuts = boundaries(s.len, &written);
        o.capacity = capacity;
        o.counted = counted;
        check(&s, &truth, &o)
    };
    let hull = Event { kind: Capacity::Hull, range: (2, 5) };
    assert_eq!(omitted(Vec::new(), Vec::new()), vec![Violation::HeardNotWritten(3)], "no event");
    assert_eq!(omitted(vec![hull], vec![(Capacity::Hull, 1)]), Vec::new(), "a counted event");
    let evidence = Event { kind: Capacity::Evidence, range: (10, 12) };
    assert_eq!(omitted(vec![evidence, hull], vec![(Capacity::Evidence, 1), (Capacity::Hull, 1)]), Vec::new(), "counted events of two kinds");
    assert_eq!(
        omitted(vec![hull], Vec::new()),
        vec![Violation::Uncounted { kind: Capacity::Hull, events: 1, counted: 0 }, Violation::HeardNotWritten(3)],
        "an event the implementation never counted"
    );
    assert_eq!(
        omitted(Vec::new(), vec![(Capacity::Arena, 1)]),
        vec![Violation::Uncounted { kind: Capacity::Arena, events: 0, counted: 1 }, Violation::HeardNotWritten(3)],
        "a count with no event"
    );
    assert_eq!(
        omitted(vec![hull, Event { kind: Capacity::EdgeLog, range: (0, 1) }], vec![(Capacity::Hull, 1), (Capacity::EdgeLog, 2)]),
        vec![Violation::Uncounted { kind: Capacity::EdgeLog, events: 1, counted: 2 }],
        "another kind miscounted leaves the counted hull standing"
    );
    assert_eq!(
        omitted(vec![Event { kind: Capacity::Store, range: (3, 40) }], vec![(Capacity::Store, 1)]),
        vec![Violation::CapacityRange(3, 40), Violation::HeardNotWritten(3)],
        "an event reaching outside the applications"
    );
}
