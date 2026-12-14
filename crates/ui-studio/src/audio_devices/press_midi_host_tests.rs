//! N7 (the judgment of the MIDI press, ADR 0073 rule 3.13 and amendment 2026-12-13 part 7) through
//! the host, on the placement harness's rig: the capture order of a mixed punch.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

/// N7 judgment 4.A: a mixed punch (an audio track and a MIDI track armed) begins its MIDI capture
/// before the audio take's ticket is published, and prepares its MIDI pass on that ticket, its
/// press on it.
#[test]
fn a_mixed_punch_prepares_its_midi_pass_on_the_audio_takes_ticket_and_press() {
    let mut r = rig(Reference::Heard, true, Clock::Degraded, "press-midi-mixed");
    r.run(10);
    r.cmd("transport.play", json!({"from": 0}));
    r.run(10);
    r.cmd("transport.record", json!({}));
    let player = r.t.app.player.as_ref().unwrap();
    let midi = player.midi_recording_reader().expect("the MIDI pass is prepared");
    let audio = r.t.app.recorder.as_ref().and_then(transit_playback::record::Recorder::start_reader).expect("the audio take is prepared");
    assert_eq!(midi.ticket(), audio.ticket(), "one ticket for the pass");
    assert!(midi.press().is_some(), "the punch's press is on it");
    r.cmd("transport.stop", json!({}));
    r.run(15);
}

/// A punch with only the MIDI track armed, on the validated rig (the stepped host clock), `arrival`
/// the mapped controller's Record arrival time when a controller pressed it, and the input taken
/// away first when `no_input`: the pass's press as its ticket carries it.
fn midi_only_press(tag: &str, arrival: Option<u64>, no_input: bool) -> (Option<transit_playback::record::start::Press>, u64, bool) {
    let mut r = rig(Reference::Heard, true, Clock::Validated, tag);
    r.cmd("mix.record_arm", json!({"tracks": [r.take.0], "value": false}));
    r.run(30);
    r.cmd("transport.play", json!({"from": 0}));
    r.run(10);
    if no_input {
        r.t.app.recorder = None;
    }
    let now = r.host.as_ref().expect("the validated rig's stepped host clock").0.now_ns();
    r.t.app.press_pass.controller_arrival = arrival;
    r.cmd("transport.record", json!({}));
    let player = r.t.app.player.as_ref().unwrap();
    let press = player.midi_recording_reader().expect("the MIDI pass is prepared").press();
    let audio = r.t.app.recorder.as_ref().is_some_and(transit_playback::record::Recorder::has_pending_take);
    // With the input taken away the rig's duplex driver has no capture side to pump: stop only
    // when it has one.
    if !no_input {
        r.cmd("transport.stop", json!({}));
        r.run(5);
    }
    (press, now, audio)
}

/// `n` duplex blocks as [`Rig::run`] calls them back, with NO host frame after them: no live
/// journal update, no observation of the pass. The validated clocks still observe each block.
fn blocks_without_frames(r: &mut Rig, n: usize) {
    for _ in 0..n {
        let (value, block, clock) = (signal(r.block), r.block, r.clock);
        if let Some((host, _)) = &r.host {
            host.set(T0 + u64::try_from(block_ns(block)).unwrap_or(0) + 1_000_000);
        }
        let driver = &r.driver;
        std::thread::scope(|s| {
            s.spawn(|| {
                if clock == Clock::Validated {
                    transit_playback::Player::present_device_free_by_frame(Some(T0 + 2_000_000));
                }
                let data = [value; 512];
                let format = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
                let source = &mut ab::fake::SliceSource { data: &data, channels: 2 };
                assert!(driver.pump_capture(256, stamp(clock, block, false), format, source));
                let mut out = [0.0f32; 512];
                driver.pump_render(256, stamp(clock, block, true), &mut ab::fake::SliceSink { data: &mut out, channels: 2 });
            })
            .join()
            .unwrap();
        });
        r.block += 1;
        r.wait_for_the_clocks();
    }
}

/// A captured event on the Keys track at device frame `frame`, `press` its membership flag.
fn keys_event(r: &Rig, frame: u64, message: transit_mix::Message, press: bool) -> transit_playback::midi_capture::CapturedEvent {
    transit_playback::midi_capture::CapturedEvent {
        frame,
        track: r.keys.expect("a MIDI rig"),
        channel: 0,
        message,
        approximate: false,
        lead: 0,
        unmapped: false,
        press,
    }
}

/// What a MIDI-only punch stopped right after its latch left: the press its journal's header
/// carries, the placed clips on Keys, the latch, and the pass's report.
struct QuickStop {
    press: transit_engine::take_placement::PassPress,
    clips: Vec<transit_model::Clip>,
    latch: transit_playback::record::start::Point,
    report: String,
}

