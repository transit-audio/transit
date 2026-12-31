//! A recording ends where the followed master takes the playback away from under it (#940), however late
//! the host looks: the take is what was played up to there, no more and no less, and the musician is told.
//! On the rig of the parent. A take is judged by the output frames its blocks were heard at, which no tempo
//! and no jump moves.

use super::*;
use transit_engine::autosave::{Autosaver, leftovers, recover};
use transit_playback::record::start::{EndCause, Point};

const MS: u64 = 1_000_000;
const RESTARTED: &str = "Recording stopped: the device you follow restarted. The take is kept up to there.";
const STOPPED: &str = "Recording stopped: the device you follow stopped. The take is kept up to there.";
/// Host blocks per step while recording, and how many pass at the jump before the host looks again.
const BUSY: (usize, usize) = (4, 13);
const PROMPT: (usize, usize) = (1, 1);

/// The pass over one jump of the master.
struct Pass {
    f: Followed,
    latch: Point,
    pressed: u32,
}

/// A clip: its track, start, length, and its notes as (key, start, end), all in session samples.
type Clip = (TrackId, i64, i64, Vec<(u8, i64, i64)>);

fn clips(s: &transit_model::Session) -> Vec<Clip> {
    let samples = |t| s.tempo.tick_to_samples(t, s.sample_rate);
    let clips = s.tracks.iter().flat_map(|t| t.clips().iter().map(move |c| (t.id, c)));
    clips
        .map(|(track, c)| {
            let notes = match &c.content {
                transit_model::ClipContent::Audio { .. } => Vec::new(),
                transit_model::ClipContent::Midi { sequence } => {
                    let from = s.tempo.samples_to_ticks(c.start, s.sample_rate);
                    sequence.notes.iter().map(|n| (n.pitch, samples(from + n.start), samples(from + n.start + n.length))).collect()
                }
            };
            (track, c.start, c.length, notes)
        })
        .collect()
}

impl Pass {
    /// Record pressed while the followed master plays; `messages` from it more than a beat into the take.
    fn over(mut f: Followed, messages: &[(u64, u64, &[u8])], (per, busy): (usize, usize)) -> Self {
        f.devices.borrow_mut().master.push((88, MS, vec![CONTINUE]));
        f.until_clock(108);
        f.r.cmd("transport.record", json!({}));
        let pressed = f.r.block;
        f.devices.borrow_mut().master.extend(messages.iter().map(|&(clock, before, m)| (clock, before, m.to_vec())));
        let jump = messages.iter().map(|m| m.0).min().unwrap_or(JUMP);
        while f.devices.borrow().clock + 2 < jump {
            f.frame(per);
        }
        while f.devices.borrow().clock < jump {
            f.frame(1);
        }
        let latch = f.r.t.app.pass_latch().expect("recording");
        f.frame(busy);
        Self { f, latch, pressed }
    }

    fn app(&mut self) -> &mut crate::StudioApp {
        &mut self.f.r.t.app
    }

    fn settle(&mut self) {
        for _ in 0..20 {
            self.f.frame(4);
        }
    }

    /// The last block playback ran to under the recording.
    fn cut(&self) -> u32 {
        let d = self.f.devices.borrow();
        let mut cut = self.pressed;
        for &(block, _) in d.played.iter().filter(|p| p.0 >= self.pressed) {
            if block > cut + 1 {
                break;
            }
            cut = block;
        }
        cut
    }

