//! DAWproject export (#261, slice 2): schema-shaped XML and round trips through our importer.

use super::*;
use transit_midi::{CtrlEvent, CtrlKind, Note, Sequence};
use transit_model::{Clip, MarkerKind};

fn archive(xml: &str) -> std::io::Cursor<Vec<u8>> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    w.start_file("project.xml", zip::write::SimpleFileOptions::default()).unwrap();
    w.write_all(xml.as_bytes()).unwrap();
    let mut c = w.finish().unwrap();
    c.set_position(0);
    c
}

fn read(xml: &str) -> (Session, Vec<String>) {
    read_dawproject(archive(xml), "round trip").unwrap()
}

fn only_clip(s: &Session) -> &Clip {
    let clips: Vec<_> = s.tracks.iter().flat_map(|t| t.clips()).collect();
    assert_eq!(clips.len(), 1, "{clips:?}");
    clips[0]
}

fn sequence(c: &Clip) -> &Sequence {
    match &c.content {
        ClipContent::Midi { sequence } => sequence,
        other => panic!("not MIDI: {other:?}"),
    }
}

#[test]
fn tracks_maps_markers_notes_expression_and_stem_clips_round_trip() {
    let mut s = Session::new("A & <B>", transit_time::SampleRate::HZ_48000);
    s.tempo.set_tempo(0, 80.0).unwrap();
    s.tempo.set_tempo(960, 140.0).unwrap();
    s.tempo.set_meter(0, 3, 4).unwrap();
    s.tempo.set_meter(2880, 6, 8).unwrap();
    let track = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Piano & <Lead> \"quoted\""));
    let t = s.track_mut(track).unwrap();
    t.mixer.volume_db = -6.0;
    t.mixer.pan = vec![-1.0, 0.0];
    t.mixer.mute = true;
    t.mixer.solo = true;
    let start = s.tempo.tick_to_samples(960, s.sample_rate);
    let end = s.tempo.tick_to_samples(3840, s.sample_rate);
    let mut clip = Clip::midi(
        s.new_clip_id(),
        "Verse & < chorus >",
        start,
        end - start,
        Sequence {
            notes: vec![Note { pitch: 60, velocity: 64, release_velocity: 32, channel: 1, start: 480, length: 960 }].into(),
            ctrls: vec![
                CtrlEvent { tick: 0, channel: 1, kind: CtrlKind::Cc(64), value: 127 },
                CtrlEvent { tick: 480, channel: 1, kind: CtrlKind::PitchBend, value: -8192 },
                CtrlEvent { tick: 960, channel: 1, kind: CtrlKind::ChannelPressure, value: 90 },
                CtrlEvent { tick: 1440, channel: 1, kind: CtrlKind::PolyPressure(60), value: 108 },
                CtrlEvent { tick: 1920, channel: 1, kind: CtrlKind::Program, value: 5 },
            ],
        },
    );
    clip.muted = true;
    clip.color = Some([0x12, 0xab, 0xef]);
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
    let at = s.tempo.tick_to_samples(1920, s.sample_rate);
    s.add_marker("B & <section>", MarkerKind::Marker, at, at);

    let stem = Stem { track, path: "audio/track-0.wav".into(), disk: PathBuf::new(), channels: 2, declared: 2 };
    let xml = project_xml(&s, &[stem]);
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let clip = doc.descendants().find(|n| n.has_tag_name("Clip") && n.attribute("name") == Some("Verse & < chorus >")).unwrap();
    let children: Vec<_> = clip.children().filter(roxmltree::Node::is_element).map(|n| n.tag_name().name()).collect();
    assert_eq!(children, ["Lanes"], "Project.xsd gives Clip one timeline child; Notes and Points share a Lanes");
    for tag in ["TempoAutomation", "TimeSignatureAutomation"] {
        let points = doc.descendants().find(|n| n.has_tag_name(tag)).unwrap();
        let elements: Vec<_> = points.children().filter(roxmltree::Node::is_element).collect();
        assert_eq!(
            elements.first().map(|n| n.tag_name().name()),
            Some("Target"),
            "Project.xsd requires every Points timeline to start with Target: {tag}"
        );
        assert_eq!(elements.get(1).and_then(|n| n.attribute("time")), Some("0.000000000"), "the lane defines the conversion from the start: {tag}");
    }
    let (got, report) = read(&xml);
    assert_eq!(report, vec!["Not imported from the DAWproject: 1 audio clips on tracks that also hold notes (the notes are kept)"]);
    assert_eq!(got.tempo.tempos(), s.tempo.tempos());
    assert_eq!(got.tempo.meters(), s.tempo.meters());
    assert_eq!(got.tracks.len(), 1);
    let t = &got.tracks[0];
    assert_eq!((t.kind, t.name.as_str()), (TrackKind::Instrument, "Piano & <Lead> \"quoted\""));
    assert!((t.mixer.volume_db - -6.0).abs() < 1e-6);
    assert_eq!(t.mixer.pan, vec![-1.0, 0.0]);
    assert!(t.mixer.mute && t.mixer.solo);
    let c = only_clip(&got);
    assert_eq!((c.name.as_str(), c.start, c.length, c.muted), ("Verse & < chorus >", start, end - start, true));
    assert_eq!(sequence(c).notes, vec![Note { pitch: 60, velocity: 64, release_velocity: 32, channel: 1, start: 480, length: 960 }]);
    for event in [
        CtrlEvent { tick: 0, channel: 1, kind: CtrlKind::Cc(64), value: 127 },
        CtrlEvent { tick: 480, channel: 1, kind: CtrlKind::PitchBend, value: -8192 },
        CtrlEvent { tick: 960, channel: 1, kind: CtrlKind::ChannelPressure, value: 90 },
        CtrlEvent { tick: 1440, channel: 1, kind: CtrlKind::PolyPressure(60), value: 108 },
        CtrlEvent { tick: 1920, channel: 1, kind: CtrlKind::Program, value: 5 },
    ] {
        assert!(sequence(c).ctrls.contains(&event), "missing {event:?}: {:?}", sequence(c).ctrls);
    }
    assert_eq!(got.markers.len(), 1);
    assert_eq!((got.markers[0].name.as_str(), got.markers[0].start), ("B & <section>", at));
    assert!(xml.contains("<Application name=\"transit\" version=\""));
    assert!(xml.contains("color=\"#12abef\""));
}

