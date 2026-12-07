//! The kept-pass identity in the session file (ADR 0039 amendment, A.4): tags on pending entries
//! and the placed marks round-trip, and a session with neither writes exactly what the build
//! before them wrote.
#![allow(clippy::unwrap_used)]

use crate::{PassId, Session, SourceId, UnplacedTake};
use transit_time::SampleRate;

/// FNV-1a over `bytes`: a fixed fingerprint of a whole session file.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// A session holding the three kinds of pending entry an untagged document can hold.
fn pending() -> Session {
    let mut s = Session::new("Song", SampleRate::HZ_48000);
    s.unplaced_takes.push(UnplacedTake::new("Audio Files/Vox_01.wav".into(), "refused".into(), Some(SourceId(7)), false));
    s.unplaced_takes.push(UnplacedTake::new("Audio Files/Song_1.midijournal".into(), "refused".into(), None, true));
    s.unplaced_takes.push("/rec/Take_01.wav (8.0 h of mono at 48 kHz)".into());
    s
}

#[test]
fn tags_and_placed_marks_round_trip_and_default_writes_nothing() {
    // Byte for byte what the build before the identity wrote: the length and fingerprint of
    // these two files were taken from that build's own output.
    let default = Session::default().to_json().unwrap();
    assert_eq!((default.len(), fnv1a(default.as_bytes())), (2425, 0x065a_9f33_cb81_cc27), "{default}");
    let untagged = pending().to_json().unwrap();
    assert_eq!((untagged.len(), fnv1a(untagged.as_bytes())), (2741, 0xbcd5_2c71_81bd_519f), "{untagged}");
    assert!(!untagged.contains("\"pass\"") && !untagged.contains("placed_passes"), "{untagged}");

    // Tagged entries and placed marks are saved and read back as they were.
    let (p, q) = (PassId::from_bits(0x0123_4567_89ab_cdef_0011_2233_4455_6677), PassId::from_bits(5));
    let mut s = pending();
    s.unplaced_takes = s.unplaced_takes.into_iter().map(|u| u.tagged(p)).collect();
    s.placed_passes.push(q);
    let text = s.to_json().unwrap();
    assert!(text.contains("\"pass\": \"0123456789abcdef0011223344556677\""), "{text}");
    assert!(text.contains("\"00000000000000000000000000000005\""), "{text}");
    let back = Session::from_json(&text).unwrap();
    assert_eq!((&back.unplaced_takes, &back.placed_passes), (&s.unplaced_takes, &s.placed_passes));
    assert_eq!(back.to_json().unwrap(), text, "saved again, unchanged");
    let tags: Vec<Option<PassId>> = back.unplaced_takes.iter().map(UnplacedTake::pass).collect();
    assert_eq!(tags, [Some(p), Some(p), None], "a legacy text entry is not a member of a pass");
    assert!(back.unplaced_takes.iter().take(2).all(|u| !u.retry_on_open()), "a tagged entry is never retried on open");

    // A saved file relocating its source keeps the entry's tag.
    let mut moved = back.unplaced_takes[0].clone();
    assert!(moved.follow_source(SourceId(7), "Audio Files/Vox_01.wav", "/new/Vox_01.wav"));
    assert_eq!(moved.pass(), Some(p));

    // The identity's text form is exact, and a malformed one is not read as some other pass.
    assert_eq!(PassId::from_text(&p.to_string()), Some(p));
    for bad in [
        "0123456789ABCDEF0011223344556677",
        "0123456789abcdef001122334455667",
        "0123456789abcdef00112233445566778",
        "+123456789abcdef0011223344556677",
        "",
    ] {
        assert_eq!(PassId::from_text(bad), None, "{bad:?}");
        let damaged = text.replace("0123456789abcdef0011223344556677", bad);
        assert!(Session::from_json(&damaged).is_err(), "{bad:?}");
    }
}
