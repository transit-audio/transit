//! The maintainer's VCA ruling of 2026-12-14 (#818; ADR 0058 decision 6, amended 2026-12-14),
//! through the commands the mixer and the track list run: a VCA's Mute silences every member it
//! controls whatever their routing and whatever is soloed (2026-12-22: a group's own Mute likewise); deactivating a VCA (`track.make_inactive`) ends its control
//! without writing any member's state, and reactivating it, or Undo, restores that control exactly.
//! What is heard is rendered and compared bit for bit with the session the rule says it equals.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::json;
use std::path::PathBuf;
use transit_audio_io::{AudioBuffer, FileFormat};
use transit_engine::Engine;
use transit_model::{AutoParam, AutomationLane, ChannelFormat, Clip, ClipContent, Route, Session, Track, TrackId, TrackKind};
use transit_time::Range;

const LEN: usize = 4800;

/// A stereo audio track playing `level` on both channels for `LEN` samples into the main mix.
fn dc(s: &mut Session, name: &str, level: f32) -> TrackId {
    let src =
        transit_engine::io::add_source(s, name, AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; LEN]; 2] }, None, FileFormat::Wav);
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some(name));
    let clip = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, name, src, 0, 0, LEN as i64));
    t
}

/// `Alpha` (0.5) and `Beta` (0.125) grouped by the commands into `Group 1`; Beta's output moved to
/// the main mix (around the group) by `track.output`; `Outside` (0.25); a VCA `V` made by
/// `track.new` and assigned to the group by `track.vca`. Returns the engine and the ids.
fn rig() -> (Engine, [TrackId; 5]) {
    let mut s = Session::default();
    let a = dc(&mut s, "Alpha", 0.5);
    let b = dc(&mut s, "Beta", 0.125);
    let x = dc(&mut s, "Outside", 0.25);
    let mut e = Engine::new(s);
    let r = e.execute("track.new", &json!({"kind": "folder", "name": "Group 1"})).unwrap();
    let g = TrackId(r["tracks"][0].as_u64().unwrap());
    e.execute("track.move_to_folder", &json!({"tracks": [a.0, b.0], "folder": g.0})).unwrap();
    e.execute("track.output", &json!({"tracks": [b.0], "output": "main"})).unwrap();
    assert_eq!(e.session().track(b).unwrap().mixer.output, Route::Main, "Beta goes around the group");
    assert_eq!(e.session().track(b).unwrap().folder, Some(g), "and is still its member");
    let r = e.execute("track.new", &json!({"kind": "vca", "name": "VCA 1"})).unwrap();
    let v = TrackId(r["tracks"][0].as_u64().unwrap());
    e.execute("track.vca", &json!({"tracks": [g.0], "vca": v.0})).unwrap();
    (e, [a, b, x, g, v])
}

fn bounce(s: &Session) -> Vec<Vec<f32>> {
    transit_mix::render_range(s, Range::new(0, LEN as i64), 512)
}

fn same(what: &str, got: &[Vec<f32>], want: &[Vec<f32>]) {
    assert_eq!(got.len(), want.len(), "{what}: channels");
    for (c, (g, w)) in got.iter().zip(want).enumerate() {
        if let Some(n) = g.iter().zip(w).position(|(p, q)| p.to_bits() != q.to_bits()) {
            panic!("{what}: channel {c} sample {n}: got {}, want {} (sample 2000: got {}, want {})", g[n], w[n], g[2000], w[2000]);
        }
    }
}

fn run(e: &mut Engine, cmd: &str, args: serde_json::Value) {
    e.execute(cmd, &args).unwrap_or_else(|err| panic!("{cmd}: {err}"));
}

/// The VCA's S and M pressed by the commands, M first with nothing soloed: Beta, routed around the
/// group, is silent with the group's strip; no member's own Solo or Mute is written; releasing both restores the mix.
#[test]
fn a_vcas_solo_and_mute_from_the_commands_silence_a_member_routed_around_its_group() {
    let (mut e, [a, b, x, _, v]) = rig();
    let before = bounce(e.session());
    let mut plain = e.session().clone();
    for t in [a, b] {
        plain.track_mut(t).unwrap().mixer.mute = true;
    }
    run(&mut e, "mix.mute", json!({"tracks": [v.0], "value": true}));
    same("V muted, nothing soloed: Outside alone", &bounce(e.session()), &bounce(&plain));
    run(&mut e, "mix.solo", json!({"tracks": [v.0], "value": true}));
    let got = bounce(e.session());
    assert!(got.iter().flatten().all(|s| s.to_bits() == 0), "V soloed and muted: silence, peak {}", got[0][2000]);
    let own = |e: &Engine, t: TrackId| (e.session().track(t).unwrap().mixer.solo, e.session().track(t).unwrap().mixer.mute);
    for t in [a, b, x] {
        assert_eq!(own(&e, t), (false, false), "no member's own Solo or Mute is written");
    }
    run(&mut e, "mix.solo", json!({"tracks": [v.0], "value": false}));
    run(&mut e, "mix.mute", json!({"tracks": [v.0], "value": false}));
    same("released", &bounce(e.session()), &before);
}

