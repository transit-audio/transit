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
        r.input_pumped(clock);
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
        tempo_shift: 0,
        unmapped: false,
        press,
        ticket: 0,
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

/// Piece 6(a): a press event earlier than the mapped press lead (the replay ring held it, the
/// output map reaches only from the press's frame) is placed linearly before the mapped lead and
/// the engine says the estimate: the pass's report says it once, beside nothing else of the press.
#[test]
fn a_midi_press_placed_partly_by_an_estimate_says_so_once_in_the_passs_report() {
    let q = quick_stop("press-midi-estimated", |r| {
        let reader = r.t.app.player.as_ref().unwrap().midi_recording_reader().unwrap();
        let press = reader.press_history().and_then(|h| h.press_output).expect("the validated rig maps the press");
        let player = r.t.app.player.as_ref().unwrap();
        use transit_mix::{Message, NoteId};
        player.inject_midi_capture(keys_event(r, press - 500, Message::NoteOn { key: 62, velocity: 100, id: NoteId::NONE }, true));
        player.inject_midi_capture(keys_event(r, press - 400, Message::NoteOff { key: 62, velocity: 0, id: NoteId::NONE }, true));
    });
    let estimate = "Your recording was kept from the Record press. Its timing was estimated. Check the start and any loop crossings";
    assert_eq!(q.report.matches(estimate).count(), 1, "the estimate said once in the pass's report: {}", q.report);
    assert_eq!(q.report.matches("estimated").count(), 1, "once: {}", q.report);
    assert!(!q.report.contains("not recorded"), "{}", q.report);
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

/// `n` render callbacks with no capture block, each followed by a host frame: the transport runs
/// and latches, but no input reaches the audio take's writer, so it cannot decide (its decision
/// waits for the first frame the capture FIFO delivers after the arm, `press::Lead::begin`).
fn render_only(r: &mut Rig, n: usize) {
    for _ in 0..n {
        let block = r.block;
        let driver = &r.driver;
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut out = [0.0f32; 512];
                driver.pump_render(256, stamp(Clock::Degraded, block, true), &mut ab::fake::SliceSink { data: &mut out, channels: 2 });
            })
            .join()
            .unwrap();
        });
        r.block += 1;
        r.t.frames(1);
    }
}

