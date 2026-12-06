//! ADR 0043 slice 1 groundwork: the selected-source ingress decode, identities and validation.
//! Deterministic and device-free: the composed parser test plays an in-process fake input's
//! callback with supplied stamps; no Player, no system MIDI and no clock.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use transit_midi_io::InputConfig;
use transit_midi_io::fake::Fake;

fn spp(p: u16) -> Decoded {
    Decoded::Message(SourceMessage::SongPosition(SongPosition::new(p).unwrap()))
}

#[test]
fn decode_accepts_exactly_the_four_source_messages() {
    assert_eq!(decode(&[0xfa]), Decoded::Message(SourceMessage::Start));
    assert_eq!(decode(&[0xfb]), Decoded::Message(SourceMessage::Continue));
    assert_eq!(decode(&[0xfc]), Decoded::Message(SourceMessage::Stop));
    assert_eq!(decode(&[0xf2, 0, 0]), spp(0));
    assert_eq!(decode(&[0xf2, 5, 1]), spp(5 + 128));
    assert_eq!(decode(&[0xf2, 127, 127]), spp(SongPosition::MAX));

    // Malformed or incomplete Song Position, and transport bytes with extra bytes: ignored.
    for malformed in [&[0xf2][..], &[0xf2, 5], &[0xf2, 0x80, 0], &[0xf2, 0, 0x80], &[0xf2, 0, 0xfa], &[0xf2, 1, 2, 3], &[0xfa, 0], &[0xfc, 0xfc]] {
        assert_eq!(decode(malformed), Decoded::Malformed, "{malformed:02x?}");
    }

    // MMC, learned notes and controllers, Clock and anything else stay outside this path.
    for other in [&[][..], &[0xf8], &[0x90, 60, 100], &[0xb0, 20, 127], &[0xf0, 0x7f, 0, 6, 2, 0xf7], &[0xf3, 1], &[0xff]] {
        assert_eq!(decode(other), Decoded::Other, "{other:02x?}");
    }
}

#[test]
fn song_position_is_an_absolute_sixteenth_from_bar_one() {
    assert_eq!(SongPosition::from_data(0, 0).map(SongPosition::sixteenths), Some(0));
    assert_eq!(SongPosition::from_data(127, 127).map(SongPosition::sixteenths), Some(16_383));
    assert_eq!(SongPosition::from_data(128, 0), None);
    assert_eq!(SongPosition::from_data(0, 128), None);
    assert_eq!(SongPosition::new(SongPosition::MAX).map(SongPosition::sixteenths), Some(16_383));
    assert_eq!(SongPosition::new(SongPosition::MAX + 1), None);
    // 240 model ticks per sixteenth (960 per quarter note): q = p / 4.
    assert_eq!(SongPosition::new(4).unwrap().ticks(), 960);
    assert_eq!(SongPosition::new(SongPosition::MAX).unwrap().ticks(), 240 * 16_383);
}

/// The input parser and [`decode`] together, over an in-process fake input with supplied stamps:
/// a real-time byte between Song Position's data bytes is its own message, ahead of the completed
/// Song Position; an incomplete Song Position publishes nothing and is counted as malformed.
#[test]
fn parsed_envelopes_decode_with_real_time_bytes_inside_song_position() {
    let fake = Fake::default();
    let key = fake.add_input("Fake Sync In");
    let io = fake.io();
    let (_handle, mut input) = io.open_input(&key, InputConfig::default()).unwrap();
    let port = fake.input_port(&key).unwrap();
    let decoded = |input: &mut transit_midi_io::InputConsumer| {
        let mut out = Vec::new();
        while let Some(envelope) = input.pop_transport() {
            out.push((envelope.seq, envelope.host_arrival_ns, decode(envelope.message())));
        }
        out
    };

    assert!(port.deliver_at(0, 100, &[0xf2, 5, 0xfa, 1]));
    assert!(port.deliver_at(0, 200, &[0xf2, 9, 0xfb, 0xfc, 0]));
    let got = decoded(&mut input);
    let messages: Vec<_> = got.iter().map(|(_, at, d)| (*at, *d)).collect();
    assert_eq!(
        messages,
        [
            (100, Decoded::Message(SourceMessage::Start)),
            (100, spp(5 + 128)),
            (200, Decoded::Message(SourceMessage::Continue)),
            (200, Decoded::Message(SourceMessage::Stop)),
            (200, spp(9)),
        ]
    );
    assert!(got.windows(2).all(|w| w[0].0 < w[1].0), "the opening's offered sequence orders them: {got:?}");

    // Incomplete: cut short by the end of the callback, or by a status byte; the real-time byte
    // inside still arrives on its own.
    let malformed = input.counters().malformed_bytes;
    assert!(port.deliver_at(0, 300, &[0xf2, 5]));
    assert!(port.deliver_at(0, 400, &[0xf2, 5, 0xfc, 0x90, 60, 100]));
    assert!(port.deliver_at(0, 500, &[1]), "a lone data byte in a later callback never completes the earlier F2");
    let got: Vec<_> = decoded(&mut input).into_iter().map(|(_, at, d)| (at, d)).collect();
    assert_eq!(got, [(400, Decoded::Message(SourceMessage::Stop))]);
    assert!(input.counters().malformed_bytes > malformed, "the incomplete Song Position is counted");
}