    /// The take is what was played from the latch up to `cut`, on every armed track, and nothing else.
    fn whole_up_to(&self, cut: u32, what: &str) {
        let (d, s) = (self.f.devices.borrow(), self.f.r.t.app.engine.session_arc());
        let end = u64::from(cut + 1) * 256;
        let (mut heard, mut lengths) = (Vec::new(), Vec::new());
        for t in s.tracks.iter().filter(|t| t.mixer.record_arm && t.id != self.f.r.keys.unwrap()) {
            let [clip] = t.clips() else { panic!("{what}: one clip on {}: {:?}", t.name, clips(&s)) };
            // What was captured between the press and the latch comes before the take.
            let lead = self.latch.position.sample - clip.start;
            assert!((0..4_800).contains(&lead), "{what}: starts at the latch, or at the press: {lead}");
            lengths.push(clip.length - lead);
            let transit_model::ClipContent::Audio { source, offset, .. } = &clip.content else { panic!("audio") };
            let path = &s.sources.iter().find(|x| x.id == *source).unwrap().path;
            let (_, audio) = transit_audio_io::decode(&std::fs::read(path).unwrap(), Some("wav")).unwrap();
            let kept = &audio.channels[0][usize::try_from(*offset).unwrap()..][..usize::try_from(clip.length).unwrap()];
            let mut block = self.pressed.saturating_sub(24);
            for i in 1..kept.len() {
                if kept[i].to_bits() != kept[i - 1].to_bits() {
                    block = (block..block + 255).find(|&b| signal(b).to_bits() == kept[i].to_bits()).expect("an input block's value");
                    heard.push(i64::from(block) * 256 - i64::try_from(self.latch.output_frame).unwrap() - (i64::try_from(i).unwrap() - lead));
                }
            }
        }
        let (least, most) = (heard.iter().min().unwrap(), heard.iter().max().unwrap());
        assert!(heard.len() > 100 && most - least <= 1, "{what}: {} blocks, off by {least} to {most}", heard.len());
        // To the frame playback was taken away at; or, as at any Stop, less what was still on its way in
        // when the host finished the take.
        let latch = i64::try_from(self.latch.output_frame).unwrap();
        let captured = i64::from(self.f.finished) * 256 - most - latch;
        let ends = captured.min(i64::try_from(end).unwrap() - latch);
        assert!(!lengths.is_empty() && lengths.iter().all(|length| *length == ends), "{what}: {lengths:?} long, not {ends}");

        let to = d.position(cut).unwrap();
        let keys: Vec<Clip> = clips(&s).into_iter().filter(|c| Some(c.0) == self.f.r.keys).collect();
        let notes: Vec<(u8, i64, i64)> = keys.iter().flat_map(|c| c.3.clone()).collect();
        let due: Vec<(u8, u32)> = d.noted.iter().copied().filter(|n| n.1 >= self.pressed && n.1 <= cut).collect();
        assert_eq!(notes.iter().map(|n| n.0).collect::<Vec<_>>(), due.iter().map(|n| n.0).collect::<Vec<_>>(), "{what}: every note played, no other");
        let off: Vec<i64> = notes.iter().zip(&due).map(|(n, due)| n.1 - d.position(due.1).unwrap()).collect();
        assert!(together(&off, NOTE_OFF), "{what}: notes off by {off:?}");
        assert!(notes.iter().all(|n| n.2 <= to + 25) && keys.iter().all(|c| c.1 + c.2 <= to + 25), "{what}: no note goes on past {to}: {notes:?}");
    }

    /// The musician's Stop, when nothing records any more: nothing further is placed.
    fn stop_adds_nothing(&mut self, what: &str) {
        let before = clips(self.app().engine.session());
        let _ = self.app().run("transport.stop", json!({}));
        self.settle();
        assert_eq!(clips(self.app().engine.session()), before, "{what}: the Stop after it places nothing");
        assert_eq!(self.app().status.until_used(), None, "{what}: seen");
    }
}

/// A way the master takes the playback away: what, its messages, whether it restarts.
type Jump = (&'static str, Vec<(u64, u64, &'static [u8])>, bool);

fn jumps() -> [Jump; 5] {
    [
        ("start without a stop", vec![(JUMP, MS, &[START])], true),
        ("stop and start", vec![(JUMP, 9 * MS, &[STOP]), (JUMP, MS, &[START])], true),
        ("stop and continue", vec![(JUMP, 9 * MS, &[STOP]), (JUMP, MS, &[CONTINUE])], true),
        ("stop, song position, continue", vec![(JUMP, 9 * MS, &[STOP]), (JUMP, 5 * MS, &[0xf2, 32, 0]), (JUMP, MS, &[CONTINUE])], true),
        ("stop", vec![(JUMP, MS, &[STOP])], false),
    ]
}

/// The take ends where the master moved the playback, whether the host looks at every block or once in
/// 70 ms; the line says it, and stays for a restart.
fn ends_where_playback_moved(reference: Reference, host: (usize, usize), jumps: &[Jump]) {
    for &(what, ref messages, restarts) in jumps {
        let what = format!("{what}, {reference:?}, host {host:?}");
        let mut p = Pass::over(Followed::at("followed-end", reference, 120.0), messages, host);
        p.f.until_clock(200);
        assert!(p.app().take_plan.is_none(), "{what}: nothing records");
        assert_eq!(p.app().is_playing(), restarts, "{what}: playback follows the master");
        let line = p.app().status.line().into_owned();
        assert!(line.contains(if restarts { RESTARTED } else { STOPPED }), "{what}: {line}");
        assert!(!restarts || !line.contains(STOPPED), "{what}: {line}");
        assert_eq!(p.app().status.until_used().is_some(), restarts, "{what}");
        p.whole_up_to(p.cut(), &what);
        p.stop_adds_nothing(&what);
    }
}

