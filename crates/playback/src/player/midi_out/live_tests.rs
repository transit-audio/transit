//! Live input to a hardware track the mix silences (#818, #888): most of it is not sent, and what is
//! not sent changes nothing: not what an opening owes on the channel, nor what waits there. The
//! output's word on it can trail the audio side's (control refreshes it once a service), so it is also
//! met by a track that has just been opened. No hardware MIDI is opened.
use super::chase_wire_tests::{Content, note_on};
use super::opening_tests::{B, BESIDE, OPENED, on_wire, opening, patches, push, run, withheld};
use super::*;

/// Both tracks on one port, live input echoed to both, and `silent` said of those in `silent`.
fn port(silent: &[u64]) -> Scheduler {
    Scheduler::new(|key| {
        let of = |t| Destination { silent: silent.contains(&t), ..destination(t, key, MidiOutChannel::AsRecorded, 0) };
        [OPENED, BESIDE].map(of).to_vec()
    })
}

/// Control says again which tracks are silent.
fn silence(s: &mut Scheduler, silent: &[u64]) {
    let key = s.key.clone();
    let of = |t| Destination { silent: silent.contains(&t), ..destination(t, &key, MidiOutChannel::AsRecorded, 0) };
    s.worker.request([OPENED, BESIDE].map(of).to_vec());
}

fn live(s: &mut Scheduler, at: u64, track: u64, bytes: &[u8]) {
    let mut m = [0; 3];
    m[..bytes.len()].copy_from_slice(bytes);
    assert!(s.echo.push(OutEvent { len: bytes.len() as u8, ..message(track, 0, m) }));
    s.at(at);
}

/// What the port received, without the times.
fn sent(s: &Scheduler) -> Vec<Vec<u8>> {
    on_wire(s).into_iter().map(|(_, m)| m).collect()
}

/// A controller, a bend and a pressure played on a track said to be silent, the opened one itself or a
/// neighbor on its channel, while the opening still owes these: the owed ones go before the next note.
#[test]
fn live_input_that_is_not_sent_leaves_the_owed_state_in_place() {
    for player in [OPENED, BESIDE] {
        let mut s = port(&[player]);
        let mut state = opening(B, 1, Content::Full);
        let pressure = OutEvent { len: 2, bytes: [0xD0, 55, 0], ..state[state.len() - 2] };
        state.insert(state.len() - 1, pressure);
        push(&mut s, state);
        push(&mut s, [note_on(OPENED, B + 2 * MS, 0, 60)]);
        run(&mut s, B, B + MS);
        for m in [&[0xB0, 1, 99][..], &[0xE0, 0, 100], &[0xD0, 99], &[0xB0, 74, 99]] {
            live(&mut s, B + MS + 1, player, m);
        }
        run(&mut s, B + MS + 2, B + 50 * MS);
        let wire = sent(&s);
        let note = wire.iter().position(|m| m[..] == [0x90, 60, 100]).unwrap_or_else(|| panic!("track {player}: the note is missing: {wire:x?}"));
        for owed in [&[0xB0, 1, 40][..], &[0xE0, 0, 72], &[0xD0, 55], &[0xB0, 74, 90]] {
            assert!(wire[..note].iter().any(|m| m == owed), "played on {player}: {owed:x?} before the note: {wire:x?}");
        }
        assert!(!wire.iter().any(|m| m.contains(&99) || m[..] == [0xE0, 0, 100]), "played on {player}: {wire:x?}");
    }
}

/// A bank and a program played on a silent neighbor while a note waits for its state: the note plays,
/// whether the neighbor was silent when they came, or became so while they waited for the group.
#[test]
fn a_live_program_that_is_not_sent_holds_no_note_back() {
    for late in [false, true] {
        let mut s = port(if late { &[] } else { &[BESIDE] });
        push(&mut s, opening(B, 1, Content::Small));
        push(&mut s, [note_on(OPENED, B, 0, 60)]);
        s.at(B);
        live(&mut s, B + 1, BESIDE, &[0xC0, 40]);
        silence(&mut s, &[BESIDE]);
        run(&mut s, B + 2, B + 50 * MS);
        let wire = on_wire(&s);
        assert_eq!(patches(&wire, 0), [(60, Some(5), [None; 2])], "silent late {late}: {wire:x?}");
        assert_eq!(withheld(&s), 0, "silent late {late}");
        assert!(!wire.iter().any(|(_, m)| m[..] == [0xC0, 40]), "silent late {late}: {wire:x?}");
    }
}

