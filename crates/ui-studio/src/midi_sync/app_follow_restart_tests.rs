#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! A recording kept over its followed master's restarts (#940), through the real host frame loop beside the
//! real callback: the drum machine stops and starts again under it, and each stretch of playback is a take. A
//! Player keeps recordings so only where a test asks for it ([`transit_playback::KeptForTest`]). The master
//! runs at the session's 120 BPM, so a Clock is 1,000 session samples and 1,000 output frames.
use super::app_follow_tests::{START, STOP};
use super::app_sync_tests::{Rig, port_json_of};
use crate::host::lifecycle::TransportPhase;
use serde_json::json;
use transit_midi_io::PortKey;
use transit_midi_io::fake::Fake;
use transit_model::{ClipContent, TrackId, parts_file};
use transit_playback::KeptForTest;
use transit_playback::player::TestRefusal;

const WAITING: &str = "The master stopped. Recording goes on if it starts again within 2 seconds; press Stop to finish now.";
/// The ingress lookahead: a note is placed where the instrument was given it.
const LEAD: i64 = 128;

/// What happens just before Clock `n`.
#[derive(Clone, Copy)]
enum Do {
    /// The master's transport message.
    Drum(u8),
    /// A key goes down, or comes up.
    Key(u8, bool),
    /// A key goes down 3 ms after it.
    Late(u8),
    /// These keys go down one after the other, a millisecond apart, from it on.
    Roll(u8, u8),
    /// A command of the musician.
    Run(&'static str),
}
use Do::{Drum, Key, Late, Roll, Run};

struct Band {
    r: Rig,
    drum: PortKey,
    keys: PortKey,
    track: TrackId,
    clock: u64,
    next: f64,
    /// (Clock, playing, recording, the status line), after every step.
    seen: Vec<(u64, bool, bool, String)>,
    _kept: KeptForTest,
}

/// One MIDI track armed, the drum machine followed, callbacks of `block` frames.
fn band(name: &str, block: u64) -> Band {
    let kept = KeptForTest::new();
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let keys = fake.add_input("Keys");
    let mut r = Rig::with_block(fake, name, block);
    r.until("the inputs are enumerated", |r| r.app.sync_world().inputs.len() >= 2);
    let track = r.run("track.new", json!({"kind": "midi", "name": "Keys"})).unwrap()["tracks"][0].as_u64().unwrap();
    r.run("mix.record_arm", json!({"tracks": [track], "value": true})).unwrap();
    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport_and_clock"})).unwrap();
    r.until("following", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    r.until("every input is open", |r| r.app.player.as_ref().unwrap().midi_status().is_ok_and(|s| s.open_inputs == 2));
    r.until_session_plays();
    let next = super::app_sync_tests::host(r.frames()) as f64;
    Band { r, drum, keys, track: TrackId(track), clock: 0, next, seen: Vec::new(), _kept: kept }
}

impl Band {
    /// The host and the callback run until `until` Clocks were sent, `script` beside them.
    fn play(&mut self, until: u64, script: &[(u64, Do)]) {
        while self.clock < until {
            let now = super::app_sync_tests::host(self.r.frames()) as f64;
            while self.next <= now {
                let at = self.next as u64;
                for (_, what) in script.iter().filter(|(clock, _)| *clock == self.clock) {
                    let input = |port| self.r.fake.input_port(port).unwrap();
                    match *what {
                        Drum(byte) => assert!(input(&self.drum).deliver_at(0, at - 1_000_000, &[byte])),
                        Key(key, on) => assert!(input(&self.keys).deliver_at(0, at, &[if on { 0x90 } else { 0x80 }, key, 100 * u8::from(on)])),
                        Late(key) => assert!(input(&self.keys).deliver_at(0, at + 3_000_000, &[0x90, key, 100])),
                        Roll(from, to) => (from..to).enumerate().for_each(|(n, key)| {
                            assert!(input(&self.keys).deliver_at(0, at + n as u64 * 1_000_000, &[0x90, key, 100]));
                        }),
                        Run(command) => {
                            let _ = self.r.run(command, json!({}));
                        }
                    }
                }
                assert!(self.r.fake.input_port(&self.drum).unwrap().deliver_at(0, at, &[0xf8]));
                self.clock += 1;
                self.next += 60e9 / (24.0 * 120.0);
            }
            self.r.settle_ingress();
            self.r.step();
            self.seen.push((self.clock, self.r.app.is_playing(), self.recording(), self.r.app.status.shown().to_string()));
        }
    }

    /// The last thing the status line said, without the notices before it.
    fn told(&self) -> String {
        self.r.app.status.last_text().to_string()
    }

    fn recording(&self) -> bool {
        matches!(self.r.app.lifecycle.phase, TransportPhase::Recording { .. })
    }

    /// Between those Clocks every step showed this: playing, recording.
    fn showed(&self, (from, to): (u64, u64), playing: bool, recording: bool) {
        let bad: Vec<_> = self.seen.iter().filter(|s| (from..to).contains(&s.0) && (s.1, s.2) != (playing, recording)).take(3).collect();
        assert!(self.seen.iter().any(|s| (from..to).contains(&s.0)) && bad.is_empty(), "in Clocks {from}..{to}: {bad:?}");
    }

    /// Every take of the track: (where it starts, its take number, its notes as (pitch, session sample), does it play).
    fn takes(&self) -> Vec<(i64, Option<u32>, Vec<(u8, i64)>, bool)> {
        let s = self.r.app.engine.session_arc();
        let t = s.track(self.track).unwrap();
        let mut out: Vec<_> = (t.playlists.iter().enumerate())
            .flat_map(|(i, p)| p.clips.iter().map(move |c| (i == t.active_playlist, c)))
            .filter_map(|(plays, c)| {
                let ClipContent::Midi { sequence } = &c.content else { return None };
                let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
                Some((
                    c.start,
                    c.take,
                    sequence.notes.iter().map(|n| (n.pitch, s.tempo.tick_to_samples(base + n.start, s.sample_rate))).collect(),
                    plays,
                ))
            })
            .collect();
        out.sort_by_key(|c| c.1);
        out
    }

    /// The takes' notes lie at these session samples, to a millisecond, in this order of takes.
    fn placed(&self, want: &[&[(u8, i64)]]) {
        // What is left of an older take beside the newer one holds none of its notes.
        let takes: Vec<_> = self.takes().into_iter().filter(|t| !t.2.is_empty()).collect();
        let near = |got: &[(u8, i64)], want: &[(u8, i64)]| {
            got.len() == want.len() && got.iter().zip(want).all(|(g, w)| g.0 == w.0 && (g.1 - w.1).abs() <= 48)
        };
        assert!(takes.len() == want.len() && takes.iter().zip(want).all(|(t, w)| near(&t.2, w)), "placed {takes:?}, not {want:?}");
    }

    /// Another MIDI track that hears the same input, armed too or only monitored.
    fn beside(&mut self, name: &str, armed: bool) -> TrackId {
        let track = self.r.run("track.new", json!({"kind": "midi", "name": name})).unwrap()["tracks"][0].as_u64().unwrap();
        let hears = if armed { "mix.record_arm" } else { "mix.input_monitor" };
        self.r.run(hears, json!({"tracks": [track], "value": true})).unwrap();
        self.r.steps(2);
        self.r.until_session_plays();
        TrackId(track)
    }

    /// Every take of `track` with notes in it, in order: each note as (pitch, session position, length), in Clocks to the
    /// nearest. What the newer take leaves uncovered of an older one is a clip of its own, and still that take's.
    fn in_clocks(&self, track: TrackId) -> Vec<Vec<(u8, i64, i64)>> {
        let s = self.r.app.engine.session_arc();
        let mut takes = std::collections::BTreeMap::<_, Vec<_>>::new();
        // 960 ticks to a beat, 24 Clocks to a beat.
        let clocks = |ticks: i64| (ticks + 20).div_euclid(40);
        for c in s.track(track).unwrap().playlists.iter().flat_map(|p| &p.clips) {
            let ClipContent::Midi { sequence } = &c.content else { continue };
            let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
            takes.entry(c.take).or_default().extend(sequence.notes.iter().map(|n| (n.pitch, clocks(base + n.start), clocks(n.length))));
        }
        let mut takes: Vec<_> = takes.into_values().filter(|notes| !notes.is_empty()).collect();
        takes.iter_mut().for_each(|notes| notes.sort_unstable_by_key(|n| (n.1, n.0)));
        takes
    }

    /// Of each track, how many notes are in its takes, and what is said of it.
    fn accounts(&self, track: TrackId) -> (usize, Vec<String>) {
        let of = |n: &&transit_engine::notice::Event| matches!(&n.subject, transit_engine::notice::Subject::Track { id, .. } if *id == track);
        let said = self.r.app.engine.notices().events().filter(of).map(|n| n.reason.clone()).collect();
        (self.in_clocks(track).iter().map(Vec::len).sum(), said)
    }

    /// Bed compensates 20 ms, and `track` is placed as it was heard.
    fn placed_as_heard(&mut self, track: TrackId) {
        self.r.app.placement.test_apply = Some(true);
        let bed = self.r.run("track.new", json!({"kind": "audio", "name": "Bed"})).unwrap()["tracks"][0].as_u64().unwrap();
        let s = self.r.app.engine.session_mut();
        s.edit.delay_compensation = true;
        for slot in s.track_mut(TrackId(bed)).unwrap().mixer.inserts.iter_mut().take(2) {
            let mut insert = transit_model::Insert::new("compressor");
            insert.params.insert("lookahead".into(), 10.0);
            *slot = Some(insert);
        }
        self.r.run("mix.placement", json!({"track": track.0, "value": "heard"})).unwrap();
        self.r.steps(2);
        self.r.until_session_plays();
    }

    fn notices(&self) -> Vec<String> {
        self.r.app.engine.notices().events().map(|n| n.reason.clone()).collect()
    }
}

/// The master plays four bars' worth from the top, stops, starts again from the top within two seconds, and stops for
/// good. Record stays engaged over the first pause, says that it waits, and records the second stretch as a take
/// of its own over the first. Two seconds after the last stop the recording is over without anybody's doing, both
/// takes are there with their notes on the beats, and one line says how it ended and what was recorded.
#[test]
fn a_restart_gives_a_second_take_and_the_recording_ends_two_seconds_after_the_last_stop() {
    let mut b = band("restart-two-takes", 512);
    let script = [
        (10, Run("transport.record")),
        (24, Drum(START)),
        (48, Key(60, true)),
        (54, Key(60, false)),
        (120, Drum(STOP)),
        (144, Drum(START)),
        (168, Key(62, true)),
        (174, Key(62, false)),
        (240, Drum(STOP)),
    ];
    b.play(140, &script);
    b.showed((30, 118), true, true);
    b.showed((124, 140), false, true);
    assert_eq!(b.r.app.status.shown(), WAITING);
    b.play(200, &script);
    b.showed((148, 200), true, true);
    assert_ne!(b.r.app.status.shown(), WAITING, "it plays again");
    let drawn = b.r.app.midi_live.clone().expect("the second take is drawn");
    let playhead = b.r.app.player.as_ref().unwrap().position();
    assert!(drawn.start.abs() <= 512 && (drawn.end - playhead).abs() <= 1_024, "drawn {}..{}, the playhead at {playhead}", drawn.start, drawn.end);
    let pitches: Vec<u8> = drawn.built.iter().flat_map(|b| &b.sequence.notes).map(|n| n.pitch).collect();
    assert_eq!(pitches, [62], "of the take under way");
    let journal = b.r.app.take_plan.as_ref().and_then(|p| p.midi_journal.clone()).expect("the pass has a journal");
    // Recovery waits for no end of the whole recording: its parts say where they end.
    assert!(b.r.app.take_plan.as_ref().is_some_and(|p| p.followed.is_none()));
    b.play(360, &script);
    b.showed((244, 330), false, true);
    b.showed((345, 360), false, false);
    b.placed(&[&[(60, 24_000 + LEAD)], &[(62, 24_000 + LEAD)]]);
    assert_eq!(
        b.takes().iter().filter(|t| !t.2.is_empty()).map(|t| (t.1, t.3)).collect::<Vec<_>>(),
        [(Some(1), false), (Some(2), true)],
        "the newer plays, the older is kept"
    );
    assert_eq!(
        b.told(),
        "Recording ended: the master did not start again within 2 seconds. Recorded 2 takes (2 notes) on Keys. Press Record to record again."
    );
    // A crash before the next save finds both parts and their events in the journal.
    let read = transit_engine::midi_journal::read(&journal).unwrap();
    let ends: Vec<bool> = read.parts.heard.parts.iter().map(|p| p.end.is_some()).collect();
    assert_eq!((ends, read.parts.events.len(), read.records.len(), read.parts.heard.closed), (vec![true, true], 4, 0, true));
}

/// The master stops and starts again between two looks of the host, so the host never sees transit stopped: the
/// takes are the same two.
#[test]
fn a_restart_the_host_never_saw_gives_two_takes_all_the_same() {
    let mut b = band("restart-unseen", 4_096);
    let script = [
        (10, Run("transport.record")),
        (24, Drum(START)),
        (48, Key(60, true)),
        (54, Key(60, false)),
        (120, Drum(STOP)),
        (122, Drum(START)),
        (146, Key(62, true)),
        (152, Key(62, false)),
    ];
    b.play(200, &script);
    b.showed((36, 200), true, true);
    b.r.run("transport.stop", json!({})).unwrap();
    // Where a note lies with callbacks this long is not the point here: which take it is in is.
    let takes: Vec<_> = b.takes().into_iter().filter(|t| !t.2.is_empty()).map(|t| (t.1, t.2[0].0, t.2.len())).collect();
    assert_eq!(takes, [(Some(1), 60, 1), (Some(2), 62, 1)]);
    assert_eq!(b.told(), "Recorded 2 takes (2 notes) on Keys. The master restarted once during the recording.");
}

/// One input plays two tracks, the second one armed or only monitored. A key struck with the master's first start and
/// held into the take, one struck with its restart, and one held across the stop and struck again before any
/// release came: every armed track has each of these notes with its own length, and nothing is said to be missing.
#[test]
fn keys_held_over_a_start_and_a_stop_are_whole_on_every_track_of_the_input() {
    for second in [None, Some(true), Some(false)] {
        let mut b = band("restart-two-tracks", 512);
        let other = second.map(|armed| b.beside("Bass", armed));
        let script = [
            (10, Run("transport.record")),
            (24, Drum(START)),
            (24, Key(60, true)),
            (30, Key(60, false)),
            (110, Key(64, true)),
            (120, Drum(STOP)),
            (144, Drum(START)),
            (144, Key(62, true)),
            (150, Key(62, false)),
            (160, Key(64, true)),
            (166, Key(64, false)),
            (180, Key(64, true)),
            (190, Key(64, true)),
            (196, Key(64, false)),
        ];
        b.play(200, &script);
        // While it records the take under way is drawn with the same notes.
        let drawn = b.r.app.midi_live.clone().expect("the second take is drawn");
        let notes = drawn.built.iter().filter(|built| built.track == b.track).flat_map(|built| &built.sequence.notes);
        assert_eq!(notes.map(|n| (n.pitch, (n.length + 20).div_euclid(40))).collect::<Vec<_>>(), [(62, 6), (64, 6), (64, 10), (64, 6)]);
        // Longer than the first take, so that one is whole beside it.
        b.play(250, &script);
        b.r.run("transport.stop", json!({})).unwrap();
        let expected = [vec![(60, 0, 6), (64, 86, 10)], vec![(62, 0, 6), (64, 16, 6), (64, 36, 10), (64, 46, 6)]];
        assert_eq!(b.in_clocks(b.track), expected, "the second track is armed: {second:?}");
        if let Some(other) = other {
            let its_own = if second == Some(true) { expected.to_vec() } else { Vec::new() };
            assert_eq!(b.in_clocks(other), its_own, "the second track is armed: {second:?}");
        }
        assert_eq!(b.notices(), Vec::<String>::new());
    }
}

/// A key struck with the master's restart is recorded once, whether or not a Stop came before the Start. After a Stop it
/// is the new part's first note. With none the part before it still plays as the key arrives: what the start then
/// silences is the new part's first note too, and what sounded before the start took effect, at the end of an audio
/// block longer than the lookahead, is in the part it sounded in.
#[test]
fn a_key_struck_with_the_restart_is_recorded_with_a_stop_or_without() {
    for block in [128, 512, 2_048] {
        for stops in [true, false] {
            let mut b = band("restart-on-the-beat", block);
            let mut script = vec![
                (10, Run("transport.record")),
                (24, Drum(START)),
                (48, Key(60, true)),
                (54, Key(60, false)),
                (144, Drum(START)),
                (144, Key(62, true)),
                (150, Key(62, false)),
            ];
            script.extend(stops.then_some((120, Drum(STOP))));
            b.play(300, &script);
            b.r.run("transport.stop", json!({})).unwrap();
            let takes = b.in_clocks(b.track);
            if stops || block <= LEAD as u64 {
                // The part begins with the first block that plays it, so its first note lies less than a block in.
                let [first, second] = &takes[..] else { panic!("{block} frames, a Stop first: {stops}: {takes:?}") };
                let (key, at, length) = second[0];
                assert_eq!((&first[..], second.len(), key, at + length), (&[(60, 24, 6)][..], 1, 62, 6), "{block} frames, a Stop first: {stops}");
                assert!((0..=block as i64 / 1_000).contains(&at), "{block} frames, a Stop first: {stops}: at {at}");
            } else {
                assert_eq!(takes.concat().iter().map(|n| n.0).collect::<Vec<_>>(), [60, 62], "{block} frames: {takes:?}");
            }
            assert_eq!(b.notices(), Vec::<String>::new(), "{block} frames, a Stop first: {stops}");
        }
    }
}

/// Stop while the recording waits for its master ends it at once: the take is what was played, up to where the
/// master stopped. A note played in the pause is not in it, and that is said.
#[test]
fn stop_ends_a_recording_that_waits_and_the_notes_of_the_pause_are_said() {
    let mut b = band("restart-stop-in-the-wait", 512);
    let script = [
        (10, Run("transport.record")),
        (24, Drum(START)),
        (48, Key(60, true)),
        (54, Key(60, false)),
        (120, Drum(STOP)),
        (130, Key(65, true)),
        (134, Key(65, false)),
    ];
    b.play(150, &script);
    let journal = b.r.app.take_plan.as_ref().and_then(|p| p.midi_journal.clone()).expect("the pass has a journal");
    b.r.run("transport.stop", json!({})).unwrap();
    assert!(!b.recording());
    b.placed(&[&[(60, 24_000 + LEAD)]]);
    let s = b.r.app.engine.session_arc();
    let end = s.track(b.track).unwrap().clips()[0].end();
    assert!((end - 96_000).abs() <= 1_024, "the take ends at {end}, the master stopped at 96,000");
    let paused = "1 note played while the master was stopped was not recorded.";
    assert_eq!(b.told(), format!("{paused} Track: Keys. Recorded 1 MIDI clip (1 note) on Keys"));
    assert_eq!(b.notices(), [paused]);
    // The last of it was written down at Stop, and it is done with.
    let read = transit_engine::midi_journal::read(&journal).unwrap();
    assert!(read.parts.heard.closed);
    assert_eq!(b.r.app.player.as_ref().unwrap().poll_kept_recording(), None);
}

/// Seventy keys go down around the master's stop, a millisecond apart, on two tracks: Keys keeps what sounded before it,
/// Bass, placed as heard 20 ms late, also what was played to the end of what was still heard. Each track is told of
/// its own missing notes, and each note is either in a take or told of. So it is when Stop ends the recording while
/// it plays.
#[test]
fn every_note_around_a_stop_is_in_a_take_or_told_of_on_its_own_track() {
    for asked in [false, true] {
        let mut b = band(if asked { "restart-notes-at-stop" } else { "restart-notes-at-the-masters-stop" }, 512);
        let bass = b.beside("Bass", true);
        b.placed_as_heard(bass);
        let stop = if asked { Run("transport.stop") } else { Drum(STOP) };
        b.play(140, &[(10, Run("transport.record")), (24, Drum(START)), (119, Roll(30, 100)), (120, stop)]);
        if !asked {
            b.r.run("transport.stop", json!({})).unwrap();
        }
        let mut missing = Vec::new();
        for track in [b.track, bass] {
            let (kept, said) = b.accounts(track);
            let told = said.iter().find(|text| text.ends_with("not recorded."));
            let when = if asked { "just as the recording ended" } else { "while the master was stopped" };
            assert!(told.is_none_or(|text| text.contains(when)), "{said:?}");
            let told: usize = told.map_or(0, |text| text.split(' ').next().unwrap().parse().unwrap());
            assert!(kept > 0, "{said:?}");
            missing.push((kept, told));
        }
        let [(keys, keys_missing), (bass, bass_missing)] = missing[..] else { panic!() };
        assert!(keys < bass, "what was heard late: {missing:?}");
        assert!(keys_missing > 0, "{missing:?}");
        // What arrives after Stop is no part of the recording: the tracks then agree on how many did before it.
        assert_eq!(keys + keys_missing, bass + bass_missing);
        assert!(asked || keys + keys_missing == 70, "{missing:?}");
    }
}

/// The master starts again and again with no Stop between: after 255 restarts the recording has all the parts it can
/// have, and the next one ends it. Playback goes on, and what was recorded is there.
#[test]
fn the_256th_restart_ends_the_recording_and_playback_goes_on() {
    let mut b = band("restart-too-many", 512);
    let mut script = vec![(10, Run("transport.record")), (24, Drum(START)), (25, Key(60, true)), (26, Key(60, false))];
    script.extend((1..=256).map(|n| (24 + 4 * n, Drum(START))));
    let last = 24 + 4 * 256;
    b.play(last + 40, &script);
    assert!(b.seen.iter().filter(|s| (30..last - 1).contains(&s.0)).all(|s| s.2 && s.3 != WAITING), "it records on, and does not say that it waits");
    b.showed((last + 6, last + 40), true, false);
    assert_eq!(b.takes().len(), 1, "a part with nothing played in it gives no take");
    assert_eq!(
        b.told(),
        "Recording ended at the 256th restart of the master. Everything before it is kept. Recorded 1 MIDI clip (1 note) on Keys. \
         Playback goes on. Press Record to record again."
    );
}

/// The audio of the same pass: the take file is one, and each part is cut from where it was heard in it. The audio
/// and the MIDI make one sentence. The file with the places goes once the takes are placed, and one that
/// could not be written changes only that this is said.
#[test]
fn audio_and_midi_of_a_restarted_recording_are_placed_together() {
    for failed in [false, true] {
        let mut b = band(if failed { "restart-mixed-disk-full" } else { "restart-mixed" }, 512);
        let vox = b.r.run("track.new", json!({"kind": "audio", "format": "mono", "name": "Vox"})).unwrap()["tracks"][0].as_u64().unwrap();
        let script = [
            (10, Run("transport.record")),
            (24, Drum(START)),
            (48, Key(60, true)),
            (54, Key(60, false)),
            (120, Drum(STOP)),
            (144, Drum(START)),
            (168, Key(62, true)),
            (174, Key(62, false)),
        ];
        b.play(200, &script);
        let dir = transit_test_support::TestDir::new(if failed { "restart-mixed-files-full" } else { "restart-mixed-files" });
        std::fs::create_dir_all(&dir).unwrap();
        let (take, frames) = (dir.join("Vox_01.wav"), 400_000usize);
        let mut bytes = transit_audio_io::wav_float_header(1, 48_000, frames as u64).unwrap();
        bytes.resize(bytes.len() + frames * 4, 0);
        std::fs::write(&take, bytes).unwrap();
        let file = parts_file::parts_file(&take);
        std::fs::write(&file, b"").unwrap();
        let (taken, places) = (take.clone(), file.clone());
        b.r.app.test_before_finish = Some(Box::new(move |app| {
            app.player.as_ref().unwrap().await_kept_recording_over();
            app.read_kept_recording();
            // What the thread that writes the take would have kept: input frame 1,000 was heard at the latch.
            let seen = app.restarts.pass.heard().clone();
            let first = seen.parts[0].begin.frame;
            let heard_at = |frame: u64| Some(1_000 + frame - first);
            use parts_file::Line;
            let mut heard = parts_file::PassHeard::default();
            let mut lines = vec![Line::Start(seen.start.unwrap()), Line::Latched { input: Some(1_000) }, Line::Holds { input: 1_000, file: 0 }];
            for p in &seen.parts {
                let (part, seen, end) = (p.number, None, p.end.unwrap());
                lines.push(Line::Begin { part, frame: p.begin.frame, position: p.begin.position, seen });
                lines.push(Line::Timed { part, end: false, input: heard_at(p.begin.frame) });
                lines.push(Line::End { part, frame: end.frame, position: end.position, seen });
                lines.push(Line::Timed { part, end: true, input: heard_at(end.frame) });
            }
            lines.extend([Line::Close, Line::Safe { file: 400_000 }]);
            assert!(lines.into_iter().all(|line| heard.add(line)));
            let file_error = failed.then(|| "no space".to_string());
            app.restarts.finished = Some(transit_playback::record::Followed { heard, file: Some(places), file_error });
            app.finished_test_takes = Some((vec![(TrackId(vox), taken)], None));
        }));
        b.r.run("transport.stop", json!({})).unwrap();
        b.placed(&[&[(60, 24_000 + LEAD)], &[(62, 24_000 + LEAD)]]);
        let s = b.r.app.engine.session_arc();
        let mut audio: Vec<_> =
            s.track(TrackId(vox)).unwrap().playlists.iter().flat_map(|p| &p.clips).map(|c| (c.take, c.start, c.source_offset())).collect();
        audio.sort_unstable();
        let start = audio[0].1;
        let first = audio.iter().filter(|c| c.0 == Some(1)).all(|c| c.1 - c.2 == start);
        assert!(first && start.abs() <= 512, "all that is left of the first take plays where it was heard: {audio:?}");
        let second: Vec<_> = audio.iter().filter(|c| c.0 == Some(2)).collect();
        let [(_, at, from)] = second[..] else { panic!("{audio:?}") };
        assert!(at.abs() <= 512 && (from - at - 120_000).abs() <= 512, "the restart was 120 Clocks after the start: {audio:?}");
        let said = "Recorded 2 takes on Vox and 2 takes (2 notes) on Keys. The master restarted once during the recording";
        let told = b.told();
        let why = ". Where the takes lie could not be written to disk while recording (no space); it is known all the same.";
        assert_eq!(told, format!("{said}{}", if failed { why } else { "." }));
        assert!(!file.exists() && take.exists(), "the places are in the session now");
    }
}

/// Keys is placed as it was heard, 20 ms late: a note played just as the master starts again was played to what
/// sounded before it. It is kept before the start of the restarted take's clip, and that is said.
#[test]
fn a_note_just_before_the_restart_is_kept_with_the_restarted_take() {
    let mut b = band("restart-pickup", 512);
    b.placed_as_heard(b.track);
    let script = [
        (10, Run("transport.record")),
        (24, Drum(START)),
        (120, Drum(STOP)),
        (144, Drum(START)),
        (144, Late(62)),
        (150, Key(62, false)),
        (168, Key(64, true)),
        (174, Key(64, false)),
    ];
    b.play(200, &script);
    b.r.run("transport.stop", json!({})).unwrap();
    assert_eq!(b.notices(), ["1 note played just before the restarted take is kept before the clip's start."]);
    let takes: Vec<_> = b.takes().into_iter().filter(|t| !t.2.is_empty()).collect();
    let [(start, Some(2), notes, true)] = &takes[..] else { panic!("{takes:?}") };
    let [(62, early), (64, on_the_beat)] = notes[..] else { panic!("{notes:?}") };
    assert!((1..=960).contains(&(start - early)), "at most what is delayed before the start at {start}: {early}");
    assert!((on_the_beat - (24_000 - 960)).abs() <= 48, "{on_the_beat}");
}

/// The master's Clock goes away while it records: the recording ends as when it stops, and keeps what was played.
#[test]
fn a_master_that_falls_silent_ends_the_recording_and_what_was_played_is_kept() {
    let mut b = band("restart-silent", 512);
    let script = [(10, Run("transport.record")), (24, Drum(START)), (48, Key(60, true)), (54, Key(60, false))];
    b.play(120, &script);
    b.next = f64::MAX;
    b.r.steps(800);
    assert!(!b.recording(), "phase {:?}", b.r.app.lifecycle.phase);
    b.placed(&[&[(60, 24_000 + LEAD)]]);
    let told = b.told();
    assert!(told.starts_with("Recording ended: ") && told.ends_with("Press Record to record again."), "{told}");
}

/// A recording over transit's own clock is what it was, on the timeline and in its journal, though a followed one
/// would be kept over a restart.
#[test]
fn a_recording_over_the_own_clock_is_as_it_was() {
    let mut b = band("restart-own-clock", 512);
    let drum = b.drum.clone();
    b.r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "off"})).unwrap();
    b.r.until("not following", |r| r.app.follow_view(&r.app.sync_world()).state != "following");
    let script = [(10, Run("transport.record")), (48, Key(60, true)), (54, Key(60, false))];
    b.play(80, &script);
    b.showed((14, 80), true, true);
    let journal = b.r.app.take_plan.as_ref().and_then(|p| p.midi_journal.clone()).unwrap();
    b.r.run("transport.stop", json!({})).unwrap();
    let read = transit_engine::midi_journal::read(&journal).unwrap();
    assert_eq!((read.records.len(), read.parts.events.len(), read.parts.heard.start), (2, 0, None));
    assert_eq!(b.told(), "Recorded 1 MIDI clip (1 note) on Keys");
    assert_eq!(b.takes().len(), 1);
}

