//! DSP equivalence of the task graph under any scheduling condition (issue #210, ADR 0029
//! amendment section 8): seeded stall schedules, skips as the only difference, state continuity
//! across the holes.
//!
//! **The property.** For every keyed topology of `sidechain.rs` and `render_graph.rs` (and the
//! corpus sessions with a key edge added) and the continuity session, for each seed: the stall
//! schedule of the seed ([`Schedule::seeded`]: which strip is held in which block, for how many
//! blocks) is replayed on the graph path through two render workers and through none, and
//!
//! 1. the strips that missed a block are exactly the ones the graph counted (busy, late,
//!    unstarted, upstream-missed, by strip and block, from the per-strip figures): every silent
//!    strip has exactly one counted cause that block, and every counted skip is silent; a
//!    strip's own overrun falls only on a strip the schedule holds that block, and every held
//!    strip misses it;
//! 2. the graph render equals, bit for bit on every output sample of every block, the serial
//!    render with exactly those blocks muted ([`transit_mix::MixEngine::mute_next_block`]: a busy, unstarted or
//!    upstream-missed strip skipped, its keys not filled, its lines neither written nor idled, its
//!    MIDI held; a late strip rendered and its output dropped, as its worker's late render moves
//!    its state on), and the tail skips of the auxes keyed from a missed strip are the same;
//! 3. at every block boundary, every strip's state digest ([`transit_mix::StripPrint`], 64-bit
//!    digests of the state record stream: evidence, with a collision estimate of about 2^-64 per
//!    comparison under a hash-distribution assumption; four parts: the plug-ins' state (the
//!    compressor's detector envelope, sidechain filters and lookahead lines, the test delays' and
//!    the continuity instruments' state), the key alignment and delay compensation lines
//!    (contents and write positions), the instrument's delivered and pending MIDI in the canonical
//!    pending form with its MIDI effect host, and the rest of the strip inventory of ADR 0029's
//!    #742 amendment, section 14) is the same in both renders, for every strip that is home (a
//!    strip a worker holds has no readable state until it is back).
//!
//! And across a graph change: a key edge added or removed while a worker holds an old task, the
//! plan refused until the task is home, its result retired unread, and the new graph's output and
//! state equal to the muted serial render's from its first block.
//!
//! **Realizing a schedule (E49).** Nothing here is a clock or a thread-timing outcome: the
//! schedule is the test's input. Every phase-1 strip carries a hold insert (unity gain) that,
//! armed, keeps a render worker inside the strip's render until the test releases it; a held
//! strip's cost history is longer than any deadline, so the callback never renders it inline; and the deterministic
//! deadline ([`transit_mix::MixEngine::hold_until_alone`]), armed from the first block, is reached only once the held strips are the only
//! ones unresolved and each is claimed by a worker. No clock ends a block (E72): a strip outside
//! the schedule is waited for however long the host stalls (a 60 s deadline did, and a stall past
//! it skipped an unheld strip); a block that never ends aborts the run as a hang. Through two workers a held strip is then
//! `Late` in its first block and `Busy` after; through none it is `Unstarted`; its dependents are
//! upstream-missed. At most one strip is held at a time with two workers (the other worker stays
//! free for the rest), any number with none.
//!
//! **Seeds.** `TRANSIT_SCHED_SEEDS` (default 8; release qualification sets 32) seeds per topology and worker count; the corpus
//! sessions, whose state is only partly readable, run an eighth of them (at least 4) over a longer
//! render. `TRANSIT_SCHED_SEED=<n>` runs that one seed. A failing seed is shrunk
//! ([`Schedule::shrink`]) and printed as a Rust literal with the first divergence; the minimal
//! schedule lands as a named regression test ([`regression`], see the template at the end).
//!
//! **Where no complete record reads the state** (the Macro Oscillator, Resonator, Modal Voice,
//! Time Stretcher, the MIDI effects, the reverbs, Filter, Compressor, Expander/Gate, Gain, Trim,
//! the EQs, Saturator and Tuner declare one, #742 slices 1 to 6; the Sampler does not, its
//! publisher handoff being state outside the instance): the holds end `WINDOW` blocks before the end of
//! the render and every corpus case states its
//! post-fault window from its configured, loaded instances (`MixEngine::strip_plugin_facts`
//! after the latency probe block): the longest tail plus latency of an instance whose record is
//! not complete (and of an instrument whose MIDI effect chain holds such an effect), plus the
//! plan's latency, rounded up to whole blocks, at least `WINDOW`; the render runs that long after
//! the last hold, and every sample of it is compared. The (session, entry) pairs without a
//! complete record are pinned (`INCOMPLETE`).
// Its own test binary: it switches the process-wide render paths, and release qualification runs it by name.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[allow(dead_code)]
mod common;