/// Nor does it make a neighbor's note take a turn: with an opened track's note waiting for its state, the
/// neighbor's goes at its own time, as it does with nothing played.
#[test]
fn a_live_program_that_is_not_sent_gives_a_neighbors_note_no_turn_to_wait_for() {
    let received = |played: bool| {
        let mut s = port(&[BESIDE]);
        push(&mut s, opening(B, 1, Content::Full));
        push(&mut s, [note_on(OPENED, B, 0, 60)]);
        s.at(B);
        if played {
            live(&mut s, B + 1, BESIDE, &[0xC0, 40]);
        }
        push(&mut s, [note_on(BESIDE, B + 2, 0, 64)]);
        s.at(B + 2);
        let at_once = sent(&s).iter().any(|m| m[..2] == [0x90, 64]);
        run(&mut s, B + 3, B + 50 * MS);
        (at_once, on_wire(&s))
    };
    let alone = received(false);
    assert!(alone.0, "the neighbor's note goes at its time: {:x?}", alone.1);
    assert_eq!(received(true), alone);
}

/// Silenced while it waits for the group, it no longer holds the note behind it for that group.
#[test]
fn a_waiting_live_program_silenced_since_lets_the_note_behind_it_go() {
    let mut s = port(&[]);
    push(&mut s, opening(B, 1, Content::Full));
    s.at(B);
    live(&mut s, B + 1, BESIDE, &[0xC0, 40]);
    push(&mut s, [note_on(BESIDE, B + 2, 0, 64)]);
    s.at(B + 2);
    let note = |m: &[u8]| m[..2] == [0x90, 64];
    assert!(!sent(&s).iter().any(|m| note(m)), "behind the program");
    silence(&mut s, &[BESIDE]);
    run(&mut s, B + 3, B + 50 * MS);
    let wire = sent(&s);
    let place = |what: &dyn Fn(&[u8]) -> bool| wire.iter().position(|m| what(m)).unwrap_or_else(|| panic!("missing: {wire:x?}"));
    assert!(place(&note) < place(&|m| m[..] == [0xC0, 5]), "{wire:x?}");
    assert!(!wire.iter().any(|m| m[..] == [0xC0, 40]), "{wire:x?}");
}

/// A live return to rest is sent from a silent track too, so it does take an owed value's place.
#[test]
fn a_live_return_to_rest_of_a_silent_track_stands_for_the_owed_value() {
    let mut s = port(&[OPENED]);
    push(&mut s, opening(B, 1, Content::Full));
    run(&mut s, B, B + MS);
    live(&mut s, B + MS + 1, OPENED, &[0xB0, 1, 0]);
    run(&mut s, B + MS + 2, B + 50 * MS);
    let wire = sent(&s);
    let wheel: Vec<_> = wire.iter().filter(|m| m[..2] == [0xB0, 1]).collect();
    assert_eq!(wheel, [&[0xB0, 1, 0]], "{wire:x?}");
}

/// A key pressed on a silent track was not sent, so its key-up is not either: also not once the track
/// is heard. A clip's note of that pitch, the track's own or a neighbor's, sounds to its own end.
#[test]
fn the_key_up_of_a_key_pressed_in_the_silence_does_not_end_a_note_of_its_pitch() {
    for sounding in [OPENED, BESIDE] {
        for heard_before_the_key_up in [false, true] {
            for up in [[0x80, 60, 0], [0x90, 60, 0]] {
                let mut s = port(&[]);
                push(&mut s, [note_on(sounding, B, 0, 60)]);
                s.at(B);
                silence(&mut s, &[OPENED]);
                live(&mut s, B + MS, OPENED, &[0x90, 60, 80]);
                if heard_before_the_key_up {
                    silence(&mut s, &[]);
                }
                live(&mut s, B + 2 * MS, OPENED, &up);
                let case = format!("track {sounding} sounds, heard {heard_before_the_key_up}, {up:x?}");
                assert_eq!(sent(&s), [[0x90, 60, 100]], "{case}");
                push(&mut s, [message(sounding, B + 5 * MS, [0x80, 60, 64])]);
                s.at(B + 5 * MS);
                assert_eq!(sent(&s), [[0x90, 60, 100], [0x80, 60, 64]], "{case}: its own end");
            }
        }
    }
}

/// The same for the sustain pedal: pressed and let go in the silence, it does not lift the clip's.
#[test]
fn a_pedal_pressed_in_the_silence_does_not_lift_the_clips() {
    let mut s = port(&[]);
    push(&mut s, [message(OPENED, B, [0xB0, 64, 127])]);
    s.at(B);
    silence(&mut s, &[OPENED]);
    live(&mut s, B + MS, OPENED, &[0xB0, 64, 127]);
    live(&mut s, B + 2 * MS, OPENED, &[0xB0, 64, 0]);
    assert_eq!(sent(&s), [[0xB0, 64, 127]]);
}