/// The group's own M pressed by the command, with a member in every state of its own: each keeps its
/// Mute, Solo and solo-safe as stored, both are silent, and releasing the group restores the mix.
#[test]
fn a_groups_mute_from_the_command_silences_a_member_routed_around_it_and_writes_no_member() {
    let (mut e, [a, b, x, g, _]) = rig();
    run(&mut e, "mix.solo_safe", json!({"tracks": [b.0], "value": true}));
    let before = bounce(e.session());
    let mut plain = e.session().clone();
    for t in [a, b] {
        plain.track_mut(t).unwrap().mixer.mute = true;
    }
    let stored = others(e.session(), g);
    run(&mut e, "mix.mute", json!({"tracks": [g.0], "value": true}));
    same("Group 1 muted: Outside alone", &bounce(e.session()), &bounce(&plain));
    assert_eq!(others(e.session(), g), stored, "the group's Mute writes no other track");
    run(&mut e, "mix.mute", json!({"tracks": [g.0], "value": false}));
    same("released", &bounce(e.session()), &before);
    // Another track soloed: Beta is solo-safe and plays beside it, until the group is muted.
    run(&mut e, "mix.solo", json!({"tracks": [x.0], "value": true}));
    let mut without_alpha = e.session().clone();
    without_alpha.track_mut(x).unwrap().mixer.solo = false;
    without_alpha.track_mut(a).unwrap().mixer.mute = true;
    same("Outside soloed, Beta solo-safe", &bounce(e.session()), &bounce(&without_alpha));
    run(&mut e, "mix.mute", json!({"tracks": [g.0], "value": true}));
    same("and the group muted", &bounce(e.session()), &bounce(&plain));
}

/// The M button written into automation (Write to All Enabled) and released: over the range the lane
/// silences every track the button did, at rest bit for bit the button's render, and outside it every
/// track plays. For the group's M and for the VCA's: Beta, routed around the group, follows both.
#[test]
fn a_mute_written_to_automation_silences_what_the_button_silenced() {
    for by_vca in [false, true] {
        let (mut e, [_, _, _, g, v]) = rig();
        let on = if by_vca { v } else { g };
        let write = |e: &mut Engine, start: usize, end: usize| {
            run(e, "automation.write_to_all", json!({"tracks": [on.0], "start": start, "end": end}));
        };
        // An open lane over the song first: Write to All Enabled holds what it writes past an empty lane.
        write(&mut e, 0, LEN);
        let open = bounce(e.session());
        run(&mut e, "mix.mute", json!({"tracks": [on.0], "value": true}));
        let pressed = bounce(e.session());
        write(&mut e, 1000, 3000);
        run(&mut e, "mix.mute", json!({"tracks": [on.0], "value": false}));
        let got = bounce(e.session());
        assert!(open[0][2000] > pressed[0][2000] + 0.5, "the button is heard: {} against {}", pressed[0][2000], open[0][2000]);
        // The switch ramps over 240 samples after each edge.
        for (from, to, want) in [(0, 1000, &open), (1240, 3001, &pressed), (3241, LEN, &open)] {
            for (c, (g, w)) in got.iter().zip(want).enumerate() {
                let first = (from..to).find(|&n| g[n].to_bits() != w[n].to_bits());
                assert_eq!(first, None, "by the VCA {by_vca}, channel {c}, samples {from} to {to}");
            }
        }
    }
}

/// Every track but `v`, as stored.
fn others(s: &Session, v: TrackId) -> Vec<Track> {
    s.tracks.iter().filter(|t| t.id != v).cloned().collect()
}