/// Whether a pass has parts is known at the end of the audio block it began in: until then the journal waits, and it
/// is written at the end whatever is known.
#[test]
fn the_journal_waits_until_it_is_known_whether_the_recording_has_parts() {
    let mut b = band("restart-undecided", 512);
    let drum = b.drum.clone();
    b.r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "off"})).unwrap();
    b.r.until("not following", |r| r.app.follow_view(&r.app.sync_world()).state != "following");
    b.play(10, &[]);
    b.r.run("transport.record", json!({})).unwrap();
    b.r.app.player.as_ref().unwrap().end_kept_recording();
    b.r.app.restarts.pass = crate::host::KeptPass::undecided_for_test();
    let script = [(48, Key(60, true)), (54, Key(60, false))];
    b.play(80, &script);
    assert!(b.recording());
    assert_eq!(b.r.app.take_plan.as_ref().unwrap().midi_journal, None);
    b.r.run("transport.stop", json!({})).unwrap();
    assert_eq!(b.told(), "Recorded 1 MIDI clip (1 note) on Keys");
}

/// A Record that was refused after it was given its rings holds them until the end of an audio block. The next one
/// waits for that, one more is refused, and the one that waited starts by itself. Stop drops it.
#[test]
fn a_record_waits_its_turn_behind_a_refused_one() {
    for stopped in [false, true] {
        let mut b = band(if stopped { "record-turn-stopped" } else { "record-turn" }, 512);
        b.play(10, &[]);
        let player = |b: &Band, on| b.r.app.player.as_ref().unwrap().refuse_for_test(TestRefusal::Record, on);
        player(&b, true);
        assert!(b.r.run("transport.record", json!({})).is_err());
        player(&b, false);
        b.r.run("transport.record", json!({})).unwrap();
        assert!(!b.r.app.record_engaged() && b.r.app.restarts.record_waits, "it waits");
        assert!(b.r.run("transport.record", json!({})).is_err());
        assert_eq!(b.told(), "Record ignored: an earlier Record is still waiting to start.");
        if stopped {
            b.r.run("transport.stop", json!({})).unwrap();
        }
        b.r.steps(4);
        assert_eq!(b.r.app.record_engaged(), !stopped, "phase {:?}", b.r.app.lifecycle.phase);
        assert!(!b.r.app.restarts.record_waits);
    }
}