#[path = "common/sched.rs"]
mod sched;

use sched::*;
use transit_model::{AutoParam, AutomationLane, AutomationMode, AutomationPoint, Tap};
use transit_rt::worker_set::OverrunCause;
use transit_rt::worker_set::schedule::{Schedule, Shape};

/// Gate (#210): the built-in keyed topologies, through two workers and through none.
#[test]
fn the_graph_equals_the_muted_serial_render_under_seeded_stall_schedules() {
    let _on = graph_on();
    every(&builtin(), &seeds(false));
}

/// Gate (#210): the continuity session (live notes and pedals; held notes, pending and deferred
/// MIDI in the fingerprint), through two workers and through none.
#[test]
fn the_continuity_session_equals_its_muted_serial_render_under_seeded_stall_schedules() {
    let _on = graph_on();
    let (s, ids) = continuity();
    every(&[Topology::new("the continuity session", s, ids)], &seeds(false));
}

/// Gate (#210): the corpus sessions with a key edge added (state without a complete record: each
/// case states its post-fault window, from its loaded instances, and the pairs that set it).
#[test]
fn the_corpus_sessions_with_a_key_equal_their_muted_serial_render_under_seeded_stall_schedules() {
    let _on = graph_on();
    let seeds = seeds(true);
    let cases = corpus();
    assert!(cases.len() >= 2, "the released sessions with four or more live tracks");
    let mut tops = Vec::new();
    let mut pinned = Vec::new();
    for (name, s) in cases {
        let mut top = Topology::new(&name, s, vec![]);
        let (latency, facts) = {
            let mut rig = top.rig();
            rig.block();
            (rig.mix.latency, rig.mix.strip_plugin_facts())
        };
        let window = structural_window(&facts, latency);
        top.window = window.blocks;
        top.blocks = 40 + top.window;
        println!(
            "{name}: holds in blocks 2..40, post-fault window {} blocks ({} samples), plan latency {latency}, set by {}; incomplete: {}",
            top.window,
            top.window * BLOCK,
            window.set_by.join(", "),
            window.incomplete.join(", ")
        );
        pinned.push((name, window.incomplete));
        tops.push(top);
    }
    let expected: Vec<(String, Vec<String>)> =
        INCOMPLETE.iter().map(|(n, e)| ((*n).to_string(), e.iter().map(|s| (*s).to_string()).collect())).collect();
    assert_eq!(pinned, expected, "the pinned (session, entry) pairs without a complete record changed (#742 section 14): update INCOMPLETE");
    every(&tops, &seeds);
}

