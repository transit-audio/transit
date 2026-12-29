use transit_midi::ops::*;
use transit_midi::*;

fn n(pitch: u8, start: i64, length: i64) -> Note {
    Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length }
}

fn starts(notes: &[Note]) -> Vec<i64> {
    notes.iter().map(|n| n.start).collect()
}

#[test]
fn quantize_full_strength() {
    let mut notes = vec![n(60, 10, 200), n(60, 230, 100), n(60, 365, 50), n(60, -20, 40)];
    quantize(&mut notes, &QuantizeOptions { grid_ticks: 240, ..Default::default() });
    assert_eq!(starts(&notes), vec![0, 240, 480, 0]);
    // Durations preserved by default.
    assert_eq!(notes.iter().map(|n| n.length).collect::<Vec<_>>(), vec![200, 100, 50, 40]);
}

#[test]
fn quantize_half_strength() {
    let mut notes = vec![n(60, 20, 100), n(60, 220, 100)];
    quantize(&mut notes, &QuantizeOptions { grid_ticks: 240, strength: 0.5, ..Default::default() });
    assert_eq!(starts(&notes), vec![10, 230]);
}

#[test]
fn quantize_swing() {
    // 100% swing on a 1/8 (480) grid moves odd lines by 480/3 = 160 (triplet feel).
    let mut notes = vec![n(60, 0, 10), n(60, 470, 10), n(60, 650, 10), n(60, 950, 10)];
    quantize(&mut notes, &QuantizeOptions { grid_ticks: 480, swing: 1.0, ..Default::default() });
    assert_eq!(starts(&notes), vec![0, 640, 640, 960]);
    let mut notes = vec![n(60, 480, 10)];
    quantize(&mut notes, &QuantizeOptions { grid_ticks: 480, swing: 0.5, ..Default::default() });
    assert_eq!(starts(&notes), vec![560]);
}

#[test]
fn quantize_include_exclude() {
    let opts = QuantizeOptions { grid_ticks: 240, include_within: 0.5, ..Default::default() };
    // Half grid = 120; include within 60 ticks.
    let mut notes = vec![n(60, 50, 10), n(60, 100, 10)];
    quantize(&mut notes, &opts);
    assert_eq!(starts(&notes), vec![0, 100]);

    let opts = QuantizeOptions { grid_ticks: 240, exclude_within: 0.25, ..Default::default() };
    // Exclude closer than 30 ticks.
    let mut notes = vec![n(60, 20, 10), n(60, 50, 10)];
    quantize(&mut notes, &opts);
    assert_eq!(starts(&notes), vec![20, 0]);
}

#[test]
fn quantize_ends_and_duration() {
    let mut notes = vec![n(60, 10, 220)];
    quantize(&mut notes, &QuantizeOptions { grid_ticks: 240, quantize_ends: true, ..Default::default() });
    assert_eq!((notes[0].start, notes[0].length), (0, 240));

    let mut notes = vec![n(60, 10, 220)];
    quantize(&mut notes, &QuantizeOptions { grid_ticks: 240, preserve_duration: false, ..Default::default() });
    assert_eq!((notes[0].start, notes[0].length), (0, 230));

    // Ends quantized onto the start line still keep a length of at least 1.
    let mut notes = vec![n(60, 10, 5)];
    quantize(&mut notes, &QuantizeOptions { grid_ticks: 240, quantize_ends: true, ..Default::default() });
    assert_eq!(notes[0].length, 1);
}

#[test]
fn quantize_random_is_deterministic_and_bounded() {
    let opts = QuantizeOptions { grid_ticks: 240, random: 0.5, ..Default::default() };
    let mut a: Vec<Note> = (0..50).map(|i| n(60, i * 240 + 7, 10)).collect();
    let mut b = a.clone();
    quantize(&mut a, &opts);
    quantize(&mut b, &opts);
    assert_eq!(a, b);
    for (i, note) in a.iter().enumerate() {
        assert!((note.start - i as i64 * 240).abs() <= 60);
    }
    let mut c: Vec<Note> = (0..50).map(|i| n(60, i * 240 + 7, 10)).collect();
    quantize_with_seed(&mut c, &opts, 42);
    assert_ne!(a, c);
}