/// A MIDI-only punch on the validated rig, pumped with no host frame from Record until its latch
/// (so no live journal update runs), a note pressed 200 frames before the latch and released 300
/// after it, `before_stop` run on the live pass, then Stop.
fn quick_stop(tag: &str, before_stop: impl FnOnce(&Rig)) -> QuickStop {
    let mut r = rig(Reference::Heard, true, Clock::Validated, tag);
    r.cmd("mix.record_arm", json!({"tracks": [r.take.0], "value": false}));
    r.run(30);
    r.cmd("transport.play", json!({"from": 0}));
    r.run(10);
    r.cmd("transport.record", json!({}));
    // Blocks with no host frame until the pass latched: a bound the rig reaches in a few blocks.
    let mut latch = None;
    for _ in 0..20 {
        blocks_without_frames(&mut r, 1);
        latch = r.t.app.player.as_ref().unwrap().midi_recording_latch();
        if latch.is_some() {
            break;
        }
    }
    let latch = latch.expect("the MIDI pass latched within 20 blocks");
    use transit_mix::{Message, NoteId};
    let player = r.t.app.player.as_ref().unwrap();
    player.inject_midi_capture(keys_event(&r, latch.output_frame - 200, Message::NoteOn { key: 60, velocity: 100, id: NoteId::NONE }, true));
    player.inject_midi_capture(keys_event(&r, latch.output_frame + 300, Message::NoteOff { key: 60, velocity: 0, id: NoteId::NONE }, false));
    before_stop(&r);
    r.cmd("transport.stop", json!({}));
    // The journal as Stop left it, before any later frame hands it on.
    let name = r.t.app.engine.session().name.clone();
    let folder = r.dir.join("Autosave").join(transit_engine::io::sanitize_name(&name)).join("Audio Files");
    // The journal's name carries a time: the one journal of the folder.
    let path = std::fs::read_dir(&folder)
        .expect("the pass's folder")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.extension().is_some_and(|x| x == transit_engine::midi_journal::EXTENSION))
        .expect("Stop wrote the journal");
    let journal = transit_engine::midi_journal::read(&path).expect("the journal reads");
    let press = journal.header.press.clone().expect("the journal's header carries the press");
    let report = r.t.app.pass_report.clone().unwrap_or_default();
    r.run(5);
    let keys = r.keys.unwrap();
    let clips = r.t.app.engine.session().track(keys).unwrap().playlists.iter().flat_map(|p| p.clips.clone()).collect();
    r.cmd("transport.stop", json!({}));
    r.run(5);
    QuickStop { press, clips, latch, report }
}

/// N7 judgment 4.C: a MIDI-only punch stopped before any host frame followed its latch (so no live
/// journal update ever ran) keeps its press lead: the pass's press evidence is frozen before the
/// pass's reader goes, so the journal's header and the placed clip carry the press, and a note
/// played between the press and the latch is placed before the latch.
#[test]
fn a_midi_punch_stopped_before_its_first_live_journal_update_keeps_its_press_lead() {
    let q = quick_stop("press-midi-quick-stop", |_| {});
    assert!(q.press.len > 200, "the lead reaches back past the note played before the latch: {:?}", q.press);
    assert_eq!(q.clips.len(), 1, "one MIDI clip placed");
    assert_eq!(q.clips[0].start, q.latch.position.sample - q.press.len, "the clip starts at the press");
    let transit_model::ClipContent::Midi { sequence } = &q.clips[0].content else { panic!("a MIDI clip") };
    assert_eq!(sequence.notes.len(), 1, "the note played between the press and the latch is placed");
    // N7 ruling 3: a press note placed is never reported as not recorded.
    assert!(!q.report.contains("not recorded"), "{}", q.report);
}

/// N7 ruling 5 and the amendment's part 7.7: a press whose replay ring lost MIDI is persisted in
/// the journal's header and said once in the pass's report, as a possible loss, never as estimated
/// timing (the validated clock maps the press); without a loss nothing of it is said.
#[test]
fn a_midi_press_that_lost_events_is_persisted_and_said_once_without_an_estimate() {
    let lost = quick_stop("press-midi-lost", |r| {
        r.t.app.player.as_ref().unwrap().midi_recording_reader().unwrap().mark_press_lost_for_test();
    });
    assert!(lost.press.press_lost, "the journal's header carries the loss");
    let says = |q: &QuickStop, text: &str| q.report.matches(text).count();
    let (loss, estimate) = ("may be missing", "estimated");
    assert_eq!((says(&lost, loss), says(&lost, estimate)), (1, 0), "the loss once, no estimate: {}", lost.report);
    assert_eq!(lost.clips.len(), 1, "the pass is placed: {}", lost.report);
    let kept = quick_stop("press-midi-not-lost", |_| {});
    assert!(!kept.press.press_lost);
    assert_eq!((says(&kept, loss), says(&kept, estimate)), (0, 0), "nothing of a loss: {}", kept.report);
}

