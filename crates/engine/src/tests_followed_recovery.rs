//! A recording over a followed clock, interrupted (#940): its files may run on past the place the
//! master took the playback away at. Recovery places it only by the end its plan carries.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::io::{FollowedPass, PLACED_AS_FAR_AS_SEEN, Reached, Take};
use crate::midi_journal::{Header, Latch, Record, Writer};
use crate::midi_take::Msg;
use crate::take_placement::{LeadPiece, Shifts};
use serde_json::json;
use transit_model::{ClipContent, TrackId};
use transit_time::Samples;

/// Where the recording latched.
const AT: Samples = 96_000;

/// A session with two armed audio tracks and a MIDI track; every take file holds 90,000 frames from the
/// latch on, and the journal a note at 10,000 and one at 55,000, each 2,000 long.
struct Scene {
    _dir: transit_test_support::TestDir,
    root: PathBuf,
    e: Engine,
    audio: [TrackId; 2],
    keys: TrackId,
    takes: [PathBuf; 2],
    journal: PathBuf,
}

fn wav(frames: usize) -> Vec<u8> {
    let data: Vec<u8> = (0..frames).flat_map(|i| (i as f32 / 131_072.0).to_le_bytes()).collect();
    [transit_audio_io::wav_float_header(1, 48_000, frames as u64).unwrap(), data].concat()
}