#[test]
fn a_recording_ends_where_the_master_moves_the_playback_when_the_host_looks_late() {
    ends_where_playback_moved(Reference::Heard, BUSY, &jumps());
}

#[test]
fn a_recording_ends_where_the_master_moves_the_playback_when_the_host_looks_at_every_block() {
    ends_where_playback_moved(Reference::Heard, PROMPT, &jumps());
}

/// A monitored take reads its audio from another place, and ends no differently.
#[test]
fn a_monitored_recording_ends_where_the_master_moves_the_playback() {
    let [start, _, _, _, stop] = jumps();
    ends_where_playback_moved(Reference::Monitored, PROMPT, &[start]);
    ends_where_playback_moved(Reference::Monitored, BUSY, &[stop]);
}

/// A master faster or slower than the session: the audio is as long as it was recorded, the MIDI ends where
/// the playhead stood, and two armed tracks end together.
#[test]
fn the_audio_and_the_midi_of_a_recording_the_master_ended_each_end_in_their_own_time() {
    for tempo in [90.0, 150.0] {
        let mut f = Followed::at("followed-end-tempo", Reference::Heard, tempo);
        let second = new_track(&mut f.r.t, "audio", "Second", Some("stereo"));
        f.r.cmd("mix.record_arm", json!({"tracks": [second.0], "value": true}));
        // Held over the jump: it ends with the take.
        f.devices.borrow_mut().notes.push((HELD, 140, 174));
        let mut p = Pass::over(f, &[(JUMP, MS, &[START])], BUSY);
        p.settle();
        let (what, cut) = (format!("{tempo} BPM"), p.cut());
        p.whole_up_to(cut, &what);
        let s = p.f.r.t.app.engine.session_arc();
        let audio = clips(&s).iter().filter(|c| c.0 == second).map(|c| c.1 + c.2).max().unwrap();
        let played = p.f.devices.borrow().position(cut).unwrap();
        assert_eq!(played > audio, tempo > 120.0, "{what}: the playhead reached {played}, the audio {audio}");
        assert!((played - audio).abs() > 5_000, "{what}: {played} and {audio} differ");
    }
}

/// The musician's Stop, pressed when the master has restarted already and the host has not looked: the take
/// ends at the restart all the same, and it is said.
#[test]
fn a_stop_pressed_before_the_host_has_seen_the_restart_ends_the_take_at_the_restart() {
    let mut p = Pass::over(Followed::new("followed-end-late-stop"), &[(JUMP, MS, &[START])], (4, 1));
    assert!(p.app().take_plan.is_some(), "the restart has not been applied yet");
    for _ in 0..60 {
        p.f.devices.borrow_mut().block(p.f.r.t.app.player.as_ref().unwrap());
    }
    assert!(p.app().take_plan.is_some() && p.app().admission.pass_reader.as_ref().unwrap().ended().is_some());
    let _ = p.app().run("transport.stop", json!({}));
    p.settle();
    p.whole_up_to(p.cut(), "late Stop");
    assert!(p.app().status.line().contains(RESTARTED), "{}", p.app().status.line());
}

/// Two restarts before the host looks: the first one ended the take.
#[test]
fn the_first_of_two_restarts_ends_the_take() {
    let mut p = Pass::over(Followed::new("followed-end-twice"), &[(JUMP, MS, &[START]), (JUMP + 3, MS, &[START])], (4, 24));
    p.settle();
    p.whole_up_to(p.cut(), "two restarts");
    p.stop_adds_nothing("two restarts");
}

/// A Song Position or a Continue while the master runs moves nothing: the take goes on to the Stop.
#[test]
fn a_song_position_or_continue_while_the_master_runs_does_not_end_the_take() {
    let messages: [&[u8]; 2] = [&[0xf2, 32, 0], &[CONTINUE]];
    for message in messages {
        let mut p = Pass::over(Followed::new("followed-end-running"), &[(JUMP, MS, message)], BUSY);
        p.f.until_clock(200);
        assert!(p.app().take_plan.is_some(), "records on");
        let _ = p.app().run("transport.stop", json!({}));
        p.settle();
        let s = p.app().engine.session_arc();
        let notes: Vec<u8> = clips(&s).iter().flat_map(|c| c.3.iter().map(|n| n.0)).collect();
        assert_eq!(notes, (FIRST_KEY..FIRST_KEY + 6).collect::<Vec<_>>());
        assert!(!p.app().status.line().contains("the device you follow"), "{}", p.app().status.line());
    }
}

