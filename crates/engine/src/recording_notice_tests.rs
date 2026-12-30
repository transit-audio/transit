//! The recording outcomes as notices: the record's words kept exactly, one event per track and
//! pass, no class id in musician text, and a loss never truncated away however many tracks.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::notice::{grouped, report, summary, summary_line};
use serde_json::json;

fn reasons() -> [Reason; 18] {
    [
        Reason::Estimated,
        Reason::Shortened,
        Reason::ShortenedEstimated,
        Reason::Lost,
        Reason::Unverified,
        Reason::Unplaced(PathBuf::from("Audio Files/Bass_01.wav")),
        Reason::Apart(crate::take_origin::Apart {
            placed: true,
            beginning: true,
            frames: 3_840,
            rate: 48_000,
            file: Some(PathBuf::from("Audio Files/Bass_01 unplaced.wav")),
            held: 3_840,
            known: true,
        }),
        Reason::MidiPressLost,
        Reason::MidiPressInterrupted,
        Reason::MidiNotRecorded("3 notes played while the master was stopped were not recorded.".to_string()),
        Reason::KeptBeforeClip("1 note played just before the restarted take is kept before the clip's start.".to_string()),
        Reason::RecoveredLead(crate::take_placement::recovered_lead_note(0.25, false)),
        Reason::LeadOnly(crate::take_placement::lead_only_note("Bass", 0.5, "1.1.1")),
        Reason::MidiUnrecovered,
        Reason::LatencyNotApplied(crate::take_placement::RETURN_RECOVERED_NOTE.to_string()),
        Reason::ShiftNotApplied,
        Reason::StartEstimated,
        Reason::RelatedTiming("Keys records as heard and Vox as monitored; set them alike if they record one performance.".to_string()),
    ]
}

