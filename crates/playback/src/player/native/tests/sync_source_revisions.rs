//! ADR 0043 amendment 2026-12-07 (2), item 3, rules 2 and 6, in installment 1f: a change of the
//! effective source is a guard revision of control's one rising sequence, settled through the
//! acknowledged guard-and-cutoff update; the inputs it moves are `blocked` (discarded on both
//! paths) until the latest revision is acknowledged, whatever the configurations contain; the
//! source in force is what the interface follows. The fake ingress refuses each guard-and-cutoff
//! update until released (a delayed acknowledgment). Fake backend only.
use super::*;
use crate::player::{MidiGuardSource, MidiGuardView};
use transit_model::midi_sync::SyncPort;

/// The route item 3's table gives the input `key`, from the guard view.
fn route(view: &MidiGuardView, key: &PortKey) -> &'static str {
    let device = view.in_force.iter().any(|out| transit_model::same_midi_device(key.backend.as_str(), &key.name, &key.id, out));
    let source = view.source.as_ref().is_some_and(|s| s.is(key));
    if (view.unresolved && view.affected.contains(key)) || (source && device) {
        "blocked"
    } else if source {
        "follow"
    } else if device {
        "suspended"
    } else {
        "buttons"
    }
}

fn source(key: &PortKey, generation: u64) -> Option<MidiGuardSource> {
    let port = SyncPort { backend: key.backend.as_str().into(), name: key.name.clone(), ordinal: key.ordinal, id: key.id.clone() };
    Some(MidiGuardSource { port, generation })
}

fn opened(fake: &Fake) -> (PortKey, PortKey, PortKey, Fixture) {
    let a = fake.add_input("Drum A");
    let b = fake.add_input("Drum B");
    let c = fake.add_input("Drum C");
    let mut f = Fixture::new(Session::default(), fake.io());
    f.native.configure_buttons(Default::default());
    f.native.set_monitor(true, false);
    until(|| {
        f.native.sync_buttons();
        f.tick();
        f.native.status().open_inputs == 3
    });
    f.tick();
    (a, b, c, f)
}

/// What `key` offers now reaches control (one message delivered and taken per pass).
fn reaches(f: &mut Fixture, fake: &Fake, key: &PortKey, byte: u8) -> Vec<ButtonEvent> {
    let mut got = Vec::new();
    until(|| {
        assert!(fake.input_port(key).unwrap().deliver(0, &[byte]));
        f.tick();
        got.extend(f.native.take_buttons().1);
        got.iter().any(|e| e.device == key.name)
    });
    got.into_iter().filter(|e| e.device == key.name).collect()
}

/// A source becoming effective (rule 6): a new revision, its port `blocked` until that revision's
/// acknowledgment (nothing it offers reaches control on either path), then `follow` with the
/// source in force; nothing it offered before the acknowledgment's cutoff is admitted, and its
/// fresh messages arrive on the opening the view names.
#[test]
fn a_source_becoming_effective_is_blocked_until_its_revision_is_acknowledged() {
    let fake = Fake::default();
    let (a, b, _c, mut f) = opened(&fake);
    let before = f.native.guard_view().revision;
    f.native.worker.refuse_buttons(true);
    f.native.configure_sync_source(source(&a, 1));
    f.tick();
    let view = f.native.guard_view();
    assert_eq!(view.revision, before + 1, "one new revision");
    assert_eq!((route(&view, &a), route(&view, &b)), ("blocked", "buttons"), "{view:?}");
    assert_eq!(view.source, None, "the configuration in force has no source yet");
    let _ = fake.input_port(&a).unwrap().deliver(0, &[0xfa]);
    for _ in 0..3 {
        f.tick();
    }
    assert!(f.native.take_buttons().1.iter().all(|e| e.device != a.name), "blocked: discarded");
    f.native.worker.refuse_buttons(false);
    until(|| {
        f.tick();
        !f.native.guard_view().unresolved
    });
    let view = f.native.guard_view();
    assert_eq!(view.source, source(&a, 1));
    assert_eq!((route(&view, &a), view.settled), ("follow", view.revision));
    let got = reaches(&mut f, &fake, &a, 0xfb);
    assert!(got.iter().all(|e| e.raw.message() == [0xfb]), "the Start offered while blocked never: {got:?}");
    assert!(got.iter().all(|e| Some(e.generation) == view.source_opening.map(|(opening, _)| opening)), "{got:?} {view:?}");
    f.finish();
}