/// The master's Clock goes silent: the take is kept up to where playback was, and the line is Clock Lost's.
#[test]
fn a_lost_clock_ends_the_take_with_its_own_line() {
    let mut f = Followed::new("followed-end-lost");
    f.devices.borrow_mut().master.push((88, MS, vec![CONTINUE]));
    f.until_clock(108);
    f.r.cmd("transport.record", json!({}));
    f.until_clock(JUMP);
    let latch = f.r.t.app.pass_latch().unwrap();
    f.devices.borrow_mut().next = f64::INFINITY;
    for _ in 0..80 {
        f.frame(4);
    }
    assert!(f.r.t.app.take_plan.is_none() && !f.r.t.app.is_playing());
    let line = f.r.t.app.status.line().into_owned();
    assert!(line.contains(crate::midi_sync::follow::CLOCK_LOST_NOTE) && !line.contains("the device you follow"), "{line}");
    let audio = f.r.take;
    let s = f.r.t.app.engine.session_arc();
    let ends: Vec<i64> = clips(&s).iter().filter(|c| c.0 == audio).map(|c| c.1 + c.2 - latch.position.sample).collect();
    let played = f.devices.borrow().played.last().unwrap().0;
    let whole = i64::try_from(u64::from(played + 1) * 256 - latch.output_frame).unwrap();
    assert!(ends.len() == 1 && (whole - HEARD..=whole).contains(&ends[0]), "up to the end of playback, {whole}: {ends:?}");
}

/// The restart's sentence stays, whatever else the line says, until the musician's own next Record; and a
/// Stop sent by a device leaves it.
#[test]
fn the_restart_is_said_until_the_musician_uses_the_transport() {
    let mut p = Pass::over(Followed::new("followed-end-said"), &[(JUMP, MS, &[START])], BUSY);
    p.settle();
    assert!(p.app().arrange.layout.transport.contains_key("record_warning"), "the sign beside Record");
    p.app().status.set("Something else");
    assert_eq!(p.app().status.line(), format!("{RESTARTED} Something else"));
    p.app().midi_transport.from_device = true;
    p.app().followed_end_seen(&transit_engine::TransportRequest::Stop);
    p.app().midi_transport.from_device = false;
    assert_eq!(p.app().status.until_used(), Some(RESTARTED));
    p.f.r.cmd("transport.record", json!({}));
    assert_eq!(p.app().status.until_used(), None, "Record");
    assert!(p.app().take_plan.is_some(), "a new take records over the restarted master");
    p.settle();
    assert!(p.app().take_plan.is_some(), "and goes on: the end before it is not its end");
    assert!(!p.app().arrange.layout.transport.contains_key("record_warning"));
}