#[test]
fn quantize_degenerate_options() {
    let mut notes = vec![n(60, 17, 10)];
    quantize(&mut notes, &QuantizeOptions { grid_ticks: 0, ..Default::default() });
    quantize(&mut notes, &QuantizeOptions { grid_ticks: -5, ..Default::default() });
    assert_eq!(notes[0].start, 17);
    quantize(&mut notes, &QuantizeOptions { grid_ticks: 240, strength: f32::NAN, swing: f32::INFINITY, ..Default::default() });
    assert_eq!(notes[0].start, 17);
    let mut extreme = vec![n(60, i64::MAX - 10, 1), n(60, i64::MIN + 10, 1)];
    quantize(&mut extreme, &QuantizeOptions { grid_ticks: i64::MAX, random: 1.0, ..Default::default() });
}

#[test]
fn transpose_clamps() {
    let mut notes = vec![n(0, 0, 1), n(60, 0, 1), n(127, 0, 1)];
    transpose(&mut notes, 12);
    assert_eq!(notes.iter().map(|n| n.pitch).collect::<Vec<_>>(), vec![12, 72, 127]);
    transpose(&mut notes, -100);
    assert_eq!(notes.iter().map(|n| n.pitch).collect::<Vec<_>>(), vec![0, 0, 27]);
    transpose(&mut notes, i32::MAX);
    assert!(notes.iter().all(|n| n.pitch == 127));
}

#[test]
fn velocity_ops() {
    let base = vec![n(60, 0, 1), n(60, 100, 1), n(60, 200, 1)];
    let vels = |v: &[Note]| v.iter().map(|n| n.velocity).collect::<Vec<_>>();

    let mut v = base.clone();
    change_velocity(&mut v, VelocityOp::Set(0));
    assert_eq!(vels(&v), vec![1, 1, 1]);
    change_velocity(&mut v, VelocityOp::Set(200));
    assert_eq!(vels(&v), vec![127, 127, 127]);

    let mut v = base.clone();
    change_velocity(&mut v, VelocityOp::Add(50));
    assert_eq!(vels(&v), vec![127; 3]);
    change_velocity(&mut v, VelocityOp::Add(-500));
    assert_eq!(vels(&v), vec![1; 3]);

    let mut v = base.clone();
    change_velocity(&mut v, VelocityOp::Scale(0.5));
    assert_eq!(vels(&v), vec![50; 3]);
    change_velocity(&mut v, VelocityOp::Scale(f32::NAN));
    assert_eq!(vels(&v), vec![50; 3]);

    let mut v = vec![n(60, 0, 1), n(60, 0, 1)];
    v[0].velocity = 10;
    v[1].velocity = 120;
    change_velocity(&mut v, VelocityOp::Limit { min: 100, max: 30 });
    assert_eq!(vels(&v), vec![30, 100]);

    let mut v = base.clone();
    change_velocity(&mut v, VelocityOp::Ramp { from: 20, to: 120 });
    assert_eq!(vels(&v), vec![20, 70, 120]);

    let mut a = base.clone();
    let mut b = base.clone();
    change_velocity(&mut a, VelocityOp::Humanize(10));
    change_velocity(&mut b, VelocityOp::Humanize(10));
    assert_eq!(a, b);
    assert!(a.iter().all(|n| (90..=110).contains(&n.velocity)));
}

#[test]
fn duration_ops() {
    let lens = |v: &[Note]| v.iter().map(|n| n.length).collect::<Vec<_>>();
    let base = vec![n(60, 0, 100), n(62, 480, 100), n(64, 480, 50), n(60, 960, 100)];

    let mut v = base.clone();
    change_duration(&mut v, DurationOp::Set(0));
    assert_eq!(lens(&v), vec![1; 4]);

    let mut v = base.clone();
    change_duration(&mut v, DurationOp::Add(-75));
    assert_eq!(lens(&v), vec![25, 25, 1, 25]);

    let mut v = base.clone();
    change_duration(&mut v, DurationOp::Scale(2.0));
    assert_eq!(lens(&v), vec![200, 200, 100, 200]);

    let mut v = base.clone();
    change_duration(&mut v, DurationOp::Legato { gap: 10 });
    assert_eq!(lens(&v), vec![470, 470, 470, 100]);

    let mut v = vec![n(60, 0, 500), n(60, 200, 500), n(61, 100, 500), Note { channel: 1, ..n(60, 100, 500) }];
    change_duration(&mut v, DurationOp::RemoveOverlap);
    assert_eq!(lens(&v), vec![200, 500, 500, 500]);
}

#[test]
fn split_by_pitch() {
    let notes = vec![n(36, 0, 1), n(60, 1, 1), n(72, 2, 1), n(48, 3, 1)];
    let (inside, outside) = split_notes(&notes, 60, 40);
    assert_eq!(inside.iter().map(|n| n.pitch).collect::<Vec<_>>(), vec![60, 48]);
    assert_eq!(outside.iter().map(|n| n.pitch).collect::<Vec<_>>(), vec![36, 72]);
}