/// Rule 2, delayed acknowledgment (item 8, 1f (a) and (b)): following off and on again before the
/// first acknowledgment keeps the port `blocked` although the requested configuration's contents
/// return to the ones in force; each change takes the next revision; only the acknowledgment of the
/// latest revision ends the transition, and a new source generation is a new source (on, then off
/// and on again: `blocked`, never `follow` until the latest revision is in force).
#[test]
fn on_off_on_before_the_acknowledgment_stays_blocked_and_resolves_only_at_the_latest_revision() {
    let fake = Fake::default();
    let (a, _b, _c, mut f) = opened(&fake);
    // (a) Off and acknowledged, then on and off again before any acknowledgment.
    f.native.worker.refuse_buttons(true);
    let start = f.native.guard_view().revision;
    f.native.configure_sync_source(source(&a, 1));
    f.tick();
    f.native.configure_sync_source(None);
    f.tick();
    let view = f.native.guard_view();
    assert_eq!(view.revision, start + 2, "each change is a revision, even back to equal contents");
    assert!(view.unresolved && view.source.is_none());
    assert_eq!(route(&view, &a), "blocked", "{view:?}");
    let _ = fake.input_port(&a).unwrap().deliver(0, &[0xfa]);
    f.tick();
    f.native.worker.refuse_buttons(false);
    until(|| {
        f.tick();
        !f.native.guard_view().unresolved
    });
    assert_eq!(route(&f.native.guard_view(), &a), "buttons");
    let got = reaches(&mut f, &fake, &a, 0xfb);
    assert!(got.iter().all(|e| e.raw.message() == [0xfb]), "nothing offered before the latest acknowledgment: {got:?}");
    // (b) On and acknowledged, then off and on again (a new source generation) before any
    // acknowledgment.
    f.native.configure_sync_source(source(&a, 2));
    until(|| {
        f.tick();
        !f.native.guard_view().unresolved
    });
    assert_eq!(route(&f.native.guard_view(), &a), "follow");
    f.native.worker.refuse_buttons(true);
    f.native.configure_sync_source(None);
    f.tick();
    f.native.configure_sync_source(source(&a, 3));
    f.tick();
    let view = f.native.guard_view();
    assert_eq!(view.source, source(&a, 2), "the configuration in force keeps the old generation");
    assert_eq!(route(&view, &a), "blocked", "never follow before the latest revision: {view:?}");
    f.native.worker.refuse_buttons(false);
    until(|| {
        f.tick();
        !f.native.guard_view().unresolved
    });
    let view = f.native.guard_view();
    assert_eq!((view.source.clone(), route(&view, &a)), (source(&a, 3), "follow"));
    f.finish();
}

/// Three rapid effective-source changes before any acknowledgment (item 8, 1f): the affected set
/// is the union of the adjacent differences, every port in it stays `blocked`, an untouched port
/// keeps its route, and only the acknowledgment of the latest revision clears the set.
#[test]
fn three_rapid_changes_block_the_union_until_the_latest_revision() {
    let fake = Fake::default();
    let (a, b, c, mut f) = opened(&fake);
    f.native.worker.refuse_buttons(true);
    f.native.configure_sync_source(source(&a, 1));
    f.tick();
    f.native.configure_sync_source(source(&b, 2));
    f.tick();
    f.native.configure_sync_source(source(&b, 3));
    f.tick();
    let view = f.native.guard_view();
    let mut affected: Vec<_> = view.affected.iter().map(|k| k.name.clone()).collect();
    affected.sort();
    assert_eq!(affected, ["Drum A", "Drum B"], "the union of the adjacent differences: {view:?}");
    assert_eq!((route(&view, &a), route(&view, &b), route(&view, &c)), ("blocked", "blocked", "buttons"));
    f.native.worker.refuse_buttons(false);
    until(|| {
        f.tick();
        !f.native.guard_view().unresolved
    });
    let view = f.native.guard_view();
    assert!(view.affected.is_empty());
    assert_eq!((route(&view, &a), route(&view, &b), route(&view, &c)), ("buttons", "follow", "buttons"));
    assert_eq!(view.source, source(&b, 3));
    f.finish();
}

/// The control-side sequence numbers both kinds of change: an output worker's new guard request and
/// a source change each take the next revision, and the sequence only rises.
#[test]
fn output_requests_and_source_changes_share_one_rising_revision_sequence() {
    use crate::player::SyncOutput;
    use crate::player::midi_out::sync::PortConfig;
    let fake = Fake::default();
    let (a, _b, _c, mut f) = opened(&fake);
    let out = fake.add_output("Pads");
    let port = MidiOutPort { backend: out.backend.as_str().into(), name: out.name.clone(), ordinal: out.ordinal, id: out.id.clone() };
    let mut seen = vec![f.native.guard_view().revision];
    f.native.configure_sync_source(source(&a, 1));
    f.tick();
    seen.push(f.native.guard_view().revision);
    f.native.configure_sync(vec![SyncOutput { port, config: PortConfig { transport: true, ..PortConfig::default() } }]);
    until(|| {
        f.tick();
        f.native.out.sync_status().guard.is_some_and(|(_, sending)| sending.len() == 1)
    });
    f.tick();
    seen.push(f.native.guard_view().revision);
    f.native.configure_sync_source(None);
    f.tick();
    seen.push(f.native.guard_view().revision);
    assert!(seen.windows(2).all(|w| w[1] > w[0]), "rising: {seen:?}");
    until(|| {
        f.tick();
        !f.native.guard_view().unresolved
    });
    let view = f.native.guard_view();
    assert_eq!((view.settled, view.source.clone()), (view.revision, None));
    f.finish();
}