/// The take's end is in the autosave before its files are waited for, so a disk that is stuck there
/// cannot lose it; and a crash at any write from the press on leaves the whole take, placed as it
/// was, or nothing placed and every file listed.
#[test]
fn a_crash_at_any_point_of_the_recordings_end_places_the_take_as_it_was_or_not_at_all() {
    for tempo in [120.0, 150.0] {
        let mut f = Followed::at("followed-end-crash", Reference::Heard, tempo);
        f.r.t.app.checkpoints.clear();
        let journal: Rc<RefCell<Option<(PathBuf, Vec<u8>)>>> = Rc::default();
        let seen = Rc::clone(&journal);
        f.r.t.app.test_at_writer_join = Some(Box::new(move |app| {
            let plan = app.checkpoints.last().unwrap().1.clone().expect("the plan");
            let followed = plan.followed.expect("followed");
            assert!(plan.end.is_some() && followed.midi_end.is_some(), "its end is handed over before the disk: {plan:?}");
            let path = plan.midi_journal.unwrap();
            *seen.borrow_mut() = Some((path.clone(), std::fs::read(&path).unwrap()));
        }));
        let mut p = Pass::over(f, &[(JUMP, 9 * MS, &[STOP]), (JUMP, MS, &[START])], BUSY);
        p.settle();
        p.whole_up_to(p.cut(), "live");
        let live = clips(p.app().engine.session());
        let root = p.app().autosave_dir.clone().unwrap();
        let (journal_at, journal) = journal.borrow().clone().expect("the pass waited for its writer");
        let (mut unplaced, mut whole) = (0, 0);
        for (k, (session, plan)) in p.f.r.t.app.checkpoints.iter().enumerate() {
            let Some(mut plan) = plan.clone().filter(|plan| !plan.midi_placed && !plan.takes.is_empty()) else { continue };
            let again = transit_test_support::TestDir::new(&format!("followed-end-crash-{tempo}-{k}"));
            let _ = std::fs::remove_dir_all(&again);
            let to = |path: &Path| again.join(path.strip_prefix(&root).unwrap());
            for take in &mut plan.takes {
                let copy = to(&take.path);
                std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
                std::fs::copy(&take.path, &copy).unwrap();
                take.path = copy;
            }
            if plan.midi_journal.is_some() {
                std::fs::write(to(&journal_at), &journal).unwrap();
                plan.midi_journal = Some(to(&journal_at));
            }
            let (ended, lost) = (plan.end.is_some(), plan.midi_journal.is_none());
            let writer = Autosaver::new(again.to_path_buf());
            writer.write(std::sync::Arc::clone(session), None, Some(plan));
            drop(writer);
            let mut next = transit_engine::Engine::default();
            recover(&mut next, &leftovers(&again)[0]).unwrap();
            let recovered = clips(next.session());
            if ended {
                whole += 1;
                assert!(!lost);
                assert_eq!(recovered, live, "{tempo} BPM, write {k}: as it was");
            } else {
                unplaced += 1;
                assert_eq!(recovered, Vec::new(), "{tempo} BPM, write {k}: not placed");
                assert!(!next.session().unplaced_takes.is_empty(), "{tempo} BPM, write {k}: listed");
            }
        }
        assert!(unplaced >= 1 && whole >= 2, "{tempo} BPM: {unplaced} writes without the end, {whole} with it");
    }
}

/// A pass punched out while the master plays, and one that ends in its count-in, are theirs to end: the
/// master's restart afterwards says nothing of them and moves nothing.
#[test]
fn a_restart_after_a_punch_out_says_nothing_of_the_take() {
    let mut f = Followed::new("followed-end-punch");
    f.devices.borrow_mut().master.extend([(88, MS, vec![CONTINUE]), (JUMP, MS, vec![START])]);
    f.until_clock(108);
    f.r.cmd("transport.record", json!({}));
    f.until_clock(130);
    f.r.cmd("transport.record", json!({}));
    f.until_clock(140);
    assert!(f.r.t.app.take_plan.is_none() && f.r.t.app.is_playing(), "punched out");
    let before = clips(f.r.t.app.engine.session());
    f.until_clock(200);
    assert_eq!(clips(f.r.t.app.engine.session()), before);
    assert!(!f.r.t.app.status.line().contains("the device you follow"), "{}", f.r.t.app.status.line());
}

/// What ended a recording, and where, is not read from a pass that has not latched.
#[test]
fn a_restart_ends_only_what_records() {
    let mut f = Followed::new("followed-end-before");
    f.devices.borrow_mut().master.extend([(88, MS, vec![CONTINUE]), (100, MS, vec![START])]);
    f.until_clock(108);
    f.r.cmd("transport.record", json!({}));
    f.until_clock(130);
    let reader = f.r.t.app.admission.pass_reader.as_ref().unwrap();
    assert!(reader.ended().is_none() && f.r.t.app.take_plan.is_some());
    f.devices.borrow_mut().master.push((JUMP, MS, vec![STOP]));
    f.until_clock(JUMP - 1);
    for _ in 0..13 {
        f.devices.borrow_mut().block(f.r.t.app.player.as_ref().unwrap());
    }
    assert_eq!(f.r.t.app.admission.pass_reader.as_ref().unwrap().ended().map(|end| end.cause), Some(EndCause::Stopped));
}

