//! Export Stems and the DAWproject export say which stems are silent because a group, a VCA or an aux is
//! muted (#942): one notice in the reply, naming the stems and what is muted, and the full list beside it.
//! The stems themselves are what they were. Every stem the notice names is read back and holds no sound;
//! a track silent for a reason of its own is not named.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::{Value, json};
use std::path::Path;
use transit_audio_io::{AudioBuffer, FileFormat};
use transit_engine::Engine;
use transit_model::{AutoParam, AutomationLane, ChannelFormat, Clip, Route, SendSlot, Session, TrackId, TrackKind};

const LEN: usize = 4800;
const COMMANDS: [&str; 2] = ["file.bounce_stems", "file.export_dawproject"];

/// A stereo audio track playing `level` on both channels for `LEN` samples into the main mix.
fn dc(s: &mut Session, name: &str, level: f32) -> TrackId {
    let audio = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![vec![level; LEN]; 2] };
    let src = transit_engine::io::add_source(s, name, audio, None, FileFormat::Wav);
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some(name));
    let clip = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, name, src, 0, 0, LEN as i64));
    t
}

fn run(e: &mut Engine, cmd: &str, args: Value) -> Value {
    e.execute(cmd, &args).unwrap_or_else(|err| panic!("{cmd}: {err}"))
}

/// `Kick` and `Snare` in the group `Drums`, itself in the group `Band`; Snare is routed around both.
/// `Vocal` on the VCA `Voices`, which is assigned to the VCA `All`; `Bass` beside them.
fn rig() -> Engine {
    rig_at(48_000)
}

/// [`rig`] at `rate` Hz.
fn rig_at(rate: u32) -> Engine {
    let mut s = Session { sample_rate: transit_time::SampleRate::new(rate).unwrap(), ..Session::default() };
    for name in ["Kick", "Snare", "Vocal", "Bass"] {
        dc(&mut s, name, 0.25);
    }
    let mut e = Engine::new(s);
    for (kind, name) in [("folder", "Drums"), ("folder", "Band"), ("vca", "Voices"), ("vca", "All")] {
        run(&mut e, "track.new", json!({"kind": kind, "name": name}));
    }
    let id = |e: &Engine, name: &str| e.session().track_by_name(name).unwrap().id.0;
    let (drums, band, voices, all) = (id(&e, "Drums"), id(&e, "Band"), id(&e, "Voices"), id(&e, "All"));
    run(&mut e, "track.move_to_folder", json!({"tracks": ["Kick", "Snare"], "folder": drums}));
    run(&mut e, "track.move_to_folder", json!({"tracks": ["Drums"], "folder": band}));
    run(&mut e, "track.output", json!({"tracks": ["Snare"], "output": "main"}));
    run(&mut e, "track.vca", json!({"tracks": ["Vocal"], "vca": voices}));
    run(&mut e, "track.vca", json!({"tracks": ["Voices"], "vca": all}));
    e
}

fn mute(e: &mut Engine, name: &str) {
    run(e, "mix.mute", json!({"tracks": [name], "value": true}));
}

/// A Mute lane on `name` with `points` (sample, muted).
fn mute_lane(e: &mut Engine, name: &str, points: &[(i64, bool)]) {
    let s = e.session_mut();
    let t = s.track_by_name(name).unwrap().id;
    let mut lane = AutomationLane::new(AutoParam::Mute);
    for (at, on) in points {
        lane.set_point(*at, f32::from(u8::from(*on)));
    }
    s.track_mut(t).unwrap().automation.push(lane);
}

/// An aux `name` playing into the main mix: the bus it reads.
fn aux(e: &mut Engine, name: &str) -> Route {
    let s = e.session_mut();
    let bus = Route::Bus(s.add_bus(&format!("{name} In"), ChannelFormat::Stereo));
    let id = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some(name));
    let m = &mut s.track_mut(id).unwrap().mixer;
    (m.input, m.output) = (bus.clone(), Route::Main);
    bus
}

fn output(e: &mut Engine, name: &str, to: Route) {
    let s = e.session_mut();
    let id = s.track_by_name(name).unwrap().id;
    s.track_mut(id).unwrap().mixer.output = to;
}

/// A send of `name` to `to` at 0 dB.
fn send(e: &mut Engine, name: &str, to: Route, pre_fader: bool) {
    let s = e.session_mut();
    let id = s.track_by_name(name).unwrap().id;
    s.track_mut(id).unwrap().mixer.sends[0] = Some(SendSlot { level_db: 0.0, pre_fader, ..SendSlot::new(to) });
}