/// N7 ruling 2 (ADR 0073 amendment 2026-12-13, part 7): a mixed punch's MIDI journal is written at
/// the first host frames after its latch, its header naming the pass and the transport identity of
/// the latch (the shared ticket and the latch's output frame), every plan write held. The records
/// reach the disk at the journal's own flush (its periodic flush, called here directly, so no wall
/// clock decides anything) while the audio is still UNDECIDED: from Record on no input reaches the
/// audio writer (render callbacks only), so its decision cannot exist yet (the independent read's
/// F3, the property the hold used to give deterministically). Nothing in that path waits for the
/// audio.
#[test]
fn a_mixed_punchs_midi_journal_reaches_the_disk_while_the_audio_is_undecided() {
    use super::press_host_tests::pump;
    use transit_mix::{Message, NoteId};
    let mut r = rig(Reference::Heard, true, Clock::Degraded, "press-midi-journal-undecided");
    r.t.app.test_watch = Some(crate::host::testing::WatchClock::default());
    pump(&mut r, 10);
    r.cmd("transport.play", json!({"from": 0}));
    pump(&mut r, 10);
    r.cmd("transport.record", json!({}));
    r.t.app.autosaver.as_ref().expect("Record wrote the plan").set_test_gate(transit_engine::autosave::TestGate::Held);
    let undecided = |r: &Rig| r.t.app.recorder.as_ref().expect("the pass records").press_decision().is_none();
    let mut latch = None;
    for _ in 0..40 {
        render_only(&mut r, 1);
        latch = r.t.app.player.as_ref().unwrap().midi_recording_latch();
        if latch.is_some() {
            break;
        }
    }
    let latch = latch.expect("the pass latched within 40 render callbacks");
    assert!(undecided(&r), "no input reached the audio writer: it has not decided");
    let player = r.t.app.player.as_ref().unwrap();
    player.inject_midi_capture(keys_event(&r, latch.output_frame - 100, Message::NoteOn { key: 60, velocity: 100, id: NoteId::NONE }, true));
    player.inject_midi_capture(keys_event(&r, latch.output_frame + 50, Message::NoteOff { key: 60, velocity: 0, id: NoteId::NONE }, false));
    r.t.frames(3);
    // Observed while the audio is undecided; asserted below, once the take reached its end state.
    let still_undecided = undecided(&r);
    let journal = r.t.app.midi_journal.as_mut().expect("the pass's journal");
    let started = journal.started();
    let flushed = journal.flush();
    let path = journal.path().to_path_buf();
    let read = transit_engine::midi_journal::read(&path);
    let on_disk_undecided = undecided(&r);
    let ticket = r.t.app.player.as_ref().unwrap().midi_recording_reader().unwrap().ticket().sequence();
    let audio_ticket = r.t.app.recorder.as_ref().and_then(transit_playback::record::Recorder::start_reader).unwrap().ticket().sequence();
    let pass_id = r.t.app.pass_id;
    // Then input resumes so the take reaches its end state before any assertion (a failing one
    // then never leaves the writer waiting for input in the rig's teardown). With the input
    // withheld from Record to past the latch, the latch lies before the first frame captured
    // since the arm, so the take ends as any start outside the retained input does (reported,
    // its file kept): the audio's outcome is not this test's subject;
    // `a_mixed_punchs_midi_journal_is_on_disk_with_its_identity_whatever_the_audio_decides` reads
    // the journal again after a decision with input flowing.
    transit_rt::testing::stall::until("the audio take decides or ends", || {
        pump(&mut r, 1);
        r.t.app.pass_id.is_none() || r.t.app.recorder.as_ref().is_some_and(|rec| rec.press_decision().is_some())
    });
    assert!(still_undecided, "the audio is still undecided");
    assert!(started, "the journal's header was written before the audio decided");
    assert!(flushed.is_ok(), "the journal flushes: {flushed:?}");
    let read = read.expect("the journal read from disk while the audio was undecided");
    assert_eq!(ticket, audio_ticket, "one ticket for the pass");
    assert_eq!(read.header.pass_id, pass_id, "the header names the pass");
    let latch_id = transit_engine::take_placement::LatchId { transport: ticket, output_frame: latch.output_frame };
    assert_eq!(read.header.latch_id, Some(latch_id), "the header names the latch's transport identity");
    let frames: Vec<u64> = read.records.iter().map(|rec| rec.frame).collect();
    assert_eq!(frames, vec![latch.output_frame - 100, latch.output_frame + 50], "the records on disk");
    assert!(on_disk_undecided, "the header and the records reached the disk while the audio was undecided");
}

/// N7 ruling 2 (ADR 0073 amendment 2026-12-13, part 7): a mixed punch's MIDI journal is written at
/// the first host frames after its latch, its header naming the pass and the transport identity of
/// the latch (the shared ticket and the latch's output frame), every plan write held. The records
/// reach the disk at the journal's own flush (its periodic flush, called here directly, so no wall
/// clock decides anything); nothing in that path waits for the audio, and the audio's decision
/// (since the hold was removed, made by its writer at the latch whenever input reaches it) changes
/// nothing the journal says: read again once the audio decided, it is the same. With input flowing
/// all along, as in a session (the undecided state itself is
/// `a_mixed_punchs_midi_journal_reaches_the_disk_while_the_audio_is_undecided`), the writer keeps
/// its lead.
#[test]
fn a_mixed_punchs_midi_journal_is_on_disk_with_its_identity_whatever_the_audio_decides() {
    use super::press_host_tests::{lead_settled, press_lead, pump, wait};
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
    r.t.frames(3);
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
    // The audio decides (input reaches its writer); the journal on disk says the same.
    wait(&mut r, "the audio writer decides and settles its lead", lead_settled);
    assert!(matches!(press_lead(&r), transit_playback::record::press::PressLead::Written { .. }), "{:?}", press_lead(&r));
    let again = transit_engine::midi_journal::read(&path).expect("the journal reads from disk");
    assert_eq!((again.header.pass_id, again.header.latch_id), (read.header.pass_id, read.header.latch_id), "the identity unchanged");
    assert_eq!(again.records.iter().map(|rec| rec.frame).collect::<Vec<_>>(), frames, "the records unchanged");
}

