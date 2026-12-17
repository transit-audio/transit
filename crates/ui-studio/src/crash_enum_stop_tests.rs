//! ADR 0073 amendment 2026-12-13, test 8.1, the N7 judgment's group 8 after Stop: a mixed punch
//! whose final drain completed (the journal whole and flushed, the take file whole), crashed at each
//! step of the journal's handoff (`StudioApp::hold_journal` and `poll_journal`): Stop placed the
//! pass in memory and no autosave holding it landed; the write whose plan says the MIDI is placed
//! landed; the write that no longer carries the recording landed, the journal not yet deleted. The
//! session each write holds is the one Stop's placement makes (recovery places a pass as Stop does,
//! so the first recovery of the first state makes it). The oracle is absolute: every clip once,
//! where it was played, nothing placed twice, what is said, and what happens to the journal.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::crash_enum_audio_tests::{CHANNELS, LATCH, LEAD, OUTPUT_FRAME, PASS, RATE, SCRIPT, TRANSPORT, prefix, sample};
use crate::crash_enum_journal_tests::{SAMPLES_PER_TICK, journal_bytes};
use serde_json::json;
use transit_audio_io::take_origin::flags;
use transit_engine::Engine;
use transit_engine::autosave::{Autosaver, discard, leftovers, recover};
use transit_engine::io::{Recording, Take};
use transit_engine::midi_journal::EXTENSION;
use transit_engine::take_placement::{LatchId, LeadPiece, ResolvedPlacement};
use transit_model::{ClipContent, PassId, TrackId};
use transit_playback::record::press::{PassOrigin, PressDecision};
use transit_playback::record::write_log::{PunchTake, punch_take_writes};
use transit_time::SampleRate;

/// Where the journal's handoff was when the process crashed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Handoff {
    /// Stop placed the pass in memory; the disk has the plan naming the journal (not placed).
    Stopped,
    /// The write whose plan names the journal as placed landed, with the session holding the clips.
    Placed,
    /// The write without the recording landed; the journal is still on disk.
    Cleared,
}

/// Everything placed: (kind, start, length, file offset) for audio, and each note (start, pitch,
/// length), sorted.
#[derive(Debug, PartialEq, Eq)]
struct Placed {
    audio: Vec<(i64, i64, i64)>,
    notes: Vec<(i64, u8, i64)>,
}

fn placed(e: &Engine) -> Placed {
    let mut audio = Vec::new();
    let mut notes = Vec::new();
    for c in e.session().tracks.iter().flat_map(|t| t.clips().iter()) {
        match &c.content {
            ClipContent::Audio { offset, .. } => audio.push((c.start, c.length, *offset)),
            ClipContent::Midi { sequence } => {
                notes.extend(sequence.notes.iter().map(|n| (c.start + n.start * SAMPLES_PER_TICK, n.pitch, n.length * SAMPLES_PER_TICK)))
            }
        }
    }
    audio.sort_unstable();
    notes.sort_unstable();
    Placed { audio, notes }
}