/// The (corpus session, registry entry) pairs whose record is not complete (ADR 0029, #742 section
/// 14: rack MIDI chains and clip-effect modules included, the case's hold inserts (`gain`) and its
/// added key compressor too). An incomplete pair keeps its full-tail post-fault window; the corpus
/// test fails when the computed set differs, so an entry turning complete, or a corpus session
/// adding an incomplete one, is a reviewed change here. Since slice 6 only the Sampler pairs remain,
/// each pinned with the reason "publisher handoff outside the instance (#742)" (section 12: the
/// Sampler is not eligible under the amendment; a later one extends the recorded boundary).
const INCOMPLETE: &[(&str, &[&str])] = &[
    ("v0.3.2-demo.transit", &[]),
    ("v0.3.2-features.transit", &[]),
    ("v0.4.0-demo.transit", &[]),
    ("v0.4.0-features.transit", &[]),
    ("v0.4.1-demo.transit", &[]),
    ("v0.4.1-features.transit", &[]),
    ("v0.5.0-demo.transit", &[]),
    ("v0.5.0-features.transit", &[]),
    ("v0.6.0-demo.transit", &[]),
    ("v0.6.0-features.transit", &[]),
    ("v0.7.0-demo.transit", &[]),
    ("v0.7.0-features.transit", &["sampler"]),
    ("v0.7.1-demo.transit", &[]),
    ("v0.7.1-features.transit", &["sampler"]),
    ("v0.7.2-demo.transit", &[]),
    ("v0.7.2-features.transit", &["sampler"]),
    ("v0.7.3-demo.transit", &[]),
    ("v0.7.3-features.transit", &["sampler"]),
    ("v0.7.4-demo.transit", &[]),
    ("v0.7.4-features.transit", &["sampler"]),
    ("v0.7.5-demo.transit", &[]),
    ("v0.7.5-features.transit", &["sampler"]),
    ("v0.7.6-demo.transit", &[]),
    ("v0.7.6-features.transit", &["sampler"]),
    ("v0.8.0-demo.transit", &[]),
    ("v0.8.0-features.transit", &["sampler"]),
    ("v0.8.1-demo.transit", &[]),
    ("v0.8.1-features.transit", &["sampler"]),
    ("returns-and-groups.transit", &[]),
];

/// Gate (#210): a key edge removed, and one added, while a worker holds an old task: the plan is
/// refused until the task is home, the old result is retired unread, and the new graph's output
/// and state equal the muted serial render's from its first block.
#[test]
fn a_graph_change_while_a_worker_holds_an_old_task_matches_the_muted_serial_render() {
    let _on = graph_on();
    for (name, from, to) in [("a key edge removed", true, false), ("a key edge added", false, true)] {
        let top = Topology::new(name, chain_with(from), vec![]);
        let next = Topology::new(name, chain_with(to), vec![]);
        let (shape, names) = shape(&top, 2);
        let bass = {
            let rig = top.rig();
            rig.mix.strip_index(track(&top.session, "Bass")).unwrap()
        };
        let change = Change { at: 20, session: next.session.clone() };
        for seed in seeds(false) {
            // The seed's schedule before the change, then Bass (a key source of the edge that
            // changes) held across it.
            let mut schedule = Schedule::seeded(seed, &Shape { last: 16, ..shape.clone() });
            schedule.holds.push(transit_rt::worker_set::schedule::Hold { block: 19, strip: bass, blocks: 1 });
            let g = graph_run(&top, 2, &schedule, Some(&change), false).unwrap_or_else(|e| panic!("{name}, seed {seed}: {e}"));
            assert_eq!(g.conflicts, 0, "{name}, seed {seed}: the new graph's results carry its identity");
            assert!(g.late_results >= 1, "{name}, seed {seed}: the old task's result retired unread");
            assert_eq!(g.causes[19].iter().find(|c| c.0 == bass).map(|c| c.1), Some(OverrunCause::Late), "{name}, seed {seed}");
            let m = muted_run(&top, &g.mutes, Some(&change), false);
            if let Err(e) = compare(&top, &names, &g, &m) {
                let e = report(&top, 2, &names, &schedule, Some(&change), e);
                panic!("{name}, seed {seed}:\n{}\n{e}", schedule.to_rust(&|s| names.get(&s).cloned().unwrap_or_default()));
            }
        }
    }
}

// ---- Regressions ----

/// The template a minimal schedule lands as (copy, name it after what it found, paste the
/// printed literal): here the key source of a chain held two blocks through two workers, then
/// the middle strip, then both ends through none.
#[test]
fn regression_a_chain_held_at_each_link() {
    let _on = graph_on();
    let top = Topology::new("a chain of two keys", chain_with(true), vec![]);
    let rig = top.rig();
    let [kick, bass, pad] = ["Kick", "Bass", "Pad"].map(|n| rig.mix.strip_index(track(&top.session, n)).unwrap());
    drop(rig);
    regression(&top, 2, &Schedule::new(&[(kick, 5, 2), (bass, 12, 1), (pad, 20, 3)]));
    regression(&top, 0, &Schedule::new(&[(kick, 5, 2), (bass, 6, 3), (pad, 20, 1)]));
}

