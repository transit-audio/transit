//! MIDI effect latency in the host (ADR 0057, decision 7, slice P4): a stage plays with the latency
//! the adopted plan provisions for it, never with one it reports that no plan has compensated
//! (deferred activation), and the host's observation tells the runtime when a reported figure
//! changed. The test-only latent effect delays every event by its provisioned figure and reports
//! its `latency` parameter.

use super::*;

/// One block with the plan's provisioning `provision`: `events` taken, then flushed and processed.
fn block_with(host: &mut MidiFxHost, rec: &mut Rec, t: &Track, provision: &[(u64, usize)], events: &[(u32, PluginEvent)]) {
    let frame = u64::from(rec.block) * FRAMES as u64;
    host.begin_with(rec, &mut [], provision, t, None, 0, &Transport::default(), 48_000.0, frame, FRAMES);
    for (o, e) in events {
        assert!(host.take(rec, *o, e));
    }
    host.flush(rec);
    rec.process(&mut [], FRAMES);
}

/// Every note the instrument heard, as (absolute frame, kind, key).
fn heard(rec: &Rec) -> Vec<(u64, &'static str, u8)> {
    notes(rec).into_iter().map(|(b, o, k, key, _)| (u64::from(b) * FRAMES as u64 + u64::from(o), k, key)).collect()
}

#[test]
fn a_stage_plays_with_its_provisioned_latency_never_the_one_it_reports() {
    // The effect asks for 9,600 samples; the adopted plan provisions 960 for it.
    let t = track(&[("midi_test_latent", &[("latency", 9_600.0)])]);
    let uid = t.midi_effects[0].uid.get();
    let (mut host, mut rec) = (MidiFxHost::new(), Rec::default());
    block_with(&mut host, &mut rec, &t, &[(uid, 960)], &[(10, on(1, 60, 100)), (20, off(1, 60))]);
    for _ in 0..4 {
        block_with(&mut host, &mut rec, &t, &[(uid, 960)], &[]);
    }
    assert_eq!(heard(&rec), [(970, "on", 60), (980, "off", 60)], "it plays 960 late, as provisioned, though it reports 9,600");
    // The plan that provisions 9,600 is adopted (block 5): from that block it plays 9,600 late.
    let at = 5 * FRAMES as u64;
    block_with(&mut host, &mut rec, &t, &[(uid, 9_600)], &[(10, on(1, 62, 100)), (20, off(1, 62))]);
    for _ in 0..40 {
        block_with(&mut host, &mut rec, &t, &[(uid, 9_600)], &[]);
    }
    assert_eq!(heard(&rec)[2..], [(at + 9_610, "on", 62), (at + 9_620, "off", 62)], "and 9,600 late once that plan is adopted");
    // A decrease the same way: a plan provisioning 960 again.
    let at = u64::from(rec.block) * FRAMES as u64;
    block_with(&mut host, &mut rec, &t, &[(uid, 960)], &[(10, on(1, 64, 100)), (20, off(1, 64))]);
    for _ in 0..4 {
        block_with(&mut host, &mut rec, &t, &[(uid, 960)], &[]);
    }
    assert_eq!(heard(&rec)[4..], [(at + 970, "on", 64), (at + 980, "off", 64)]);
}

#[test]
fn the_hosts_observation_reports_a_changed_figure_once_and_a_provisioned_one_never() {
    // A fresh stage whose figure the plan read: nothing to report.
    let t = track(&[("midi_transpose", &[]), ("midi_test_latent", &[("latency", 480.0)])]);
    let uid = t.midi_effects[1].uid.get();
    let (mut host, mut rec) = (MidiFxHost::new(), Rec::default());
    block_with(&mut host, &mut rec, &t, &[(uid, 480)], &[]);
    assert!(!host.observe_latency(), "the stage reports what its plan provisions");
    // Its parameter raised without a plan that provisions it: reported once.
    let mut raised = t.clone();
    raised.midi_effects[1].params.insert("latency".into(), 960.0);
    block_with(&mut host, &mut rec, &raised, &[(uid, 480)], &[]);
    assert!(host.observe_latency(), "960 differs from what it last reported");
    block_with(&mut host, &mut rec, &raised, &[(uid, 480)], &[]);
    assert!(!host.observe_latency(), "and only once");
    // Bypassed (an edit), the stage reports nothing: a plan without it provisions nothing for it.
    let mut bypassed = raised.clone();
    bypassed.midi_effects[1].bypass = true;
    block_with(&mut host, &mut rec, &bypassed, &[], &[]);
    assert!(!host.observe_latency(), "a bypassed stage reports nothing and was made with nothing provisioned");
}