#[test]
fn a_loop_keeps_its_content_window_and_a_plain_midi_track_needs_no_stem() {
    let mut s = Session::new("Loops", transit_time::SampleRate::HZ_48000);
    let track = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("MIDI"));
    let mut clip = Clip::midi(
        s.new_clip_id(),
        "Loop",
        0,
        48_000,
        Sequence {
            notes: vec![Note { pitch: 64, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 480 }].into(),
            ctrls: Vec::new(),
        },
    );
    clip.looping = Some(transit_model::ClipLoop { start: 0, end: 24_000 });
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
    let xml = project_xml(&s, &[]);
    assert!(xml.contains("contentType=\"notes\""), "{xml}");
    assert!(xml.contains("playStart=\"0.000000000\" loopStart=\"0.000000000\" loopEnd=\"1.000000000\""), "{xml}");
    let (got, report) = read(&xml);
    assert!(report.is_empty(), "{report:?}");
    assert_eq!(got.tracks[0].kind, TrackKind::Instrument, "DAWproject note tracks import as instrument tracks");
    let notes = &sequence(only_clip(&got)).notes;
    assert_eq!(notes.len(), 2);
    assert_eq!(notes.iter().map(|n| n.start).collect::<Vec<_>>(), vec![0, 960]);
}

fn temp_dir() -> transit_test_support::TestDir {
    transit_test_support::TestDir::created("dawproject-export")
}

fn zip_entry(archive: &mut zip::ZipArchive<std::fs::File>, name: &str) -> Vec<u8> {
    use std::io::Read as _;
    let mut entry = archive.by_name(name).unwrap();
    let mut bytes = Vec::new();
    entry.read_to_end(&mut bytes).unwrap();
    bytes
}