/// The take is said to be kept only when all of it is on the timeline: with no audio placed, or with a take
/// that could not be placed, what the placement says follows instead.
#[test]
fn a_take_that_is_not_all_placed_is_not_said_to_be_kept() {
    let mut app = crate::StudioApp::new(transit_engine::Engine::default(), None, crate::Services::default());
    let restarted = RESTARTED.strip_suffix(" The take is kept up to there.").unwrap();
    app.say_followed_end(Some(EndCause::Restarted), false, None, "No audio clips placed; recorded 1 MIDI clip");
    assert_eq!(app.status.line(), format!("{restarted} No audio clips placed; recorded 1 MIDI clip."));
    app.pass_not_placed = Some("Recording kept but not placed: its track was deleted".to_string());
    app.say_followed_end(Some(EndCause::Restarted), true, None, "");
    assert_eq!(app.status.line(), format!("{restarted} Recording kept but not placed: its track was deleted."));
    assert!(app.pass_not_placed.is_some(), "a device that failed with it still says so");
    app.forget_followed_end();
    app.pass_not_placed = None;
    app.say_followed_end(Some(EndCause::Restarted), true, Some("29 ms of input lost"), "Recorded 1 clip (29 ms of input lost)");
    assert_eq!(app.status.until_used(), Some(format!("{RESTARTED} 29 ms of input lost.").as_str()), "on the line and under the sign");
    app.forget_followed_end();
    app.say_followed_end(Some(EndCause::Stopped), true, None, "");
    assert_eq!((app.status.line().as_ref(), app.status.until_used()), (STOPPED, None));
}

/// What the next launch recovers when transit dies now: from a copy of what is on the disk, with the
/// plan's paths in it; `as_main`: as a pass that followed nothing. The takes' writer is a thread of its own:
/// every file is waited for up to `frames`, so the start is placed, and then the writer dies with everything the
/// input has delivered in the files, however far behind it was.
fn after_a_crash(app: &mut crate::StudioApp, tag: &str, frames: i64, as_main: bool) -> transit_engine::Engine {
    app.autosaver.as_ref().unwrap().flush().unwrap();
    let root = app.autosave_dir.clone().unwrap();
    for take in &app.take_plan.as_ref().unwrap().takes {
        let bytes = u64::try_from(frames).unwrap() * 8 + 4_096;
        stall::until("the take is on the disk", || std::fs::metadata(&take.path).is_ok_and(|m| m.len() >= bytes));
    }
    app.recorder.as_mut().unwrap().kill_writer_for_test();
    let again = transit_test_support::TestDir::new(&format!("followed-end-died-{tag}-{as_main}"));
    let _ = std::fs::remove_dir_all(&again);
    let to = |path: &Path| again.join(path.strip_prefix(&root).unwrap());
    let mut folders = vec![root.clone()];
    while let Some(folder) = folders.pop() {
        std::fs::create_dir_all(to(&folder)).unwrap();
        for path in std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap().path()) {
            let name = path.file_name().unwrap();
            if path.is_dir() {
                folders.push(path);
            } else if name == "lock" {
                std::fs::write(to(&path), []).unwrap();
            } else if name == "recording.json" {
                let mut plan: transit_engine::io::Recording = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                plan.takes.iter_mut().for_each(|take| take.path = to(&take.path));
                plan.midi_journal = plan.midi_journal.as_deref().map(to);
                if as_main {
                    (plan.followed, plan.unplaced) = (None, None);
                }
                std::fs::write(to(&path), serde_json::to_vec(&plan).unwrap()).unwrap();
            } else {
                std::fs::copy(&path, to(&path)).unwrap();
            }
        }
    }
    let mut next = transit_engine::Engine::default();
    recover(&mut next, &leftovers(&again)[0]).unwrap();
    next
}

/// A look of the host that saves how far the take has come, however little time the test took since the
/// last one. Returns the ends it saved, in session samples since the latch.
fn look(f: &mut Followed) -> (i64, i64) {
    f.r.t.app.admission.reach_saved = None;
    f.frame(1);
    f.r.t.app.followed_reach().expect("it records")
}

/// transit dies while it records over a master that never restarted: the next launch places the take
/// where main's recovery did, up to the last look, and the notes played up to there.
#[test]
fn a_crash_while_recording_over_a_followed_clock_places_the_take_up_to_the_last_look() {
    let mut p = Pass::over(Followed::at("followed-end-died", Reference::Heard, 150.0), &[], (4, 4));
    p.f.until_clock(180);
    let (audio, midi) = look(&mut p.f);
    assert!(audio > 50_000 && midi > audio, "the look saved {audio} and {midi}");
    // Played after the last look, and lost to the timeline with it.
    for _ in 0..60 {
        p.f.devices.borrow_mut().block(p.f.r.t.app.player.as_ref().unwrap());
    }
    let main = clips(after_a_crash(p.app(), "running", audio, true).session());
    let recovered = clips(after_a_crash(p.app(), "running", audio, false).session());
    let (latch, keys) = (p.latch.position.sample, p.f.r.keys.unwrap());
    let [ours, theirs] = [&recovered, &main].map(|clips| clips.iter().find(|c| c.0 != keys).expect("the audio is placed"));
    assert_eq!((ours.0, ours.1), (theirs.0, theirs.1), "where main places it");
    let end = ours.1 + ours.2 - latch;
    assert!(end <= audio && audio - end <= 1_024, "up to the last look, {audio}: {end}");
    assert!(ours.2 < theirs.2, "main went on to the end of the file");
    let notes = |clips: &[Clip]| clips.iter().flat_map(|c| c.3.iter().map(|n| (n.0, n.1))).collect::<Vec<_>>();
    assert_eq!(notes(&recovered), notes(&main).into_iter().filter(|n| n.1 < latch + midi).collect::<Vec<_>>());
    assert!(notes(&recovered).len() >= 4, "{:?}", notes(&recovered));
}