/// Deactivating a VCA at -6 dB, muted, with Alpha also assigned to it directly: every member plays
/// as with no VCA at all; no other track's stored state changes (each member's own Mute, Solo,
/// solo-safe, level, VCA assignment and Volume lane); the VCA keeps its own configuration; Undo,
/// Redo and reactivating restore exactly what was heard and stored.
#[test]
fn deactivating_a_vca_ends_its_control_and_reactivating_or_undo_restores_it_without_touching_any_member() {
    let (mut e, [a, b, x, _, v]) = rig();
    run(&mut e, "track.vca", json!({"tracks": [a.0], "vca": v.0}));
    run(&mut e, "mix.volume", json!({"tracks": [v.0], "db": -6.0}));
    // The members' own state, set by their own commands (and a Volume lane on Alpha): Outside
    // solo-safe, Alpha at -3 dB, Beta's own Mute on.
    run(&mut e, "mix.solo_safe", json!({"tracks": [x.0], "value": true}));
    run(&mut e, "mix.volume", json!({"tracks": [a.0], "db": -3.0}));
    let mut lane = AutomationLane::new(AutoParam::Volume);
    let point = |at: i64, value: f32| transit_model::AutomationPoint { at, value };
    lane.points = vec![point(0, -3.0), point(LEN as i64, -9.0)];
    e.session_mut().track_mut(a).unwrap().automation.push(lane);
    run(&mut e, "mix.mute", json!({"tracks": [b.0], "value": true}));
    let level_only = bounce(e.session());
    let mut unassigned = e.session().clone();
    for t in &mut unassigned.tracks {
        if t.mixer.vca == Some(v.0) {
            t.mixer.vca = None;
        }
    }
    let free = bounce(&unassigned);
    assert!(level_only[0][100] < free[0][100] - 0.1, "V's -6 dB applies while it is active: {} against {}", level_only[0][100], free[0][100]);
    run(&mut e, "mix.mute", json!({"tracks": [v.0], "value": true}));
    let active = bounce(e.session());
    unassigned.track_mut(a).unwrap().mixer.mute = true;
    same("V muted: Alpha (on V) and the group's strip closed; Beta's own Mute; Outside plays", &active, &bounce(&unassigned));
    let (stored, vca) = (others(e.session(), v), e.session().track(v).unwrap().clone());
    run(&mut e, "track.make_inactive", json!({"tracks": [v.0], "inactive": true}));
    assert_eq!(others(e.session(), v), stored, "deactivating writes no other track");
    let mut kept = vca.clone();
    kept.inactive = true;
    assert_eq!(e.session().track(v).unwrap(), &kept, "the VCA keeps its level, Mute and assignments");
    same("V inactive: as with no VCA", &bounce(e.session()), &free);
    run(&mut e, "edit.undo", json!({}));
    assert_eq!(others(e.session(), v), stored, "Undo writes no other track");
    assert_eq!(e.session().track(v).unwrap(), &vca, "Undo restores the VCA");
    same("undone", &bounce(e.session()), &active);
    run(&mut e, "edit.redo", json!({}));
    assert_eq!(others(e.session(), v), stored, "Redo writes no other track");
    same("redone", &bounce(e.session()), &free);
    run(&mut e, "track.make_inactive", json!({"tracks": [v.0], "inactive": false}));
    assert_eq!(others(e.session(), v), stored, "reactivating writes no other track");
    assert_eq!(e.session().track(v).unwrap(), &vca, "reactivated: the VCA as it was");
    same("reactivated", &bounce(e.session()), &active);
}

/// A member's own Solo is held while its VCA goes inactive and active again: Beta soloed, routed
/// around the group whose VCA is muted, is silent under the VCA, heard alone while the VCA is
/// inactive, and silent again; its Solo button stays on throughout.
#[test]
fn a_members_own_solo_is_held_while_its_vca_is_deactivated_and_reactivated() {
    let (mut e, [a, b, x, _, v]) = rig();
    run(&mut e, "mix.mute", json!({"tracks": [v.0], "value": true}));
    run(&mut e, "mix.solo", json!({"tracks": [b.0], "value": true}));
    let own = |e: &Engine| e.session().track(b).unwrap().mixer.solo;
    let silent = |e: &Engine, what: &str| {
        let got = bounce(e.session());
        assert!(own(e), "{what}: Beta's own Solo is on");
        assert!(got.iter().flatten().all(|s| s.to_bits() == 0), "{what}: silence, got {}", got[0][2000]);
    };
    silent(&e, "V muted, Beta soloed");
    run(&mut e, "track.make_inactive", json!({"tracks": [v.0], "inactive": true}));
    let mut alone = e.session().clone();
    for t in [a, x] {
        alone.track_mut(t).unwrap().mixer.mute = true;
    }
    assert!(own(&e), "V inactive: Beta's own Solo is on");
    let heard = bounce(e.session());
    assert!((heard[0][2000] - 0.125).abs() < 1e-4, "V inactive: Beta alone, got {}", heard[0][2000]);
    same("V inactive: Beta alone", &heard, &bounce(&alone));
    run(&mut e, "track.make_inactive", json!({"tracks": [v.0], "inactive": false}));
    silent(&e, "V active again");
}