#[test]
fn sequence_helpers() {
    let mut seq = Sequence {
        notes: vec![n(64, 100, 50), n(60, 100, 10), n(60, 100, 30), n(60, 0, 10), Note { channel: 2, ..n(60, 0, 10) }].into(),
        ctrls: vec![
            CtrlEvent { tick: 500, channel: 0, kind: CtrlKind::Cc(1), value: 1 },
            CtrlEvent { tick: 5, channel: 0, kind: CtrlKind::Cc(1), value: 2 },
            CtrlEvent { tick: 500, channel: 0, kind: CtrlKind::Cc(1), value: 3 },
            CtrlEvent { tick: 500, channel: 0, kind: CtrlKind::Cc(2), value: 4 },
        ],
    };
    assert_eq!(seq.end_tick(), 500);
    seq.sort();
    assert_eq!(starts(&seq.notes), vec![0, 0, 100, 100, 100]);
    assert_eq!(seq.notes[2].pitch, 60);
    assert_eq!(seq.notes_in(0, 100).count(), 2);

    let removed = seq.remove_duplicates();
    assert_eq!(removed, 2);
    assert_eq!(seq.notes.len(), 4);
    let kept = seq.notes.iter().find(|n| n.start == 100 && n.pitch == 60).unwrap();
    assert_eq!(kept.length, 30);
    assert_eq!(seq.ctrls.iter().map(|c| c.value).collect::<Vec<_>>(), vec![2, 3, 4]);
    assert_eq!(seq.remove_duplicates(), 0);
    assert_eq!(Sequence::default().end_tick(), 0);
}

#[test]
fn sequence_serde_round_trip() {
    let seq =
        Sequence { notes: vec![n(60, 0, 1)].into(), ctrls: vec![CtrlEvent { tick: 1, channel: 0, kind: CtrlKind::PolyPressure(60), value: 9 }] };
    let json = serde_json::to_string(&seq).unwrap();
    assert_eq!(serde_json::from_str::<Sequence>(&json).unwrap(), seq);
}

fn poly(tick: i64, channel: u8, key: u8) -> CtrlEvent {
    CtrlEvent { tick, channel, kind: CtrlKind::PolyPressure(key), value: 50 }
}

#[test]
fn follow_note_changes_moves_only_pressure_inside_the_span_on_the_channel_of_changed_notes() {
    let before = vec![n(60, 0, 480), Note { channel: 1, ..n(60, 0, 480) }, n(64, 0, 480)];
    let mut after = before.clone();
    after[0].pitch = 62;
    after[2].pitch = 127;
    let mut ctrls = vec![poly(10, 0, 60), poly(10, 1, 60), poly(10, 0, 64), poly(480, 0, 60), poly(10, 0, 99)];
    follow_note_changes(&mut ctrls, &before, &after);
    let keys: Vec<_> = ctrls.iter().map(|c| c.kind).collect();
    // Channel 0 key 60 and key 64 follow, and the event at the note's end tick (the release's 0,
    // owned by the note that ends there); channel 1 (note unchanged) and the event no note owns stay.
    assert_eq!(
        keys,
        vec![
            CtrlKind::PolyPressure(62),
            CtrlKind::PolyPressure(60),
            CtrlKind::PolyPressure(127),
            CtrlKind::PolyPressure(62),
            CtrlKind::PolyPressure(99)
        ]
    );
}

/// Pressure at exactly a note's end tick belongs to that note when no note's span holds the tick
/// (#676 review A2); when the next note on the key starts there, it is that note's.
/// Fails before the fallback: the release's 0 stayed on the old key. Negative control: drop the
/// `.or_else(..)` in `follow_note_changes`.
#[test]
fn pressure_at_a_notes_end_tick_follows_that_note_unless_the_next_note_starts_there() {
    let before = vec![n(60, 0, 480), n(60, 480, 480), n(64, 0, 240), Note { channel: 2, ..n(64, 0, 240) }];
    let mut after = before.clone();
    after[0].pitch = 61;
    after[1].pitch = 72;
    after[2].pitch = 65;
    let mut ctrls = vec![poly(480, 0, 60), poly(960, 0, 60), poly(240, 0, 64), poly(240, 2, 64), poly(241, 0, 64)];
    follow_note_changes(&mut ctrls, &before, &after);
    let keys: Vec<_> = ctrls.iter().map(|c| c.kind).collect();
    assert_eq!(
        keys,
        vec![
            CtrlKind::PolyPressure(72),
            CtrlKind::PolyPressure(72),
            CtrlKind::PolyPressure(65),
            CtrlKind::PolyPressure(64),
            CtrlKind::PolyPressure(64)
        ],
        "480: the second note's start; 960 and 240: their notes' ends; channel 2 unchanged; 241: no owner"
    );
}