#[test]
fn the_command_writes_a_complete_archive_and_replaces_it_only_when_asked() {
    let dir = temp_dir();
    let mut s = Session::new("Tone", transit_time::SampleRate::HZ_48000);
    let source =
        add_source(&mut s, "tone", AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 4800], vec![0.25; 4800]] }, None, FileFormat::Wav);
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Tone"));
    s.track_mut(track).unwrap().mixer.volume_db = -6.0;
    s.track_mut(track).unwrap().mixer.pan = vec![-1.0, 0.0];
    let mut volume = transit_model::AutomationLane::new(transit_model::AutoParam::Volume);
    volume.set_point(0, -6.0);
    s.track_mut(track).unwrap().automation.push(volume);
    let mut pan = transit_model::AutomationLane::new(transit_model::AutoParam::Pan(1));
    pan.set_point(0, 0.0);
    s.track_mut(track).unwrap().automation.push(pan);
    let clip = Clip::audio(s.new_clip_id(), "tone", source, 0, 0, 4800);
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
    let other = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Solo safe"));
    s.track_mut(other).unwrap().mixer.solo_safe = true;
    let clip = Clip::audio(s.new_clip_id(), "other", source, 0, 0, 4800);
    s.track_mut(other).unwrap().playlist_mut().unwrap().clips.push(clip);
    let mut e = Engine::new(s);
    let requested = dir.join("tone");
    let path = dir.join("tone.dawproject");
    let result = e.execute("file.export_dawproject", &serde_json::json!({"path": requested.to_string_lossy()})).unwrap();
    assert_eq!(result["tracks"], serde_json::json!(2));
    assert_eq!(result["clips"], serde_json::json!(0));
    assert_eq!(result["stems"], serde_json::json!(2));
    assert_eq!(result["path"], serde_json::json!(path.to_string_lossy()));
    assert!(result["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap().contains("full-length WAV stems")));
    assert!(result["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap().contains("volume/pan automation is omitted")));
    assert!(!e.is_dirty(), "export does not edit the session");
    let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    assert_eq!(archive.len(), 4);
    let metadata = String::from_utf8(zip_entry(&mut archive, "metadata.xml")).unwrap();
    assert!(metadata.contains("<MetaData/>"), "the reference container always includes metadata.xml");
    let xml = String::from_utf8(zip_entry(&mut archive, "project.xml")).unwrap();
    assert!(xml.contains("<File path=\"audio/track-0.wav\"/>"), "{xml}");
    let wav = zip_entry(&mut archive, "audio/track-0.wav");
    let (info, audio) = transit_audio_io::decode(&wav, Some("wav")).unwrap();
    assert_eq!((info.frames, audio.frames(), audio.num_channels()), (4800, 4800, 2));
    assert_eq!((audio.channels[0][0], audio.channels[1][0]), (0.5, 0.25));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "temporary stems and part files are cleaned up");

    let before = std::fs::read(&path).unwrap();
    let err = e.execute("file.export_dawproject", &serde_json::json!({"path": path.to_string_lossy()})).unwrap_err().to_string();
    assert!(err.contains("replace: true"), "{err}");
    assert_eq!(std::fs::read(&path).unwrap(), before, "a refused replacement leaves the old archive alone");
    e.execute("file.export_dawproject", &serde_json::json!({"path": path.to_string_lossy(), "replace": true})).unwrap();
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_respects_the_automation_write_root() {
    let dir = temp_dir();
    std::fs::create_dir(dir.join("inside")).unwrap();
    let roots = crate::file_access::AutomationRoots::new(None, Some(&dir.join("inside"))).unwrap().unwrap();
    let mut e = Engine::default();
    let inside = dir.join("inside/ok.dawproject");
    let outside = dir.join("outside/no.dawproject");
    crate::file_access::confine(Some(&roots), || {
        e.execute("file.export_dawproject", &serde_json::json!({"path": inside.to_string_lossy()})).unwrap();
        let err = e.execute("file.export_dawproject", &serde_json::json!({"path": outside.to_string_lossy()})).unwrap_err().to_string();
        assert!(err.contains("outside the write root"), "{err}");
    });
    assert!(inside.is_file() && !outside.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unsupported_structure_and_external_audio_are_named_in_the_report() {
    let mut s = Session::default();
    s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Reverb"));
    let external = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Hardware"));
    s.track_mut(external).unwrap().instrument = Some(transit_model::Insert::external("In 1"));
    s.add_marker("Selection", MarkerKind::Selection, 0, 100);
    let notes = export_notes(&s, 0, &["Hardware".into()]);
    assert!(notes.iter().any(|n| n.contains("1 aux, VCA and folder tracks")));
    assert!(notes.iter().any(|n| n.contains("External Instrument audio")));
    assert!(notes.iter().any(|n| n.contains("1 stored selections")));
}

#[test]
fn xml_attribute_whitespace_and_invalid_controls_survive_safely() {
    let mut s = Session::default();
    s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("One\nTwo\tThree\rFour\u{1}"));
    let (got, report) = read(&project_xml(&s, &[]));
    assert!(report.is_empty(), "{report:?}");
    assert_eq!(got.tracks[0].name, "One\nTwo\tThree\rFour\u{fffd}");
}

#[test]
fn stereo_balance_inverts_both_sides_of_the_importers_mapping() {
    for (pan, want) in [(&[-1.0, 1.0][..], 0.5), (&[-1.0, 0.0][..], 0.25), (&[0.0, 1.0][..], 0.75)] {
        let (value, exact) = balance(pan);
        assert!(exact);
        assert!((value - want).abs() < 1e-6, "{pan:?}: {value}");
    }
    assert!(!balance(&[0.0, 0.0]).1, "independent dual pan is not one balance");
    assert!(!balance(&[0.0, 0.0, 0.0]).1, "surround is not one balance");
}

#[test]
fn an_unrelated_part_file_is_never_truncated_or_removed() {
    let dir = temp_dir();
    let path = dir.join("song.dawproject");
    let part = dir.join("song.dawproject.part");
    std::fs::write(&part, b"not an export").unwrap();
    let mut e = Engine::default();
    let err = e.execute("file.export_dawproject", &serde_json::json!({"path": path.to_string_lossy()})).unwrap_err().to_string();
    assert!(err.contains("part"), "{err}");
    assert_eq!(std::fs::read(&part).unwrap(), b"not an export");
    assert!(!path.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_nested_aux_chain_renders_into_the_source_stem() {
    let dir = temp_dir();
    let mut s = Session::default();
    let source = add_source(&mut s, "tone", AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 4800]; 2] }, None, FileFormat::Wav);
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Source"));
    let clip = s.new_clip_id();
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "tone", source, 0, 0, 4800));
    let bus1 = s.add_bus("Bus 1", ChannelFormat::Stereo);
    let bus2 = s.add_bus("Bus 2", ChannelFormat::Stereo);
    let aux1 = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Aux 1"));
    let aux2 = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Aux 2"));
    s.track_mut(track).unwrap().mixer.output = transit_model::Route::Bus(bus1);
    s.track_mut(aux1).unwrap().mixer.input = transit_model::Route::Bus(bus1);
    s.track_mut(aux1).unwrap().mixer.output = transit_model::Route::Bus(bus2);
    s.track_mut(aux2).unwrap().mixer.input = transit_model::Route::Bus(bus2);
    let mut gain = transit_model::Insert::new("gain");
    gain.params.insert("gain".into(), -6.0);
    s.track_mut(aux2).unwrap().mixer.inserts[0] = Some(gain);
    let mut e = Engine::new(s);
    let path = dir.join("nested.dawproject");
    e.execute("file.export_dawproject", &serde_json::json!({"path": path.to_string_lossy()})).unwrap();
    let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let wav = zip_entry(&mut archive, "audio/track-0.wav");
    let (_, audio) = transit_audio_io::decode(&wav, Some("wav")).unwrap();
    let want = 0.5 * transit_dsp::db_to_gain(-6.0);
    assert!((audio.channels[0][0] - want).abs() < 1e-4, "nested aux processing reached the stem: {} against {want}", audio.channels[0][0]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn inactive_tracks_are_omitted_and_solo_safe_is_translated() {
    let mut s = Session::default();
    let solo = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Solo"));
    let controller = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("VCA solo"));
    s.track_mut(controller).unwrap().mixer.solo = true;
    let safe = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Safe"));
    s.track_mut(safe).unwrap().mixer.solo_safe = true;
    // Protected by its group's solo-safe; the group itself is not in the file.
    let folder = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Safe group"));
    s.track_mut(folder).unwrap().mixer.solo_safe = true;
    let member = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Safe member"));
    s.track_mut(member).unwrap().folder = Some(folder);
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, Some("Inactive master"));
    s.track_mut(master).unwrap().inactive = true;
    s.track_mut(master).unwrap().mixer.mute = true;
    let inactive = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Inactive MIDI"));
    s.track_mut(inactive).unwrap().inactive = true;
    let stems = [
        Stem { track: solo, path: "audio/solo.wav".into(), disk: PathBuf::new(), channels: 2, declared: 2 },
        Stem { track: safe, path: "audio/safe.wav".into(), disk: PathBuf::new(), channels: 2, declared: 2 },
    ];
    let xml = project_xml(&s, &stems);
    let doc = roxmltree::Document::parse(&xml).unwrap();
    assert!(!xml.contains("Inactive master") && !xml.contains("Inactive MIDI"), "{xml}");
    for (name, expected) in [("Solo", "false"), ("Safe", "true"), ("Safe member", "true")] {
        let track = doc.descendants().find(|n| n.has_tag_name("Track") && n.attribute("name") == Some(name)).unwrap();
        let channel = track.children().find(|n| n.has_tag_name("Channel")).unwrap();
        assert_eq!(channel.attribute("solo"), Some(expected), "{name} under a VCA-only solo");
    }
    let notes = export_notes(&s, 2, &[]);
    assert!(notes.iter().any(|n| n.contains("2 inactive tracks")), "{notes:?}");
}

/// DAWproject's `solo` is one channel's own button: it has no place for a group's or VCA's Solo on
/// the tracks it plays, and the export writes neither groups nor VCAs. So the members keep their own
/// solo state, in the file and read back, and the report says whose Solo stayed behind.
#[test]
fn a_soloed_group_or_vca_is_named_and_its_members_keep_their_own_solo() {
    let mut s = Session::default();
    let g = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Drums"));
    let v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("Band VCA"));
    let kick = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Kick"));
    let snare = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Snare"));
    s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
    s.track_mut(kick).unwrap().folder = Some(g);
    s.track_mut(snare).unwrap().folder = Some(g);
    s.track_mut(snare).unwrap().mixer.solo = true;
    let about_solo = |s: &Session| export_notes(s, 0, &[]).into_iter().filter(|n| n.contains("Solo")).collect::<Vec<_>>();
    assert_eq!(about_solo(&s), Vec::<String>::new(), "a track's own Solo is exported");
    s.track_mut(g).unwrap().mixer.solo = true;
    s.track_mut(v).unwrap().mixer.solo = true;
    let notes = about_solo(&s);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("Drums") && notes[0].contains("Band VCA"), "{notes:?}");
    let (back, _) = read(&project_xml(&s, &[]));
    let solos: Vec<_> = back.tracks.iter().map(|t| (t.name.as_str(), t.mixer.solo)).collect();
    assert_eq!(solos, [("Kick", false), ("Snare", true), ("Keys", false)]);
    // An inactive group's or VCA's Solo plays nothing, so nothing stayed behind.
    s.track_mut(g).unwrap().inactive = true;
    s.track_mut(v).unwrap().inactive = true;
    assert_eq!(about_solo(&s), Vec::<String>::new());
}