/// A session saved with an inactive VCA and members holding their own state opens the same: the VCA
/// inactive with its level, Mute and assignments, each member's own Mute, Solo, solo-safe and level;
/// it sounds the same, and reactivating the VCA in it restores the control it had.
#[test]
fn an_inactive_vca_and_its_members_own_state_survive_save_and_open() {
    let (mut e, [a, b, x, g, v]) = rig();
    run(&mut e, "track.vca", json!({"tracks": [a.0, b.0, x.0], "vca": v.0}));
    run(&mut e, "mix.volume", json!({"tracks": [v.0], "db": -6.0}));
    run(&mut e, "mix.volume", json!({"tracks": [a.0], "db": -3.0}));
    run(&mut e, "mix.solo", json!({"tracks": [a.0], "value": true}));
    run(&mut e, "mix.mute", json!({"tracks": [b.0], "value": true}));
    run(&mut e, "mix.solo_safe", json!({"tracks": [x.0], "value": true}));
    let active = bounce(e.session());
    run(&mut e, "track.make_inactive", json!({"tracks": [v.0], "inactive": true}));
    let inactive = bounce(e.session());
    assert!(inactive[0][2000] > active[0][2000] + 0.1, "V's -6 dB applies only while active: {} against {}", active[0][2000], inactive[0][2000]);
    let dir = scratch("vca-inactive-session");
    let path = dir.join("vca.transit");
    transit_engine::io::save_session(&mut e, path.to_str().unwrap()).unwrap();
    let mut back = Engine::new(Session::default());
    let missing = transit_engine::io::open_session(&mut back, path.to_str().unwrap()).unwrap();
    assert!(missing.is_empty(), "{missing:?}");
    for t in [a, b, x, g, v] {
        let (was, is) = (e.session().track(t).unwrap(), back.session().track(t).unwrap());
        assert_eq!((&is.mixer, is.inactive, is.folder), (&was.mixer, was.inactive, was.folder), "{}", was.name);
    }
    let vca = back.session().track(v).unwrap();
    assert!(vca.inactive && vca.mixer.volume_db == -6.0, "the VCA is inactive at its own level");
    let state = |t: TrackId| {
        let m = &back.session().track(t).unwrap().mixer;
        (m.vca, m.volume_db, m.mute, m.solo, m.solo_safe)
    };
    assert_eq!(state(a), (Some(v.0), -3.0, false, true, false), "Alpha");
    assert_eq!(state(b), (Some(v.0), 0.0, true, false, false), "Beta");
    assert_eq!(state(x), (Some(v.0), 0.0, false, false, true), "Outside");
    same("opened, V inactive", &bounce(back.session()), &inactive);
    run(&mut back, "track.make_inactive", json!({"tracks": [v.0], "inactive": false}));
    same("opened, V active again", &bounce(back.session()), &active);
}

fn scratch(name: &str) -> transit_test_support::TestDir {
    transit_test_support::TestDir::created(name)
}

fn by_name(result: &serde_json::Value, name: &str) -> PathBuf {
    let files: Vec<PathBuf> = result["files"].as_array().unwrap().iter().map(|v| PathBuf::from(v.as_str().unwrap())).collect();
    files.iter().find(|p| p.file_name().unwrap().to_string_lossy().contains(name)).cloned().unwrap_or_else(|| panic!("a stem for {name}: {files:?}"))
}

fn left_at(path: &std::path::Path, n: usize) -> f32 {
    let (_, audio) = transit_audio_io::decode(&std::fs::read(path).unwrap(), Some("wav")).unwrap();
    audio.channels[0][n]
}

/// A member's stem does not carry an inactive VCA's level on any stem path: the consolidated
/// bounce clears every track's inactive flag to keep material, but a VCA has none.
#[test]
fn a_members_stem_ignores_an_inactive_vca_on_every_stem_path() {
    let (mut e, [a, ..]) = rig();
    run(&mut e, "track.vca", json!({"tracks": [a.0], "vca": null}));
    let r = e.execute("track.new", &json!({"kind": "vca", "name": "VCA 2"})).unwrap();
    let w = TrackId(r["tracks"][0].as_u64().unwrap());
    run(&mut e, "track.vca", json!({"tracks": [a.0], "vca": w.0}));
    run(&mut e, "mix.volume", json!({"tracks": [w.0], "db": -6.0}));
    run(&mut e, "track.make_inactive", json!({"tracks": [w.0], "inactive": true}));
    let check = |what: &str, alpha: f32| {
        assert!((alpha - 0.5).abs() < 1e-4, "{what}: Alpha's stem is {alpha}, want 0.5 (the inactive VCA's -6 dB not applied)")
    };
    let dir = scratch("vca-inactive-stems");
    let args = json!({"dir": dir.to_string_lossy(), "format": "wav", "bit_depth": "32f", "start": 0, "end": LEN});
    let r = e.execute("file.bounce_stems", &args).unwrap();
    check("file.bounce_stems", left_at(&by_name(&r, "Alpha"), 2000));
    let dir = scratch("vca-inactive-consolidated");
    let args = json!({"dir": dir.to_string_lossy(), "format": "wav", "bit_depth": "32f", "dither": false});
    let r = e.execute("file.bounce_consolidated", &args).unwrap();
    check("file.bounce_consolidated", left_at(&by_name(&r, "Alpha"), 2000));
    let dir = scratch("vca-inactive-dawproject");
    let path = dir.join("vca.dawproject");
    e.execute("file.export_dawproject", &json!({"path": path.to_string_lossy()})).unwrap();
    let s = e.session();
    let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    use std::io::Read as _;
    let i = s.track_index(a).unwrap();
    let mut bytes = Vec::new();
    archive.by_name(&format!("audio/track-{i}.wav")).unwrap().read_to_end(&mut bytes).unwrap();
    check("file.export_dawproject", transit_audio_io::decode(&bytes, Some("wav")).unwrap().1.channels[0][2000]);
}