/// Two whole ingress passes with no control-side service between them: the worker is stopped
/// before its transport scan twice, so everything delivered before the first stop has been
/// scanned (and, where enabled, published) by the second.
fn scanned(f: &Fixture) {
    for _ in 0..2 {
        f.native.worker.hold_scan(true);
        until(|| f.native.worker.scan_held());
        f.native.worker.hold_scan(false);
    }
}

/// The opening of `key` and the cutoff control holds for it.
fn opening(f: &Fixture, key: &PortKey) -> (u64, u64) {
    let input = f.native.inputs.iter().find(|i| i.key == *key).unwrap();
    let (id, _) = input.attached.as_ref().unwrap();
    (*id, f.native.buttons.cutoffs.get(id).copied().unwrap_or(0))
}

/// The explicit `blocked` filter of the take (item 3, rule 2): a guard service whose update is
/// refused still takes the affected inputs' cutoffs, and an affected input can offer a Start at or
/// after that cutoff before control takes its messages, with no service between that would take
/// the cutoff again. The take discards it: the former source stays `blocked` on both paths until
/// the latest revision is acknowledged.
#[test]
fn an_affected_input_offering_after_a_refused_services_cutoff_is_discarded_by_the_take() {
    let fake = Fake::default();
    let (a, b, _c, mut f) = opened(&fake);
    f.native.configure_sync_source(source(&a, 1));
    // Followed: in force, and the ingress worker forwards A's transport messages.
    until(|| {
        f.tick();
        let view = f.native.guard_view();
        !view.unresolved && view.source_opening.is_some()
    });
    assert_eq!(route(&f.native.guard_view(), &a), "follow");
    // A to B with the update refused: one failed service, which takes the cutoffs.
    f.native.worker.refuse_buttons(true);
    f.native.configure_sync_source(source(&b, 2));
    f.tick();
    let view = f.native.guard_view();
    assert!(view.unresolved && view.affected.contains(&a), "{view:?}");
    let (_, cutoff) = opening(&f, &a);
    // The Start A offers now carries the next sequence: at the cutoff, not before it.
    let offered = fake.input_port(&a).unwrap();
    assert!(offered.deliver(0, &[0xfa]));
    scanned(&f);
    let (lost, got) = f.native.take_buttons();
    assert!(!lost);
    assert!(got.iter().all(|e| e.device != a.name), "the former source is blocked, even at or past the cutoff {cutoff}: {got:?}");
    f.native.worker.refuse_buttons(false);
    f.finish();
}

/// Readiness means the ingress worker has the configuration (item 3, rules 2 and 6): with the
/// source's Transport buttons switched on while the worker holds a pass that took its updates but
/// has not scanned yet, the queued configuration is not applied to that scan, so the source is not
/// followed (no opening for ingress validation) until the worker has applied it; then a single
/// fresh Start reaches control.
#[test]
fn the_source_is_followed_only_once_the_ingress_worker_has_its_enabling_configuration() {
    let fake = Fake::default();
    let (a, _b, _c, mut f) = opened(&fake);
    let mut off = transit_model::TransportProfiles::default();
    off.entry(a.name.clone()).or_default().transport_buttons = false;
    f.native.configure_buttons(off);
    f.native.configure_sync_source(source(&a, 1));
    until(|| {
        f.tick();
        let view = f.native.guard_view();
        !view.unresolved && view.source_opening.is_some()
    });
    f.native.worker.hold_scan(true);
    until(|| f.native.worker.scan_held());
    // Buttons on: control queues the enabling configuration; the held pass does not see it.
    f.native.configure_buttons(Default::default());
    f.native.sync_buttons();
    f.tick();
    let view = f.native.guard_view();
    assert_eq!(view.source, source(&a, 1));
    assert_eq!(view.source_opening, None, "not followed before the worker has the configuration: {view:?}");
    f.native.worker.hold_scan(false);
    until(|| {
        f.tick();
        f.native.guard_view().source_opening.is_some()
    });
    let (id, cutoff) = f.native.guard_view().source_opening.unwrap();
    assert!(fake.input_port(&a).unwrap().deliver(0, &[0xfa]));
    let mut got = Vec::new();
    until(|| {
        f.tick();
        got.extend(f.native.take_buttons().1);
        !got.is_empty()
    });
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!((got[0].generation, got[0].raw.message()), (id, &[0xfa][..]));
    assert!(got[0].raw.seq >= cutoff);
    f.finish();
}