fn scene(tag: &str) -> Scene {
    let dir = transit_test_support::TestDir::new(&format!("followed-recovery-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let mut track = |args| TrackId(e.execute("track.new", &args).unwrap()["tracks"][0].as_u64().unwrap());
    let audio = [track(json!({"name": "Vox", "format": "mono"})), track(json!({"name": "Bass", "format": "mono"}))];
    let keys = track(json!({"kind": "midi", "name": "Keys"}));
    let folder = root.join(sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&folder).unwrap();
    let takes = [folder.join("Vox_01.wav"), folder.join("Bass_01.wav")];
    takes.iter().for_each(|t| std::fs::write(t, wav(90_000)).unwrap());
    let journal = folder.join("Song_1.midijournal");
    let record =
        |frame, msg| Record { frame, track: keys, channel: 0, approximate: false, msg, lead: 0, tempo_shift: 0, unmapped: false, press: false };
    let note = |at, pitch| [record(at, Msg::NoteOn { pitch, velocity: 90 }), record(at + 2_000, Msg::NoteOff { pitch, velocity: 0 })];
    let latch = Latch { output_frame: 0, position: AT, device_rate: 48_000, session_rate: 48_000 };
    let mut w = Writer::new(journal.clone());
    w.append(&Header::new(latch, &plan_at(), None, vec![keys]), &[note(10_000, 60), note(55_000, 64)].concat(), 4).unwrap();
    w.flush().unwrap();
    drop(w);
    Scene { _dir: dir, root, e, audio, keys, takes, journal }
}

fn ended(midi: Samples) -> FollowedPass {
    FollowedPass { midi_end: Some(midi), ..FollowedPass::default() }
}

fn plan_at() -> Recording {
    Recording { rate: 48_000, count_in: Some(0), ..Recording::new(AT) }
}

impl Scene {
    /// The plan of the followed pass with what it recorded: audio, MIDI, or both.
    fn plan(&self, audio: bool, midi: bool) -> Recording {
        Recording {
            takes: if audio { self.audio.iter().zip(&self.takes).map(|(t, p)| Take::new(*t, p.clone(), 1)).collect() } else { Vec::new() },
            midi_journal: midi.then(|| self.journal.clone()),
            pass_id: Some(transit_model::PassId::from_bits(7)),
            followed: Some(FollowedPass::default()),
            ..plan_at()
        }
    }

    /// The crash: the plan as the autosave wrote it, and what the next launch recovers.
    fn recovered(&self, plan: Recording) -> (Engine, Recovery) {
        self.recovered_after(plan, &[], b"")
    }

    /// The same with how far the host saved the pass had come, and `torn` at the end of those lines.
    fn recovered_after(&self, plan: Recording, reached: &[Reached], torn: &[u8]) -> (Engine, Recovery) {
        let w = Autosaver::new(self.root.clone());
        w.write(self.e.session_arc(), None, Some(plan));
        w.flush().unwrap();
        reached.iter().for_each(|r| w.reached(*r));
        drop(w);
        let lines = leftovers(&self.root)[0].dir.join(crate::io::REACHED);
        assert_eq!(lines.is_file(), !reached.is_empty());
        if !torn.is_empty() {
            std::fs::OpenOptions::new().append(true).open(lines).unwrap().write_all(torn).unwrap();
        }
        let mut e = Engine::default();
        let recovery = recover(&mut e, &leftovers(&self.root)[0]).unwrap();
        (e, recovery)
    }
}

/// Each audio clip as (its track, start, length, offset into its file) and each note as (key, start), in
/// session samples.
type Placed = (Vec<(TrackId, Samples, Samples, Samples)>, Vec<(u8, Samples)>);

fn placed(e: &Engine) -> Placed {
    let (s, mut out) = (e.session(), Placed::default());
    for t in &s.tracks {
        for c in t.clips() {
            match &c.content {
                ClipContent::Audio { offset, .. } => out.0.push((t.id, c.start, c.length, *offset)),
                ClipContent::Midi { sequence } => {
                    let from = s.tempo.samples_to_ticks(c.start, s.sample_rate);
                    out.1.extend(sequence.notes.iter().map(|n| (n.pitch, s.tempo.tick_to_samples(from + n.start, s.sample_rate))));
                }
            }
        }
    }
    out
}

/// Without a written end nothing is placed: the files and the journal are kept as they are, listed,
/// and the reason is said. Control: the same plan of a pass that followed nothing is placed whole.
#[test]
fn a_followed_recording_interrupted_before_its_end_was_saved_is_kept_and_not_placed() {
    for (audio, midi) in [(true, true), (true, false), (false, true)] {
        let s = scene(&format!("no-end-{audio}-{midi}"));
        let bytes = |p: &PathBuf| std::fs::read(p).unwrap();
        let before: Vec<_> = s.takes.iter().chain([&s.journal]).map(bytes).collect();
        let (e, recovery) = s.recovered(s.plan(audio, midi));
        assert_eq!(placed(&e), Placed::default(), "audio {audio}, MIDI {midi}");
        assert_eq!(recovery.refused.as_deref(), Some(crate::io::END_NOT_WRITTEN));
        let listed: Vec<String> = e.session().unplaced_takes.iter().map(|u| format!("{u:?}")).collect();
        let named = |p: &PathBuf| listed.iter().any(|l| l.contains(p.file_name().unwrap().to_str().unwrap()));
        assert!((!audio || s.takes.iter().all(named)) && (!midi || named(&s.journal)), "{listed:?}");
        assert_eq!(s.takes.iter().chain([&s.journal]).map(bytes).collect::<Vec<_>>(), before, "every file as it was");
        assert!(e.messages.iter().any(|m| m.contains(crate::io::END_NOT_WRITTEN)), "{:?}", e.messages);

        let s = scene(&format!("not-followed-{audio}-{midi}"));
        let (e, recovery) = s.recovered(Recording { followed: None, ..s.plan(audio, midi) });
        let (clips, notes) = placed(&e);
        assert_eq!((clips.len(), notes.len(), recovery.refused), (if audio { 2 } else { 0 }, if midi { 2 } else { 0 }, None));
    }
}

/// With its end written the pass is placed as Stop places it: the audio up to its own end, every note
/// up to the MIDI's, which lies further on the timeline when the master was faster than the session.
#[test]
fn a_followed_recording_whose_end_was_saved_is_placed_up_to_it() {
    let s = scene("ends");
    let plan = s.plan(true, true);
    let faster = Recording { end: Some(48_000), followed: Some(ended(60_000)), ..plan.clone() };
    let (e, recovery) = s.recovered(faster);
    assert_eq!(recovery.refused, None);
    let whole = |len| s.audio.map(|t| (t, AT, len, 0)).to_vec();
    assert_eq!(placed(&e), (whole(48_000), vec![(60, AT + 10_000), (64, AT + 55_000)]));

    // A slower master: a key struck with the restart is held at the MIDI's last sample.
    let slower = Recording { end: Some(66_000), followed: Some(ended(55_000)), ..plan.clone() };
    let (e, _) = s.recovered(slower);
    let (clips, notes) = placed(&e);
    assert_eq!((clips, notes[0]), (whole(66_000), (60, AT + 10_000)));
    assert!((notes[1].1 - (AT + 54_999)).abs() <= 25, "at the take's last tick: {notes:?}");

    // Stop worked the end out itself: one end for both.
    let (e, _) = s.recovered(Recording { end: Some(70_000), ..plan });
    assert_eq!(placed(&e), (whole(70_000), vec![(60, AT + 10_000), (64, AT + 55_000)]));
}

fn reached(audio: Samples, midi: Samples) -> Reached {
    Reached { pass: transit_model::PassId::from_bits(7), audio, midi }
}

/// Interrupted before its end was saved, a pass is placed up to where it was last seen to go on, at the
/// place and with the notes it has when nothing was followed (the control, what every recovery did
/// before), and it is said. A line the crash cut off, or another pass's, does not count.
#[test]
fn an_interrupted_followed_recording_is_placed_as_far_as_it_was_seen_to_go_on() {
    for (audio, midi) in [(true, true), (true, false), (false, true)] {
        let s = scene(&format!("seen-{audio}-{midi}"));
        let (e, _) = s.recovered(Recording { followed: None, ..s.plan(audio, midi) });
        let control = placed(&e);

        let s = scene(&format!("seen-{audio}-{midi}"));
        let other = Reached { pass: transit_model::PassId::from_bits(8), ..reached(80_000, 80_000) };
        let (e, recovery) = s.recovered_after(s.plan(audio, midi), &[reached(20_000, 25_000), reached(48_000, 60_000), other], b"{\"pass\":\"0000");
        assert_eq!(recovery.refused, None);
        let up_to: Vec<_> = control.0.iter().map(|&(t, start, _, offset)| (t, start, 48_000, offset)).collect();
        assert_eq!(placed(&e), (up_to, control.1), "audio {audio}, MIDI {midi}");
        assert_eq!(e.messages.iter().filter(|m| *m == PLACED_AS_FAR_AS_SEEN).count(), 1, "{:?}", e.messages);
        assert!(reported_at_recovery(PLACED_AS_FAR_AS_SEEN), "on the status line too");
        assert!(s.takes.iter().all(|t| std::fs::read(t).unwrap() == wav(90_000)), "the files hold all they held");
    }
}

/// A note past the point the pass is placed up to is not moved to it: it is left out, and its journal
/// outlives the recovery, which deletes the one it placed, as a copy listed with the session.
#[test]
fn a_note_past_the_point_a_recording_is_placed_up_to_stays_in_a_kept_journal() {
    let s = scene("rest");
    let bytes = std::fs::read(&s.journal).unwrap();
    let (e, _) = s.recovered_after(s.plan(true, true), &[reached(40_000, 50_000)], b"");
    let at = |t| (t, AT, 40_000, 0);
    assert_eq!(placed(&e), (s.audio.map(at).to_vec(), vec![(60, AT + 10_000)]));
    discard(&leftovers(&s.root)[0]);
    assert!(!s.journal.exists());
    let rest = s.journal.with_file_name("Song_1_not-placed.midijournal");
    assert_eq!(std::fs::read(&rest).unwrap(), bytes);
    let listed: Vec<String> = e.session().unplaced_takes.iter().map(|u| format!("{u:?}")).collect();
    assert!(listed.len() == 1 && listed[0].contains("Song_1_not-placed"), "{listed:?}");
}

/// What was seen lies past what reached the disk: each take is placed with the audio its file has.
#[test]
fn a_recording_seen_to_go_on_past_its_files_is_placed_with_what_they_hold() {
    let s = scene("short");
    std::fs::write(&s.takes[1], wav(30_000)).unwrap();
    let (e, recovery) = s.recovered_after(s.plan(true, true), &[reached(200_000, 250_000)], b"");
    let expected = vec![(s.audio[0], AT, 90_000, 0), (s.audio[1], AT, 30_000, 0)];
    assert_eq!((placed(&e).0, recovery.refused), (expected, None));
}

/// An end that was written is the end, whatever was saved before it. The plan on the disk of a pass
/// without one stays marked as not to be placed, which is all an older build goes by; and with the plan
/// goes what was saved for it.
#[test]
fn a_written_end_stands_and_an_older_build_places_nothing() {
    let s = scene("written");
    let plan = s.plan(true, false);
    let (e, _) = s.recovered_after(Recording { end: Some(30_000), followed: Some(ended(30_000)), ..plan.clone() }, &[reached(48_000, 48_000)], b"");
    assert_eq!(placed(&e).0, s.audio.map(|t| (t, AT, 30_000, 0)).to_vec());
    assert!(!e.messages.iter().any(|m| m == PLACED_AS_FAR_AS_SEEN));

    let s = scene("older");
    let w = Autosaver::new(s.root.clone());
    w.write(s.e.session_arc(), None, Some(plan));
    w.flush().unwrap();
    w.reached(reached(48_000, 48_000));
    w.flush().unwrap();
    let dir = std::fs::read_dir(&s.root).unwrap().map(|d| d.unwrap().path()).find(|d| d.join(RECORDING).is_file()).unwrap();
    let written: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join(RECORDING)).unwrap()).unwrap();
    assert_eq!((written["unplaced"].as_str(), written.get("end")), (Some(crate::io::END_NOT_WRITTEN), None));
    assert_eq!(written["followed"], json!({}));
    assert!(dir.join(crate::io::REACHED).is_file());
    w.write(s.e.session_arc(), None, None);
    w.flush().unwrap();
    assert!(!dir.join(crate::io::REACHED).exists());
}