fn tracks(e: &mut Engine, n: usize) -> Vec<TrackId> {
    (0..n)
        .map(|k| TrackId(e.execute("track.new", &json!({"name": format!("Track {k}"), "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap()))
        .collect()
}

/// Each reason's text is the record's sentence, exactly (the engine's log and every existing
/// check read it); the five notes reconciliation gives map back to their reasons; one class each.
#[test]
fn each_reason_says_the_records_words_and_has_its_own_class() {
    use crate::take_origin as o;
    for (note, reason) in [
        (o::ESTIMATED, Reason::Estimated),
        (o::SHORTENED, Reason::Shortened),
        (o::SHORTENED_ESTIMATED, Reason::ShortenedEstimated),
        (o::LOST, Reason::Lost),
        (o::UNVERIFIED, Reason::Unverified),
    ] {
        assert_eq!(Reason::of_note(note), Some(reason.clone()));
        assert_eq!(reason.text(), note);
    }
    assert_eq!(Reason::of_note(o::PRESS_LOST), None, "not a take's note");
    assert_eq!(Reason::MidiPressLost.text(), crate::take_placement::PRESS_LOST_NOTE);
    assert_eq!(Reason::MidiPressInterrupted.text(), crate::take_placement::PRESS_INTERRUPTED_NOTE);
    assert_eq!(Reason::MidiUnrecovered.text(), crate::autosave::MIDI_NOT_RECOVERED);
    assert_eq!(Reason::StartEstimated.text(), START_ESTIMATED_TEXT);
    assert_eq!(Reason::ShiftNotApplied.text(), crate::take_placement::MISSING_SHIFT_NOTE);
    let path = PathBuf::from("Audio Files/Vox_01.wav");
    assert_eq!(Reason::Unplaced(path.clone()).text(), o::unplaced_text(&path));
    let ids: Vec<&str> = reasons().iter().map(|r| r.class().id.0).collect();
    assert!(ids.iter().enumerate().all(|(k, id)| !ids[..k].contains(id)), "one class per reason: {ids:?}");
    assert!(CLASSES.iter().all(|c| reasons().iter().any(|r| r.class() == *c)), "every class has its reason");
}

/// A shortened beginning is the same outcome with its size counted: how much is missing after the
/// press, apart from whether the take's timing was estimated.
#[test]
fn a_counted_shortened_beginning_says_how_much_is_missing() {
    use crate::take_origin as o;
    let by = |estimated| Reason::ShortenedBy { frames: 1_000, rate: 48_000, estimated };
    assert_eq!(by(false).text(), format!("{} 1000 frames (21 ms) from the Record press on are missing.", o::SHORTENED));
    assert_eq!(by(true).text(), format!("{} 1000 frames (21 ms) from the Record press on are missing.", o::SHORTENED_ESTIMATED));
    assert_eq!((by(false).class(), by(true).class()), (SHORTENED, SHORTENED_ESTIMATED));
}

/// What a kept file's notice says of audio from before the press: that it may be there, and how much.
#[test]
fn a_kept_files_notice_discloses_audio_from_before_the_press_and_what_is_not_known() {
    let held = transit_model::Capture { rate: 48_000, known: true, before_press: 192_000, ..transit_model::Capture::default() };
    let text = |c| Reason::UnplacedCapture(PathBuf::from("Vox_01 unplaced.wav"), c).text();
    let said = text(held);
    assert!(said.ends_with("The recording is complete; up to its first 192000 frames (4000 ms) may be from before Record was pressed."), "{said}");
    let said = text(transit_model::Capture { known: false, ..held });
    assert!(said.contains("Whether it is complete is not known; up to its first 192000 frames"), "{said}");
}

/// Every recording class, its events said for several tracks at once: no class id appears in any
/// summary, summary line, full text or report.
#[test]
fn no_recording_class_id_in_any_musician_facing_text() {
    let mut e = Engine::default();
    let ids = tracks(&mut e, 4);
    let said: Vec<Said> = reasons().iter().flat_map(|r| ids.iter().map(|&track| Said::new(track, r.clone()))).collect();
    e.say_recording_outcomes(Some(PassId::from_bits(7)), &said);
    let groups = grouped(e.notices().events());
    assert_eq!(groups.len(), CLASSES.len());
    let mut texts: Vec<String> = groups.iter().map(summary).collect();
    texts.push(summary_line(&groups));
    texts.push(report(e.notices().events()));
    for c in CLASSES {
        assert!(!c.headline.contains("recording."), "{}", c.headline);
        for t in &texts {
            assert!(!t.contains(c.id.0), "{} in: {t}", c.id.0);
        }
    }
}

/// Twelve tracks shortened in one pass: the summary keeps the headline and the count of twelve and
/// names two tracks then "10 more"; the report names every track with the shortened reason; one
/// event per track, each with the pass.
#[test]
fn a_loss_on_many_tracks_is_never_truncated_away() {
    let mut e = Engine::default();
    let ids = tracks(&mut e, 12);
    let pass = PassId::from_bits(0x73);
    let said: Vec<Said> = ids.iter().map(|&track| Said::new(track, Reason::Shortened)).collect();
    e.say_recording_outcomes(Some(pass), &said);
    let events: Vec<&Event> = e.notices().events().collect();
    assert_eq!(events.len(), 12);
    assert!(events.iter().all(|ev| ev.occurrence == Occurrence::Pass(pass)));
    assert_eq!(
        events.iter().map(|ev| ev.subject.clone()).collect::<Vec<_>>(),
        ids.iter().enumerate().map(|(k, &id)| Subject::Track { id, name: format!("Track {k}") }).collect::<Vec<_>>()
    );
    let groups = grouped(events.iter().copied());
    assert_eq!(summary(&groups[0]), "Recording start shortened (12): Track 0, Track 1 and 10 more");
    let full = report(events.iter().copied());
    for k in 0..12 {
        assert!(full.contains(&format!("Track {k}: {}", crate::take_origin::SHORTENED)), "{full}");
    }
}

/// A pass without an identity gets an occurrence of its own: two such passes on one track are two
/// events in two occurrences.
#[test]
fn passes_without_an_identity_are_told_apart() {
    let mut e = Engine::default();
    let ids = tracks(&mut e, 1);
    let said = [Said::new(ids[0], Reason::Estimated)];
    e.say_recording_outcomes(None, &said);
    e.say_recording_outcomes(None, &said);
    let events: Vec<&Event> = e.notices().events().collect();
    assert_eq!(events.len(), 2);
    assert_ne!(events[0].occurrence, events[1].occurrence);
    assert_eq!(summary(&grouped(events.iter().copied())[0]), "Recording timing estimated (2): Track 0 (2 takes)");
}

/// Review finding 9: an event's identity is (class, pass, subject). Saying the same identity again
/// (the same leftover recovered twice in one run) is not a second event and never a "(2 takes)"
/// count, while a reader marked before the second saying still finds it (the second report says it
/// again). The same track in another pass is another event.
#[test]
fn saying_the_same_identity_again_is_not_a_second_event() {
    let mut e = Engine::default();
    let ids = tracks(&mut e, 1);
    let said = [Said::new(ids[0], Reason::Shortened)];
    let pass = |bits: u128| Some(transit_model::PassId::from_bits(bits));
    e.say_recording_outcomes(pass(1), &said);
    let again = e.notices().mark();
    e.say_recording_outcomes(pass(1), &said);
    let events: Vec<&Event> = e.notices().events().collect();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(summary(&grouped(events.iter().copied())[0]), "Recording start shortened: Track 0");
    assert_eq!(e.notices().since(again).count(), 1, "said again: the later report still finds it");
    e.say_recording_outcomes(pass(2), &said);
    let events: Vec<&Event> = e.notices().events().collect();
    assert_eq!(events.len(), 2, "another pass is another event");
    assert_eq!(summary(&grouped(events.iter().copied())[0]), "Recording start shortened (2): Track 0 (2 takes)");
}

/// Audio from before a placed take was kept beside it, the press in it not being located: the notice
/// says where it is, never that it was unavailable.
#[test]
fn earlier_audio_kept_beside_a_take_is_never_said_to_be_unavailable() {
    let kept = Reason::EarlierKept(PathBuf::from("Audio Files/Vox_01 before.wav"));
    let said = "Recording starts slightly after you pressed Record. Earlier audio was kept in a separate file at Audio Files/Vox_01 before.wav.";
    assert_eq!((kept.text().as_str(), kept.class()), (said, LOST));
    let apart = Apart {
        placed: true,
        beginning: true,
        frames: 10_344,
        rate: 48_000,
        file: Some(PathBuf::from("Audio Files/Vox_01 before.wav")),
        held: 10_344,
        known: false,
    };
    let listed = "audio from before a recorded take: holds the 10344 frames (216 ms) before it; where in them Record was pressed is not known";
    assert_eq!(crate::take_origin::apart_reason(&apart), listed);
}

/// An outcome of a session that was replaced since: its track number names another track in the new
/// one, so it is said of the track it was recorded on, by the name it had, and of its file.
#[test]
fn an_outcome_of_a_replaced_session_never_names_the_new_sessions_track() {
    let mut e = Engine::default();
    let track = tracks(&mut e, 1)[0];
    let before = e.document_number();
    let mut other = transit_model::Session::default();
    let same = other.add_track(transit_model::TrackKind::Audio, transit_model::ChannelFormat::Mono, Some("Unrelated"));
    e.replace_session(other);
    assert_ne!(e.document_number(), before, "another document");
    assert_eq!(same, track, "the number is used again");
    let file = PathBuf::from("Audio Files/Vox_01 unplaced.wav");
    e.say_recording_outcomes(None, &[Said::new(track, Reason::Unplaced(file.clone())).of_file(&file).recorded_on("Vox")]);
    let names: Vec<&str> = e.notices().events().map(|event| event.subject.name()).collect();
    assert_eq!(names, ["Vox (Vox_01 unplaced.wav)"]);
}
