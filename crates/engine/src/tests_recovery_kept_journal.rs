//! Crash recovery of a pass with audio and MIDI over existing material (#25), where whether its
//! MIDI journal can be read decides everything: an unavailable journal keeps the whole pass
//! unplaced (nothing placed, nothing of a placement said or counted, the pass offered again), even
//! when a destination is frozen; a readable one places the pass as Stop does, keeping what it
//! recorded over. Take files and journals are written to temporary folders; nothing opens a device.

use super::*;
use crate::take_laps::SHORT_LAP_NOTE;

/// A pass recorded in two laps (the last one shorter than an eighth of the loop) over A's clip,
/// with a note in each lap on M; its journal removed unless `readable`. The leftover as listed after
/// that, the take file and the journal path.
fn crashed_over(root: &Path, s: &transit_model::Session, a: TrackId, m: TrackId, readable: bool) -> (crate::autosave::Leftover, PathBuf, PathBuf) {
    let first = crashed(root, s, a, Some(m), Some(L), L + L / 16);
    let journal = first.midi_journal.clone().unwrap();
    let audio = root.join(crate::io::sanitize_name(&s.name)).join("Audio Files").join("A_01.wav");
    assert!(journal.is_file() && audio.is_file());
    if !readable {
        std::fs::remove_file(&journal).unwrap();
    }
    let mut left = crate::autosave::leftovers(root);
    assert_eq!(left.len(), 1);
    (left.remove(0), audio, journal)
}

/// A freeze on `t` (what it renders is not read here).
fn freeze(e: &mut Engine, t: TrackId) {
    let frozen = transit_model::Frozen { source: transit_model::SourceId(999), start: 0, length: 10, hash: 0, revision: 0, latency: 0 };
    e.session_mut().track_mut(t).unwrap().freeze = Some(frozen);
}

/// Nothing of a placement said (a short last lap, audio before bar 1) or counted since `mark`.
fn no_lap_outcome(e: &Engine, mark: u64, context: &str) {
    let said = e.messages_since(mark);
    assert!(!said.iter().any(|m| m.starts_with(SHORT_LAP_NOTE)), "{context}: no short lap said: {said:?}");
    assert!(!said.iter().any(|m| m.starts_with(crate::io::BEFORE_BAR_ONE_NOTE)), "{context}: no audio before bar 1 said: {said:?}");
    assert_eq!(e.short_laps(), 0, "{context}: no short lap counted");
}

/// The journal's reason in the status form of a pass kept for its journal (the take files' reason
/// carries it too, with the guidance).
fn journal_why(status: &str) -> &str {
    status.strip_suffix(". Its take files remain in Audio Files").unwrap_or_else(|| panic!("the status form: {status}"))
}

/// The pass kept whole: every track of `s` as it was, the take file listed with `reason` and kept
/// as it was, the leftover still offering the pass by its journal with its plan.
fn kept_whole(r: &Engine, s: &transit_model::Session, root: &Path, audio: &Path, bytes: &[u8], journal: &Path, reason: &str, context: &str) {
    for t in &s.tracks {
        assert_eq!(r.session().track(t.id), Some(t), "{context}: track {} untouched", t.name);
    }
    let listed: Vec<String> = r.session().unplaced_takes.iter().map(ToString::to_string).collect();
    assert!(
        listed.iter().any(|u| u.starts_with(&audio.display().to_string()) && u.contains(reason)),
        "{context}: take listed with the reason: {listed:?}"
    );
    assert_eq!(read(audio), bytes, "{context}: the take file is kept as it was");
    let offered = crate::autosave::leftovers(root);
    assert_eq!(offered.len(), 1, "{context}: the pass is offered again");
    assert_eq!((offered[0].recording, offered[0].midi_journal.as_deref()), (true, Some(journal)), "{context}");
    assert!(offered[0].dir.join("recording.json").is_file(), "{context}: the pass's plan is kept");
}

/// A pass over A's clip whose journal is missing: no clip placed or overdubbed (A's clip on its one
/// playlist as it was, M empty), no short lap said or counted although its last lap is short, the
/// refusal said, and the pass offered again.
#[test]
fn recovery_with_an_unavailable_journal_over_existing_clips_places_nothing_and_says_no_lap_note() {
    let mut e = Engine::default();
    let (a, m) = (track(&mut e, "A", "audio"), track(&mut e, "M", "midi"));
    let old = stack(&mut e, a, &[None], false)[0];
    let s = e.session().clone();
    let root = transit_test_support::TestDir::new("recovery-kept-journal-over");
    let _ = std::fs::remove_dir_all(&root);
    let (left, audio, journal) = crashed_over(&root, &s, a, m, false);
    let bytes = read(&audio);
    let mut r = Engine::default();
    let rec = crate::autosave::recover(&mut r, &left).unwrap();
    let reason = rec.refused.clone().unwrap_or_else(|| panic!("the pass was placed: {rec:?}"));
    assert!(reason.contains("its MIDI journal is missing"), "{reason}");
    let tr = r.session().track(a).unwrap();
    assert_eq!((tr.playlists.len(), tr.playlists[0].clips.iter().map(|c| c.id).collect::<Vec<_>>()), (1, vec![old]), "no playlist copy, no overdub");
    assert!(r.session().track(m).unwrap().clips().is_empty());
    kept_whole(&r, &s, &root, &audio, &bytes, &journal, journal_why(&reason), "unavailable");
    no_lap_outcome(&r, 0, "unavailable");
    let refusals = r.messages_since(0).iter().filter(|m| m.starts_with("Recording kept but not placed: ")).count();
    assert_eq!(refusals, 1, "the refusal is said once: {:?}", r.messages_since(0));
    assert!(!journal.exists(), "nothing writes a journal in place of the missing one");
}

