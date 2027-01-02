#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! A long take streamed from disk, and the followed port away: what the master's Start finds of
//! the take when the port is back. Through the real host frame loop beside the real callback and
//! the real ingress worker, on the fake port. The disk source is pumped by the test after every
//! step, in place of the streaming thread, so nothing here waits on a clock.
//!
//! The take is primed for the master's Start place while transit is stopped. With the port away
//! no tempo is shown, and once it is back none is measured before the master's first Clocks, so
//! the priming goes by the last tempo the source was tracked at.
use super::app_follow_tests::START;
use super::app_sync_tests::{Rig, port_json_of};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use transit_midi_io::PortKey;
use transit_midi_io::fake::Fake;
use transit_model::disk::{DiskFile, DiskSource, Opener};
use transit_model::midi_sync::{SyncMode, SyncPort};

/// Forty seconds of a take at 48 kHz.
const TAKE: u64 = 1_920_000;
/// Where the take starts in the session: after where transit is stopped in these tests, so only
/// the priming for the Start place reaches it.
const TAKE_AT: i64 = 900_000;
/// The cycle set while the port is away: its start is 60,000 frames into the take.
const CYCLE: (i64, i64) = (960_000, 1_440_000);

/// A file of two channels whose every sample is never zero.
struct Ramp;

impl DiskFile for Ramp {
    fn read_at(&mut self, at: u64, frames: usize, out: &mut Vec<Vec<f32>>) -> std::io::Result<usize> {
        let end = TAKE.min(at.saturating_add(frames as u64));
        out.resize_with(2, Vec::new);
        for ch in out.iter_mut() {
            ch.clear();
            ch.extend((at..end).map(|frame| 0.05 + (frame % 1_000) as f32 / 4_000.0));
        }
        Ok(end.saturating_sub(at) as usize)
    }
}

/// One audio track with the take at [`TAKE_AT`], streamed from disk through a two-second ring.
/// `Drum` is followed under Transport and Clock; `Other` is a second input, not followed. The
/// session's saved tempo is 120.
fn rig(name: &str) -> (Rig, PortKey, PortKey, Arc<DiskSource>) {
    let mut engine = transit_engine::Engine::default();
    engine.execute("track.new", &json!({})).unwrap();
    let track = engine.session().tracks.last().unwrap().id;
    let opener: Opener = Arc::new(|| Ok(Box::new(Ramp) as Box<dyn DiskFile>));
    let disk = DiskSource::with_window(PathBuf::from("take.wav"), 2, TAKE, 48_000, 96_000, opener);
    {
        let s = engine.session_mut();
        s.edit.click = false;
        s.pool.insert(transit_model::SourceId(77_402), Arc::new(transit_model::SourceAudio::disk(Arc::clone(&disk))));
        let id = s.new_clip_id();
        let clip = transit_model::Clip::audio(id, "take", transit_model::SourceId(77_402), 0, TAKE_AT, TAKE as i64);
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
    }
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let other = fake.add_input("Other");
    let mut r = Rig::with_engine(fake, name, engine);
    r.until("the inputs are enumerated", |r| r.app.sync_world().inputs.len() == 2);
    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport_and_clock"})).unwrap();
    r.until("following", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    r.until_session_plays();
    r.out = Some(Vec::new());
    (r, drum, other, disk)
}

/// One host frame and callback block, everything delivered before it taken by the worker first,
/// and the disk source's reads done after it.
fn step(r: &mut Rig, disk: &DiskSource) {
    r.settle_ingress();
    r.step();
    disk.pump();
}

/// The frame loop through `count` Clocks at `bpm` on `port`; `script` gives the bytes due 1 ms
/// before Clock `n`. Returns the output frame at which the callback began to play, if it did.
fn clocks(r: &mut Rig, disk: &DiskSource, port: &PortKey, bpm: f64, count: u64, script: &mut dyn FnMut(u64, &mut Rig) -> Vec<u8>) -> Option<usize> {
    let period = 60e9 / (24.0 * bpm);
    let mut next = super::app_sync_tests::host(r.frames()) as f64;
    let mut started = None;
    let mut n = 0;
    while n < count {
        let now = super::app_sync_tests::host(r.frames()) as f64;
        while next <= now && n < count {
            let bytes = script(n, r);
            let input = r.fake.input_port(port).expect("the port is there");
            for b in bytes {
                assert!(input.deliver_at(0, next as u64 - 1_000_000, &[b]));
            }
            assert!(input.deliver_at(0, next as u64, &[0xf8]));
            n += 1;
            next += period;
        }
        let was_playing = r.app.player.as_ref().unwrap().is_playing();
        let before = r.out.as_ref().unwrap().len();
        step(r, disk);
        if !was_playing && r.app.player.as_ref().unwrap().is_playing() {
            started.get_or_insert(before);
        }
    }
    started
}

/// The master at 180 starts transit, transit's own Stop follows while the master runs on, and
/// the port is pulled: the source is missing, its port closed, and the host shows no tempo.
fn played_stopped_and_unplugged(r: &mut Rig, disk: &DiskSource, drum: &PortKey) {
    clocks(r, disk, drum, 180.0, 260, &mut |n, r| match n {
        24 => vec![START],
        160 => {
            r.run("transport.stop", json!({})).unwrap();
            Vec::new()
        }
        _ => Vec::new(),
    });
    assert!(!r.app.is_playing());
    assert!(r.app.engine.transport.position < TAKE_AT - 96_000, "transit is stopped well before the take: {}", r.app.engine.transport.position);
    unplug(r, disk, drum);
}

/// The port is pulled: the source is missing, its port closed, and the host shows no tempo.
fn unplug(r: &mut Rig, disk: &DiskSource, drum: &PortKey) {
    r.fake.remove_input(drum);
    r.until("the source is missing", |r| r.app.follow_view(&r.app.sync_world()).state == "missing");
    r.until("the followed port has no opening", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_none()));
    for _ in 0..8 {
        step(r, disk);
    }
    assert_eq!(r.app.followed_tempo().unwrap().shown, None, "no tempo is shown while the port is away");
}