/// A freeze, and a Bounce in Place onto a new track, sound as the track did under its VCA: the print
/// is at unity, so the VCA must reach the printed audio once. The frozen track keeps its VCA, and a
/// new track takes the source's with its fader, output and sends; a muted VCA still mutes both.
#[test]
fn a_frozen_or_bounced_track_on_a_vca_sounds_as_it_did() {
    for cmd in ["track.freeze", "track.bounce"] {
        for muted in [false, true] {
            let (mut e, [a, _, _, _, v]) = rig();
            run(&mut e, "track.vca", json!({"tracks": [a.0], "vca": v.0}));
            run(&mut e, "mix.volume", json!({"tracks": [v.0], "db": -6.0}));
            run(&mut e, "mix.mute", json!({"tracks": [v.0], "value": muted}));
            let before = bounce(e.session())[0][2000];
            run(&mut e, cmd, json!({"tracks": [a.0]}));
            let after = bounce(e.session())[0][2000];
            assert!((after - before).abs() < 1e-4, "{cmd}, VCA muted {muted}: {after} after, {before} before");
        }
    }
}

/// A freeze, and a Bounce in Place onto a new track, taken while the track's group is muted (its own
/// Mute, or its VCA's) hold the track: silent while the Mute is on, as the track was, and playing as it
/// did once the Mute is released.
#[test]
fn a_track_frozen_or_bounced_inside_a_muted_group_plays_when_the_group_is_released() {
    for cmd in ["track.freeze", "track.bounce"] {
        for by_vca in [false, true] {
            // Alpha goes through the group, Beta around it.
            for around in [false, true] {
                for automated in [false, true] {
                    let (mut e, [a, b, _, g, v]) = rig();
                    let (t, muted) = (if around { b } else { a }, if by_vca { v } else { g });
                    let what = format!("{cmd}, around the group {around}, muted by the VCA {by_vca}, by its Mute lane {automated}");
                    let playing = bounce(e.session())[0][2000];
                    let set = |e: &mut Engine, on: bool| {
                        if automated {
                            hold(e, muted, AutoParam::Mute, on.then_some(1.0));
                        } else {
                            run(e, "mix.mute", json!({"tracks": [muted.0], "value": on}));
                        }
                    };
                    set(&mut e, true);
                    let silent = bounce(e.session())[0][2000];
                    assert!(silent < playing - 0.6, "{what}: both members are silent under the Mute: {silent} against {playing}");
                    run(&mut e, cmd, json!({"tracks": [t.0]}));
                    let after = bounce(e.session())[0][2000];
                    assert!((after - silent).abs() < 1e-4, "{what}: {after} after, {silent} before");
                    set(&mut e, false);
                    let released = bounce(e.session())[0][2000];
                    assert!((released - playing).abs() < 1e-4, "{what}: {released} released, {playing} before the Mute");
                }
            }
        }
    }
}

/// Holds `param` of `t` at `value` over the whole song by its lane, or removes the lane.
fn hold(e: &mut Engine, t: TrackId, param: AutoParam, value: Option<f32>) {
    let tr = e.session_mut().track_mut(t).unwrap();
    tr.automation.retain(|l| l.param != param);
    if let Some(v) = value {
        let mut lane = AutomationLane::new(param);
        lane.set_point(0, v);
        tr.automation.push(lane);
    }
}

