//! The host's conversion of heard records (ADR 0072 rule 2.13): the heard tick under the record's
//! own map placed through the document's map, Min:Secs under the record's map, and the hold when
//! the book no longer keeps a record's map. Pure: records and maps are given, no Player.

use super::heard::{Heard, convert};
use transit_playback::heard::HeardRecord;
use transit_playback::timeline_map::Position;
use transit_time::{SampleRate, TICKS_PER_QUARTER, TempoMap};

const SR: SampleRate = SampleRate::HZ_48000;

fn record(sample: i64, plan: u64) -> HeardRecord {
    HeardRecord {
        position: Position { sample, fraction: 0, denominator: 1 },
        plan,
        frame: 0,
        playing: true,
        approximate: false,
        generation: 1,
        output_delay_ns: Some(5_000_000),
        ordinal: None,
    }
}

fn map(bpm: f64) -> TempoMap {
    TempoMap::new(bpm, 4, 4).unwrap()
}

/// Rule 2.10's example at equal rates, on the host side (rule 2.13): 4/4, the session's one tempo
/// changed from 120 to 60 BPM while the render position is 96,000 (beat 4.0 under 120 BPM),
/// re-anchored to 192,000 (beat 4.0 under 60 BPM), `A` = 4,800. The heard records name the old plan
/// from 91,200 to 96,000, then the new plan from 192,000. The document's map is the new one. The
/// drawn position, placed through the document's map, passes beat 3.8, 3.9, 4.0, 4.1 with no
/// decrease and no skip; Min:Secs jumps by `R' − R` = 96,000 samples exactly at the boundary.
/// Base: no conversion (H2 not built). Negative control: `convert` returning the record's own
/// position whatever its map (`Some(_) => made(time, false)`): the drawn beat goes 1.9 to 2.0 and
/// then skips to 4.0, and the step assertion fails.
#[test]
fn bars_beats_stays_continuous_through_a_heard_re_anchor() {
    let (old, new) = (map(120.0), map(60.0));
    let doc = new.clone();
    let mut records: Vec<(HeardRecord, &TempoMap)> = (0..10).map(|i| (record(91_200 + i * 480, 1), &old)).collect();
    records.extend((0..10).map(|i| (record(192_000 + i * 960, 2), &new)));
    let mut last: Option<Heard> = None;
    let mut ticks = Vec::new();
    for (r, m) in &records {
        let shown = convert(r, Some(m), &doc, SR, last);
        if let Some(prev) = last
            && r.plan == 2
            && prev.time < 192_000
        {
            assert_eq!(shown.time - prev.time, 192_000 - 96_000 + 480, "Min:Secs jumps by the re-anchor's move when it is heard");
        }
        ticks.push(doc.samples_to_ticks_f(shown.position, SR));
        last = Some(shown);
    }
    let beat = TICKS_PER_QUARTER as f64;
    assert!((ticks[0] - 3.8 * beat).abs() < 0.01, "the first record is at beat 3.8: {}", ticks[0] / beat);
    assert!((ticks[10] - 4.0 * beat).abs() < 0.01, "the boundary record is at beat 4.0: {}", ticks[10] / beat);
    for w in ticks.windows(2) {
        let step = w[1] - w[0];
        assert!(step > 0.0, "the heard tick never decreases: {ticks:?}");
        assert!(step <= 0.02 * beat + 0.01, "the heard tick never skips (one record is 0.02 beat): {ticks:?}");
    }
    assert_eq!(last.map(|h| h.position), Some(192_000 + 9 * 960), "after the boundary the drawn position is the record's own");
}

/// Rule 2.13: a record naming a plan whose map the book no longer keeps (65 plans issued inside one
/// heard window) holds the last converted position and marks it approximate, until a record names
/// a kept map. A new stream generation never holds the old one's position. Base: no conversion.
/// Negative control: the `None` arm returning the record's own position (`made(time, true)`): the
/// held-position assertion fails by the 2,400 samples the record moved.
#[test]
fn a_map_the_book_no_longer_keeps_holds_the_playhead_and_marks_it_approximate() {
    let doc = map(120.0);
    let kept = convert(&record(48_000, 1), Some(&doc), &doc, SR, None);
    assert!(!kept.approximate);
    let held = convert(&record(50_400, 66), None, &doc, SR, Some(kept));
    assert_eq!(held.position, 48_000, "the playhead holds");
    assert_eq!(held.time, 48_000, "Min:Secs holds with it");
    assert!(held.approximate, "and is approximate");
    let back = convert(&record(52_800, 67), Some(&doc), &doc, SR, Some(held));
    assert_eq!((back.position, back.approximate), (52_800, false), "a record naming a kept map is shown at once");
    let other = convert(&HeardRecord { generation: 2, ..record(1_000, 68) }, None, &doc, SR, Some(back));
    assert_eq!((other.position, other.approximate), (1_000, true), "no hold across stream generations");
}

/// An approximate record stays approximate through the conversion, and an exact one is exact.
#[test]
fn the_record_marks_carry_through_the_conversion() {
    let doc = map(120.0);
    let exact = convert(&record(9_600, 1), Some(&doc), &doc, SR, None);
    let approx = convert(&HeardRecord { approximate: true, ..record(9_600, 1) }, Some(&doc), &doc, SR, None);
    assert_eq!((exact.position, exact.approximate, approx.position, approx.approximate), (9_600, false, 9_600, true));
}