#[test]
fn the_export_writes_nothing_a_clips_left_edge_hides() {
    let mut s = Session::new("Hidden", transit_time::SampleRate::HZ_48000);
    let track = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("MIDI"));
    let n = |pitch, start| Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length: 480 };
    let cc = |tick, value| CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(1), value };
    // A start trim left a note and a controller before the clip's edge (ADR 0052 decision 17).
    let seq = Sequence { notes: vec![n(72, -960), n(60, 0)].into(), ctrls: vec![cc(-480, 5), cc(240, 90)] };
    let clip = Clip::midi(s.new_clip_id(), "Trimmed", 48_000, 96_000, seq);
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
    let xml = project_xml(&s, &[]);
    let (got, _) = read(&xml);
    let c = only_clip(&got);
    assert_eq!(sequence(c).notes.iter().map(|n| (n.pitch, n.start)).collect::<Vec<_>>(), vec![(60, 0)], "{xml}");
    assert_eq!(sequence(c).ctrls.iter().map(|e| (e.tick, e.value)).collect::<Vec<_>>(), vec![(240, 90)], "{xml}");
    assert!(!xml.contains("key=\"72\""), "{xml}");
}

fn float_wav() -> EncodeOptions {
    EncodeOptions {
        format: FileFormat::Wav,
        bit_depth: transit_audio_io::BitDepth::Float32,
        dither: false,
        bwf: None,
        bitrate_kbps: None,
        title: None,
    }
}

