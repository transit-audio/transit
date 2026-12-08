//! O2's device-free storage and manifest contracts. Times and identities are fixed.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::fixture_adapter::capture;
use super::tests::fixture;
use super::*;
use serde_json::json;
use transit_model::UnplacedTake;

const P: PassId = PassId::from_bits(0x1234);

struct Case {
    _dir: transit_test_support::TestDir,
    k: fixture::Kept,
    record: RefusalRecord,
}

fn case() -> Case {
    let dir = transit_test_support::TestDir::created("kept-ownership");
    let k = fixture::refused(&dir.join("Takes"), &dir.join("Autosave"), fixture::Setup::new(P));
    let r = Retention { kept: &k.kept, kept_at: fixture::KEPT_AT, midi_stop: Some(fixture::FRAMES), end: Some(fixture::FRAMES), resume: None };
    let record = capture(k.e.session(), &k.plan, &r);
    Case { _dir: dir, k, record }
}

fn manifest(c: &Case) -> Manifest {
    serde_json::from_slice(&std::fs::read(c.k.folder.join(KEPT_JSON)).unwrap()).unwrap()
}

fn write_manifest(c: &Case, m: &Manifest) {
    std::fs::write(c.k.folder.join(KEPT_JSON), serde_json::to_vec_pretty(m).unwrap()).unwrap();
}

