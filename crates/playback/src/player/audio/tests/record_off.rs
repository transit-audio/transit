//! ADR 0069 section 1.5: the record-off's receipt carries the output frame the audio thread applied
//! it at, qualified by the record-start ticket of the pass it ended; a record-off with no pass
//! recording (none latched, or the pass already ended by a Stop) answers `Applied`.
use super::*;

/// The handler result of the receipt for `sequence`, among the notices waiting.
fn result_of(control: &mut Control<Command, ActionResult>, sequence: action_lane::Sequence) -> Option<ActionResult> {
    let mut notices = [None; 32];
    let n = control.poll_notices(&mut notices);
    notices[..n].iter().flatten().find_map(|notice| match notice {
        super::super::super::Notice::Action(r) if r.sequence == sequence => r.handler_result,
        _ => None,
    })
}

/// One block of `frames` stereo frames.
fn block(audio: &mut Audio, frames: usize) {
    fill(audio, &mut vec![0.0; frames * 2]);
}

#[test]
fn a_record_off_reports_the_frame_it_was_applied_at_and_the_passes_ticket() {
    for frames in [4usize, 32, 256] {
        let (mut control, mut audio, _shared, _start, reader) = record_rig(Some(700));
        block(&mut audio, frames);
        assert!(matches!(reader.status(), start::Status::Started(_)), "{frames}: the pass latched");
        for _ in 0..3 {
            block(&mut audio, frames);
        }
        let sequence = control.send_action(Command::Recording(false), false).unwrap();
        // The record-off applies before the next block renders: its first frame is the first the
        // pass no longer captures.
        let applied_at = audio.transport.timeline.next_output();
        block(&mut audio, frames);
        assert!(!audio.transport.recording && audio.transport.playing, "{frames}: playback continues");
        // Collected three blocks late, the receipt still names the frame it was applied at.
        for _ in 0..3 {
            block(&mut audio, frames);
        }
        assert_eq!(
            result_of(&mut control, sequence),
            Some(ActionResult::RecordingStopped { ticket: reader.ticket(), output_frame: applied_at }),
            "{frames}"
        );
        control.retire(audio.plans, audio.actions);
    }
}

#[test]
fn a_record_off_with_no_pass_recording_answers_applied() {
    let (mut control, mut audio, _shared, _start, _reader) = record_rig(Some(700));
    block(&mut audio, 4);
    control.stop().unwrap();
    block(&mut audio, 4);
    // The Stop ended the pass: the record-off that follows it (a Stop's finalization) names none.
    let after_stop = control.send_action(Command::Recording(false), false).unwrap();
    block(&mut audio, 4);
    assert_eq!(result_of(&mut control, after_stop), Some(ActionResult::Applied));
    // A second record-off after the first names no pass either.
    let again = control.send_action(Command::Recording(false), false).unwrap();
    block(&mut audio, 4);
    assert_eq!(result_of(&mut control, again), Some(ActionResult::Applied));
    control.retire(audio.plans, audio.actions);
}