/// A VCA's level written as automation is its level set by hand: at a member's fader and at its group's,
/// in the mix bit for bit, in a frozen and a bounced member, and in the stems of both stem commands.
#[test]
fn a_vcas_level_by_automation_is_its_level_by_hand_in_the_mix_prints_and_stems() {
    // Alpha on the VCA itself, or only its group.
    for direct in [false, true] {
        let made = |automated: bool| {
            let (mut e, [a, _, _, g, v]) = rig();
            if direct {
                run(&mut e, "track.vca", json!({"tracks": [a.0], "vca": v.0}));
                run(&mut e, "track.vca", json!({"tracks": [g.0], "vca": null}));
            }
            if automated {
                hold(&mut e, v, AutoParam::Volume, Some(-6.0));
            } else {
                run(&mut e, "mix.volume", json!({"tracks": [v.0], "db": -6.0}));
            }
            (e, a)
        };
        let (mut hand, _) = made(false);
        let (mut lane, _) = made(true);
        let want = bounce(hand.session());
        assert!(want[0][2000] < bounce(rig().0.session())[0][2000] - 0.2, "the level is heard");
        same(&format!("the mix, Alpha on the VCA {direct}"), &bounce(lane.session()), &want);
        for cmd in ["track.freeze", "track.bounce"] {
            let printed = |automated: bool| {
                let (mut e, a) = made(automated);
                run(&mut e, cmd, json!({"tracks": [a.0]}));
                bounce(e.session())
            };
            same(&format!("{cmd}, Alpha on the VCA {direct}"), &printed(true), &printed(false));
        }
        for cmd in ["file.bounce_stems", "file.bounce_consolidated"] {
            let stem = |e: &mut Engine, name: &str| {
                let dir = scratch(&format!("vca-level-{direct}-{name}"));
                let mut args = json!({"dir": dir.to_string_lossy(), "format": "wav", "bit_depth": "32f", "dither": false});
                if cmd == "file.bounce_stems" {
                    args["start"] = json!(0);
                    args["end"] = json!(LEN);
                }
                let r = e.execute(cmd, &args).unwrap();
                left_at(&by_name(&r, "Alpha"), 2000)
            };
            let (by_hand, by_lane) = (stem(&mut hand, "hand"), stem(&mut lane, "lane"));
            assert_eq!(by_lane, by_hand, "{cmd}, Alpha on the VCA {direct}");
            assert!((by_hand - 0.5 * transit_dsp::db_to_gain(-6.0)).abs() < 1e-4, "{cmd}: the stem carries the level: {by_hand}");
        }
    }
}

/// The rig with what a doubled pass through the group would show: a -6 dB gain insert on the group,
/// the group at -3 dB, Beta at -2 dB.
fn processed_rig() -> (Engine, [TrackId; 5]) {
    let (mut e, ids) = rig();
    let [_, b, _, g, _] = ids;
    let group = e.session_mut().track_mut(g).unwrap();
    let mut gain = transit_model::Insert::new("gain");
    gain.params.insert("gain".into(), -6.0);
    group.mixer.inserts[0] = Some(gain);
    group.mixer.volume_db = -3.0;
    e.session_mut().track_mut(b).unwrap().mixer.volume_db = -2.0;
    (e, ids)
}

/// The one new track of a `track.bounce` or `track.commit` of `t`.
fn bounced(e: &mut Engine, cmd: &str, t: TrackId) -> TrackId {
    let r = e.execute(cmd, &json!({"tracks": [t.0]})).unwrap_or_else(|err| panic!("{cmd}: {err}"));
    TrackId(r["tracks"][0].as_u64().unwrap())
}

/// A Bounce in Place or Commit onto a new track stays in the source's group (approved 2026-12-22, #818):
/// the new track is a member as the source was, directly below it, with the source's own output, so the
/// session sounds the same sample for sample, muted (the group's Mute, or its VCA's) and released. The
/// print is the track before its fader, without the group's insert and level: Alpha, routed through the
/// group, passes them once, and Beta, routed around it, never.
#[test]
fn a_bounce_onto_a_new_track_stays_in_the_group_and_passes_its_processing_once() {
    for cmd in ["track.bounce", "track.commit"] {
        for around in [false, true] {
            for by_vca in [false, true] {
                let (mut e, [a, b, _, g, v]) = processed_rig();
                let (t, muted) = (if around { b } else { a }, if by_vca { v } else { g });
                let what = format!("{cmd}, around the group {around}, muted by the VCA {by_vca}");
                let playing = bounce(e.session());
                run(&mut e, "mix.mute", json!({"tracks": [muted.0], "value": true}));
                let silent = bounce(e.session());
                assert!(silent[0][2000] < playing[0][2000] - 0.05, "{what}: the Mute is heard");
                let nt = bounced(&mut e, cmd, t);
                let s = e.session();
                let (source, print) = (s.track(t).unwrap(), s.track(nt).unwrap());
                assert_eq!((print.folder, &print.mixer.output), (Some(g), &source.mixer.output), "{what}: the group and the output");
                assert_eq!(s.track_index(nt), s.track_index(t).map(|i| i + 1), "{what}: directly below its source");
                let ClipContent::Audio { source: file, .. } = print.clips()[0].content else { panic!("{what}: an audio clip") };
                let level = if around { 0.125 } else { 0.5 };
                assert_eq!(s.pool.get(file).unwrap().buffer.channels[0][2000], level, "{what}: the print holds no level and no group insert");
                same(&format!("{what}: muted"), &bounce(s), &silent);
                run(&mut e, "mix.mute", json!({"tracks": [muted.0], "value": false}));
                same(&format!("{what}: released"), &bounce(e.session()), &playing);
            }
        }
    }
}