fn ramp(n: usize) -> Vec<f32> {
    (0..n).map(|i| ((i * 7919 % 2003) as f32 + 1.0) / 2004.0).collect()
}

/// Runs `f` with stems read 2,000 samples at a time.
fn in_small_blocks<T>(f: impl FnOnce() -> T) -> T {
    STEM_BLOCK_LIMIT.with(|n| n.set(2_000));
    let out = f();
    STEM_BLOCK_LIMIT.with(|n| n.set(0));
    out
}

#[test]
fn the_mono_rewrite_writes_what_a_whole_encode_writes_and_a_sounding_right_side_or_a_bad_file_is_kept() {
    let dir = temp_dir();
    let left = ramp(30_000);
    let stereo =
        |right: Vec<f32>| transit_audio_io::encode(&AudioBuffer { sample_rate: 48_000, channels: vec![left.clone(), right] }, &float_wav()).unwrap();
    // A silent right side: rewritten as one channel, byte for byte what encoding the left channel
    // whole gives.
    let path = dir.join("mono.wav");
    std::fs::write(&path, stereo(vec![0.0; 30_000])).unwrap();
    assert!(in_small_blocks(|| mono_stem(&path, &float_wav())));
    let whole = transit_audio_io::encode(&AudioBuffer { sample_rate: 48_000, channels: vec![left.clone()] }, &float_wav()).unwrap();
    assert!(std::fs::read(&path).unwrap() == whole, "the streamed rewrite equals the whole encode");
    // One sample on the right, in the last block: kept as it is.
    let mut right = vec![0.0; 30_000];
    right[29_999] = 1e-30;
    let path = dir.join("stereo.wav");
    let bytes = stereo(right);
    std::fs::write(&path, &bytes).unwrap();
    assert!(!in_small_blocks(|| mono_stem(&path, &float_wav())));
    assert!(std::fs::read(&path).unwrap() == bytes, "left unchanged");
    // A file that cannot be read is not collapsed, and nothing fails.
    assert!(!mono_stem(&dir.join("absent.wav"), &float_wav()));
}