/// The amendment's part 7.8 (N7 judgment section 2, the second durability gap): a MIDI-only punch
/// whose plan on disk names no journal (the plan write that would name it never landed: every
/// plan write after the prepared one is held, then the process dies) still has its MIDI recovered:
/// the prepared plan says the pass expects MIDI, and recovery finds the journal by the pass's
/// identity in its header. A journal of another pass beside it is not taken.
#[test]
fn a_pass_expecting_midi_is_recovered_from_its_journal_when_its_plan_names_none() {
    use transit_mix::{Message, NoteId};
    let mut r = rig(Reference::Heard, true, Clock::Validated, "press-midi-expected");
    r.cmd("mix.record_arm", json!({"tracks": [r.take.0], "value": false}));
    r.run(30);
    r.cmd("transport.play", json!({"from": 0}));
    r.run(10);
    r.cmd("transport.record", json!({}));
    let autosaver = r.t.app.autosaver.as_ref().expect("Record wrote the plan");
    autosaver.flush().expect("the prepared plan lands");
    autosaver.set_test_gate(transit_engine::autosave::TestGate::Held);
    let mut latch = None;
    for _ in 0..20 {
        blocks_without_frames(&mut r, 1);
        latch = r.t.app.player.as_ref().unwrap().midi_recording_latch();
        if latch.is_some() {
            break;
        }
    }
    let latch = latch.expect("the MIDI pass latched within 20 blocks");
    let player = r.t.app.player.as_ref().unwrap();
    player.inject_midi_capture(keys_event(&r, latch.output_frame + 100, Message::NoteOn { key: 60, velocity: 100, id: NoteId::NONE }, false));
    player.inject_midi_capture(keys_event(&r, latch.output_frame + 300, Message::NoteOff { key: 60, velocity: 0, id: NoteId::NONE }, false));
    // The first host frame after the latch writes the journal's header and takes the records.
    r.t.frames(1);
    let journal = r.t.app.midi_journal.as_mut().expect("the pass's journal");
    assert!(journal.started(), "the journal's header is written");
    journal.flush().expect("the journal flushes");
    let folder = journal.path().parent().unwrap().to_path_buf();
    // Another pass's journal in the same folder, two notes, its name sorting first.
    let other = transit_model::PassId::from_bits(0x0073_0005_0000_0000_0000_0000_0000_0099);
    let plan = transit_engine::io::Recording { count_in: Some(0), pass_id: Some(other), ..transit_engine::io::Recording::new(latch.position.sample) };
    let mid = transit_engine::midi_journal::Latch {
        output_frame: latch.output_frame,
        position: latch.position.sample,
        device_rate: 48_000,
        session_rate: 48_000,
    };
    let mut stray = transit_engine::midi_journal::Writer::new(folder.join(format!("0-stray.{}", transit_engine::midi_journal::EXTENSION)));
    let keys = r.keys.unwrap();
    let rec = |frame, msg| transit_engine::midi_journal::Record {
        frame,
        track: keys,
        channel: 0,
        approximate: false,
        msg,
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press: false,
    };
    use transit_engine::midi_take::Msg;
    let notes = [
        rec(latch.output_frame + 10, Msg::NoteOn { pitch: 40, velocity: 90 }),
        rec(latch.output_frame + 20, Msg::NoteOff { pitch: 40, velocity: 0 }),
        rec(latch.output_frame + 30, Msg::NoteOn { pitch: 41, velocity: 90 }),
        rec(latch.output_frame + 40, Msg::NoteOff { pitch: 41, velocity: 0 }),
    ];
    stray.append(&transit_engine::midi_journal::Header::new(mid, &plan, None, vec![keys]), &notes, notes.len()).unwrap();
    stray.flush().unwrap();
    drop(stray);
    // The crash: the held plan write (the one naming the journal) never lands.
    drop(r.t.app.autosaver.take());
    let left = transit_engine::autosave::leftovers(&r.dir.join("Autosave"));
    assert_eq!(left.len(), 1, "one interrupted session");
    let on_disk: transit_engine::io::Recording = serde_json::from_str(&std::fs::read_to_string(left[0].dir.join("recording.json")).unwrap()).unwrap();
    assert!(on_disk.midi_journal.is_none() && on_disk.midi_expected, "the plan on disk expects MIDI and names no journal: {on_disk:?}");
    // The prepared plan names the pass's armed MIDI tracks (R1: recovery names them when the
    // journal cannot be read).
    assert_eq!(on_disk.midi_tracks, vec![keys], "the plan names the armed MIDI track: {on_disk:?}");
    let mut e = transit_engine::Engine::default();
    let rec = transit_engine::autosave::recover(&mut e, &left[0]).expect("recovers");
    assert!(rec.refused.is_none(), "nothing refused: {:?}", rec.refused);
    let clips: Vec<_> = e.session().track(keys).unwrap().playlists.iter().flat_map(|p| p.clips.clone()).collect();
    assert_eq!(clips.len(), 1, "the pass's MIDI is recovered: {:?}", rec.midi.as_ref().map(|m| m.clips.len()));
    let transit_model::ClipContent::Midi { sequence } = &clips[0].content else { panic!("a MIDI clip") };
    let keys_played: Vec<u8> = sequence.notes.iter().map(|n| n.pitch).collect();
    assert_eq!(keys_played, vec![60], "its own journal's note, not the other pass's");
}