/// The pass recovered at `step`, its take file at `file_rate` under a 48 kHz session: what the
/// final recovery placed and said, and whether the journal is on disk after it and after cleanup.
fn run(tag: &str, step: Handoff, file_rate: u32) -> (Placed, Placed, Vec<String>, bool, bool, String) {
    let dir = transit_test_support::TestDir::new(&format!("crash-enum-stop-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    e.session_mut().sample_rate = SampleRate::new(RATE).unwrap();
    let keys = TrackId(e.execute("track.new", &json!({"name": "Keys", "kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    let vox = TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap());
    let folder = root.join(transit_engine::io::sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&folder).unwrap();
    let decision = PressDecision { flags: flags::FINALIZED, lead_frames: LEAD, latch: LATCH, transport: TRANSPORT, latch_output_frame: OUTPUT_FRAME };
    let take = PunchTake {
        track: vox,
        channels: CHANNELS,
        file_rate,
        member: 0,
        origin: PassOrigin { pass: PassId::from_bits(PASS), session_rate: RATE },
        decision,
    };
    let calls = punch_take_writes(&take, &SCRIPT, sample).unwrap();
    let path = folder.join("Vox_01.wav");
    std::fs::write(&path, prefix(&calls, calls.len(), None)).unwrap();
    let jpath = folder.join(format!("Untitled_1.{EXTENSION}"));
    let (journal, _) = journal_bytes(&folder, keys, PASS, TRANSPORT);
    std::fs::write(&jpath, &journal).unwrap();
    let lead = i64::try_from((u128::from(LEAD) * u128::from(RATE) * 2 + u128::from(file_rate)) / (u128::from(file_rate) * 2)).unwrap();
    let mut t = Take::new(vox, path.clone(), CHANNELS);
    t.placement = Some(ResolvedPlacement::ZERO);
    t.press_frames = Some(LEAD);
    t.press_lead = vec![LeadPiece { at: LATCH - lead, len: lead }];
    let plan = Recording {
        takes: vec![t],
        rate: file_rate,
        count_in: Some(0),
        midi_journal: Some(jpath.clone()),
        midi_expected: true,
        pass_id: Some(PassId::from_bits(PASS)),
        press_format: true,
        latch_id: Some(LatchId { transport: TRANSPORT, output_frame: OUTPUT_FRAME }),
        ..Recording::new(LATCH)
    };
    // Stop's placement: the pass placed from the Stopped state, as Stop places it.
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, Some(plan.clone()));
    drop(w);
    let mut stopped = Engine::default();
    let stop_left = leftovers(&root).remove(0);
    let first = recover(&mut stopped, &stop_left).unwrap();
    assert!(first.refused.is_none() && first.missing.is_empty(), "{tag}: Stop's placement: {first:?}");
    let at_stop = placed(&stopped);
    let mut r = stopped;
    if step != Handoff::Stopped {
        // The live session's own autosave folder holds only its latest write: the folder this
        // placement was made from goes (removed whole, nothing retired), the next write lands.
        std::fs::remove_dir_all(&stop_left.dir).unwrap();
        let next = (step == Handoff::Placed).then(|| Recording { midi_placed: true, ..plan.clone() });
        let w = Autosaver::new(root.clone());
        w.write(r.session_arc(), None, next);
        drop(w);
        r = Engine::default();
        let mut left = leftovers(&root);
        assert_eq!(left.len(), 1, "{tag}: one leftover");
        let again = recover(&mut r, &left.remove(0)).unwrap();
        assert!(again.refused.is_none() && again.missing.is_empty(), "{tag}: {again:?}");
    }
    let said = r.messages_since(0).to_vec();
    let listed: Vec<String> = r.session().unplaced_takes.iter().map(|u| format!("{u:?}")).collect();
    let journal_listed =
        listed.iter().filter(|u| u.contains(&format!("{:?}", transit_engine::autosave::DISCOVERED_JOURNAL)) && u.contains("pass: None")).count();
    assert_eq!(
        journal_listed,
        usize::from(step == Handoff::Cleared),
        "{tag}: the journal listed for discovery exactly when no plan accounts for it: {listed:?}"
    );
    let kept = jpath.exists();
    let mut left = leftovers(&root);
    assert_eq!(left.len(), 1, "{tag}: one leftover at cleanup");
    discard(&left.remove(0));
    let after_cleanup = jpath.exists();
    let shown = jpath.file_name().unwrap().to_string_lossy().into_owned();
    let out = (at_stop, placed(&r), said, kept, after_cleanup, shown);
    let _ = std::fs::remove_dir_all(&dir);
    out
}

fn notes() -> Vec<(i64, u8, i64)> {
    vec![(LATCH + 200, 60, 500), (LATCH + 1_000, 64, 500)]
}

/// Each step of the handoff at the session's own rate: the pass's clips once, where Stop put them.
#[test]
fn a_crash_at_each_step_of_the_journals_handoff_after_stop_leaves_the_pass_placed_once() {
    for step in [Handoff::Stopped, Handoff::Placed, Handoff::Cleared] {
        let tag = format!("{step:?}");
        let (at_stop, r, said, kept, after_cleanup, name) = run(&tag, step, RATE);
        assert_eq!(at_stop, Placed { audio: vec![(LATCH - LEAD as i64, 1_600, 0)], notes: notes() }, "{tag}: Stop's placement");
        assert_eq!(r, at_stop, "{tag}: recovered once, as Stop placed it, nothing twice");
        let named = said.iter().filter(|m| m.contains(&name)).count();
        match step {
            // Recovery reads the journal and leaves it; the cleanup retires it with its leftover.
            Handoff::Stopped => assert!(kept && !after_cleanup && named == 0, "{tag}: {said:?}"),
            // The plan says the MIDI is placed: recovery retires the journal (the clips are in the autosave).
            Handoff::Placed => assert!(!kept && !after_cleanup && named == 0, "{tag}: {said:?}"),
            // The stray journal (the judge's ruling A): no plan names it and nothing can verify that
            // the session holds its notes, so it is never retired: it is kept, said once with its
            // path and listed for discovery only (recovery's listing, checked in `run`), so neither
            // the file nor the way to it can be lost; its notes are in the session, placed once.
            Handoff::Cleared => assert!(kept && after_cleanup && named == 1, "{tag}: kept, said once: {said:?}"),
        }
    }
}

/// The same handoff with a converted-rate take (44.1 kHz under 48 kHz): the placed write's plan
/// still names the take, and the session's source for it is the converted copy Stop made.
#[test]
fn a_crash_after_the_placed_write_of_a_converted_rate_pass_places_its_audio_once() {
    for step in [Handoff::Placed, Handoff::Cleared] {
        let tag = format!("converted-{step:?}");
        let (at_stop, r, _, _, _, _) = run(&tag, step, 44_100);
        assert_eq!(at_stop.notes, notes(), "{tag}");
        // Where (review N6): the lead and the file's 1,600 frames converted to 48 kHz by the pinned
        // conversion, the clip from the converted lead before the latch.
        let q = |n: u64| i64::try_from((u128::from(n) * u128::from(RATE) * 2 + 44_100) / (44_100 * 2)).unwrap();
        assert_eq!(at_stop.audio, vec![(LATCH - q(LEAD), q(1_600), 0)], "{tag}: Stop placed the audio once, at its converted origin");
        assert_eq!(r, at_stop, "{tag}: recovered once, as Stop placed it, nothing twice");
    }
}