/// Found by this gate (#174): an early key's strip held one block with no workers is taken back
/// unrendered at the deadline; its key entry's line must not have run for that block (it did:
/// the key was filled, early-key delay included, before the publish, so from then on the key ran
/// one block ahead of the strip's own signal). The keyed strip is Bass.
#[test]
fn regression_an_early_key_held_with_no_worker() {
    let _on = graph_on();
    let top = Topology::new("an early key", latent_kick_to_bass(0, 128, 0, Tap::Post, 0.0), vec![]);
    let bass = bass_index(&top);
    regression(&top, 0, &Schedule::new(&[(bass, 33, 1)]));
}

/// The same defect with both sides latent and the key early.
#[test]
fn regression_both_latent_the_key_early_held_with_no_worker() {
    let _on = graph_on();
    let top = Topology::new("both latent, the key early", latent_kick_to_bass(64, 128, 0, Tap::Post, 0.0), vec![]);
    let bass = bass_index(&top);
    regression(&top, 0, &Schedule::new(&[(bass, 38, 1)]));
}

/// The same defect with a pre-fader key from a silent fader, early.
#[test]
fn regression_a_pre_fader_key_from_a_silent_fader_early_held_with_no_worker() {
    let _on = graph_on();
    let top = Topology::new("a pre-fader key from a silent fader, early", latent_kick_to_bass(0, 128, 0, Tap::Pre, -80.0), vec![]);
    let bass = bass_index(&top);
    regression(&top, 0, &Schedule::new(&[(bass, 30, 1)]));
}

/// The failure report keeps the first message in every case.
#[test]
fn report_keeps_the_first_failure() {
    let first = || "first".to_string();
    assert_eq!(sched::combine(first(), Err("first\n  states".into())), "first\n  states");
    let differs = sched::combine(first(), Err("other".into()));
    assert!(differs.starts_with("first\n") && differs.contains("failed differently") && differs.ends_with("other"), "{differs}");
    let passed = sched::combine(first(), Ok(()));
    assert!(passed.starts_with("first\n") && passed.contains("passed"), "{passed}");
}

/// Found by the #742 strip inventory: with no worker, a keyed strip published and then taken back
/// `Unstarted` kept its key entries' pending early-key frames (filled for a render that never
/// happened), where the muted serial render, which never fills them, holds none. The keyed strip
/// is the v0.3.2 demo's Lead (the corpus key edge), held one block.
#[test]
fn regression_a_keyed_strip_taken_back_unstarted_forgets_its_pending_key() {
    let _on = graph_on();
    let (name, s) = corpus().into_iter().find(|(n, _)| n == "v0.3.2-demo.transit").unwrap();
    let top = Topology::new(&name, s, vec![]);
    let lead = top.rig().mix.strip_index(track(&top.session, "Lead")).unwrap();
    regression(&top, 0, &Schedule::new(&[(lead, 2, 1)]));
}

/// The hardware insert and External Instrument slots are in the mix-state inventory (#742 slice 1
/// push 2: `HwSlot` and `ExtSlot` in the strip print), so a case may hold or skip their strips on a
/// short window: a features corpus case on the eight-block window, Audio A held so that the
/// External Instrument keyed from it by the corpus key edge is skipped as upstream-missed, equals
/// its muted serial render.
#[test]
fn a_skipped_external_instrument_strip_equals_the_muted_serial_render_on_a_short_window() {
    let _on = graph_on();
    let (name, s) = corpus().into_iter().find(|(n, _)| n == "v0.3.2-features.transit").unwrap();
    let top = Topology::new(&name, s, vec![]);
    let audio_a = top.rig().mix.strip_index(track(&top.session, "Audio A")).unwrap();
    regression(&top, 2, &Schedule::new(&[(audio_a, 2, 1)]));
}