/// Runs `cmd` over the song into `dir`: its reply, and each written stem's track name and peak.
fn export(e: &mut Engine, cmd: &str, dir: &Path) -> (Value, Vec<(String, f32)>) {
    let peak = |bytes: &[u8]| {
        let (_, audio) = transit_audio_io::decode(bytes, Some("wav")).unwrap();
        audio.channels.iter().flatten().fold(0.0f32, |m, v| m.max(v.abs()))
    };
    if cmd == "file.bounce_stems" {
        let reply = run(e, cmd, json!({"dir": dir.to_string_lossy(), "format": "wav", "bit_depth": "32f", "start": 0, "end": LEN}));
        let files = reply["files"].as_array().unwrap().iter().map(|f| {
            let f = Path::new(f.as_str().unwrap());
            let name = f.file_stem().unwrap().to_string_lossy().rsplit(" - ").next().unwrap().to_string();
            (name, peak(&std::fs::read(f).unwrap()))
        });
        let stems = files.collect();
        return (reply, stems);
    }
    let path = dir.join("song.dawproject");
    let reply = run(e, cmd, json!({"path": path.to_string_lossy(), "replace": true}));
    let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let mut stems = Vec::new();
    for (i, t) in e.session().tracks.iter().enumerate() {
        use std::io::Read as _;
        let Ok(mut file) = archive.by_name(&format!("audio/track-{i}.wav")) else { continue };
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        stems.push((t.name.clone(), peak(&bytes)));
    }
    (reply, stems)
}