#[test]
fn an_export_with_small_stem_blocks_still_writes_a_mono_stem_as_one_channel() {
    let dir = temp_dir();
    let path = dir.join("long.dawproject");
    let mut s = Session::new("Long", transit_time::SampleRate::HZ_48000);
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Lead"));
    let audio = ramp(30_000);
    let src = crate::io::add_source(&mut s, "lead.wav", AudioBuffer { sample_rate: 48_000, channels: vec![audio.clone()] }, None, FileFormat::Wav);
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "Lead", src, 0, 0, 30_000));
    let e = Engine::new(s);
    // Blocks of 2,000 samples: the export still collapses the 60,000-sample stem to the source.
    in_small_blocks(|| export_dawproject(&e, &path.to_string_lossy())).unwrap();
    use std::io::Read as _;
    let mut z = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let mut bytes = Vec::new();
    z.by_name("audio/track-0.wav").unwrap().read_to_end(&mut bytes).unwrap();
    let stem = transit_audio_io::decode(&bytes, Some("wav")).unwrap().1.channels;
    assert_eq!(stem.len(), 1, "one channel");
    assert!(stem[0] == audio, "the strip's output, unpanned");
}

#[test]
fn the_mono_stem_passes_hold_one_block_at_a_time() {
    let dir = temp_dir();
    // 30,000 stereo frames (60,000 samples) read in blocks of 2,048 samples (1,024 frames): 30
    // blocks a pass, and the buffers read into and encoded from never hold more than one block.
    // The block is a power of two so the reader's vector growth lands on it exactly.
    let path = dir.join("long.wav");
    let stem = AudioBuffer { sample_rate: 48_000, channels: vec![ramp(30_000), vec![0.0; 30_000]] };
    std::fs::write(&path, transit_audio_io::encode(&stem, &float_wav()).unwrap()).unwrap();
    STEM_HELD.with(|h| h.set([(0, 0); 2]));
    STEM_BLOCK_LIMIT.with(|n| n.set(2_048));
    let collapsed = mono_stem(&path, &float_wav());
    STEM_BLOCK_LIMIT.with(|n| n.set(0));
    assert!(collapsed);
    let [(scan_most, scan_blocks), (write_most, write_blocks)] = STEM_HELD.with(std::cell::Cell::get);
    assert!(scan_most > 0 && scan_most <= 2_048, "the scan held {scan_most} samples at once, more than one block");
    assert!(write_most > 0 && write_most <= 2_048, "the rewrite held {write_most} samples at once, more than one block");
    assert_eq!((scan_blocks, write_blocks), (30, 30));
}