/// Item 3's open row (ADR 0073 amendment 2026-12-13 part 7.8; N7 judgment section 2, the crash
/// matrix's row "latched, audio undecided, before journal creation"), fixed by the openrow ruling a
/// (approved by the maintainer 2026-12-15): a MIDI-only punch, and the process dies before the first
/// host frame after the latch writes its journal's header. On disk: the prepared plan, which
/// expects MIDI and names no journal, and no journal, whether the pass latched with notes (here a
/// note pressed 200 frames before the latch and one played 100 frames after it), latched with none,
/// or never latched: recovery cannot tell them apart, so each says the one notice, claiming neither
/// that recording started nor that notes were lost. The recovery report carries it, once, at a
/// second recovery of the same leftover through the host. The window runs from the press to the
/// first host frame after the latch; the host frame is the UI's, requested every 1/30 s while the
/// transport runs (frame_logic.rs).
fn a_punch_crashed_before_its_journal(tag: &str, latch: bool, notes: bool) {
    use transit_mix::{Message, NoteId};
    let mut r = rig(Reference::Heard, true, Clock::Validated, tag);
    r.cmd("mix.record_arm", json!({"tracks": [r.take.0], "value": false}));
    r.run(30);
    r.cmd("transport.play", json!({"from": 0}));
    r.run(10);
    r.cmd("transport.record", json!({}));
    let autosaver = r.t.app.autosaver.as_ref().expect("Record wrote the plan");
    autosaver.flush().expect("the prepared plan lands");
    autosaver.set_test_gate(transit_engine::autosave::TestGate::Held);
    if latch {
        let mut at = None;
        for _ in 0..20 {
            blocks_without_frames(&mut r, 1);
            at = r.t.app.player.as_ref().unwrap().midi_recording_latch();
            if at.is_some() {
                break;
            }
        }
        let at = at.expect("the MIDI pass latched within 20 blocks");
        if notes {
            let player = r.t.app.player.as_ref().unwrap();
            player.inject_midi_capture(keys_event(&r, at.output_frame - 200, Message::NoteOn { key: 60, velocity: 100, id: NoteId::NONE }, true));
            player.inject_midi_capture(keys_event(&r, at.output_frame + 100, Message::NoteOn { key: 62, velocity: 100, id: NoteId::NONE }, false));
        }
    } else {
        assert!(r.t.app.player.as_ref().unwrap().midi_recording_latch().is_none(), "{tag}: no block ran: never latched");
    }
    assert!(r.t.app.midi_journal.as_ref().is_none_or(|j| !j.started()), "{tag}: no host frame followed the latch: no journal header yet");
    let folder = r.dir.join("Autosave").join(transit_engine::io::sanitize_name(&r.t.app.engine.session().name)).join("Audio Files");
    let journals = |f: &std::path::Path| {
        std::fs::read_dir(f).map_or(0, |d| {
            d.filter_map(Result::ok).filter(|e| e.path().extension().is_some_and(|x| x == transit_engine::midi_journal::EXTENSION)).count()
        })
    };
    assert_eq!(journals(&folder), 0, "{tag}: no journal file exists");
    // The crash.
    drop(r.t.app.autosaver.take());
    let root = r.dir.join("Autosave");
    let left = transit_engine::autosave::leftovers(&root);
    assert_eq!(left.len(), 1, "{tag}: one interrupted session");
    let on_disk: transit_engine::io::Recording = serde_json::from_str(&std::fs::read_to_string(left[0].dir.join("recording.json")).unwrap()).unwrap();
    assert!(
        on_disk.punch_in && on_disk.midi_expected && on_disk.midi_journal.is_none() && on_disk.takes.is_empty(),
        "{tag}: the plan of a punch expects MIDI and names nothing: {on_disk:?}"
    );
    let mut e = transit_engine::Engine::default();
    let rec = transit_engine::autosave::recover(&mut e, &left[0]).expect("recovers");
    let keys = r.keys.unwrap();
    assert_eq!(e.session().track(keys).map_or(0, |t| t.clips().len()), 0, "{tag}: no clip (nothing to place)");
    assert!(rec.refused.is_none(), "{tag}: nothing refused: {:?}", rec.refused);
    assert!(rec.missing.is_empty(), "{tag}: nothing reported missing: {:?}", rec.missing);
    let said = e.messages_since(0).to_vec();
    let notice = transit_engine::autosave::PUNCH_MIDI_NOT_RECOVERED;
    assert_eq!(said, vec![notice.to_string()], "{tag}: the one notice, nothing else: {said:?}");
    // The same leftover recovered again, through the host: the report carries the notice once.
    let mut next = crate::StudioApp::new(transit_engine::Engine::default(), None, crate::Services::default());
    next.autosave_dir = Some(root);
    next.recover(&left[0]);
    assert_eq!(next.status.matches(notice).count(), 1, "{tag}: the recovery report says it once: {}", next.status);
}