/// Both exports of `rig()` as `set` leaves it: the notice is `notice`, the full list is `list`, every
/// track in the list has a stem and that stem holds no sound, and every other stem but `quiet` sounds.
fn check(what: &str, set: impl Fn(&mut Engine), notice: Option<&str>, list: &[&str], quiet: &[&str]) {
    for cmd in COMMANDS {
        let dir = transit_test_support::TestDir::created("silent-stems");
        let mut e = rig();
        set(&mut e);
        let (reply, stems) = export(&mut e, cmd, &dir);
        assert_eq!(reply.get("notice").and_then(Value::as_str), notice, "{cmd}, {what}: {reply}");
        let said: Vec<&str> = reply["silent_stems"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        assert_eq!(said, list, "{cmd}, {what}");
        let named = |name: &str| list.iter().any(|l| l.starts_with(&format!("{name}: ")));
        assert_eq!(stems.iter().filter(|(n, _)| named(n)).count(), list.len(), "{cmd}, {what}: every track named has a stem: {stems:?}");
        for (name, peak) in &stems {
            let silent = named(name) || quiet.contains(&name.as_str());
            assert_eq!(*peak == 0.0, silent, "{cmd}, {what}: {name}'s stem peaks at {peak}");
        }
    }
}

#[test]
fn a_member_of_a_muted_group_is_named_with_its_group() {
    check(
        "the group muted",
        |e| mute(e, "Drums"),
        Some("Stems silent because the group \"Drums\" is muted. Tracks: Kick, Snare."),
        &["Kick: the group \"Drums\" is muted", "Snare: the group \"Drums\" is muted"],
        &[],
    );
}

#[test]
fn a_member_of_a_muted_vca_is_named_with_its_vca() {
    check(
        "the VCA muted",
        |e| mute(e, "Voices"),
        Some("Stem silent because the VCA \"Voices\" is muted. Track: Vocal."),
        &["Vocal: the VCA \"Voices\" is muted"],
        &[],
    );
}

/// Every other way a Mute reaches a member: a group around its group, both groups, a VCA on its group,
/// a Mute lane over the whole song; and no Solo opens one.
#[test]
fn every_group_and_vca_whose_mute_reaches_a_track_is_named() {
    let (drums, band) = ("the group \"Drums\" is muted", "the group \"Band\" is muted");
    let both = |why: &str| (format!("Stems silent because {why}. Tracks: Kick, Snare."), [format!("Kick: {why}"), format!("Snare: {why}")]);
    let case = |what: &str, set: &dyn Fn(&mut Engine), why: &str| {
        let (notice, list) = both(why);
        check(what, set, Some(&notice), &[&list[0], &list[1]], &[]);
    };
    case("the outer group muted", &|e| mute(e, "Band"), band);
    let set = |e: &mut Engine| {
        mute(e, "Band");
        mute(e, "Drums");
    };
    case("both groups muted", &set, &format!("{drums} and {band}"));
    let set = |e: &mut Engine| {
        run(e, "track.vca", json!({"tracks": ["Drums"], "vca": "All"}));
        mute(e, "All");
    };
    case("a VCA on the group muted", &set, "the VCA \"All\" is muted");
    case("a Mute lane on the group", &|e| mute_lane(e, "Drums", &[(0, true)]), "the group \"Drums\" is muted by automation");
    let set = |e: &mut Engine| {
        mute(e, "Drums");
        run(e, "mix.solo", json!({"tracks": ["Drums", "Kick"], "value": true}));
        run(e, "mix.solo_safe", json!({"tracks": ["Snare"], "value": true}));
    };
    case("the muted group and a member soloed, the other solo-safe", &set, drums);
}

/// `Bass`, in no group and on no VCA, is silent when something muted shuts every path its audio takes to the
/// main mix, and what is muted is named.
#[test]
fn a_track_whose_every_path_runs_through_something_muted_is_named() {
    let case = |what: &str, set: &dyn Fn(&mut Engine), why: &str| {
        check(what, set, Some(&format!("Stem silent because {why}. Track: Bass.")), &[&format!("Bass: {why}")], &[]);
    };
    // Kick and Snare leave the group, which makes Bass the only one silent.
    let into_drums = |e: &mut Engine| {
        let drums = e.session().track_by_name("Kick").unwrap().mixer.output.clone();
        for name in ["Kick", "Snare"] {
            output(e, name, Route::Main);
            let s = e.session_mut();
            let id = s.track_by_name(name).unwrap().id;
            s.track_mut(id).unwrap().folder = None;
        }
        output(e, "Bass", drums);
    };
    let set = |e: &mut Engine| {
        into_drums(e);
        mute(e, "Drums");
    };
    case("routed into a muted group it is not in", &set, "the group \"Drums\" is muted");
    let set = |e: &mut Engine| {
        into_drums(e);
        mute(e, "Band");
    };
    case("routed into a group inside a muted group", &set, "the group \"Band\" is muted");
    let set = |e: &mut Engine| {
        into_drums(e);
        let verb = aux(e, "Verb");
        let drums = e.session().track_by_name("Drums").unwrap().id.0;
        run(e, "track.move_to_folder", json!({"tracks": ["Verb"], "folder": drums}));
        output(e, "Verb", Route::Main);
        output(e, "Bass", verb);
        mute(e, "Drums");
    };
    case("routed into an aux inside a muted group, itself routed around the group", &set, "the group \"Drums\" is muted");
    let through = |e: &mut Engine| {
        let verb = aux(e, "Verb");
        output(e, "Bass", verb);
    };
    let set = |e: &mut Engine| {
        through(e);
        mute(e, "Verb");
    };
    case("a muted aux", &set, "the aux \"Verb\" is muted");
    let set = |e: &mut Engine| {
        through(e);
        mute_lane(e, "Verb", &[(0, true)]);
    };
    case("an aux muted by its lane", &set, "the aux \"Verb\" is muted by automation");
    let set = |e: &mut Engine| {
        through(e);
        run(e, "track.vca", json!({"tracks": ["Verb"], "vca": "All"}));
        mute(e, "All");
    };
    case("an aux on a muted VCA", &set, "the VCA \"All\" is muted");
    let set = |e: &mut Engine| {
        through(e);
        let room = aux(e, "Room");
        output(e, "Verb", room);
        mute(e, "Room");
    };
    case("a muted aux behind an open one", &set, "the aux \"Room\" is muted");
    for pre in [false, true] {
        let set = |e: &mut Engine| {
            through(e);
            let room = aux(e, "Room");
            send(e, "Bass", room, pre);
            mute(e, "Verb");
            mute(e, "Room");
        };
        case("the output and a send each into a muted aux", &set, "the aux \"Verb\" is muted and the aux \"Room\" is muted");
    }
    let set = |e: &mut Engine| {
        through(e);
        let room = aux(e, "Room");
        output(e, "Room", Route::None);
        send(e, "Bass", room, false);
        mute(e, "Verb");
        mute(e, "Room");
    };
    case("a muted aux that plays into nothing beside the one that counts", &set, "the aux \"Verb\" is muted");
}

/// One path to the main mix that nothing muted shuts keeps a stem out of the notice; so does having no path
/// at all, muted or not.
#[test]
fn a_track_with_an_open_path_or_none_is_not_named() {
    let none = |what: &str, quiet: &[&str], set: &dyn Fn(&mut Engine)| check(what, set, None, &[], quiet);
    for pre in [false, true] {
        none("the output into a muted aux, a send to an open one", &[], &|e| {
            let (verb, room) = (aux(e, "Verb"), aux(e, "Room"));
            output(e, "Bass", verb);
            send(e, "Bass", room, pre);
            mute(e, "Verb");
        });
        none("a send to a muted aux, the output open", &[], &|e| {
            let verb = aux(e, "Verb");
            send(e, "Bass", verb, pre);
            mute(e, "Verb");
        });
    }
    none("a send past a muted aux from the open one before it", &[], &|e| {
        let (verb, room, hall) = (aux(e, "Verb"), aux(e, "Room"), aux(e, "Hall"));
        output(e, "Bass", verb);
        output(e, "Verb", room);
        send(e, "Verb", hall, false);
        mute(e, "Room");
    });
    none("an aux whose lane opens in the range", &[], &|e| {
        let verb = aux(e, "Verb");
        output(e, "Bass", verb);
        mute_lane(e, "Verb", &[(0, true), (2400, false)]);
    });
    none("an inactive muted aux, which passes nothing on, muted or not", &["Bass"], &|e| {
        let verb = aux(e, "Verb");
        output(e, "Bass", verb);
        mute(e, "Verb");
        run(e, "track.make_inactive", json!({"tracks": ["Verb"], "inactive": true}));
    });
    none("a member of a muted VCA that plays into nothing", &["Vocal"], &|e| {
        output(e, "Vocal", Route::None);
        mute(e, "Voices");
    });
    none("a muted aux that plays into nothing", &["Bass"], &|e| {
        let verb = aux(e, "Verb");
        output(e, "Bass", verb);
        output(e, "Verb", Route::None);
        mute(e, "Verb");
    });
}

/// Stems that are not silent for a muted group or VCA say nothing, whether they sound or not.
#[test]
fn a_track_silent_for_another_reason_or_not_silent_is_not_named() {
    let none = |what: &str, quiet: &[&str], set: &dyn Fn(&mut Engine)| check(what, set, None, &[], quiet);
    none("nothing muted", &[], &|_| {});
    none("a track's own Mute, which leaves it without a stem", &[], &|e| mute(e, "Bass"));
    none("a track's own Mute lane", &["Bass"], &|e| mute_lane(e, "Bass", &[(0, true)]));
    none("a Solo elsewhere", &[], &|e| {
        run(e, "mix.solo", json!({"tracks": ["Bass"], "value": true}));
    });
    none("a track that plays silence", &["Hush"], &|e| {
        dc(e.session_mut(), "Hush", 0.0);
    });
    none("a VCA of the track's VCA, which controls nothing", &[], &|e| mute(e, "All"));
    none("an inactive muted VCA", &[], &|e| {
        mute(e, "Voices");
        run(e, "track.make_inactive", json!({"tracks": ["Voices"], "inactive": true}));
    });
    // Kick is routed through the inactive group, which passes no audio on, muted or not.
    none("an inactive muted group", &["Kick"], &|e| {
        mute(e, "Drums");
        run(e, "track.make_inactive", json!({"tracks": ["Drums"], "inactive": true}));
    });
    none("a Mute lane that opens", &[], &|e| mute_lane(e, "Drums", &[(0, true), (2400, false)]));
    none("a Mute lane that closes", &[], &|e| mute_lane(e, "Voices", &[(0, false), (2400, true)]));
    none("a Mute lane with automation off", &[], &|e| {
        mute_lane(e, "Drums", &[(0, true)]);
        let s = e.session_mut();
        let t = s.track_by_name("Drums").unwrap().id;
        s.track_mut(t).unwrap().mixer.automation_mode = transit_model::AutomationMode::Off;
    });
}

/// A Mute lane that closes shortly before the exported range fades the stem out into it (the gate takes 5 ms,
/// whatever the sample rate), so the stem is named only from the sample the gate is shut at. At the end of the
/// range a lane may open on the sample after the last one, and not one sooner.
#[test]
fn a_stem_that_fades_at_an_edge_of_the_range_is_not_named() {
    // The group's lane is muted over [1000, 3000).
    for (rate, shut) in [(48_000, 1239), (96_000, 1479)] {
        for (start, end, named) in [(shut, 3000, true), (shut - 1, 3000, false), (1000, 3000, false), (shut, 3001, false)] {
            let what = format!("{rate} Hz, {start} to {end}");
            let dir = transit_test_support::TestDir::created("silent-stems-edge");
            let mut e = rig_at(rate);
            mute_lane(&mut e, "Drums", &[(0, false), (1000, true), (3000, false)]);
            let args = json!({"dir": dir.to_string_lossy(), "format": "wav", "bit_depth": "32f", "start": start, "end": end});
            let reply = run(&mut e, "file.bounce_stems", args);
            let kick = reply["files"].as_array().unwrap().iter().map(|f| f.as_str().unwrap()).find(|f| f.contains("Kick")).unwrap();
            let (_, audio) = transit_audio_io::decode(&std::fs::read(kick).unwrap(), Some("wav")).unwrap();
            let sounding = audio.channels.iter().flatten().filter(|v| **v != 0.0).count();
            assert_eq!(sounding == 0, named, "{what}: {sounding} samples of Kick's stem sound");
            let said = reply["silent_stems"].as_array().is_some_and(|l| l.iter().any(|x| x.as_str().unwrap().starts_with("Kick: ")));
            assert_eq!(said, named, "{what}: {reply}");
        }
    }
}

/// One notice for the whole export, however many stems: a sentence for each cause, past three tracks two
/// named and the rest counted, in the order of the track list, with every stem in the reply's list and in the engine's notices. A track
/// with its own Mute on has no stem and is in neither.
#[test]
fn many_silent_stems_are_one_notice_with_the_full_list_beside_it() {
    for cmd in COMMANDS {
        let dir = transit_test_support::TestDir::created("silent-stems-many");
        let mut e = rig();
        for name in ["Hat", "Tom", "Ride"] {
            dc(e.session_mut(), name, 0.25);
        }
        let drums = e.session().track_by_name("Drums").unwrap().id.0;
        run(&mut e, "track.move_to_folder", json!({"tracks": ["Hat", "Tom", "Ride"], "folder": drums}));
        for name in ["Drums", "Voices", "Tom"] {
            mute(&mut e, name);
        }
        let (reply, _) = export(&mut e, cmd, &dir);
        assert_eq!(
            reply["notice"],
            "Stem silent because the VCA \"Voices\" is muted. Track: Vocal. Stems silent because the group \"Drums\" is muted. Tracks: Kick, Snare and 2 more.",
            "{cmd}"
        );
        let mut list: Vec<String> = reply["silent_stems"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
        let mut said: Vec<String> =
            e.notices().events().map(|ev| format!("{}: {}", ev.subject.name(), ev.reason.trim_start_matches("Stem silent because "))).collect();
        list.sort();
        said.sort();
        let group = |name: &str| format!("{name}: the group \"Drums\" is muted");
        assert_eq!(list, [group("Hat"), group("Kick"), group("Ride"), group("Snare"), "Vocal: the VCA \"Voices\" is muted".into()], "{cmd}");
        assert_eq!(said, list, "{cmd}");
        // The next export is another occurrence, said again in full.
        assert_eq!(export(&mut e, cmd, &dir).0["notice"], reply["notice"], "{cmd}");
        assert_eq!(e.notices().events().count(), 10, "{cmd}");
    }
}

/// The DAWproject export's other notice is kept, before this one.
#[test]
fn the_notice_follows_what_the_export_already_said() {
    let dir = transit_test_support::TestDir::created("silent-stems-markers");
    let mut e = rig();
    e.session_mut().add_marker("Early", transit_model::MarkerKind::Marker, -96_000, -96_000);
    mute(&mut e, "Voices");
    let (reply, _) = export(&mut e, "file.export_dawproject", &dir);
    assert_eq!(
        reply["notice"],
        "1 marker before the export start was moved to the start. Stem silent because the VCA \"Voices\" is muted. Track: Vocal."
    );
}

/// An External Instrument in the muted group is named as left out of the offline export, which is why it
/// has no sound there; it is not named a second time for the group's Mute.
#[test]
fn an_external_instrument_left_out_is_not_named_again() {
    let dir = transit_test_support::TestDir::created("silent-stems-external");
    let mut e = rig();
    let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Synth"));
    run(&mut e, "instrument.external", json!({"track": t.0, "port": {"backend": "winmm", "name": "SYNTH"}, "return": "In 1"}));
    let drums = e.session().track_by_name("Drums").unwrap().id.0;
    run(&mut e, "track.move_to_folder", json!({"tracks": ["Synth"], "folder": drums}));
    mute(&mut e, "Drums");
    let args = json!({"dir": dir.to_string_lossy(), "start": 0, "end": LEN, "without_external": true});
    let reply = run(&mut e, "file.bounce_stems", args);
    assert_eq!(reply["left_out"], json!(["Synth"]));
    assert_eq!(reply["files"].as_array().unwrap().len(), 5, "Synth's file is written: {reply}");
    assert_eq!(reply["notice"], "Stems silent because the group \"Drums\" is muted. Tracks: Kick, Snare.");
}
