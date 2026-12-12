//! ADR 0073 rule 3.7 (step S0): `options.low_latency` is refused while a record operation is under
//! way (`record_engaged`: RecordPending, CountIn, WaitingForClock, Recording, StopPending Resume),
//! with the plain reason on the status line and as the command's error; it is accepted before the
//! pass and after it. The switch and its limit are one command and refused alike.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

/// The preference as the host holds it: the switch, the limit and the change counter that a
/// publication follows.
fn preference(app: &StudioApp) -> (bool, f64, u64) {
    (app.ui.low_latency, app.ui.low_latency_limit_ms, app.low_latency.revision)
}

#[test]
fn low_latency_is_refused_while_recording() {
    let (mut app, _dir) = armed();
    // Before the pass: accepted.
    assert_eq!(cmd(&mut app, "options.low_latency", json!({"value": true})).unwrap()["value"], true, "accepted before the pass");
    steps(&mut app, 5);

    // From the Record's admission (RecordPending) the pass is engaged and the command refused.
    cmd(&mut app, "transport.record", json!({})).unwrap();
    assert!(app.record_engaged(), "the Record is admitted");
    let held = preference(&app);
    let refusal = cmd(&mut app, "options.low_latency", json!({})).unwrap_err();
    assert_eq!(refusal, crate::low_latency::REFUSED_RECORDING, "refused while the Record is pending");
    assert_eq!(preference(&app), held, "a refused toggle changes nothing");

    // Recording: every form of the command is refused and nothing changes.
    until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    for params in [json!({}), json!({"value": false}), json!({"limit_ms": 5.0}), json!({"value": true})] {
        let refusal = cmd(&mut app, "options.low_latency", params.clone()).unwrap_err();
        assert_eq!(refusal, "Low Latency can't change during a take.", "{params} while recording");
        assert_eq!(preference(&app), held, "{params}: the preference is unchanged");
        assert_eq!(app.status, "Low Latency can't change during a take.", "{params}: the reason is on the status line");
        steps(&mut app, 2);
    }
    assert!(app.ui.low_latency, "the pass keeps the preference it started with");

    // After the pass: accepted again.
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 400, |a| !a.record_engaged() && !a.finalizing());
    assert_eq!(cmd(&mut app, "options.low_latency", json!({"value": false})).unwrap()["value"], false, "accepted after the pass");
    assert_ne!(preference(&app), held, "the change after the pass is taken");
}