fn event(message: SourceMessage) -> SourceEvent {
    SourceEvent { source_generation: 3, port_generation: 7, seq: 20, arrival_ns: 1_000, message }
}

const SELECTED: SelectedSource =
    SelectedSource { source_generation: 3, port_generation: 7, cutoff: None, transport_buttons: true, feedback_suspended: false };

#[test]
fn ingress_validation_checks_each_identity_before_admission() {
    let start = event(SourceMessage::Start);
    assert_eq!(SelectedSource::check(Some(&SELECTED), &start), Ok(()));
    assert_eq!(SelectedSource::check(None, &start), Err(Ineligible::NoSource));
    assert_eq!(SelectedSource::check(Some(&SelectedSource { source_generation: 4, ..SELECTED }), &start), Err(Ineligible::StaleSource));
    assert_eq!(SelectedSource::check(Some(&SelectedSource { port_generation: 8, ..SELECTED }), &start), Err(Ineligible::OtherOpening));
    assert_eq!(SelectedSource::check(Some(&SelectedSource { transport_buttons: false, ..SELECTED }), &start), Err(Ineligible::ButtonsOff));
    assert_eq!(SelectedSource::check(Some(&SelectedSource { feedback_suspended: true, ..SELECTED }), &start), Err(Ineligible::FeedbackSuspended));

    // The cutoff is exclusive and per opening.
    let cut = |offered_sequence| SelectedSource { cutoff: Some(IngressCutoff { generation: 7, offered_sequence }), ..SELECTED };
    assert_eq!(SelectedSource::check(Some(&cut(20)), &start), Ok(()), "an offer at the cutoff is fresh");
    assert_eq!(SelectedSource::check(Some(&cut(21)), &start), Err(Ineligible::Cancelled));
    assert_eq!(SelectedSource::check(Some(&cut(u64::MAX)), &event(SourceMessage::Stop)), Err(Ineligible::Cancelled), "MAX covers every offer");
    let other_opening = IngressCutoff { generation: 6, offered_sequence: u64::MAX };
    assert!(!other_opening.cancels(7, 0), "another opening's cutoff compares nothing");
    assert!(other_opening.cancels(6, 0));
}

#[test]
fn followed_start_and_continue_resolve_their_targets() {
    let cycle = |start, end| Some(Range { start, end });
    // No effective cycle: bar 1 (sample zero), not the session start.
    assert_eq!(followed_start_target(None), 0);
    // Wholly at or after bar 1: the cycle start.
    assert_eq!(followed_start_target(cycle(0, 100)), 0);
    assert_eq!(followed_start_target(cycle(48_000, 96_000)), 48_000);
    // Straddling bar 1, wholly before it, and ending exactly at zero: bar 1.
    assert_eq!(followed_start_target(cycle(-48_000, 48_000)), 0);
    assert_eq!(followed_start_target(cycle(-96_000, -48_000)), 0);
    assert_eq!(followed_start_target(cycle(-48_000, 0)), 0);

    // Continue: the retained position floored at the session start, which may be before bar 1.
    assert_eq!(continue_target(-24_000, -48_000), -24_000);
    assert_eq!(continue_target(-96_000, -48_000), -48_000, "removing the zone floors a retained position");
    assert_eq!(continue_target(5_000, 0), 5_000);
    assert_eq!(continue_target(-5_000, 0), 0);
}