/// The new track answers the group's Solo as its source did, and one Undo takes the track and its
/// membership away together, the source's Mute with them.
#[test]
fn a_bounced_member_joins_the_groups_solo_and_undo_removes_it_in_one_step() {
    let (mut e, [_, b, _, g, _]) = processed_rig();
    let mut soloed = e.session().clone();
    soloed.track_mut(g).unwrap().mixer.solo = true;
    let want = bounce(&soloed);
    let (stored, steps) = (e.session().tracks.clone(), e.undo_history().len());
    let nt = bounced(&mut e, "track.bounce", b);
    assert_eq!(e.undo_history().len(), steps + 1, "one step");
    let mut soloed = e.session().clone();
    soloed.track_mut(g).unwrap().mixer.solo = true;
    same("the group soloed", &bounce(&soloed), &want);
    run(&mut e, "edit.undo", json!({}));
    assert!(e.session().track(nt).is_none(), "the new track is gone");
    assert_eq!(e.session().tracks, stored, "every other track as it was");
}

/// A bounce onto an existing track leaves that track where it is: its folder, its output and its level
/// are its own.
#[test]
fn a_bounce_onto_an_existing_track_does_not_move_it_into_the_group() {
    let (mut e, [_, b, x, _, _]) = processed_rig();
    let before = e.session().track(x).unwrap().clone();
    run(&mut e, "track.bounce", json!({"tracks": [b.0], "destination": x.0}));
    let after = e.session().track(x).unwrap();
    assert_eq!((after.folder, &after.mixer), (None, &before.mixer));
}

/// What is muted in a [`stem_rig`]: nothing, the VCA `V`, or the group `Inner` by its own Mute, by the
/// button or, with `Lane`, by a Mute lane over the whole song.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Muted {
    Nothing,
    V,
    Inner,
    VLane,
    InnerLane,
}