fn set_the_cycle(r: &mut Rig, disk: &DiskSource) {
    r.run("transport.loop", json!({"start": CYCLE.0, "end": CYCLE.1, "enabled": true})).unwrap();
    for _ in 0..8 {
        step(r, disk);
    }
}

fn plug_in_again(r: &mut Rig, drum: &PortKey) -> PortKey {
    let back = r.fake.add_input_with_id(&drum.name, &drum.id);
    r.until("the device is back and followed", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    back
}

/// The master's Start arrives 1 ms before Clock 1 of `port`, at `bpm`, with transit stopped and
/// the cycle on. Returns the disk underruns over the entry and the silent output frames from the
/// block in which the callback began to play.
fn start_into_the_cycle(r: &mut Rig, disk: &DiskSource, port: &PortKey, bpm: f64) -> (u64, usize) {
    let underruns = disk.underruns();
    let from =
        clocks(r, disk, port, bpm, 200, &mut |n, _| if n == 1 { vec![START] } else { Vec::new() }).expect("the master's Start started transit");
    let out = r.out.as_ref().unwrap();
    let sound = (from..out.len()).find(|&f| out[f] != 0.0).expect("the take sounds");
    assert!(r.app.engine.transport.position > CYCLE.0, "transit plays in the cycle: {}", r.app.engine.transport.position);
    (disk.underruns() - underruns, sound - from)
}

/// The followed port goes away with transit stopped, a cycle is set meanwhile, and the master
/// returns at the tempo it had. Its Start arrives before the new opening has measured a tempo
/// and enters the take at the cycle start, from the take's middle. The take is ready: no disk
/// underrun, and it sounds from the first frame of the block in which transit starts.
#[test]
fn a_start_into_a_cycle_set_while_the_port_was_away_finds_the_take_ready() {
    let (mut r, drum, _other, disk) = rig("follow-disk-away-cycle");
    played_stopped_and_unplugged(&mut r, &disk, &drum);
    set_the_cycle(&mut r, &disk);
    let back = plug_in_again(&mut r, &drum);
    assert_eq!(r.app.followed_tempo().unwrap().shown, None, "no tempo is shown before the new opening's Clocks");
    let (underruns, silent) = start_into_the_cycle(&mut r, &disk, &back, 180.0);
    assert_eq!((underruns, silent), (0, 0), "(disk underruns, silent frames) at the master's Start");
}

/// What the take was last primed for: the Start place and the tempo in tenths of a BPM.
fn primed(r: &Rig) -> Option<(i64, i64)> {
    r.app.midi_sync.follow.primed.map(|(start, _, tempo)| (start, tempo))
}

/// The port the kept tempo belongs to, and the tempo in tenths of a BPM.
fn kept_tempo(r: &Rig) -> Option<(String, i64)> {
    r.app.midi_sync.follow.priming_tempo.as_ref().map(|(port, bpm)| (port.name.clone(), (bpm * 10.0).round() as i64))
}

/// Following is turned off while the port is away. Until then the take is primed at the tempo
/// the source was last tracked at (180), for each new Start place. From then on nothing is
/// primed and no tempo is kept, and turning following on again, the port still away, brings
/// neither back: the tempo of a source that is no longer followed primes nothing.
#[test]
fn following_turned_off_while_the_port_is_away_forgets_the_tempo_priming_went_by() {
    let (mut r, drum, _other, disk) = rig("follow-disk-away-off");
    played_stopped_and_unplugged(&mut r, &disk, &drum);
    assert_eq!((primed(&r), kept_tempo(&r)), (Some((0, 1800)), Some(("Drum".into(), 1800))), "the port away");
    set_the_cycle(&mut r, &disk);
    assert_eq!(primed(&r), Some((CYCLE.0, 1800)), "primed for the new Start place at the last tracked tempo");

    r.run("midi.sync_follow", json!({"value": false})).unwrap();
    for _ in 0..8 {
        step(&mut r, &disk);
        assert_eq!((primed(&r), kept_tempo(&r)), (None, None), "following is off");
    }
    r.run("midi.sync_follow", json!({"value": true})).unwrap();
    for _ in 0..8 {
        step(&mut r, &disk);
        assert!(r.app.following_clock(), "following is on again, its port still away");
        assert_eq!((primed(&r), kept_tempo(&r)), (None, None), "on again: nothing is known of this source's tempo");
    }
}

/// The input's mode is changed to Transport while its port is away: it is still the source, and
/// transit no longer follows its clock. The tempo it was tracked at (180) primes nothing in that
/// mode and is not kept, and the change back to Transport and Clock, the port still away, does
/// not bring it back.
#[test]
fn a_source_in_transport_mode_is_not_primed_at_the_tempo_its_clock_had() {
    let (mut r, drum, _other, disk) = rig("follow-disk-away-mode");
    played_stopped_and_unplugged(&mut r, &disk, &drum);
    set_the_cycle(&mut r, &disk);
    assert_eq!((primed(&r), kept_tempo(&r)), (Some((CYCLE.0, 1800)), Some(("Drum".into(), 1800))), "the port away");

    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport"})).unwrap();
    for _ in 0..8 {
        step(&mut r, &disk);
        let source = r.app.ui.midi_sync.effective_source().map(|i| (i.port.name.as_str(), i.mode));
        assert_eq!(source, Some(("Drum", SyncMode::Transport)), "the input is still the source");
        assert_eq!((primed(&r), kept_tempo(&r)), (None, None), "its clock is not followed");
    }
    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport_and_clock"})).unwrap();
    for _ in 0..8 {
        step(&mut r, &disk);
        assert!(r.app.following_clock(), "its clock is followed again, its port still away");
        assert_eq!((primed(&r), kept_tempo(&r)), (None, None), "followed again: nothing is known of its tempo");
    }
}

/// The master changes tempo with transit stopped, from 180 to 90, and its port goes away after
/// that. The later tempo is the one kept: the take is primed at 90 for a cycle set meanwhile.
#[test]
fn a_later_tempo_replaces_the_one_kept_for_priming() {
    let (mut r, drum, _other, disk) = rig("follow-disk-away-later-tempo");
    clocks(&mut r, &disk, &drum, 180.0, 96, &mut |_, _| Vec::new());
    assert_eq!((primed(&r), kept_tempo(&r)), (Some((0, 1800)), Some(("Drum".into(), 1800))), "the first tempo");
    clocks(&mut r, &disk, &drum, 90.0, 192, &mut |_, _| Vec::new());
    assert!(!r.app.is_playing(), "Clocks without a Start play nothing");
    assert_eq!((primed(&r), kept_tempo(&r)), (Some((0, 900)), Some(("Drum".into(), 900))), "the later tempo");

    unplug(&mut r, &disk, &drum);
    set_the_cycle(&mut r, &disk);
    assert_eq!((primed(&r), kept_tempo(&r)), (Some((CYCLE.0, 900)), Some(("Drum".into(), 900))), "the port away");
}

/// The master's Start comes before its tempo is measured, so the tempo is first known while
/// transit plays, when nothing is primed. It is kept then too: the port is pulled in mid-play,
/// transit stops for lack of clock, and the take is primed at that tempo for a cycle set
/// meanwhile.
#[test]
fn a_tempo_first_measured_while_playing_is_kept_for_priming() {
    let (mut r, drum, _other, disk) = rig("follow-disk-away-playing");
    clocks(&mut r, &disk, &drum, 180.0, 96, &mut |n, r| {
        if n != 1 {
            return Vec::new();
        }
        assert_eq!(kept_tempo(r), None, "no tempo is measured before the Start");
        vec![START]
    });
    assert!(r.app.is_playing(), "the master's Start started transit");
    assert_eq!((primed(&r), kept_tempo(&r)), (None, Some(("Drum".into(), 1800))), "kept while playing, and nothing primed");

    unplug(&mut r, &disk, &drum);
    r.until("transit stopped for lack of clock", |r| !r.app.is_playing());
    set_the_cycle(&mut r, &disk);
    assert_eq!((primed(&r), kept_tempo(&r)), (Some((CYCLE.0, 1800)), Some(("Drum".into(), 1800))), "stopped, the port away");
}

/// Another port becomes the source while the first one's is away. The first source's tempo (180)
/// primes nothing for the new one: nothing is primed and no tempo is kept until the new source's
/// own Clocks are measured (90), and then the take is primed at that tempo.
#[test]
fn another_port_chosen_while_the_port_is_away_is_not_primed_at_the_old_ports_tempo() {
    let (mut r, drum, other, disk) = rig("follow-disk-away-other");
    played_stopped_and_unplugged(&mut r, &disk, &drum);
    set_the_cycle(&mut r, &disk);
    assert_eq!((primed(&r), kept_tempo(&r)), (Some((CYCLE.0, 1800)), Some(("Drum".into(), 1800))), "the port away");

    // The stored source becomes the other port in one change, as when stored sync settings are
    // replaced whole: no frame between sees transit follow no clock (which forgets the tempo too).
    let stored = r.app.ui.midi_sync.inputs.iter_mut().find(|i| i.port.name == "Drum").expect("the stored source");
    stored.port = SyncPort { backend: other.backend.as_str().into(), name: other.name.clone(), ordinal: other.ordinal, id: other.id.clone() };
    assert!(r.app.following_clock(), "still following a clock, now the other port's");
    r.until("the other port is followed", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the other port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    for _ in 0..8 {
        step(&mut r, &disk);
        assert!(r.app.following_clock());
        assert_eq!((primed(&r), kept_tempo(&r)), (None, None), "the other port, before any of its Clocks");
    }
    clocks(&mut r, &disk, &other, 90.0, 96, &mut |_, _| Vec::new());
    assert!(!r.app.is_playing(), "Clocks without a Start play nothing");
    assert_eq!((primed(&r), kept_tempo(&r)), (Some((CYCLE.0, 900)), Some(("Other".into(), 900))), "the other port's own tempo");
}
