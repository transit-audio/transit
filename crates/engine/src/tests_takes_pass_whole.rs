//! A pass is placed whole or refused whole (ADR 0039 amendment, A.4 and B.5) on its audio side
//! too: an audio take that cannot be placed, because its track was deleted or because the
//! playlist it must copy cannot be copied (a frozen track with material under the take), refuses
//! the whole pass, with or without MIDI, live and at crash recovery, as a refused MIDI placement
//! does; an audio clip that does not land after earlier audio was committed rolls the whole pass
//! back. Nothing opens a device.

use super::*;

/// Why a pass is kept but not placed when an audio track it recorded on is gone.
const AUDIO_GONE: &str = "an audio track it was recorded on was deleted";

/// Why a pass is kept but not placed when the frozen track A's playlist cannot be copied.
const A_FROZEN: &str = "the playlist of A could not be copied (Track is frozen; unfreeze to edit)";

/// ... and the reason A's own take file is listed with.
const A_COPY: &str = "playlist could not be copied: Track is frozen; unfreeze to edit";

/// What a refused pass leaves (A.4): every track of `before` as it was, every take file of
/// `files` as it was (`bytes`), the files and the journal listed as `listed` (path, reason) in that
/// order, and one "Record" step on top of `history` whose undo gives back the session before it.
fn kept_whole(e: &mut Engine, before: &transit_model::Session, history: &[String], files: &[(&Path, Vec<u8>)], listed: &[(&Path, &str)]) {
    for t in &before.tracks {
        assert_eq!(e.session().track(t.id), Some(t), "track {} untouched", t.name);
    }
    for (path, bytes) in files {
        assert_eq!(read(path), *bytes, "the take file {} is kept as it was", path.display());
    }
    let shown: Vec<String> = e.session().unplaced_takes.iter().map(ToString::to_string).collect();
    let expected: Vec<String> = listed.iter().map(|(p, why)| format!("{} ({why})", p.display())).collect();
    assert_eq!(shown, expected);
    let mut steps = history.to_vec();
    steps.push("Record".into());
    assert_eq!(e.undo_history(), steps, "one step on top of the history it found");
    assert!(e.undo());
    assert_eq!(e.session().tracks, before.tracks, "undo gives back the session before the pass");
    assert_eq!(e.session().sources.len(), before.sources.len());
}

/// The take file and its bytes.
fn kept(file: &(TrackId, PathBuf)) -> (&Path, Vec<u8>) {
    (file.1.as_path(), read(&file.1))
}

/// Case (a): a pass of two audio tracks, one deleted before the pass is placed (deletion is not
/// refused while recording), with and without MIDI on a third track: nothing of the pass is
/// placed, the remaining track's take is not placed alone, the MIDI is refused, every take file and
/// the journal are kept and listed, and the pass is one "Record" step.
#[test]
fn an_audio_take_whose_track_was_deleted_refuses_the_whole_pass() {
    let dir = transit_test_support::TestDir::new("pass-whole-deleted");
    for (n, midi) in [(1, false), (2, true)] {
        let mut e = Engine::default();
        let (a, b, m) = (track(&mut e, "A", "audio"), track(&mut e, "B", "audio"), track(&mut e, "M", "midi"));
        let (fa, fb) = (take(&dir, a, n, L), take(&dir, b, n, L));
        e.execute("track.delete", &json!({"tracks": [b.0]})).unwrap();
        let (before, history) = (e.session().clone(), e.undo_history());
        let files = [kept(&fa), kept(&fb)];
        let journal = dir.join(format!("Audio Files/Song_{n}.midijournal"));
        let p = Recording { midi_journal: midi.then(|| journal.clone()), ..plan(0, None, L) };
        let events = notes(m, &[0], 1_000);
        let pass = midi.then(|| MidiPass { shifts: Default::default(), plan: &p, events: &events, stop: L, wrap: None, held: &[] });
        let placed = place_pass(&mut e, &p, vec![fa.clone(), fb.clone()], true, pass);
        assert_eq!(placed.refused.as_deref(), Some(AUDIO_GONE), "MIDI {midi}: the whole pass is refused");
        let refused = if midi { MidiOutcome::Refused } else { MidiOutcome::Empty };
        assert_eq!((placed.audio.len(), placed.midi), (0, refused), "MIDI {midi}");
        assert_eq!(e.session().track(a).unwrap().clips().len(), 0, "MIDI {midi}: A's take is not placed alone");
        let mut listed = vec![(fa.1.as_path(), AUDIO_GONE), (fb.1.as_path(), "track was deleted")];
        if midi {
            listed.push((journal.as_path(), AUDIO_GONE));
        }
        kept_whole(&mut e, &before, &history, &files, &listed);
    }
}

/// A frozen audio track A holding a clip of `[0, L)` (its playlist cannot be copied).
fn frozen_audio(e: &mut Engine, a: TrackId) {
    stack(e, a, &[None], false);
    let frozen = transit_model::Frozen { source: transit_model::SourceId(999), start: 0, length: 10, hash: 0, revision: 0, latency: 0 };
    e.session_mut().track_mut(a).unwrap().freeze = Some(frozen);
}