/// Groups and VCAs with every way a member can meet a Mute, nothing soloed: `Outer` (on `V`) holds
/// `Inner`, `Gamma` (0.25, routed around, also on `W` at -6 dB), `Delta` (0.0625, through Outer) and the
/// aux `Room` (routed around); `Inner` holds `Alpha` (0.5, through both groups) and `Beta` (0.125,
/// routed around both). `Kappa` (0.03125) is on V directly; `Outside` (0.015625) also sends to Room at
/// 0 dB. W is itself assigned to V, which is not followed (one level). Returns the engine and each
/// track with its name and what it adds to the mix under `muted`: a Mute silences every member of what
/// it is on, whatever its routing.
fn stem_rig(muted: Muted) -> (Engine, [(TrackId, &'static str, f32); 6]) {
    let mut s = Session::default();
    let a = dc(&mut s, "Alpha", 0.5);
    let b = dc(&mut s, "Beta", 0.125);
    let c = dc(&mut s, "Gamma", 0.25);
    let d = dc(&mut s, "Delta", 0.0625);
    let k = dc(&mut s, "Kappa", 0.03125);
    let o = dc(&mut s, "Outside", 0.015_625);
    let mut e = Engine::new(s);
    let made = |e: &mut Engine, kind: &str, name: &str| {
        let r = e.execute("track.new", &json!({"kind": kind, "name": name})).unwrap();
        TrackId(r["tracks"][0].as_u64().unwrap())
    };
    let outer = made(&mut e, "folder", "Outer");
    let inner = made(&mut e, "folder", "Inner");
    run(&mut e, "track.move_to_folder", json!({"tracks": [a.0, b.0], "folder": inner.0}));
    run(&mut e, "track.move_to_folder", json!({"tracks": [inner.0, c.0, d.0], "folder": outer.0}));
    run(&mut e, "track.output", json!({"tracks": [b.0, c.0], "output": "main"}));
    let v = made(&mut e, "vca", "V");
    let w = made(&mut e, "vca", "W");
    run(&mut e, "track.vca", json!({"tracks": [outer.0, k.0, w.0], "vca": v.0}));
    run(&mut e, "track.vca", json!({"tracks": [c.0], "vca": w.0}));
    run(&mut e, "mix.volume", json!({"tracks": [w.0], "db": -6.0}));
    match muted {
        Muted::Nothing => {}
        Muted::V => run(&mut e, "mix.mute", json!({"tracks": [v.0], "value": true})),
        Muted::Inner => run(&mut e, "mix.mute", json!({"tracks": [inner.0], "value": true})),
        Muted::VLane => hold(&mut e, v, AutoParam::Mute, Some(1.0)),
        Muted::InnerLane => hold(&mut e, inner, AutoParam::Mute, Some(1.0)),
    }
    let s = e.session_mut();
    let bus = s.add_bus("Room In", ChannelFormat::Stereo);
    let room = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Room"));
    let aux = s.track_mut(room).unwrap();
    aux.mixer.input = Route::Bus(bus);
    aux.mixer.output = Route::Main;
    aux.folder = Some(outer);
    let mut send = transit_model::SendSlot::new(Route::Bus(bus));
    send.level_db = 0.0;
    s.track_mut(o).unwrap().mixer.sends[0] = Some(send);
    assert_eq!(s.track(inner).unwrap().folder, Some(outer), "Inner is nested");
    let gamma = 0.25 * transit_dsp::db_to_gain(-6.0);
    let [alpha, beta, gamma, delta, kappa, outside] = match muted {
        Muted::Nothing => [0.5, 0.125, gamma, 0.0625, 0.031_25, 0.031_25],
        // Outside keeps its own output; Room, a member of Outer, is silent.
        Muted::V | Muted::VLane => [0.0, 0.0, 0.0, 0.0, 0.0, 0.015_625],
        Muted::Inner | Muted::InnerLane => [0.0, 0.0, gamma, 0.0625, 0.031_25, 0.031_25],
    };
    let tracks = [(a, "Alpha", alpha), (b, "Beta", beta), (c, "Gamma", gamma), (d, "Delta", delta), (k, "Kappa", kappa), (o, "Outside", outside)];
    (e, tracks)
}

/// `stem` holds what the track adds to the mix as heard with nothing soloed: the mix less the mix
/// with that track's own Mute on.
fn check_stem(what: &str, e: &Engine, (t, name, adds): (TrackId, &str, f32), stem: f32) {
    let mut without = e.session().clone();
    without.track_mut(t).unwrap().mixer.mute = true;
    let heard = bounce(e.session())[0][2000] - bounce(&without)[0][2000];
    assert!((heard - adds).abs() < 1e-4, "{name} adds {heard} to the mix, want {adds}");
    assert!((stem - heard).abs() < 1e-4, "{what}: {name}'s stem is {stem}, and it adds {heard} to the mix");
}

/// Export Stems: a stem holds what its track adds to the mix, silence for a member of a muted group
/// wherever its output goes.
#[test]
fn export_stems_hold_what_each_track_adds_to_the_mix_under_a_muted_group_or_vca() {
    for muted in [Muted::Nothing, Muted::V, Muted::Inner, Muted::VLane, Muted::InnerLane] {
        let (mut e, tracks) = stem_rig(muted);
        let dir = scratch(&format!("muted-stems-{muted:?}"));
        let args = json!({"dir": dir.to_string_lossy(), "format": "wav", "bit_depth": "32f", "start": 0, "end": LEN});
        let r = e.execute("file.bounce_stems", &args).unwrap();
        for x in tracks {
            check_stem(&format!("file.bounce_stems, muted: {muted:?}"), &e, x, left_at(&by_name(&r, x.1), 2000));
        }
    }
}

/// The DAWproject export's stems, the same.
#[test]
fn dawproject_stems_hold_what_each_track_adds_to_the_mix_under_a_muted_group_or_vca() {
    for muted in [Muted::Nothing, Muted::V, Muted::Inner, Muted::VLane, Muted::InnerLane] {
        let (mut e, tracks) = stem_rig(muted);
        let dir = scratch(&format!("muted-dawproject-{muted:?}"));
        let path = dir.join("muted.dawproject");
        e.execute("file.export_dawproject", &json!({"path": path.to_string_lossy()})).unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        for x in tracks {
            use std::io::Read as _;
            let i = e.session().track_index(x.0).unwrap();
            let mut bytes = Vec::new();
            archive.by_name(&format!("audio/track-{i}.wav")).unwrap().read_to_end(&mut bytes).unwrap();
            let stem = transit_audio_io::decode(&bytes, Some("wav")).unwrap().1.channels[0][2000];
            check_stem(&format!("file.export_dawproject, muted: {muted:?}"), &e, x, stem);
        }
    }
}