/// Found by review (ADR 0058 G1): a strip a worker held late through one block is brought home and
/// rendered in the next block, whose preparation skipped it (it was away then). Its Touch return
/// must go on from the samples it rendered, as the muted serial render's does; it read the return's
/// position at the held block's start again (the advance waited for a preparation that never came),
/// so the block repeated the held block's ramp. Bass is in Touch with a flat -20 dB Volume lane and
/// its fader at 0 dB; the hold is released at block 3, so the return (9,600 samples at 48 kHz) runs
/// through Bass held late in block 6 and recovered in block 7. Compared on the output and the state.
#[test]
fn regression_a_strip_recovered_from_a_worker_goes_on_with_its_touch_return() {
    let _on = graph_on();
    let mut held = chain_with(false);
    let bass_id = track(&held, "Bass");
    let t = held.track_mut(bass_id).unwrap();
    t.mixer.automation_mode = AutomationMode::Touch;
    t.mixer.touched = vec![AutoParam::Volume];
    let mut l = AutomationLane::new(AutoParam::Volume);
    l.points = vec![AutomationPoint { at: 0, value: -20.0 }];
    t.automation.push(l);
    let top = Topology::new("a Touch return through a recovered strip", held, vec![]);
    let mut released = top.session.clone();
    released.track_mut(bass_id).unwrap().mixer.touched.clear();
    let change = Change { at: 3, session: released };
    let bass = top.rig().mix.strip_index(bass_id).unwrap();
    let (_, names) = shape(&top, 2);
    let schedule = Schedule::new(&[(bass, 6, 1)]);
    let g = graph_run(&top, 2, &schedule, Some(&change), false).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(g.causes[6].iter().find(|c| c.0 == bass).map(|c| c.1), Some(OverrunCause::Late), "Bass is late in block 6");
    assert!(g.causes[7].iter().all(|c| c.0 != bass), "and rendered in block 7");
    let m = muted_run(&top, &g.mutes, Some(&change), false);
    if let Err(e) = compare(&top, &names, &g, &m) {
        let e = report(&top, 2, &names, &schedule, Some(&change), e);
        panic!("{e}");
    }
}

/// ADR 0058 slice G2 (the amendment's test 5): a send level in Touch, released so its return runs,
/// whose strip a worker holds through a block and the pool recovers, renders the same output and
/// settled state as the muted serial render, the send's return read at the block's first sample. Bass
/// sends at a stored 0 dB to a bus read by an aux into the main mix, its SendLevel lane flat at
/// -20 dB; the hold is released at block 3, Bass held late in block 6 and recovered in block 7. On
/// the graph path (the chain's keys) and the graph tail (routing in `strip_pool/tail.rs`), and on the
/// plain pool path (the same session without its keys; routing in `tail.rs`).
#[test]
fn a_strip_recovered_from_a_worker_goes_on_with_its_send_level_touch_return() {
    for (what, keyed, tail) in [("graph", true, false), ("graph tail", true, true), ("plain pool", false, false)] {
        let _on = graph_on();
        transit_mix::MixEngine::force_tail(tail);
        let mut held = chain_with(false);
        if !keyed {
            for t in &mut held.tracks {
                for ins in t.mixer.inserts.iter_mut().flatten() {
                    ins.key = None;
                }
            }
        }
        let bus = held.add_bus("Send", transit_model::ChannelFormat::Stereo);
        let aux = held.add_track(transit_model::TrackKind::Aux, transit_model::ChannelFormat::Stereo, Some("Return"));
        held.track_mut(aux).unwrap().mixer.input = transit_model::Route::Bus(bus);
        let bass_id = track(&held, "Bass");
        let t = held.track_mut(bass_id).unwrap();
        t.mixer.automation_mode = AutomationMode::Touch;
        t.mixer.touched = vec![AutoParam::SendLevel(0)];
        let mut snd = transit_model::SendSlot::new(transit_model::Route::Bus(bus));
        snd.level_db = 0.0;
        t.mixer.sends[0] = Some(snd);
        let mut l = AutomationLane::new(AutoParam::SendLevel(0));
        l.points = vec![AutomationPoint { at: 0, value: -20.0 }];
        t.automation.push(l);
        let top = Topology::new(&format!("a send level's Touch return through a recovered strip, {what}"), held, vec![]);
        let mut released = top.session.clone();
        released.track_mut(bass_id).unwrap().mixer.touched.clear();
        let change = Change { at: 3, session: released };
        let bass = top.rig().mix.strip_index(bass_id).unwrap();
        let (_, names) = shape(&top, 2);
        let schedule = Schedule::new(&[(bass, 6, 1)]);
        let g = graph_run(&top, 2, &schedule, Some(&change), false).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(g.causes[6].iter().find(|c| c.0 == bass).map(|c| c.1), Some(OverrunCause::Late), "{what}: Bass is late in block 6");
        assert!(g.causes[7].iter().all(|c| c.0 != bass), "{what}: and rendered in block 7");
        let m = muted_run(&top, &g.mutes, Some(&change), false);
        let result = compare(&top, &names, &g, &m);
        transit_mix::MixEngine::force_tail(false);
        if let Err(e) = result {
            let e = report(&top, 2, &names, &schedule, Some(&change), e);
            panic!("{what}: {e}");
        }
    }
}