/// Cycle cannot be switched on under a recording made while following, and that holds through the wait for the master
/// too, though transit does not play then: each way to switch it on is refused with the reason, the region given with
/// it is set all the same, and the next part plays straight on past its end. With the recording over it can be.
#[test]
fn cycle_does_not_change_under_a_recording_that_waits_for_its_master() {
    use super::follow_cycle::CYCLE_REFUSED;
    let mut b = band("restart-cycle", 512);
    let script =
        [(10, Run("transport.record")), (24, Drum(START)), (120, Drum(STOP)), (144, Drum(START)), (170, Key(60, true)), (176, Key(60, false))];
    b.play(130, &script);
    assert!(b.r.app.recording_waits_for_its_master() && !b.r.app.is_playing());
    let on = |b: &Band| b.r.app.engine.session().edit.loop_playback;
    assert_eq!(b.r.run("options.loop_playback", json!({"value": true})).unwrap_err(), CYCLE_REFUSED);
    let reply = b.r.run("transport.loop", json!({"start": 0, "end": 24_000, "enabled": true})).unwrap();
    assert_eq!((reply["notice"].as_str(), on(&b)), (Some(CYCLE_REFUSED), false));
    b.play(200, &script);
    let at = b.r.app.player.as_ref().unwrap().position();
    assert!(at > 48_000, "the second part went round the cycle: the playhead is at {at}");
    b.r.run("transport.stop", json!({})).unwrap();
    assert_eq!(b.in_clocks(b.track), [[(60, 26, 6)]], "one take, past the end of the region");
    b.r.run("options.loop_playback", json!({"value": true})).unwrap();
    assert!(on(&b));
}