/// The shared operation: an edit through `edit_notes` moves the aftertouch with the pitches it
/// changed and sorts the sequence. Negative control: drop the `follow_note_changes` call in
/// `edit_notes`.
#[test]
fn edit_notes_changes_pitches_with_their_aftertouch_and_sorts() {
    let mut seq = Sequence { notes: vec![n(60, 480, 480), n(64, 0, 480)].into(), ctrls: vec![poly(500, 0, 60), poly(10, 0, 64)] };
    let returned = edit_notes(&mut seq, |notes| {
        notes[0].pitch = 48;
        notes.len()
    });
    assert_eq!(returned, 2);
    assert_eq!(seq.notes, vec![n(64, 0, 480), n(48, 480, 480)], "sorted");
    assert_eq!(
        seq.ctrls.iter().map(|c| (c.tick, c.kind)).collect::<Vec<_>>(),
        vec![(10, CtrlKind::PolyPressure(64)), (500, CtrlKind::PolyPressure(48))]
    );
}

#[test]
fn split_ctrls_copies_channel_wide_events_and_moves_poly_pressure_in_range() {
    let wide = |kind| CtrlEvent { tick: 0, channel: 0, kind, value: 1 };
    let ctrls = vec![
        wide(CtrlKind::PitchBend),
        wide(CtrlKind::Program),
        wide(CtrlKind::ChannelPressure),
        wide(CtrlKind::Cc(64)),
        poly(0, 0, 70),
        poly(0, 0, 50),
    ];
    let (hit, rest) = split_ctrls(&ctrls, 127, 60);
    assert_eq!(hit.len(), 5, "four channel-wide copies and the pressure for key 70");
    assert!(hit.contains(&poly(0, 0, 70)) && !hit.contains(&poly(0, 0, 50)));
    assert_eq!(rest.len(), 5, "four channel-wide events stay, with the pressure for key 50");
    assert!(rest.contains(&poly(0, 0, 50)) && !rest.contains(&poly(0, 0, 70)));
}

