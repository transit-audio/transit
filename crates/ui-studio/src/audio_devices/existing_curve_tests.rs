//! The existing-curve fixture (#614; closes the baseline ruling's qualification that the
//! re-recorded automation fixtures start with empty lanes): the heard-automation scenario's
//! geometry (the Take track's fader reaches Main 2,400 samples after it acts, behind the Bed
//! track's five lookahead compressors; the ride is written in Write mode while recording; the Stop
//! clears the delay lines, so every application after 3,743 was never heard), with the Take's
//! Volume lane holding an interpolated ramp before the pass that runs far beyond the ride's End.
//! The curve beyond the End, including the unheard tail's region, keeps the original automation:
//! equal to the independent reference (`curve_tests::reference`) at every sample, after the pass's
//! thinning.
//! Negative control: no guard (the old ramp from 3,743 on follows the End's value instead).
//!
//! The Take is recorded As monitored: on Auto, unmonitored, it is HEARD, and automation writing on
//! a take that may be shifted is refused (ADR 0073 refusal amendment), so no ride would be written.
//! As monitored its shift is 0 and the ride's geometry (its fader reaching Main 2,400 later) is the
//! same.
use super::*;
use crate::automation_tests::curve_tests::{assert_outside_matches, measure_deviation, reference};
use transit_model::AutoParam;

#[test]
fn an_existing_curve_beyond_the_end_keeps_its_old_automation_on_the_heard_geometry() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "existing-curve");
    r.run(10);
    for (at, v) in [(0, -6.0), (20_000, -30.0)] {
        r.t.app.run("automation.set_point", json!({"track": r.take.0, "param": "volume", "at": at, "value": v})).unwrap();
    }
    let lane = |r: &Rig| r.t.app.engine.session().track(r.take).unwrap().lane(&AutoParam::Volume).cloned().unwrap();
    let original = lane(&r);
    r.cmd("mix.placement", json!({"track": r.take.0, "value": "monitored"}));
    r.cmd("mix.automation_mode", json!({"tracks": [r.take.0], "mode": "write"}));
    r.cmd("transport.record", json!({}));
    for k in 0..25 {
        r.run(1);
        r.t.app.set_value_merged(crate::fine::Target::Fader(r.take), -30.0 + k as f32 * 0.5, None).unwrap();
    }
    r.cmd("transport.stop", json!({}));
    r.run(15);
    let written = lane(&r);
    // The ride as the empty-lane fixture writes it: from 512 to the End at 3,743, the last
    // application whose output was presented.
    assert!(written.points.iter().any(|p| p.at == 512) && written.points.iter().any(|p| p.at == 3_743), "the ride from 512 to 3,743: {written:?}");
    let spans = [(512, 3_743)];
    assert!(!written.points.iter().any(|p| p.at > 3_744 && p.at <= 6_143), "nothing written in the unheard tail: {written:?}");
    assert_outside_matches(&written, &reference(&original, &written, &spans), &spans, 0..25_000, "the existing curve");
    measure_deviation(&written, &original, &spans, 0..25_000, "the existing curve on the heard geometry");
}