/// Record waited for the master's Start and nothing was captured: there is nothing to keep and nothing
/// is said.
#[test]
fn a_followed_recording_that_had_not_begun_says_nothing() {
    let s = scene("nothing");
    s.takes.iter().for_each(|t| std::fs::write(t, wav(0)).unwrap());
    let plan = Recording { midi_expected: false, ..s.plan(true, false) };
    let (e, recovery) = s.recovered(plan);
    assert_eq!((placed(&e), recovery.refused), (Placed::default(), None));
    assert!(e.session().unplaced_takes.iter().all(|u| !format!("{u:?}").contains("_01.wav")), "{:?}", e.session().unplaced_takes);
}

/// A pass that ended at its very start, as Stop places it: a take with nothing before the end makes no
/// clip, one with a press lead keeps the lead, and what was played is kept, each on its own.
#[test]
fn a_recording_that_ended_at_its_start_keeps_only_what_came_before_and_what_was_played() {
    let s = scene("zero");
    let lead = 4_800;
    for (audio, led, played) in
        [(true, [false, false], false), (true, [true, true], false), (false, [false, false], true), (true, [false, true], true)]
    {
        let mut plan = Recording { end: Some(0), followed: Some(ended(1)), ..s.plan(audio, played) };
        for (take, led) in plan.takes.iter_mut().zip(led) {
            take.press_lead = if led { vec![LeadPiece { at: AT - lead, len: lead }] } else { Vec::new() };
        }
        let key = crate::midi_take::RecEvent { track: s.keys, channel: 0, offset: 0, tempo_shift: 0, msg: Msg::NoteOn { pitch: 72, velocity: 90 } };
        let events = if played { vec![key] } else { Vec::new() };
        let midi_plan = Recording { end: Some(1), ..plan.clone() };
        let midi = crate::io::MidiPass { shifts: Shifts(&[]), plan: &midi_plan, events: &events, stop: 1, wrap: None, held: &[] };
        let mut e = Engine::default();
        *e.session_mut() = s.e.session().clone();
        let takes = plan.takes.iter().map(|t| (t.track, t.path.clone())).collect();
        let done = crate::io::place_pass(&mut e, &plan, takes, true, played.then_some(midi));
        assert_eq!(done.refused, None);
        let clips: Vec<_> = s.audio.iter().zip(led).filter(|(_, led)| *led).map(|(t, _)| (*t, AT - lead, lead, 0)).collect();
        assert_eq!(placed(&e), (clips, if played { vec![(72, AT)] } else { vec![] }), "audio {audio}, lead {led:?}, played {played}");
    }
}