/// N7 ruling 4: a MIDI-only punch carries its press in the host clock domain: the interface's
/// admission (host time now), a mapped controller's arrival, a zero controller stamp falling back
/// to the admission; no input-clock fallback frame (MIDI needs none); with no audio input open
/// at all as with one open.
#[test]
fn a_midi_only_punch_carries_its_press_in_host_time_with_or_without_an_audio_input() {
    for no_input in [false, true] {
        let tag = if no_input { "press-midi-only-noinput" } else { "press-midi-only" };
        let (press, now, audio) = midi_only_press(&format!("{tag}-ui"), None, no_input);
        assert!(!audio, "no audio take in a MIDI-only pass");
        assert_eq!(press, Some(transit_playback::record::start::Press { host_ns: now, fallback: None }), "the admission's host time");
        let (press, _, _) = midi_only_press(&format!("{tag}-ctl"), Some(123_456_789), no_input);
        assert_eq!(press.map(|p| p.host_ns), Some(123_456_789), "a mapped controller's arrival");
        let (press, now, _) = midi_only_press(&format!("{tag}-zero"), Some(0), no_input);
        assert_eq!(press.map(|p| p.host_ns), Some(now), "a zero stamp is the admission, never the beginning of the runtime");
    }
}

/// N7 ruling 2 (ADR 0073 amendment 2026-12-13, part 7): a mixed punch's MIDI journal is written at
/// the first host frames after its latch, its header naming the pass and the transport identity of
/// the latch (the shared ticket and the latch's output frame), while the audio writer has not
/// decided: every plan write is held, so the audio lead stays held and the writer publishes no
/// decision. The records reach the disk at the journal's own flush (its periodic flush, called here
/// directly, so no wall clock decides anything); nothing in that path waits for the audio.
#[test]
fn a_mixed_punchs_midi_journal_is_on_disk_with_its_identity_before_the_audio_decides() {
    use super::press_host_tests::{press_lead, pump, wait};
    use transit_mix::{Message, NoteId};
    let mut r = rig(Reference::Heard, true, Clock::Degraded, "press-midi-journal-first");
    r.t.app.test_watch = Some(crate::host::testing::WatchClock::default());
    pump(&mut r, 10);
    r.cmd("transport.play", json!({"from": 0}));
    pump(&mut r, 10);
    r.cmd("transport.record", json!({}));
    r.t.app.autosaver.as_ref().expect("Record wrote the plan").set_test_gate(transit_engine::autosave::TestGate::Held);
    wait(&mut r, "the pass latches", |r| r.t.app.player.as_ref().unwrap().midi_recording_latch().is_some());
    let latch = r.t.app.player.as_ref().unwrap().midi_recording_latch().unwrap();
    let player = r.t.app.player.as_ref().unwrap();
    player.inject_midi_capture(keys_event(&r, latch.output_frame - 100, Message::NoteOn { key: 60, velocity: 100, id: NoteId::NONE }, true));
    player.inject_midi_capture(keys_event(&r, latch.output_frame + 50, Message::NoteOff { key: 60, velocity: 0, id: NoteId::NONE }, false));
    // The first host frames after the latch: no input block, so the audio side cannot move.
    r.t.frames(3);
    let recorder = r.t.app.recorder.as_ref().expect("the pass is recording");
    assert!(recorder.press_decision().is_none(), "the audio writer has not decided");
    // Not decided: the writer has not begun its lead, or holds it (no plan write lands).
    assert!(
        matches!(press_lead(&r), transit_playback::record::press::PressLead::None | transit_playback::record::press::PressLead::Holding { .. }),
        "the audio lead is undecided: {:?}",
        press_lead(&r)
    );
    let journal = r.t.app.midi_journal.as_mut().expect("the pass's journal");
    assert!(journal.started(), "the journal's header was written before the audio decided");
    journal.flush().expect("the journal flushes");
    let path = journal.path().to_path_buf();
    let read = transit_engine::midi_journal::read(&path).expect("the journal reads from disk");
    let ticket = r.t.app.player.as_ref().unwrap().midi_recording_reader().unwrap().ticket().sequence();
    let audio_ticket = r.t.app.recorder.as_ref().and_then(transit_playback::record::Recorder::start_reader).unwrap().ticket().sequence();
    assert_eq!(ticket, audio_ticket, "one ticket for the pass");
    assert_eq!(read.header.pass_id, r.t.app.pass_id, "the header names the pass");
    let latch_id = transit_engine::take_placement::LatchId { transport: ticket, output_frame: latch.output_frame };
    assert_eq!(read.header.latch_id, Some(latch_id), "the header names the latch's transport identity");
    let frames: Vec<u64> = read.records.iter().map(|rec| rec.frame).collect();
    assert_eq!(frames, vec![latch.output_frame - 100, latch.output_frame + 50], "the records on disk");
    assert!(r.t.app.recorder.as_ref().unwrap().press_decision().is_none(), "still undecided after the journal reached the disk");
}