/// The value of a track's `Mute` element in an exported project.
fn written_mute(xml: &str, name: &str) -> Option<String> {
    let doc = roxmltree::Document::parse(xml).unwrap();
    let track = doc.descendants().find(|n| n.has_tag_name("Track") && n.attribute("name") == Some(name))?;
    let channel = track.children().find(|n| n.has_tag_name("Channel"))?;
    channel.children().find(|n| n.has_tag_name("Mute"))?.attribute("value").map(str::to_string)
}

/// The Master has no mute (#944): a mute an earlier build stored on it never silenced the mix, so
/// the project says the master is not muted, and reading it back adds no mute. A track's mute is
/// written and read as before.
#[test]
fn the_master_is_written_as_not_muted_whatever_the_session_stores() {
    let mut s = Session::default();
    let keys = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
    s.track_mut(keys).unwrap().mixer.mute = true;
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, Some("Mix Bus"));
    let m = s.track_mut(master).unwrap();
    m.mixer.mute = true;
    m.mixer.volume_db = -6.0;
    let xml = project_xml(&s, &[]);
    assert_eq!(written_mute(&xml, "Mix Bus").as_deref(), Some("false"), "{xml}");
    assert_eq!(written_mute(&xml, "Keys").as_deref(), Some("true"), "a track's mute is written: {xml}");
    let (got, report) = read(&xml);
    let by_name = |name: &str| got.tracks.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("{name} came back"));
    assert_eq!((by_name("Mix Bus").kind, by_name("Mix Bus").mixer.mute), (TrackKind::Master, false));
    assert!((by_name("Mix Bus").mixer.volume_db - -6.0).abs() < 1e-6, "the master's level round trips");
    assert!(by_name("Keys").mixer.mute, "a track's mute round trips");
    assert!(report.iter().all(|line| !line.contains("master")), "the file holds no master mute to report: {report:?}");
    // The export reads the session and leaves it as it was.
    assert!(s.track(master).unwrap().mixer.mute);
}
