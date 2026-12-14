//! A Stop and a Play applied in one callback while a write pass writes (ADR 0058 P.8, #614; review
//! round A of ADR 0073 S4, R-2). The Stop resets the mix and the Play starts a new play before any
//! stopped block renders. The old play's runs must end where their reads ended (an End, then the
//! Stopped report) and the new play's reports must begin anew, exactly as when a stopped block
//! falls between: otherwise the interface never learns that the old write ended and cannot cut the
//! automation between the old play and the new one. The gap dates from e4b60321, which put the
//! Stop path in the first stopped block.
use super::*;

/// One callback of `frames` frames.
fn callback(audio: &mut Audio, frames: usize) {
    let mut buffer = vec![0.0f32; 2 * frames];
    audio.fill(&mut buffer, 2, &mut plan_bridge::callback_scope(), &mut action_lane::callback_scope()).unwrap();
}

/// A track writing Volume (a write pass's snapshot names it), played from 96,000 at 48 kHz in
/// 128-frame callbacks; after eight callbacks a Stop and a Play from 5,000 are applied in the same
/// callback (`stopped_block`: false), or with one callback between them (true); then a new step is
/// published, so the new play reports. Every report.
fn stop_then_play(stopped_block: bool) -> Vec<transit_mix::WriteStamp> {
    use transit_model::{AutoParam, AutomationMode, ChannelFormat, TrackKind};
    let mut session = Session::default();
    session.edit.click = false;
    let t = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    {
        let m = &mut session.track_mut(t).unwrap().mixer;
        m.automation_mode = AutomationMode::Write;
        m.writing = vec![AutoParam::Volume];
    }
    session.write_serial = 1;
    let (mut control, mut audio, _shared) = fixture_rates(48_000, 48_000, Arc::new(session.clone()), 1);
    callback(&mut audio, 64);
    control.service(&mut make);
    control.send_action(Command::Play { from: 96_000, end: None, looped: None }, true).unwrap();
    let mut stamps = Vec::new();
    for k in 0..16 {
        if k == 8 {
            control.stop().unwrap();
            if stopped_block {
                callback(&mut audio, 128);
                control.service(&mut make);
            }
            control.send_action(Command::Play { from: 5_000, end: None, looped: None }, true).unwrap();
        }
        if k == 12 {
            session.write_serial = 2;
            control.request(Arc::new(session.clone()), None).unwrap();
            control.service(&mut make);
        }
        callback(&mut audio, 128);
        control.service(&mut make);
        control.sessions.bridge.take_write_stamps(&mut stamps);
    }
    control.retire(audio.plans, audio.actions);
    stamps
}

/// What a report says to the interface: its kind, lane, position, ordinal and lead-in flag.
fn described(v: &[transit_mix::WriteStamp]) -> Vec<(transit_mix::StampKind, i64, i64, bool)> {
    v.iter().map(|x| (x.kind, x.at, x.ordinal.get(), x.lead_in)).collect()
}

/// The old play's write ends at its last read (an End at the last position played before the Stop,
/// then the Stopped report) and the new play begins afresh (its reports follow the Stopped). A Stop
/// and a Play in one callback describe the same automation as the reference with a stopped block
/// between them.
/// Negative control: with `MixEngine::reset` not ending the play, the one-callback case has no
/// End and no Stopped, and the old write is left open across the new play.
#[test]
fn a_stop_and_a_play_in_one_callback_end_the_old_run_and_begin_a_new_one() {
    use transit_mix::StampKind;
    let reference = stop_then_play(true);
    let one = stop_then_play(false);
    let stop = reference.iter().position(|x| x.kind == StampKind::Stopped);
    let Some(stop) = stop else { panic!("reference: no Stopped report: {reference:?}") };
    let end = reference[..stop].iter().rev().find(|x| x.kind == StampKind::End);
    let Some(end) = end else { panic!("reference: no End before the Stopped: {reference:?}") };
    assert!(end.at < 96_000 + 1_024 + 128 && end.at >= 96_000 + 1_024 - 128, "the End lies at the old play's last read: {end:?}");
    assert!(reference[stop..].iter().any(|x| x.kind == StampKind::Applied && x.serial == 2 && x.at >= 5_000), "the new play reports: {reference:?}");
    assert_eq!(described(&one), described(&reference), "one callback or two, the same automation: {one:?}");
}

/// The C1 fast path of the confirmed writes (#614): a write report is published only after the
/// fill that rendered it succeeded. At 48 kHz, equal rates, a step is published and the callback
/// that renders its Applied fails after rendering (a fault the callback reports): nothing that
/// callback rendered was presented, so its report is never published and it is counted as
/// omitted. In the reference, the same callback succeeds and the Applied is published at its end.
/// Negative control: reports published as they are rendered (`confirm_write_stamps(false)` at the
/// bridge): the failed fill's Applied is published.
#[test]
fn a_report_rendered_in_a_failed_fill_is_never_published() {
    use transit_model::{AutoParam, AutomationMode, ChannelFormat, TrackKind};
    let run = |fail: bool| {
        let mut session = Session::default();
        session.edit.click = false;
        let t = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        {
            let m = &mut session.track_mut(t).unwrap().mixer;
            m.automation_mode = AutomationMode::Write;
            m.writing = vec![AutoParam::Volume];
        }
        session.write_serial = 1;
        let (mut control, mut audio, _shared) = fixture_rates(48_000, 48_000, Arc::new(session.clone()), 1);
        callback(&mut audio, 64);
        control.service(&mut make);
        control.send_action(Command::Play { from: 96_000, end: None, looped: None }, true).unwrap();
        let mut stamps = Vec::new();
        for _ in 0..4 {
            callback(&mut audio, 128);
            control.service(&mut make);
        }
        control.sessions.bridge.take_write_stamps(&mut stamps);
        stamps.clear();
        session.write_serial = 2;
        control.request(Arc::new(session.clone()), None).unwrap();
        control.service(&mut make);
        audio.fail_next_fill = fail;
        let mut buffer = vec![0.0f32; 256];
        let failed = audio.fill(&mut buffer, 2, &mut plan_bridge::callback_scope(), &mut action_lane::callback_scope()).is_err();
        assert_eq!(failed, fail);
        control.sessions.bridge.take_write_stamps(&mut stamps);
        let omitted = control.sessions.bridge.write_stamps_omitted();
        control.retire(audio.plans, audio.actions);
        (described(&stamps), omitted)
    };
    let (ok, none) = run(false);
    assert_eq!(ok.iter().filter(|x| x.0 == transit_mix::StampKind::Applied).count(), 1, "the reference publishes the step: {ok:?}");
    assert_eq!(none, 0);
    let (failed, omitted) = run(true);
    assert_eq!(failed, vec![], "nothing the failed fill rendered is published");
    assert!(omitted >= 1, "omitted and counted: {omitted}");
}