/// Poly aftertouch moves in time with its note (#676, decided 2026-12-12): a diagonal move takes
/// it to the new key AND the new time, so another note holding the new key at the old time does
/// not receive it; a move in time alone and quantize carry it too. A trim or an extension of a
/// note's edges is not a move: its pressure keeps its time.
/// Negative control: make `moved_by` return the start's change unconditionally (the trim cases fail).
#[test]
fn poly_aftertouch_moves_in_time_with_its_note() {
    // A left-edge trim is not a move (#676): C4 0..960 and C4 960..1920, pressure every 120 ticks on
    // each; the first trimmed to start at 480 keeps every tick, so none of its pressure lands in the
    // second C4. Fails with the unconditional shift (its events moved to 480..1320).
    let pressure = |from: i64| (0..8).map(move |k| poly(from + 120 * k, 0, 60));
    let two = Sequence { notes: vec![n(60, 0, 960), n(60, 960, 960)].into(), ctrls: pressure(0).chain(pressure(960)).collect() };
    let mut seq = two.clone();
    edit_notes(&mut seq, |notes| {
        notes[0].start = 480;
        notes[0].length = 480;
    });
    assert_eq!(seq.ctrls, two.ctrls, "a left trim keeps every tick; the events before 480 stay where they were");
    // A right-edge trim (end earlier): the events past the new end stay where they were.
    let mut seq = two.clone();
    edit_notes(&mut seq, |notes| notes[0].length = 240);
    assert_eq!(seq.ctrls, two.ctrls);
    // Both edges trimmed: still not a move.
    let mut seq = two.clone();
    edit_notes(&mut seq, |notes| {
        notes[0].start = 240;
        notes[0].length = 480;
    });
    assert_eq!(seq.ctrls, two.ctrls);
    // Extended at the start (end kept): not a move either.
    let mut seq = two.clone();
    edit_notes(&mut seq, |notes| {
        notes[1].start = 900;
        notes[1].length = 1020;
    });
    assert_eq!(seq.ctrls, two.ctrls);
    // A move and a resize in one edit (start +1920, end +1440): both edges moved later, so the
    // pressure keeps its place after the onset: +1920.
    let mut seq = two.clone();
    edit_notes(&mut seq, |notes| {
        notes[1].start = 960 + 1920;
        notes[1].length = 480;
    });
    let moved: Vec<i64> = seq.ctrls.iter().map(|c| c.tick).filter(|t| *t >= 960).collect();
    assert_eq!(moved, (0..8).map(|k| 2880 + 120 * k).collect::<Vec<_>>());
    // A chord C4 + E4 at 0..480 with aftertouch on C4 at 100 and on E4 at 200.
    let chord = Sequence { notes: vec![n(60, 0, 480), n(64, 0, 480)].into(), ctrls: vec![poly(100, 0, 60), poly(200, 0, 64)] };
    // Diagonal: C4 one bar later and up to E4. Its pressure goes to E4 at 1920 + 100, not into the E4 that stayed.
    let mut seq = chord.clone();
    edit_notes(&mut seq, |notes| {
        notes[0].pitch = 64;
        notes[0].start = 1920;
    });
    let at: Vec<_> = seq.ctrls.iter().map(|c| (c.tick, c.kind)).collect();
    assert_eq!(at, vec![(200, CtrlKind::PolyPressure(64)), (2020, CtrlKind::PolyPressure(64))]);
    // In time only.
    let mut seq = chord.clone();
    edit_notes(&mut seq, |notes| notes[1].start = 960);
    let at: Vec<_> = seq.ctrls.iter().map(|c| (c.tick, c.kind)).collect();
    assert_eq!(at, vec![(100, CtrlKind::PolyPressure(60)), (1160, CtrlKind::PolyPressure(64))]);
    // Quantize: a late note pulled to the grid takes its pressure along.
    let mut seq = Sequence { notes: vec![n(60, 250, 200)].into(), ctrls: vec![poly(300, 0, 60), poly(450, 0, 60)] };
    edit_notes(&mut seq, |notes| quantize(notes, &QuantizeOptions { grid_ticks: 240, ..QuantizeOptions::default() }));
    assert_eq!(seq.notes[0].start, 240);
    assert_eq!(seq.ctrls.iter().map(|c| c.tick).collect::<Vec<_>>(), vec![290, 440], "the release 0 at the end tick too");
}

/// The earliest tick bounds what every option adds up to; a note already before it stays put.
#[test]
fn quantize_goes_no_earlier_than_its_limit() {
    let at = |start: i64, opts: QuantizeOptions| {
        let mut notes = [Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start, length: 100 }];
        quantize(&mut notes, &opts);
        (notes[0].start, notes[0].length)
    };
    let limit = QuantizeOptions { grid_ticks: 960, earliest: -1680, ..Default::default() };
    assert_eq!(at(-1680, limit), (-1680, 100));
    assert_eq!(at(-1600, limit), (-1680, 100));
    assert_eq!(at(-1400, limit), (-960, 100), "a line after the limit");
    assert_eq!(at(-1800, limit), (-1800, 100), "already before it");
    assert_eq!(at(-2500, limit), (-2500, 100));
    assert_eq!(at(-1680, QuantizeOptions { preserve_duration: false, ..limit }), (-1680, 100));
    for start in -1680..-1200 {
        assert!(at(start, QuantizeOptions { random: 1.0, ..limit }).0 >= -1680);
    }
    assert_eq!(at(-1680, QuantizeOptions { grid_ticks: 960, ..Default::default() }), (-1920, 100), "no limit unless one is given");
}

/// The latest tick bounds the notes that start no later; one past it is quantized as if there were none.
#[test]
fn quantize_goes_no_later_than_its_limit() {
    let at = |start: i64, opts: QuantizeOptions| {
        let mut notes = [n(60, start, 100)];
        quantize(&mut notes, &opts);
        (notes[0].start, notes[0].length)
    };
    let limit = QuantizeOptions { grid_ticks: 960, latest: 3839, ..Default::default() };
    assert_eq!(at(3839, limit), (3839, 100));
    assert_eq!(at(3720, limit), (3839, 100));
    assert_eq!(at(3000, limit), (2880, 100), "a line before the limit");
    assert_eq!(at(3840, limit), (3840, 100), "past it already");
    assert_eq!(at(3900, limit), (3840, 100));
    assert_eq!(at(4700, limit), (4800, 100));
    assert_eq!(at(3839, QuantizeOptions { quantize_ends: true, ..limit }), (3839, 1), "the end on its own line");
    for start in 3500..3840 {
        assert!(at(start, QuantizeOptions { random: 1.0, ..limit }).0 <= 3839);
    }
}