/// What is saved of how far the take has come never lies past a note the journal's file does not have: each
/// look that saves it hands the file every note played before it. The journal's own periodic flush is held.
#[test]
fn a_look_that_saves_how_far_the_take_has_come_hands_the_notes_before_it_to_the_file() {
    let mut f = Followed::new("followed-end-journal");
    f.devices.borrow_mut().master.push((88, MS, vec![CONTINUE]));
    f.until_clock(108);
    f.r.cmd("transport.record", json!({}));
    while f.r.t.app.midi_journal.as_ref().is_none_or(|journal| !journal.started()) {
        f.frame(1);
    }
    let before = f.devices.borrow().noted.len();
    assert_eq!(before, 0, "no note is played before the journal begins");
    while f.devices.borrow().clock < 196 {
        f.r.t.app.midi_journal.as_mut().unwrap().hold_periodic_flush_for_test();
        look(&mut f);
        let journal = std::fs::read_to_string(f.r.t.app.midi_journal.as_ref().unwrap().path()).unwrap();
        for (key, block) in &f.devices.borrow().noted {
            assert!(journal.contains(&format!("\"pitch\":{key}")), "key {key} of block {block} is in the file at block {}", f.r.block);
        }
    }
    assert_eq!(f.devices.borrow().noted.len(), NOTES.len(), "every note was played");
}

/// The master restarts and transit dies before the host has looked: nothing from after the restart is
/// placed. Control: main's recovery places the audio past it.
#[test]
fn a_crash_after_a_restart_the_host_had_not_seen_places_nothing_from_after_it() {
    let mut p = Pass::over(Followed::new("followed-end-died-restart"), &[(JUMP + 4, MS, &[START])], (4, 1));
    let (audio, midi) = look(&mut p.f);
    for _ in 0..120 {
        p.f.devices.borrow_mut().block(p.f.r.t.app.player.as_ref().unwrap());
    }
    let ended = p.app().admission.pass_reader.as_ref().unwrap().ended().expect("the restart ended it");
    let boundary = i64::try_from(ended.output_frame - p.latch.output_frame).unwrap();
    assert!(audio <= boundary && midi <= ended.sample - p.latch.position.sample, "seen at {audio}, ended at {boundary}");
    let (latch, keys) = (p.latch.position.sample, p.f.r.keys.unwrap());
    let ends = |clips: &[Clip]| clips.iter().find(|c| c.0 != keys).map(|c| c.1 + c.2 - latch).expect("the audio is placed");
    let main = clips(after_a_crash(p.app(), "restart", boundary + 5_000, true).session());
    assert!(ends(&main) > boundary, "main: {} past {boundary}", ends(&main));
    let recovered = clips(after_a_crash(p.app(), "restart", boundary + 5_000, false).session());
    assert_eq!(ends(&recovered), audio);
    let notes: Vec<u8> = recovered.iter().flat_map(|c| c.3.iter().map(|n| n.0)).collect();
    assert_eq!(notes, [FIRST_KEY, FIRST_KEY + 1, FIRST_KEY + 2], "those played before it");
}