/// A key that was sent is ended by its own key-up: held into the silence, each press of two, and one
/// that waited behind a neighbor's program with its key-up behind it.
#[test]
fn the_key_up_of_a_key_that_was_sent_is_sent() {
    let mut s = port(&[]);
    let (on, off) = ([0x90, 60, 80], [0x80, 60, 0]);
    live(&mut s, B, OPENED, &on);
    live(&mut s, B + 1, OPENED, &on);
    silence(&mut s, &[OPENED]);
    for k in 0..3 {
        live(&mut s, B + MS + k, OPENED, &off);
    }
    assert_eq!(sent(&s), [on, on, off, off]);

    let mut s = port(&[]);
    push(&mut s, opening(B, 1, Content::Full));
    run(&mut s, B, B + MS);
    for (k, m) in [&[0xC0, 40][..], &on, &off].into_iter().enumerate() {
        live(&mut s, B + MS + 1 + k as u64, BESIDE, m);
    }
    assert!(!sent(&s).iter().any(|m| m[0] == 0x90), "behind the group");
    run(&mut s, B + MS + 5, B + 50 * MS);
    let wire = sent(&s);
    let place = |m: &[u8]| wire.iter().position(|w| w == m).unwrap_or_else(|| panic!("{m:x?} is missing: {wire:x?}"));
    assert!(place(&[0xC0, 40]) < place(&on) && place(&on) < place(&off), "{wire:x?}");
}

/// The ways the live route to a track ends, or the place it goes to.
#[derive(Clone, Copy, Debug)]
enum End {
    /// Main revokes it (disarm).
    Revoked,
    /// Control asks for the track without it, with no plan playing.
    Stopped,
    /// The same while a plan plays.
    Playing,
    /// The plan played now has the track on another channel.
    Moved,
}

/// What the port received when the neighbor's `pressed` went out live, then its clip's program waits
/// for the opening's group on their channel, `waits` is played behind that, before or after (`late`)
/// the track is silenced, and the live route ends there.
fn a_route_ending(end: End, pressed: &[u8], silent: bool, late: bool, waits: &[u8]) -> Vec<Vec<u8>> {
    let mut s = port(&[]);
    let key = s.key.clone();
    let of = |silent, echo, channel| {
        let beside = Destination { silent, echo, ..destination(BESIDE, &key, channel, 0) };
        vec![destination(OPENED, &key, MidiOutChannel::AsRecorded, 0), beside]
    };
    let plan = |s: &mut Scheduler, n, at_ns| {
        let plan = Kind::Plan(transit_mix::PlanGeneration::from_raw(n));
        push(s, [OutEvent { kind: plan, at_ns, ..OutEvent::default() }]);
    };
    if matches!(end, End::Playing | End::Moved) {
        let book = Arc::new(crate::plan_bridge::MapBook::default());
        book.issue_destinations(transit_mix::PlanGeneration::from_raw(1), of(false, true, MidiOutChannel::AsRecorded));
        book.issue_destinations(transit_mix::PlanGeneration::from_raw(2), of(silent, true, MidiOutChannel::Channel(9)));
        s.worker.sync.set_book(book);
        s.worker.request(of(false, true, MidiOutChannel::AsRecorded));
        plan(&mut s, 1, 1);
    }
    live(&mut s, B - 10 * MS, BESIDE, pressed);
    push(&mut s, opening(B, 1, Content::Full));
    push(&mut s, [OutEvent { len: 2, ..message(BESIDE, B, [0xC0, 40, 0]) }]);
    s.at(B);
    if !late {
        s.worker.request(of(silent, true, MidiOutChannel::AsRecorded));
    }
    live(&mut s, B + 1, BESIDE, waits);
    assert!(!sent(&s).iter().any(|m| m == waits), "{end:?}: {waits:x?} waits behind the program");
    if late {
        s.worker.request(of(silent, true, MidiOutChannel::AsRecorded));
    }
    match end {
        End::Revoked => s.worker.release_echo(BESIDE, 1),
        End::Stopped | End::Playing => s.worker.request(of(silent, false, MidiOutChannel::AsRecorded)),
        End::Moved => plan(&mut s, 2, B + 2),
    }
    run(&mut s, B + 2, B + 50 * MS);
    sent(&s)
}

const ENDS: [End; 4] = [End::Revoked, End::Stopped, End::Playing, End::Moved];