/// Case (b): a pass whose audio take on a frozen track lies over a clip there (the playlist must be
/// copied to keep the clip as the previous take, and a frozen track's cannot be), with another
/// audio track, with and without MIDI: refused whole before anything is committed, with the reason;
/// A's take file is listed with its own reason, as before.
#[test]
fn an_audio_playlist_that_cannot_be_copied_refuses_the_whole_pass() {
    let dir = transit_test_support::TestDir::new("pass-whole-frozen");
    for (n, midi) in [(1, false), (2, true)] {
        let mut e = Engine::default();
        let (a, b, m) = (track(&mut e, "A", "audio"), track(&mut e, "B", "audio"), track(&mut e, "M", "midi"));
        frozen_audio(&mut e, a);
        let (before, history) = (e.session().clone(), e.undo_history());
        let (fa, fb) = (take(&dir, a, n, L), take(&dir, b, n, L));
        let files = [kept(&fa), kept(&fb)];
        let journal = dir.join(format!("Audio Files/Song_{n}.midijournal"));
        let p = Recording { midi_journal: midi.then(|| journal.clone()), ..plan(0, None, L) };
        let events = notes(m, &[0], 1_000);
        let pass = midi.then(|| MidiPass { shifts: Default::default(), plan: &p, events: &events, stop: L, wrap: None, held: &[] });
        let placed = place_pass(&mut e, &p, vec![fa.clone(), fb.clone()], true, pass);
        assert_eq!(placed.refused.as_deref(), Some(A_FROZEN), "MIDI {midi}: the whole pass is refused");
        let refused = if midi { MidiOutcome::Refused } else { MidiOutcome::Empty };
        assert_eq!((placed.audio.len(), placed.midi), (0, refused), "MIDI {midi}");
        let mut listed = vec![(fa.1.as_path(), A_COPY), (fb.1.as_path(), A_FROZEN)];
        if midi {
            listed.push((journal.as_path(), A_FROZEN));
        }
        kept_whole(&mut e, &before, &history, &files, &listed);
    }
}

/// Crash recovery: the autosave of a pass whose audio track was deleted before the crash is
/// refused whole, with the reason: its MIDI is not placed alone, its take file and its journal are
/// kept and listed, and the journal stays on disk.
#[test]
fn recovery_of_a_pass_whose_audio_track_is_gone_refuses_the_whole_pass() {
    let mut e = Engine::default();
    let (a, m) = (track(&mut e, "A", "audio"), track(&mut e, "M", "midi"));
    let mut s = e.session().clone();
    s.tracks.retain(|t| t.id != a);
    let root = transit_test_support::TestDir::new("pass-whole-recovery");
    let left = crashed_pass(&root, &s, a, m);
    let mut r = Engine::default();
    let rec = crate::autosave::recover(&mut r, &left).unwrap();
    assert_eq!(rec.refused.as_deref(), Some(AUDIO_GONE), "{rec:?}");
    let midi = rec.midi.unwrap();
    assert_eq!((midi.clips.len(), midi.refused.as_deref()), (0, Some(AUDIO_GONE)), "the MIDI is not placed alone");
    assert!(r.session().track(m).unwrap().playlists.iter().all(|p| p.clips.is_empty()), "no MIDI clip on M");
    let journal = left.midi_journal.clone().unwrap();
    let shown: Vec<String> = r.session().unplaced_takes.iter().map(ToString::to_string).collect();
    assert!(shown.iter().any(|u| u.contains("A_01.wav") && u.contains("track was deleted")), "{shown:?}");
    assert!(shown.iter().any(|u| *u == format!("{} ({AUDIO_GONE})", journal.display())), "{shown:?}");
    assert!(journal.is_file() && left.dir.exists(), "the journal and the leftover are kept");
}

/// A.4: an audio clip that does not land on the playlist it was placed on (a damaged track B whose
/// active playlist names no playlist) after an earlier audio take of the pass was committed (A's,
/// over a stack, so its playlist was copied and its takes numbered) is never taken for placed by
/// its allocated id: the whole pass, A's committed take and the MIDI included, is rolled back and
/// refused, every take file and the journal kept and listed, the take numbering as it was.
#[test]
fn an_audio_clip_that_does_not_land_rolls_the_whole_pass_back() {
    let dir = transit_test_support::TestDir::new("pass-whole-audio-lost");
    let mut e = Engine::default();
    let (a, b, m) = (track(&mut e, "A", "audio"), track(&mut e, "B", "audio"), track(&mut e, "M", "midi"));
    stack(&mut e, a, &[None, None], false);
    e.session_mut().track_mut(b).unwrap().active_playlist = 9;
    let (before, history) = (e.session().clone(), e.undo_history());
    let (numbered, clips) = (numbers(&e, a), e.session().all_clips().count());
    let (fa, fb) = (take(&dir, a, 1, L), take(&dir, b, 1, L));
    let files = [kept(&fa), kept(&fb)];
    let journal = dir.join("Audio Files/Song_1.midijournal");
    let p = Recording { midi_journal: Some(journal.clone()), ..plan(0, None, L) };
    let events = notes(m, &[0], 1_000);
    let mark = e.message_pushes();
    let placed = place_pass(
        &mut e,
        &p,
        vec![fa.clone(), fb.clone()],
        true,
        Some(MidiPass { shifts: Default::default(), plan: &p, events: &events, stop: L, wrap: None, held: &[] }),
    );
    let why = "the audio clip could not be placed on B";
    assert_eq!(placed.refused.as_deref(), Some(why), "the whole pass is refused");
    assert_eq!((placed.audio.len(), &placed.midi), (0, &MidiOutcome::Refused), "no audio and no MIDI placed");
    assert!(
        e.messages_since(mark).iter().any(|x| *x == format!("Recording kept but not placed: {why}.")),
        "the refusal is reported: {:?}",
        e.messages_since(mark)
    );
    assert_eq!(e.session().all_clips().count(), clips, "no clip of the pass anywhere");
    assert_eq!(numbers(&e, a), numbered, "A's take numbering as it was");
    assert!(e.session().track(m).unwrap().playlists.iter().all(|p| p.clips.is_empty()), "no MIDI clip on M");
    let listed = [(fa.1.as_path(), why), (fb.1.as_path(), why), (journal.as_path(), why)];
    kept_whole(&mut e, &before, &history, &files, &listed);
}