#[test]
fn a_punch_crashed_after_its_latch_with_notes_before_its_journal_says_the_one_notice() {
    a_punch_crashed_before_its_journal("press-midi-latch-notes", true, true);
}

#[test]
fn a_punch_crashed_after_its_latch_with_no_notes_before_its_journal_says_the_one_notice() {
    a_punch_crashed_before_its_journal("press-midi-latch-none", true, false);
}

#[test]
fn a_punch_crashed_before_its_latch_says_the_one_notice() {
    a_punch_crashed_before_its_journal("press-midi-never-latched", false, false);
}

/// The recording-start merge's ruling (1) through the host (ADR 0076 with ADR 0073 rule 3.13): on
/// the validated rig the observed start is Exact, and the Record press sits on the latch's own
/// line. A mixed punch (Take and Keys armed): a note played between the press and the latch lands
/// at its place, and the audio take's lead begins at the press frame (less the HEARD Take's `D_L`),
/// the timeline sample the MIDI clip starts from less `D_L`. Nothing estimated is said. CONTROL: the press left unpublished on the
/// observed arms (the merge before the ruling) loses the audio lead (`PRESS_LOST`): the audio clip
/// starts at the latch while the MIDI clip starts at the press, and this test fails.
#[test]
fn an_exact_punch_places_midi_played_before_its_latch_and_the_audio_lead_from_the_press() {
    use transit_mix::{Message, NoteId};
    use transit_playback::record::press::PressLead;
    let mut r = rig(Reference::Heard, true, Clock::Validated, "press-observed-exact");
    r.run(30);
    r.cmd("transport.play", json!({"from": 0}));
    r.run(10);
    r.cmd("transport.record", json!({}));
    let mut latch = None;
    for _ in 0..20 {
        r.run(1);
        latch = r.t.app.player.as_ref().unwrap().midi_recording_latch();
        if latch.is_some() {
            break;
        }
    }
    let latch = latch.expect("the pass latched within 20 blocks");
    // Played between the press and the latch: the note-on 200 frames before the latch, its
    // note-off 300 after (the capture replays it as the press's).
    let player = r.t.app.player.as_ref().unwrap();
    player.inject_midi_capture(keys_event(&r, latch.output_frame - 200, Message::NoteOn { key: 60, velocity: 100, id: NoteId::NONE }, true));
    player.inject_midi_capture(keys_event(&r, latch.output_frame + 300, Message::NoteOff { key: 60, velocity: 0, id: NoteId::NONE }, false));
    for _ in 0..10 {
        r.run(1);
    }
    // The take writer is a thread: it decides the lead on its own schedule once input reached it.
    // Wait for that decision itself (the shared stall guard only ends a hung wait), then read it:
    // the approximate mark, the lead and the start are all the writer's.
    transit_rt::testing::stall::until("the take writer settles the press lead", || super::press_host_tests::lead_settled(&r));
    let recorder = r.t.app.recorder.as_ref().expect("the pass is recording");
    assert!(!recorder.start_approximate(), "the validated rig's start is not approximate");
    let audio_latch = recorder.applied_start().expect("the audio take's start was applied");
    assert_eq!(audio_latch.position.sample, latch.position.sample, "one latch for the pass");
    let lead = recorder.press_lead();
    let said = r.t.app.engine.message_pushes();
    r.cmd("transport.stop", json!({}));
    r.run(15);
    let status = r.t.app.status.to_string();
    let messages = r.t.app.engine.messages_since(said).to_vec();
    let session = r.t.app.engine.session();
    let audio: Vec<_> = session.track(r.take).unwrap().playlists.iter().flat_map(|p| p.clips.clone()).collect();
    let midi: Vec<_> = session.track(r.keys.unwrap()).unwrap().playlists.iter().flat_map(|p| p.clips.clone()).collect();
    let PressLead::Written { frames } = lead else { panic!("the audio press lead is written, not lost: {lead:?} ({status})") };
    // The stepped host clock makes the press-to-latch distance exact: 304 frames (the latch at
    // timeline sample 2,560, the press at 2,256); it reaches back past the note.
    assert_eq!(frames, 304, "the lead from the press on the latch's line");
    assert!(
        !status.contains("estimated") && !messages.iter().any(|m| m.contains("estimated")),
        "an Exact start: nothing estimated is said: {status} {messages:?}"
    );
    assert_eq!(audio.len(), 1, "one audio clip: {status}");
    // The audio Take is HEARD: placed from the press less `D_L` (2,400, Bed's compressors). "Keys" is
    // a MIDI track with no external destination: not shifted (left at today's placement).
    let d_l = super::press_host_tests::HEARD_DELAY;
    assert_eq!(audio[0].start, latch.position.sample - i64::try_from(frames).unwrap() - d_l, "the audio take begins at the press frame less D_L");
    assert_eq!(midi.len(), 1, "one MIDI clip: {status}");
    assert_eq!(audio[0].start, midi[0].start - d_l, "the audio lead and the MIDI clip begin at the same press, the audio less D_L");
    let transit_model::ClipContent::Midi { sequence } = &midi[0].content else { panic!("a MIDI clip") };
    assert_eq!(sequence.notes.len(), 1, "the note played between the press and the latch is placed");
    // At its place: 200 samples before the latch, on the 25-sample tick grid (120 BPM, 48 kHz).
    let at = latch.position.sample - 200 - midi[0].start;
    assert_eq!(sequence.notes[0].start, (at + 12) / 25, "the note lands 200 samples before the latch");
}
