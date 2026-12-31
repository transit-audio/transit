//! Reproductions by test of findings from the static audit of 2026-12-12 (commit audited
//! fe652270). Each test asserts the correct behavior; one that fails today because the finding is
//! real is ignored with the audit id until the fix lands. Through the attached host on the
//! device-free Player, with the helpers of `gates_tests.rs`.
use super::*;
use transit_model::TrackId;

fn note(frame: u64, track: TrackId, key: u8, on: bool) -> transit_playback::midi_capture::CapturedEvent {
    let message = if on {
        transit_mix::Message::NoteOn { key, velocity: 100, id: transit_mix::NoteId::NONE }
    } else {
        transit_mix::Message::NoteOff { key, velocity: 0, id: transit_mix::NoteId::NONE }
    };
    transit_playback::midi_capture::CapturedEvent {
        frame,
        track,
        channel: 0,
        message,
        approximate: false,
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press: false,
        ticket: 0,
    }
}

/// The pitches of every note on `t`, over all its MIDI clips, sorted.
pub(super) fn pitches(app: &StudioApp, t: TrackId) -> Vec<u8> {
    let mut out: Vec<u8> = app
        .engine
        .session()
        .track(t)
        .map(|track| {
            track
                .clips()
                .iter()
                .flat_map(|c| match &c.content {
                    transit_model::ClipContent::Midi { sequence } => sequence.notes.iter().map(|n| n.pitch).collect::<Vec<_>>(),
                    _ => Vec::new(),
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_unstable();
    out
}

/// Inject one note `key` 100 frames after the current MIDI latch, released 2,000 frames after it.
pub(super) fn play_note(app: &mut StudioApp, t: TrackId, key: u8) {
    let latch = player(app).midi_recording_latch().unwrap().output_frame;
    player(app).inject_midi_capture(note(latch + 100, t, key, true));
    player(app).inject_midi_capture(note(latch + 2_000, t, key, false));
    steps(app, 8);
}

/// An autosave writer whose writes never reach the disk: its root is a file, so no folder can be
/// made. Stands in for a writer that lags behind the host until the process dies.
fn stalled_autosaver(dir: &std::path::Path) -> transit_engine::autosave::Autosaver {
    let blocked = dir.join("not-a-folder");
    std::fs::write(&blocked, b"x").unwrap();
    transit_engine::autosave::Autosaver::new(blocked)
}

// Audit 2026-12-12 A6-F1. Two consecutive MIDI passes are recorded and both placed, while the
// autosave writer has not put any snapshot after pass A's recording-time autosave on disk. The
// second placement's journal handoff must not delete pass A's journal while the last durable
// autosave still names it: recovery after a crash at that point has pass A's note exactly once.
#[test]
fn a_second_placed_pass_keeps_the_first_passs_journal_until_its_clip_is_durable() {
    let (mut app, dir) = recording();
    let t = app.engine.session().tracks[0].id;
    play_note(&mut app, t, 60);
    let journal_a = app.midi_journal.as_ref().unwrap().path().to_path_buf();
    app.midi_journal.as_mut().unwrap().flush().unwrap();
    // Pass A's recording-time autosave lands: the session without the clip, the plan naming the
    // journal unplaced.
    assert!(app.write_autosave(), "the plan alone, while recording");
    assert!(journal_a.is_file(), "journaled while recording");
    // From here on nothing the writer is handed reaches the disk (the crash comes first).
    let old = app.autosaver.replace(stalled_autosaver(&dir));
    drop(old);
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Stopped);
    steps(&mut app, 5);
    assert_eq!(pitches(&app, t), vec![60], "pass A placed in memory");
    // Pass B, recorded and placed successfully.
    cmd(&mut app, "transport.record", json!({})).unwrap();
    until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    steps(&mut app, 5);
    play_note(&mut app, t, 64);
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Stopped);
    assert_eq!(pitches(&app, t), vec![60, 64], "both passes placed in memory");
    let journal_a_left = journal_a.exists();
    // The crash.
    drop(app);
    let left = transit_engine::autosave::leftovers(&dir.join("Autosave"));
    assert_eq!(left.len(), 1, "one leftover autosave");
    let names_a = left[0].midi_journal.as_deref() == Some(journal_a.as_path());
    let mut next = StudioApp::new(Engine::default(), None, Services::default());
    next.autosave_dir = Some(dir.join("Autosave"));
    next.recover(&left[0]);
    let recovered = pitches(&next, t);
    eprintln!(
        "A6-F1 observed: leftover names journal A {names_a}, placed {:?}; journal A on disk at the crash {journal_a_left}; recovered pitches {recovered:?}; status {:?}",
        left[0].midi_placed,
        next.status.shown()
    );
    assert_eq!(recovered.iter().filter(|&&p| p == 60).count(), 1, "pass A's C4 recovered exactly once; recovered {recovered:?}");
}

/// The absolute session sample of every note on `t` (clip start plus the note's tick, converted).
fn note_samples(app: &StudioApp, t: TrackId) -> Vec<(u8, i64)> {
    let s = app.engine.session();
    let mut out = Vec::new();
    for c in s.track(t).unwrap().clips() {
        if let transit_model::ClipContent::Midi { sequence } = &c.content {
            let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
            out.extend(sequence.notes.iter().map(|n| (n.pitch, s.tempo.tick_to_samples(base + n.start, s.sample_rate))));
        }
    }
    out.sort_unstable();
    out
}

/// Play from zero with Cycle on over `[start, end)` and step until the playhead is `at`.
fn playing_cycle_at(start: i64, end: i64, at: i64) -> (StudioApp, TrackId, transit_test_support::TestDir) {
    let (mut app, dir) = armed();
    let t = app.engine.session().tracks[0].id;
    cmd(&mut app, "transport.loop", json!({"start": start, "end": end})).unwrap();
    cmd(&mut app, "options.loop_playback", json!({"value": true})).unwrap();
    app.set_cursor(start, None);
    cmd(&mut app, "transport.play", json!({})).unwrap();
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Playing);
    until(&mut app, 400, |a| player(a).position() >= at);
    assert_eq!(player(&app).position(), at, "the playhead on a block boundary");
    (app, t, dir)
}

/// Step until the playhead would have passed `end` without a wrap; every playhead seen.
fn run_past(app: &mut StudioApp, end: i64) -> Vec<i64> {
    let mut seen = vec![player(app).position()];
    let blocks = usize::try_from((end - seen[0]) / 512 + 4).unwrap();
    for _ in 0..blocks {
        step(app);
        seen.push(player(app).position());
    }
    seen
}

// Audit 2026-12-12 A1-F1. 48 kHz, 120 BPM, 512-frame blocks, an armed MIDI track, Cycle
// [0, 96,000). Play from zero; punch in at 24,576; once the Record receipt retired, change a
// track's volume (an ordinary session plan); keep playing past 96,000. The transport must keep
// cycling (the playhead wraps at 96,000), and a note played at capture offset 77,424 (playhead
// 6,000 on the second lap) is placed at 6,000.
#[test]
#[ignore = "audit 2026-12-12 A1-F1: reproduces a defect; unignore with the fix"]
fn a_punch_into_a_running_cycle_keeps_cycling_across_a_later_plan_adoption() {
    let (mut app, t, _dir) = playing_cycle_at(0, 96_000, 24_576);
    cmd(&mut app, "transport.record", json!({})).unwrap();
    until(&mut app, 40, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    until(&mut app, 40, |a| !a.lifecycle.requests.tracked().record);
    let latch = player(&app).midi_recording_latch().unwrap();
    cmd(&mut app, "mix.volume", json!({"tracks": [t.0], "db": -6.0})).unwrap();
    let seen = run_past(&mut app, 96_000);
    let wrapped = seen.windows(2).any(|w| w[1] < w[0]);
    player(&app).inject_midi_capture(note(latch.output_frame + 77_424, t, 60, true));
    player(&app).inject_midi_capture(note(latch.output_frame + 77_524, t, 60, false));
    steps(&mut app, 4);
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Stopped);
    steps(&mut app, 3);
    let placed = note_samples(&app, t);
    eprintln!(
        "A1-F1 observed: latch frame {} sample {}; wrapped {wrapped}; playheads from the punch {:?}..{:?}; notes placed at {placed:?}",
        latch.output_frame,
        latch.position.sample,
        seen.first(),
        seen.last()
    );
    assert!(wrapped, "the transport still cycles after the plan adoption: playheads {seen:?}");
    assert_eq!(placed, vec![(60, 6_000)], "the note where it was played, on the second lap");
}

// Audit 2026-12-12 A2-F1. 48 kHz, an armed MIDI track, Cycle [48,000, 64,000) playing. Punch in
// at 56,192 (the block boundary nearest the report's 56,000), then about 2,000 samples later turn
// Low Latency on, whose replacement plan is adopted before 64,000. The transport must keep cycling
// (the playhead wraps at 64,000), and a note at capture offset 9,000 (first lap 7,808 samples
// long, so playhead 49,192 on the second lap) is placed at 49,200, the nearest tick (25 samples).
#[test]
#[ignore = "audit 2026-12-12 A2-F1: reproduces a defect; unignore with the fix"]
fn low_latency_during_a_punched_cycle_take_keeps_the_cycle_and_the_lap_cuts_together() {
    let (mut app, t, _dir) = playing_cycle_at(48_000, 64_000, 56_192);
    cmd(&mut app, "transport.record", json!({})).unwrap();
    until(&mut app, 40, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    let latch = player(&app).midi_recording_latch().unwrap();
    until(&mut app, 40, |a| player(a).position() >= 58_000);
    cmd(&mut app, "options.low_latency", json!({"value": true})).unwrap();
    let seen = run_past(&mut app, 64_000);
    let wrapped = seen.windows(2).any(|w| w[1] < w[0]);
    player(&app).inject_midi_capture(note(latch.output_frame + 9_000, t, 60, true));
    player(&app).inject_midi_capture(note(latch.output_frame + 9_100, t, 60, false));
    // Long enough to pass the short-lap threshold.
    until(&mut app, 200, |a| player(a).samples_since(latch, 48_000).is_some_and(|n| n > 30_000));
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Stopped);
    steps(&mut app, 3);
    let placed = note_samples(&app, t);
    eprintln!(
        "A2-F1 observed: latch sample {}; wrapped {wrapped}; playheads from the Low Latency edit {:?}..{:?}; notes placed at {placed:?}",
        latch.position.sample,
        seen.first(),
        seen.last()
    );
    assert!(wrapped, "the transport still cycles after the Low Latency plan: playheads {seen:?}");
    assert_eq!(placed, vec![(60, 49_200)], "the note where it was played, on the second lap, on the tick grid");
}

/// The control for the two cycle-punch reproductions above: the same punches with no plan adopted
/// after them (no volume change, no Low Latency) keep cycling, so the fixture itself wraps.
#[test]
fn a_punch_into_a_running_cycle_keeps_cycling_without_a_plan_adoption() {
    for (start, end, at) in [(0, 96_000, 24_576), (48_000, 64_000, 56_192)] {
        let (mut app, _t, _dir) = playing_cycle_at(start, end, at);
        cmd(&mut app, "transport.record", json!({})).unwrap();
        until(&mut app, 40, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
        until(&mut app, 40, |a| !a.lifecycle.requests.tracked().record);
        let seen = run_past(&mut app, end);
        assert!(seen.windows(2).any(|w| w[1] < w[0]), "cycle [{start}, {end}): wraps with no plan adopted: {seen:?}");
    }
}