/// A sostenuto, soft or hold 2 pedal pressed live and let go in the silence, its pedal-up behind a
/// neighbor's group when the live route ends: it goes up once, with the release that ends the route.
#[test]
fn a_pedal_up_that_waits_when_the_live_route_ends_is_sent_from_a_silent_track_too() {
    for end in ENDS {
        for pedal in [66, 67, 69] {
            for silent in [false, true] {
                let wire = a_route_ending(end, &[0xB0, pedal, 127], silent, false, &[0xB0, pedal, 0]);
                let of: Vec<_> = wire.iter().filter(|m| m[..2] == [0xB0, pedal]).map(|m| m[2]).collect();
                assert_eq!(of, [127, 0], "{end:?}, pedal {pedal}, silent {silent}: {wire:x?}");
            }
        }
    }
}

/// The sustain pedal is lifted by the end of the route itself, once: its pedal-up that waited does not
/// follow, where it would stand for the pedal the opening still owes.
#[test]
fn a_sustain_up_that_waits_when_the_live_route_ends_is_not_sent_a_second_time() {
    for end in [End::Revoked, End::Stopped, End::Playing] {
        for silent in [false, true] {
            let wire = a_route_ending(end, &[0xB0, 64, 127], silent, false, &[0xB0, 64, 0]);
            let of: Vec<_> = wire.iter().filter(|m| m[..2] == [0xB0, 64]).map(|m| m[2]).collect();
            assert_eq!(of, [127, 0, 127], "{end:?}, silent {silent}: {wire:x?}");
        }
    }
}

/// Pressed and let go while both wait, it leaves nothing: its press goes nowhere, so nor does its end.
#[test]
fn a_sustain_pedal_pressed_and_let_go_behind_a_group_leaves_nothing_when_the_route_ends() {
    let mut s = port(&[]);
    push(&mut s, opening(B, 1, Content::Full));
    push(&mut s, [OutEvent { len: 2, ..message(BESIDE, B, [0xC0, 40, 0]) }]);
    s.at(B);
    live(&mut s, B + 1, BESIDE, &[0xB0, 64, 127]);
    live(&mut s, B + 2, BESIDE, &[0xB0, 64, 0]);
    s.worker.release_echo(BESIDE, 1);
    run(&mut s, B + 3, B + 50 * MS);
    let wire = sent(&s);
    let of: Vec<_> = wire.iter().filter(|m| m[..2] == [0xB0, 64]).map(|m| m[2]).collect();
    assert_eq!(of, [127], "the opening's: {wire:x?}");
}

/// A clip's pedal that waits when its track moves to another channel: let go, it goes up at the place
/// left; still to be pressed, it is not pressed there, where nothing would lift it.
#[test]
fn a_clips_waiting_pedal_goes_up_at_the_place_its_track_leaves_and_not_down() {
    for pedal in [66, 67, 69] {
        for (waits, want) in [(0, &[127, 0][..]), (127, &[])] {
            let mut s = port(&[]);
            let key = s.key.clone();
            let of = |channel| vec![destination(OPENED, &key, MidiOutChannel::AsRecorded, 0), destination(BESIDE, &key, channel, 0)];
            let book = Arc::new(crate::plan_bridge::MapBook::default());
            let plan = |n| OutEvent { kind: Kind::Plan(transit_mix::PlanGeneration::from_raw(n)), at_ns: 1, ..OutEvent::default() };
            book.issue_destinations(transit_mix::PlanGeneration::from_raw(1), of(MidiOutChannel::AsRecorded));
            book.issue_destinations(transit_mix::PlanGeneration::from_raw(2), of(MidiOutChannel::Channel(9)));
            s.worker.sync.set_book(book);
            push(&mut s, [plan(1)]);
            if waits == 0 {
                push(&mut s, [message(BESIDE, B - 10 * MS, [0xB0, pedal, 127])]);
                s.at(B - 10 * MS);
            }
            push(&mut s, opening(B, 1, Content::Full));
            push(&mut s, [OutEvent { len: 2, ..message(BESIDE, B, [0xC0, 40, 0]) }, message(BESIDE, B, [0xB0, pedal, waits])]);
            s.at(B);
            push(&mut s, [OutEvent { at_ns: B + 1, ..plan(2) }]);
            run(&mut s, B + 1, B + 50 * MS);
            let wire = sent(&s);
            let got: Vec<_> = wire.iter().filter(|m| m[..2] == [0xB0, pedal]).map(|m| m[2]).collect();
            assert_eq!(got, want, "pedal {pedal}, {waits} waits: {wire:x?}");
            assert!(wire.iter().any(|m| m[..] == [0xC0, 40]), "the program before it goes: {wire:x?}");
        }
    }
}