/// One armed track's file goes missing under the recording: the other's take is on the timeline, and the
/// line does not say the take was kept.
#[test]
fn a_restart_with_a_track_that_gets_no_clip_does_not_say_the_take_is_kept() {
    let mut f = Followed::new("followed-end-one-of-two");
    let second = new_track(&mut f.r.t, "audio", "Second", Some("stereo"));
    f.r.cmd("mix.record_arm", json!({"tracks": [second.0], "value": true}));
    f.r.t.app.test_at_writer_join = Some(Box::new(move |app| {
        let take = app.checkpoints.last().unwrap().1.as_ref().unwrap().takes.iter().find(|t| t.track == second).unwrap().path.clone();
        std::fs::remove_file(take).unwrap();
    }));
    let mut p = Pass::over(f, &[(JUMP, MS, &[START])], BUSY);
    p.settle();
    let audio = p.f.r.take;
    let placed: Vec<TrackId> = clips(p.app().engine.session()).iter().map(|c| c.0).filter(|t| *t == audio || *t == second).collect();
    assert_eq!(placed, [audio]);
    let line = p.app().status.line().into_owned();
    assert!(line.starts_with("Recording stopped: the device you follow restarted. ") && !line.contains("The take is kept"), "{line}");
    assert!(p.app().status.until_used().is_some());
}

/// The input delivered a block of the take that is no audio, before the restart ended it: both are said, on the line and under the sign.
#[test]
fn a_restart_after_the_input_failed_for_a_block_says_both() {
    let mut f = Followed::new("followed-end-loss");
    f.devices.borrow_mut().master.extend([(88, MS, vec![CONTINUE]), (JUMP, MS, vec![START])]);
    f.until_clock(108);
    f.r.cmd("transport.record", json!({}));
    f.until_clock(130);
    f.devices.borrow_mut().invalid = true;
    f.until_clock(JUMP + 20);
    let said = f.r.t.app.status.until_used().expect("the restart is said").to_string();
    assert!(said.starts_with(RESTARTED) && said.contains("512 invalid input samples (not a number or infinite) recorded as silence"), "{said}");
    assert!(f.r.t.app.status.line().contains(&said), "{}", f.r.t.app.status.line());
}

/// The master starts again in the very block the recording latched in: what was captured from the press up
/// to the latch is the take, and nothing after it; with only MIDI armed and no key played, there is no
/// take, and none is said to be kept.
#[test]
fn a_restart_at_the_latch_keeps_only_what_came_before_it() {
    for audio in [true, false] {
        let mut f = Followed::new("followed-end-at-the-latch");
        f.devices.borrow_mut().master.extend([(88, MS, vec![CONTINUE]), (112, MS, vec![START])]);
        let take = f.r.take;
        f.r.cmd("mix.record_arm", json!({"tracks": [take.0], "value": audio}));
        f.until_clock(108);
        for _ in 0..18 {
            f.frame(1);
        }
        f.r.cmd("transport.record", json!({}));
        for _ in 0..40 {
            f.devices.borrow_mut().block(f.r.t.app.player.as_ref().unwrap());
        }
        let latch = f.r.t.app.pass_latch().expect("latched");
        let end = f.r.t.app.admission.pass_reader.as_ref().unwrap().ended().expect("ended");
        assert_eq!(end.output_frame, latch.output_frame, "in one block");
        f.frame(1);
        f.frame(1);
        let placed = clips(f.r.t.app.engine.session());
        let line = f.r.t.app.status.line().into_owned();
        if audio {
            assert_eq!(placed.iter().map(|c| (c.0, c.1 + c.2)).collect::<Vec<_>>(), [(take, latch.position.sample)], "up to the latch");
            assert_eq!(line, RESTARTED);
        } else {
            assert_eq!(placed, Vec::new());
            assert_eq!(line, "Recording stopped: the device you follow restarted. Nothing was recorded.");
        }
    }
}

/// A master that starts again up to a second after its stop restarted; one that starts later had stopped, and
/// that, and no more, is said. The host's clock stands, but for the step between the two.
#[test]
fn a_start_more_than_a_second_after_the_stop_is_not_said_to_be_a_restart() {
    for (later, said) in [(1_000, (RESTARTED, Some(RESTARTED))), (1_001, (STOPPED, None))] {
        let mut p = Pass::over(Followed::new("followed-end-later"), &[(JUMP, MS, &[STOP]), (JUMP + 60, MS, &[START])], (1, 0));
        let stopped = p.app().host_now;
        p.app().test_host_now = Some(stopped);
        p.f.until_clock(JUMP + 20);
        assert!(p.app().take_plan.is_none(), "stopped");
        p.app().test_host_now = Some(stopped + std::time::Duration::from_millis(later));
        p.f.until_clock(JUMP + 80);
        assert!(p.app().is_playing(), "the master plays on");
        let status = &p.app().status;
        assert_eq!((status.line().as_ref(), status.until_used()), said, "{later} ms later");
    }
}