fn edit_json(c: &Case, file: &str, edit: impl FnOnce(&mut serde_json::Value)) {
    let path = c.k.folder.join(file);
    let mut value: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let bindings = value.get("kept_members").cloned();
    edit(&mut value);
    if value.get("kept_members").is_none()
        && let Some(bindings) = bindings
    {
        value["kept_members"] = bindings;
    }
    std::fs::write(path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
}

fn stored(c: &Case) -> std::result::Result<Manifest, check::Damage> {
    check::storage(&c.k.root, &c.k.folder, &c.record)
}

fn republish(c: &mut Case) {
    // A separate root avoids any collision or deletion of the original retained evidence.
    c.k.root = c.k.root.with_file_name("Retained");
    c.k.folder = retain_kept(&c.k.root, c.k.e.session(), None, &c.record, None).unwrap();
}

fn audio_path(c: &Case) -> PathBuf {
    let snapshot: Session = Session::from_json(&std::fs::read_to_string(c.k.folder.join("session.transit")).unwrap()).unwrap();
    let Outcome::Source { id, .. } = manifest(c).members[0].outcome else { panic!("source") };
    PathBuf::from(&snapshot.source(id).unwrap().path)
}

fn wav(path: &Path, channels: usize, rate: u32, header_frames: u64, actual_frames: u64) {
    let mut bytes = transit_audio_io::wav_float_header(channels, rate, header_frames).unwrap();
    bytes.extend((0..actual_frames * channels as u64).flat_map(|_| 0.25_f32.to_le_bytes()));
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn the_manifest_lists_every_recorded_track_in_session_order() {
    let c = case();
    let m = manifest(&c);
    assert_eq!(m.tracks, c.record.tracks);
    assert_eq!(
        m.tracks.iter().map(|t| (t.track, t.kind, t.name.as_str())).collect::<Vec<_>>(),
        [(c.k.a, TrackKind::Audio, "A"), (c.k.m, TrackKind::Midi, "M"), (c.k.plan.takes[1].track, TrackKind::Audio, "")]
    );
    assert!(m.tracks[0].position < m.tracks[1].position);
    assert_eq!(m.tracks[2].position, None);
    let bytes = std::fs::read(c.k.folder.join(KEPT_JSON)).unwrap();
    assert_eq!(serde_json::from_slice::<Manifest>(&bytes).unwrap(), m);
}

#[test]
fn place_on_new_tracks_keeps_interleaved_audio_and_midi_order() {
    let mut c = case();
    c.k.e.session_mut().add_track(transit_model::TrackKind::Master, ChannelFormat::Stereo, Some("Bus"));
    let index = discover(&c.k.root);
    let placed = place::place(&mut c.k.e, &c.k.root, &index, P, place::Target::NewTracks).unwrap();
    let names: Vec<_> = placed.new_tracks.iter().map(|t| c.k.e.session().track(*t).unwrap().name.as_str()).collect();
    assert_eq!(names, ["A (kept)", "M (kept)", "B_01 (kept)"]);
    assert_eq!(placed.tracks, placed.new_tracks);
    let positions: Vec<_> = placed.new_tracks.iter().map(|id| c.k.e.session().tracks.iter().position(|t| t.id == *id).unwrap()).collect();
    assert!(positions.windows(2).all(|pair| pair[1] == pair[0] + 1));
    assert_eq!(positions.last().copied(), Some(c.k.e.session().tracks.len() - 2));
    assert_eq!((placed.audio.len(), placed.midi.len()), (2, 1));
}

#[test]
fn a_track_gone_at_retention_goes_after_the_others_in_a_fixed_order() {
    let mut c = case();
    let mut members = c.record.members.clone();
    members.push(Member { track: TrackId(900), file: "C.wav".into(), name: String::new(), outcome: Outcome::Absent });
    let inventory = track_inventory(c.k.e.session(), &members, [TrackId(800), c.k.m, TrackId(700), TrackId(800)]);
    assert_eq!(
        inventory.iter().map(|t| t.track).collect::<Vec<_>>(),
        [c.k.a, c.k.m, c.k.plan.takes[1].track, TrackId(900), TrackId(700), TrackId(800)]
    );
    assert!(inventory.iter().skip(2).all(|t| t.position.is_none() && t.name.is_empty()));
    let saved = c.record.tracks.clone();
    c.k.e.session_mut().tracks.retain(|t| t.id != c.k.a);
    republish(&mut c);
    assert_eq!(manifest(&c).tracks, saved, "retention uses the refusal inventory after a track disappears");
}

#[test]
fn a_track_with_audio_and_midi_is_damage_for_both_targets() {
    let mut c = case();
    let audio_track = c.k.a;
    c.record.tracks.push(RecordedTrack { track: audio_track, position: Some(0), name: "A".into(), kind: TrackKind::Midi });
    let records: Vec<_> = fixture::note(c.k.m).into_iter().chain(fixture::note(audio_track)).collect();
    fixture::write_journal(&c.k.journal, &c.k.plan, vec![c.k.m, audio_track], &records);
    c.record.journal = JournalStanding::Complete { path: c.k.journal.clone(), len: std::fs::metadata(&c.k.journal).unwrap().len() };
    republish(&mut c);
    assert!(stored(&c).is_ok());
    let before = c.k.e.session().to_json().unwrap();
    for target in [place::Target::Again, place::Target::NewTracks] {
        let index = discover(&c.k.root);
        let err = place::place(&mut c.k.e, &c.k.root, &index, P, target).unwrap_err();
        assert_eq!(err.to_string(), check::DAMAGED);
        assert_eq!(c.k.e.session().to_json().unwrap(), before);
        assert!(check::validate(&c.k.root, &c.k.folder, P, c.k.e.session()).unwrap_err().0.contains("both audio and MIDI"));
    }
}

#[test]
fn retention_never_reads_an_untrusted_journal() {
    let mut c = case();
    let forbidden = c.k.journal.clone();
    let bytes = std::fs::read(&forbidden).unwrap();
    c.record.journal = JournalStanding::Unavailable { path: Some(forbidden.clone()), reason: "untrusted".into() };
    let root = c.k.root.with_file_name("Allowed");
    std::fs::create_dir_all(&root).unwrap();
    let roots = crate::file_access::AutomationRoots::new(Some(&root), Some(&root)).unwrap().unwrap();
    assert!(roots.check(&forbidden, crate::file_access::Access::Read).is_err());
    let folder = crate::file_access::confine(Some(&roots), || retain_kept(&root, c.k.e.session(), None, &c.record, None)).unwrap();
    let m: Manifest = serde_json::from_slice(&std::fs::read(folder.join(KEPT_JSON)).unwrap()).unwrap();
    assert_eq!(m.midi_standing, MidiStanding::Unavailable);
    assert!(m.journal.is_none() && m.journal_source.is_none());
    assert_eq!(std::fs::read(&forbidden).unwrap(), bytes);
}

#[test]
fn an_unavailable_journal_is_kept_as_unavailable_not_as_no_midi() {
    let mut c = case();
    c.record.journal = JournalStanding::Unavailable { path: Some(c.k.journal.clone()), reason: "its MIDI journal is missing".into() };
    republish(&mut c);
    let m = stored(&c).unwrap();
    assert_eq!(m.midi_standing, MidiStanding::Unavailable);
    assert_eq!(m.midi_unavailable.as_deref(), Some("its MIDI journal is missing"));
    assert!(m.journal.is_none());
    assert!(check::validate(&c.k.root, &c.k.folder, P, c.k.e.session()).is_err());
    assert_eq!(check::standing(c.k.e.session(), P, &discover(&c.k.root)), check::Standing::Unavailable);
}

#[test]
fn the_storage_check_needs_no_document_and_accepts_an_unavailable_pass() {
    for kind in ["unavailable", "cut_off", "unresolved", "two_kinds"] {
        let mut c = case();
        match kind {
            "unavailable" => c.record.journal = JournalStanding::Unavailable { path: None, reason: "untrusted".into() },
            "cut_off" => {
                c.record.journal =
                    JournalStanding::CutOff { path: c.k.journal.clone(), len: std::fs::metadata(&c.k.journal).unwrap().len(), records: 2 }
            }
            "unresolved" => {
                c.record.members[0].outcome = Outcome::Unresolved;
                c.record.source_rates[0] = 0;
            }
            _ => c.record.tracks.push(RecordedTrack { track: c.k.a, position: Some(0), name: "A".into(), kind: TrackKind::Midi }),
        }
        republish(&mut c);
        assert!(stored(&c).is_ok(), "{kind}");
        assert!(check::validate(&c.k.root, &c.k.folder, P, c.k.e.session()).is_err(), "{kind}");
        // There is no document parameter, even after the origin document is gone.
        c.k.e = Engine::default();
        assert!(stored(&c).is_ok(), "{kind}");
    }
}

#[test]
fn the_storage_check_refuses_a_missing_or_short_file_and_a_member_mismatch() {
    for fault in ["journal_short", "audio_missing", "member_order", "plan_identity"] {
        let c = case();
        assert!(stored(&c).is_ok());
        match fault {
            "journal_short" => {
                let m = manifest(&c);
                std::fs::OpenOptions::new().write(true).open(c.k.folder.join(m.journal.unwrap())).unwrap().set_len(m.journal_len - 1).unwrap();
            }
            "audio_missing" => std::fs::remove_file(audio_path(&c)).unwrap(),
            "member_order" => {
                let mut m = manifest(&c);
                m.members.swap(0, 1);
                write_manifest(&c, &m);
            }
            _ => edit_json(&c, "recording.json", |v| v["pass_id"] = json!(PassId::from_bits(999))),
        }
        let before = fixture::tree(&c.k.root);
        assert!(stored(&c).is_err(), "{fault}");
        assert_eq!(fixture::tree(&c.k.root), before, "no storage check changes a file");
    }
}

fn converted(c: &mut Case) {
    if let Outcome::Source { frames, .. } = &mut c.record.members[0].outcome {
        *frames = 4410;
    }
    c.record.source_rates[0] = 44_100;
    let Outcome::Source { id, .. } = c.record.members[0].outcome else { panic!("source") };
    // The snapshot holds the converted 48 kHz buffer; the original remains at 44.1 kHz.
    c.k.e.session_mut().sources.iter_mut().find(|s| s.id == id).unwrap().unsaved = true;
    wav(&c.record.plan.takes[0].path, 1, 44_100, 4410, 4410);
    republish(c);
    assert!(audio_path(c).starts_with(&c.k.folder), "the converted copy belongs to the kept snapshot");
}

#[test]
fn the_storage_check_refuses_present_but_short_audio() {
    for fault in ["header_only", "one_frame_short", "channels", "rate", "converted_short"] {
        let mut c = case();
        if fault == "converted_short" {
            converted(&mut c);
        }
        assert!(stored(&c).is_ok());
        let path = audio_path(&c);
        match fault {
            "header_only" => wav(&path, 1, 48_000, 4800, 0),
            "one_frame_short" | "converted_short" => wav(&path, 1, 48_000, 4800, 4799),
            "channels" => wav(&path, 2, 48_000, 4800, 4800),
            _ => wav(&path, 1, 44_100, 4800, 4800),
        }
        assert!(stored(&c).is_err(), "{fault}");
    }
    let c = case();
    // A crash leaves a stale header; actual bytes still preserve the promised frames.
    wav(&audio_path(&c), 1, 48_000, 1, 4800);
    assert!(stored(&c).is_ok(), "the data chunk's declared length is not the extent");
}

#[test]
fn the_storage_check_refuses_a_changed_extent_of_a_source_member() {
    let c = case();
    let mut m = manifest(&c);
    let Outcome::Source { id, frames, .. } = &mut m.members[0].outcome else { panic!("source") };
    *frames += 1;
    let id = *id;
    write_manifest(&c, &m);
    edit_json(&c, "session.transit", |v| {
        let mut s: Session = serde_json::from_value(v.clone()).unwrap();
        s.sources.iter_mut().find(|s| s.id == id).unwrap().frames += 1;
        *v = serde_json::to_value(s).unwrap();
    });
    wav(&audio_path(&c), 1, 48_000, 4801, 4801);
    assert!(stored(&c).unwrap_err().0.contains("extent"));
}

#[test]
fn the_manifest_records_the_midi_standing_and_the_committed_journal() {
    for kind in [MidiStanding::None, MidiStanding::Complete, MidiStanding::CutOff, MidiStanding::Unavailable, MidiStanding::KnownIncomplete] {
        let mut c = case();
        let complete = c.k.journal.with_file_name("Song-complete.midijournal");
        let bytes = std::fs::read(&c.k.journal).unwrap();
        std::fs::write(&complete, &bytes).unwrap();
        if kind == MidiStanding::Complete {
            let header_end = bytes.iter().position(|b| *b == b'\n').unwrap() + 1;
            std::fs::write(&c.k.journal, &bytes[..header_end]).unwrap();
        }
        let partial_before = std::fs::read(&c.k.journal).unwrap();
        c.record.journal = match kind {
            MidiStanding::None => {
                c.record.plan.midi_journal = None;
                JournalStanding::None
            }
            MidiStanding::Complete => JournalStanding::Complete { path: complete.clone(), len: bytes.len() as u64 },
            MidiStanding::CutOff => JournalStanding::CutOff { path: c.k.journal.clone(), len: bytes.len() as u64, records: 2 },
            MidiStanding::Unavailable => JournalStanding::Unavailable { path: Some(c.k.journal.clone()), reason: "untrusted".into() },
            MidiStanding::KnownIncomplete => JournalStanding::KnownIncomplete { partial: c.k.journal.clone() },
        };
        if kind == MidiStanding::None {
            c.record.tracks.retain(|t| t.kind != TrackKind::Midi);
        }
        republish(&mut c);
        let m = stored(&c).unwrap();
        assert_eq!(m.midi_standing, kind);
        assert_eq!(m.journal_complete, kind == MidiStanding::Complete);
        assert_eq!(m.midi_unavailable.as_deref(), c.record.journal.reason());
        if let Some(name) = m.journal {
            let copy = c.k.folder.join(name);
            assert_eq!(std::fs::read(&copy).unwrap(), bytes);
            if kind == MidiStanding::Complete {
                assert_eq!(crate::midi_journal::read(&copy).unwrap().records, fixture::note(c.k.m));
            }
        }
        if kind == MidiStanding::Complete {
            assert_eq!(m.journal_source, Some(complete));
        }
        assert_eq!(std::fs::read(&c.k.journal).unwrap(), partial_before);
        let serialized: serde_json::Value = serde_json::from_slice(&std::fs::read(c.k.folder.join(KEPT_JSON)).unwrap()).unwrap();
        assert_eq!(serialized["midi_standing"], serde_json::to_value(kind).unwrap());
    }
}

#[test]
fn the_storage_check_compares_the_stored_pass_with_its_description() {
    for fault in ["midi", "absent", "unresolved", "start", "punch", "count_in", "midi_stop", "session_rate", "end", "cycle", "rate"] {
        let c = case();
        assert!(stored(&c).is_ok());
        let mut m = manifest(&c);
        match fault {
            "midi" => {
                m.midi_standing = MidiStanding::Unavailable;
                m.midi_unavailable = Some("lost".into());
                m.journal = None;
                m.journal_len = 0;
                m.journal_source = None;
                m.journal_complete = false;
            }
            "absent" => m.members[0].outcome = Outcome::Absent,
            "unresolved" => m.members[0].outcome = Outcome::Unresolved,
            "midi_stop" => m.midi_stop = Some(9),
            "session_rate" => m.session_rate = 44_100,
            field => edit_json(&c, "recording.json", |v| {
                v[field] = match field {
                    "punch" | "cycle" => json!({"start": 5, "end": 20}),
                    _ => json!(9),
                }
            }),
        }
        write_manifest(&c, &m);
        assert!(stored(&c).is_err(), "{fault}");
    }
}

#[test]
fn the_storage_check_allows_only_the_named_differences() {
    for change in ["source_id", "converted", "improved", "salvage"] {
        let mut c = case();
        match change {
            "source_id" => {
                let mut m = manifest(&c);
                let Outcome::Source { id, .. } = &mut m.members[0].outcome else { panic!("source") };
                let old = *id;
                *id = SourceId(999);
                write_manifest(&c, &m);
                edit_json(&c, "session.transit", |v| {
                    let mut s: Session = serde_json::from_value(v.clone()).unwrap();
                    s.sources.iter_mut().find(|s| s.id == old).unwrap().id = SourceId(999);
                    for entry in &mut s.unplaced_takes {
                        if let UnplacedTake::File { source: Some(id), .. } = entry
                            && *id == old
                        {
                            *id = SourceId(999);
                        }
                    }
                    *v = serde_json::to_value(s).unwrap();
                });
            }
            "converted" => converted(&mut c),
            "improved" => {
                c.record.members[0].outcome = Outcome::Unresolved;
                c.record.source_rates[0] = 0;
            }
            _ => {
                c.record.journal = JournalStanding::KnownIncomplete { partial: c.k.journal.clone() };
                republish(&mut c);
            }
        }
        let m = stored(&c).unwrap_or_else(|err| panic!("{change}: {}", err.0));
        if change == "salvage" {
            assert_eq!(m.midi_unavailable.as_deref(), Some(record::INCOMPLETE));
            assert_eq!(std::fs::read(c.k.folder.join(m.journal.unwrap())).unwrap(), std::fs::read(&c.k.journal).unwrap());
        }
    }
}

#[test]
fn the_storage_check_refuses_a_folder_kept_with_less_than_the_record_promises() {
    for kept in [Outcome::Absent, Outcome::Unresolved] {
        let mut c = case();
        let promised = c.record.clone();
        c.record.members[0].outcome = kept;
        c.record.source_rates[0] = 0;
        republish(&mut c);
        assert!(stored(&c).is_ok(), "{kept:?} is a faithful keeping of its own record");
        c.record = promised;
        assert_eq!(stored(&c).unwrap_err().0, "source material was not preserved", "{kept:?}");
    }
    let mut c = case();
    c.record.journal = JournalStanding::Unavailable { path: None, reason: "lost".into() };
    republish(&mut c);
    assert!(stored(&c).is_ok());
    // The same folder with its standing read back as none: only the standing differs.
    let mut m = manifest(&c);
    m.midi_standing = MidiStanding::None;
    write_manifest(&c, &m);
    assert_eq!(stored(&c).unwrap_err().0, "the MIDI standing differs from the refusal");
}

#[test]
fn the_storage_check_reads_a_snapshot_as_large_as_a_session_can_be() {
    let c = case();
    edit_json(&c, "session.transit", |v| v["padding"] = json!("x".repeat(17 << 20)));
    assert!(std::fs::metadata(c.k.folder.join("session.transit")).unwrap().len() > 16 << 20);
    stored(&c).unwrap_or_else(|err| panic!("{}", err.0));
}

#[test]
fn the_storage_check_bounds_a_conversion_to_what_the_converter_gives() {
    let mut c = case();
    converted(&mut c);
    assert!(stored(&c).is_ok(), "4410 frames at 44.1 kHz become 4800 at 48 kHz");
    let mut m = manifest(&c);
    let Outcome::Source { id, frames, .. } = &mut m.members[0].outcome else { panic!("source") };
    *frames = 4799;
    let id = *id;
    write_manifest(&c, &m);
    edit_json(&c, "session.transit", |v| {
        v["kept_conversions"][0]["frames"] = json!(4799);
        let mut s: Session = serde_json::from_value(v.clone()).unwrap();
        s.sources.iter_mut().find(|s| s.id == id).unwrap().frames = 4799;
        let bindings = v["kept_members"].clone();
        let conversions = v["kept_conversions"].clone();
        *v = serde_json::to_value(s).unwrap();
        v["kept_members"] = bindings;
        v["kept_conversions"] = conversions;
    });
    wav(&audio_path(&c), 1, 48_000, 4799, 4799);
    assert_eq!(stored(&c).unwrap_err().0, "the source extent changed without a recorded conversion");
}

#[test]
fn the_storage_check_refuses_two_members_sharing_one_source() {
    let mut c = case();
    let mut m = manifest(&c);
    let (first, Outcome::Source { id: second, .. }) = (m.members[0].outcome, m.members[1].outcome) else { panic!("sources") };
    let Outcome::Source { id: first_id, .. } = first else { panic!("source") };
    m.members[1].outcome = first;
    write_manifest(&c, &m);
    c.record.members[1].outcome = first;
    c.record.source_rates[1] = c.record.source_rates[0];
    edit_json(&c, "session.transit", |v| {
        for entry in v["unplaced_takes"].as_array_mut().unwrap() {
            if entry["source"] == json!(second) {
                entry["source"] = json!(first_id);
            }
        }
    });
    assert_eq!(stored(&c).unwrap_err().0, "two members share one source");
}
