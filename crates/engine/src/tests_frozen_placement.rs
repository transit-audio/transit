//! A pass never changes what a frozen track renders (#25): audio over nothing on a frozen track,
//! crash recovery onto one, a MIDI overdub merged into a frozen track's clip and a MIDI clip placed
//! on an empty frozen track are each refused whole, the pass kept to place again after Unfreeze,
//! and nothing is unfrozen or rendered again. Take files are written to temporary folders; nothing
//! opens a device.

use super::*;

/// A freeze on `t` (what it renders is not read here).
fn freeze(e: &mut Engine, t: TrackId) {
    let frozen = transit_model::Frozen { source: transit_model::SourceId(999), start: 0, length: 10, hash: 0, revision: 0, latency: 0 };
    e.session_mut().track_mut(t).unwrap().freeze = Some(frozen);
}

/// What a frozen track `t` refuses a pass with.
fn frozen_why(e: &Engine, t: TrackId) -> String {
    format!("{} is frozen (unfreeze it to place this recording)", e.session().track(t).unwrap().name)
}

/// Nothing of the pass placed, `t` as it was and still frozen, the take files and the journal
/// listed with the reason, the pass one "Record" step that undo removes.
fn refused(e: &mut Engine, before: &transit_model::Session, t: TrackId, placed: &crate::io::PassPlaced, why: &str, listed: &[&Path]) {
    assert_eq!(placed.refused.as_deref(), Some(why));
    assert!(placed.audio.is_empty());
    assert_eq!(e.session().track(t), before.track(t), "the frozen track is untouched and stays frozen");
    let shown: Vec<String> = e.session().unplaced_takes.iter().map(ToString::to_string).collect();
    for path in listed {
        assert!(shown.iter().any(|u| u.starts_with(&path.display().to_string())), "{} listed: {shown:?}", path.display());
    }
    assert_eq!(e.undo_history().last().map(String::as_str), Some("Record"));
    assert!(e.undo());
    assert_eq!(e.session().tracks, before.tracks);
}

/// Audio recorded over nothing on a frozen track (no playlist to copy, so the copy check never
/// ran) refuses the whole pass, another track's take included.
#[test]
fn audio_over_nothing_on_a_frozen_track_refuses_the_whole_pass() {
    let dir = transit_test_support::TestDir::new("frozen-audio-empty");
    let mut e = Engine::default();
    let (a, b) = (track(&mut e, "A", "audio"), track(&mut e, "B", "audio"));
    freeze(&mut e, a);
    let before = e.session().clone();
    let (fa, fb) = (take(&dir, a, 1, L), take(&dir, b, 1, L));
    let placed = place_pass(&mut e, &plan(0, None, L), vec![fa.clone(), fb.clone()], true, None);
    let why = frozen_why(&e, a);
    assert!(e.session().track(b).unwrap().clips().is_empty(), "B's take is not placed alone");
    refused(&mut e, &before, a, &placed, &why, &[&fa.1, &fb.1]);
}

/// Crash recovery onto a frozen track, with and without material under the take, refuses the
/// recovered pass whole, as Stop does.
#[test]
fn crash_recovery_onto_a_frozen_track_refuses_the_whole_pass() {
    for (n, under) in [false, true].into_iter().enumerate() {
        let mut e = Engine::default();
        let a = track(&mut e, "A", "audio");
        if under {
            stack(&mut e, a, &[None], false);
        }
        freeze(&mut e, a);
        let s = e.session().clone();
        let root = transit_test_support::TestDir::new(&format!("frozen-recovery-{n}"));
        let left = crashed(&root, &s, a, None, None, L);
        let mut r = Engine::default();
        let rec = crate::autosave::recover(&mut r, &left).unwrap();
        assert!(rec.refused.is_some(), "under {under}: {rec:?}");
        assert_eq!(r.session().track(a), s.track(a), "under {under}: the frozen track is untouched");
        assert!(r.session().unplaced_takes.iter().any(|u| u.to_string().contains("A_01.wav")), "under {under}: the take is kept");
        if !under {
            assert_eq!(rec.refused, Some(frozen_why(&r, a)));
        }
    }
}

/// A MIDI overdub into the one clip under it on a frozen track, and a MIDI pass over nothing on
/// one, each refuse the whole pass with its audio; the journal is kept and listed.
#[test]
fn midi_merged_or_placed_on_a_frozen_track_refuses_the_whole_pass() {
    let dir = transit_test_support::TestDir::new("frozen-midi");
    for (n, under) in [(1, true), (2, false)] {
        let mut e = Engine::default();
        let (a, m) = (track(&mut e, "A", "audio"), track(&mut e, "M", "midi"));
        if under {
            let s = e.session_mut();
            let old = s.new_clip_id();
            s.track_mut(m).unwrap().playlists[0].clips.push(Clip::midi(old, "Old", 0, L, transit_midi::Sequence::default()));
        }
        freeze(&mut e, m);
        let before = e.session().clone();
        let fa = take(&dir, a, n, L);
        let journal = dir.join(format!("Audio Files/Song_{n}.midijournal"));
        let p = Recording { midi_journal: Some(journal.clone()), ..plan(0, None, L) };
        let events = notes(m, &[0], 1_000);
        let placed = place_pass(&mut e, &p, vec![fa.clone()], true, Some(MidiPass { plan: &p, events: &events, stop: L, wrap: None }));
        let why = frozen_why(&e, m);
        assert_eq!(placed.midi, MidiOutcome::Refused, "under {under}");
        assert!(e.session().track(a).unwrap().clips().is_empty(), "under {under}: the audio is not placed alone");
        refused(&mut e, &before, m, &placed, &why, &[&fa.1, &journal]);
    }
}