/// ADR 0058 slice G4: hand ramps carried across a plan adoption and through a strip a worker holds.
/// Bass's fader, static trim, output pans and send level (to a bus read by an aux) all move in the
/// plan adopted before block 3, so each glides over 960 samples (blocks 3 to 6 of 256); Bass is held
/// late in block 4 and recovered in block 5, mid-ramp. The output and every strip's state, the hand
/// ramps included, equal the muted serial render's, on the graph path, the graph tail and the plain
/// pool path (the two routing tails, `tail.rs` and `strip_pool/tail.rs`).
#[test]
fn hand_ramps_across_a_plan_adoption_through_a_recovered_strip_match_the_muted_serial_render() {
    for (what, keyed, tail) in [("graph", true, false), ("graph tail", true, true), ("plain pool", false, false)] {
        let _on = graph_on();
        transit_mix::MixEngine::force_tail(tail);
        let mut s = chain_with(false);
        if !keyed {
            for t in &mut s.tracks {
                for ins in t.mixer.inserts.iter_mut().flatten() {
                    ins.key = None;
                }
            }
        }
        let bus = s.add_bus("Send", transit_model::ChannelFormat::Stereo);
        let aux = s.add_track(transit_model::TrackKind::Aux, transit_model::ChannelFormat::Stereo, Some("Return"));
        s.track_mut(aux).unwrap().mixer.input = transit_model::Route::Bus(bus);
        let bass_id = track(&s, "Bass");
        let mut snd = transit_model::SendSlot::new(transit_model::Route::Bus(bus));
        snd.level_db = 0.0;
        s.track_mut(bass_id).unwrap().mixer.sends[0] = Some(snd);
        let top = Topology::new(&format!("hand ramps through a recovered strip, {what}"), s, vec![]);
        let mut moved = top.session.clone();
        let t = moved.track_mut(bass_id).unwrap();
        t.mixer.volume_db = -12.0;
        t.mixer.trim_db = -3.0;
        t.mixer.pan.iter_mut().for_each(|p| *p *= 0.5);
        t.mixer.sends[0].as_mut().unwrap().level_db = -6.0;
        let change = Change { at: 3, session: moved };
        let bass = top.rig().mix.strip_index(bass_id).unwrap();
        let (_, names) = shape(&top, 2);
        let schedule = Schedule::new(&[(bass, 4, 1)]);
        let g = graph_run(&top, 2, &schedule, Some(&change), false).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(g.causes[4].iter().find(|c| c.0 == bass).map(|c| c.1), Some(OverrunCause::Late), "{what}: Bass is late in block 4");
        assert!(g.causes[5].iter().all(|c| c.0 != bass), "{what}: and rendered in block 5");
        let m = muted_run(&top, &g.mutes, Some(&change), false);
        let result = compare(&top, &names, &g, &m);
        transit_mix::MixEngine::force_tail(false);
        if let Err(e) = result {
            let e = report(&top, 2, &names, &schedule, Some(&change), e);
            panic!("{what}: {e}");
        }
    }
}