/// The same pass with its journal readable: placed as Stop places it (A's clip stays as the previous
/// take on a playlist copy, the same playlists and numbers), its MIDI placed, and its short last lap
/// said and counted once the pass is placed.
#[test]
fn recovery_with_a_readable_journal_over_existing_clips_places_as_stop_does_with_its_midi() {
    let mut e = Engine::default();
    let (a, m) = (track(&mut e, "A", "audio"), track(&mut e, "M", "midi"));
    let old = stack(&mut e, a, &[None], false)[0];
    let s = e.session().clone();
    let root = transit_test_support::TestDir::new("recovery-readable-journal-over");
    let _ = std::fs::remove_dir_all(&root);
    let (left, audio, journal) = crashed_over(&root, &s, a, m, true);
    let (mut loaded, missing) = crate::autosave::open_left(&left.dir, left.origin.as_deref(), true).unwrap();
    assert!(missing.is_empty());
    crate::autosave::home_relative(&mut loaded, left.origin.as_deref());
    let mut r = Engine::default();
    let rec = crate::autosave::recover(&mut r, &left).unwrap();
    assert_eq!(rec.refused, None, "{rec:?}");
    let recovered = rec.midi.unwrap().clips;
    assert!(!recovered.is_empty(), "the MIDI is placed");
    assert!(r.session().track(a).unwrap().playlists.iter().flat_map(|p| p.clips.iter()).any(|c| c.id == old), "the clip recorded over stays");
    // Stop of the same pass, from the same document.
    let mut live = Engine::default();
    *live.session_mut() = loaded;
    let frames = L + L / 16;
    let p = plan(0, Some(L), frames);
    let events = notes(m, &[0, 1], 1_000);
    let placed = place_pass(
        &mut live,
        &p,
        vec![(a, audio.clone())],
        true,
        Some(MidiPass { shifts: Default::default(), plan: &p, events: &events, stop: frames, wrap: None, held: &[] }),
    );
    assert_eq!(placed.refused, None);
    let MidiOutcome::Placed(stopped) = placed.midi else { panic!("Stop placed no MIDI: {:?}", placed.midi) };
    assert_eq!(recovered.len(), stopped.len(), "as many MIDI clips as Stop");
    let playlists = |e: &Engine, t: TrackId| e.session().track(t).unwrap().playlists.clone();
    assert_eq!(playlists(&r, a), playlists(&live, a), "the audio placed as Stop places it");
    assert_eq!(numbers(&r, m), numbers(&live, m), "the MIDI numbered as Stop numbers it");
    assert!(r.messages_since(0).iter().any(|m| m.starts_with(SHORT_LAP_NOTE)), "{:?}", r.messages_since(0));
    assert_eq!(r.short_laps(), 1);
    assert!(journal.is_file());
}

/// A missing journal and a frozen destination (the audio track holding the clip recorded over, or
/// the MIDI track): the journal decides, since nothing is placed or checked for placing. The pass
/// is kept with the journal's reason, not the freeze, and nothing is placed.
#[test]
fn recovery_with_an_unavailable_journal_and_a_frozen_destination_keeps_the_pass_for_its_journal() {
    for frozen_audio in [true, false] {
        let context = if frozen_audio { "audio frozen" } else { "MIDI frozen" };
        let mut e = Engine::default();
        let (a, m) = (track(&mut e, "A", "audio"), track(&mut e, "M", "midi"));
        stack(&mut e, a, &[None], false);
        freeze(&mut e, if frozen_audio { a } else { m });
        let s = e.session().clone();
        let root = transit_test_support::TestDir::new(&format!("recovery-kept-journal-freeze-{frozen_audio}"));
        let _ = std::fs::remove_dir_all(&root);
        let (left, audio, journal) = crashed_over(&root, &s, a, m, false);
        let bytes = read(&audio);
        let mut r = Engine::default();
        let rec = crate::autosave::recover(&mut r, &left).unwrap();
        let reason = rec.refused.clone().unwrap_or_else(|| panic!("{context}: the pass was placed: {rec:?}"));
        assert!(reason.contains("its MIDI journal is missing"), "{context}: {reason}");
        assert!(!reason.contains("is frozen"), "{context}: the journal's reason, not the freeze: {reason}");
        kept_whole(&r, &s, &root, &audio, &bytes, &journal, journal_why(&reason), context);
        no_lap_outcome(&r, 0, context);
    }
}