/// A controller that waits when its track is silenced and its live route ends is not sent, however the
/// route ends; a return to rest is, and so is either from a track that is heard.
#[test]
fn what_a_silent_track_does_not_send_is_not_sent_because_its_live_route_ends() {
    for end in ENDS {
        for (value, silent, goes) in [(99, true, false), (0, true, true), (99, false, true)] {
            let waits = [0xB0, 1, value];
            let wire = a_route_ending(end, &[0xB0, 1, 50], silent, true, &waits);
            assert_eq!(wire.iter().any(|m| m[..] == waits), goes, "{end:?}, {value}, silent {silent}: {wire:x?}");
        }
    }
}

/// An output that plays and stops before control has asked it for anything: once stopped it keeps no
/// plan, so a port control asks for then holds at once.
#[test]
fn a_worker_control_has_not_configured_keeps_no_plan_past_stop() {
    let mut s = Scheduler::new(|_| Vec::new());
    let drums = s.fake.add_output("Drums OUT");
    let book = Arc::new(crate::plan_bridge::MapBook::default());
    let plan = transit_mix::PlanGeneration::from_raw(1);
    book.issue_destinations(plan, vec![destination(1, &s.key, MidiOutChannel::AsRecorded, 0)]);
    s.worker.sync.set_book(book);
    push(&mut s, [OutEvent { kind: Kind::Plan(plan), at_ns: 1, ..OutEvent::default() }, note_on(1, B, 0, 60)]);
    assert_eq!(s.at(B), [[0x90, 60, 100]], "it plays at the plan's place");
    push(&mut s, [OutEvent { kind: Kind::Stop, at_ns: B + MS, ..OutEvent::default() }]);
    let stopped = s.at(B + MS).len();
    s.worker.request(vec![destination(1, &drums, MidiOutChannel::AsRecorded, 0)]);
    let old = s.fake.sent(&s.key).len();
    live(&mut s, B + 2 * MS, 1, &[0x90, 70, 100]);
    assert_eq!(s.fake.sent(&drums), [[0x90, 70, 100]], "live input goes to the port asked for");
    assert_eq!(s.fake.sent(&s.key).len(), old, "and not to the old one");
    assert!(old >= stopped);
}

/// Played, stopped, an External Instrument measured (it sends notes with the transport stopped), then
/// the track moved to another port and channel and a track added: live input goes where control says
/// now, on a port that is open.
#[test]
fn after_a_measurement_made_while_stopped_the_destinations_follow_control_at_once() {
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 0)]);
    let drums = s.fake.add_output("Drums OUT");
    let before = vec![destination(1, &s.key, MidiOutChannel::AsRecorded, 0)];
    let book = Arc::new(crate::plan_bridge::MapBook::default());
    let plan = transit_mix::PlanGeneration::from_raw;
    book.issue_destinations(plan(1), before.clone());
    s.worker.sync.set_book(Arc::clone(&book));
    s.worker.request(before);
    push(&mut s, [OutEvent { kind: Kind::Plan(plan(1)), at_ns: 1, ..OutEvent::default() }, note_on(1, B, 0, 60)]);
    s.at(B);
    push(&mut s, [OutEvent { kind: Kind::Stop, at_ns: B + MS, ..OutEvent::default() }]);
    s.at(B + MS);
    // The measurement's note and its end.
    push(&mut s, [note_on(1, B + 2 * MS, 0, 62), message(1, B + 3 * MS, [0x80, 62, 0])]);
    s.at(B + 3 * MS);
    let after = vec![destination(1, &drums, MidiOutChannel::Channel(4), 0), destination(2, &drums, MidiOutChannel::Channel(9), 0)];
    s.worker.request(after.clone());
    let old = s.fake.sent(&s.key).len();
    live(&mut s, B + 4 * MS, 1, &[0x90, 70, 100]);
    live(&mut s, B + 4 * MS + 1, 2, &[0x90, 71, 100]);
    assert_eq!(s.fake.sent(&s.key).len(), old, "nothing more at the port it left");
    assert_eq!(s.fake.sent(&drums), [[0x94, 70, 100], [0x99, 71, 100]]);
    // The next Play is the start it always was: at the new place, with nothing ended or withheld.
    book.issue_destinations(plan(2), after);
    push(&mut s, [OutEvent { kind: Kind::Plan(plan(2)), at_ns: 1, ..OutEvent::default() }, message(1, B + 5 * MS, [0x94, 72, 100])]);
    s.at(B + 5 * MS);
    assert_eq!(s.fake.sent(&drums)[2..], [[0x94, 72, 100]]);
    assert_eq!(withheld(&s), 0);
}
