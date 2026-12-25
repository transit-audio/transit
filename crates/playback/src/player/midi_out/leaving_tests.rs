//! What ends at the place a track leaves (another port or channel, or none) and where its live route
//! ends (#818, #888): what it holds there goes up, once and in time, and what it still had to send
//! disturbs nobody who plays there. No hardware MIDI is opened.
use super::chase_wire_tests::{Content, note_on};
use super::opening_tests::{B, BESIDE, OPENED, opening, push, run, withheld};
use super::*;

/// One on a channel of its own.
const APART: u64 = 3;

/// The pedals the output lifts: sustain, sostenuto, soft and hold 2.
const PEDALS: [u8; 4] = [64, 66, 67, 69];

/// Three tracks on one port, on the channels their events carry, live input echoed to each.
fn port() -> Scheduler {
    Scheduler::new(|key| [OPENED, BESIDE, APART].map(|t| destination(t, key, MidiOutChannel::AsRecorded, 0)).to_vec())
}

/// What control asks for when `track` is `now` and the others are as in [`port`].
fn asked(s: &Scheduler, track: u64, now: impl Fn(Destination) -> Destination) -> Vec<Destination> {
    let of = |t| destination(t, &s.key, MidiOutChannel::AsRecorded, 0);
    [OPENED, BESIDE, APART].map(|t| if t == track { now(of(t)) } else { of(t) }).to_vec()
}

fn live(s: &mut Scheduler, at: u64, track: u64, bytes: [u8; 3]) {
    assert!(s.echo.push(message(track, 0, bytes)));
    s.at(at);
}

fn program(track: u64, at_ns: u64) -> OutEvent {
    OutEvent { len: 2, ..message(track, at_ns, [0xC0, 40, 0]) }
}

/// `track` has another place from `at` on.
fn leave(s: &mut Scheduler, track: u64, at_ns: u64) {
    let i = s.worker.tracks.iter().position(|t| t.key == track).unwrap();
    s.worker.leave(i, &OutEvent { at_ns, ..OutEvent::default() });
}

fn sent(s: &Scheduler) -> Vec<Vec<u8>> {
    s.clock.sent_to("Synth OUT").into_iter().map(|(_, m)| m).collect()
}

/// The values the first channel's controller `number` was sent, in order.
fn values(s: &Scheduler, number: u8) -> Vec<u8> {
    sent(s).iter().filter(|m| m[..2] == [0xB0, number]).map(|m| m[2]).collect()
}

/// A track heard with a pedal of its clip's down leaves while its first note waits for the state, a
/// controller or a program behind that: the pedal still owed is not pressed at the place it left.
#[test]
fn a_pedal_an_opening_owes_is_not_pressed_at_the_place_its_track_leaves() {
    for pedal in [66, 67, 69] {
        for behind in [message(OPENED, B, [0xB0, 7, 20]), program(OPENED, B)] {
            let mut s = port();
            let mut state = opening(B, 1, Content::Full);
            let press = OutEvent { bytes: [0xB0, pedal, 127], ..state[0] };
            // Pedals go first, sustain before the others.
            state.insert(1, press);
            push(&mut s, state);
            push(&mut s, [note_on(OPENED, B, 0, 60), behind]);
            s.at(B);
            leave(&mut s, OPENED, B + 1);
            run(&mut s, B + 1, B + 50 * MS);
            assert_eq!(values(&s, pedal), [0u8; 0], "pedal {pedal}, behind the note {:x?}: {:x?}", behind.bytes, sent(&s));
            assert!(!s.worker.tracks.iter().any(Track::left), "it left");
        }
    }
}

/// A controller that waited behind its track's own note does not follow what a neighbor sends once the
/// track is gone. Behind a program, where the neighbor waits its turn too, it goes, before the neighbor's.
#[test]
fn a_controller_of_a_track_that_left_does_not_follow_a_neighbors() {
    for (front, want) in [(note_on(OPENED, B, 0, 60), &[99][..]), (program(OPENED, B), &[20, 99])] {
        let mut s = port();
        push(&mut s, opening(B, 1, Content::Full));
        push(&mut s, [front, message(OPENED, B, [0xB0, 7, 20])]);
        s.at(B);
        assert_eq!(values(&s, 7), [0u8; 0], "it waits");
        leave(&mut s, OPENED, B + 1);
        push(&mut s, [message(BESIDE, B + 2, [0xB0, 7, 99])]);
        run(&mut s, B + 1, B + 50 * MS);
        assert_eq!(values(&s, 7), want, "behind {:x?}: {:x?}", front.bytes, sent(&s));
    }
}

/// The same with the track's program behind both: the program and what queued behind it still go, the
/// controller ahead of it does not, and the note, which nothing at that place would end, does not sound.
#[test]
fn a_controller_ahead_of_the_program_of_a_track_that_left_does_not_follow_a_neighbors() {
    let mut s = port();
    push(&mut s, opening(B, 1, Content::Full));
    push(&mut s, [note_on(OPENED, B, 0, 60), message(OPENED, B, [0xB0, 7, 20])]);
    s.at(B);
    push(&mut s, [message(BESIDE, B + MS / 2, [0xB0, 7, 99])]);
    s.at(B + MS / 2);
    push(&mut s, [program(OPENED, B + MS), message(OPENED, B + MS, [0xB0, 11, 30])]);
    s.at(B + MS);
    leave(&mut s, OPENED, B + 2 * MS);
    run(&mut s, B + 2 * MS, B + 50 * MS);
    let wire = sent(&s);
    assert_eq!(values(&s, 7), [99], "{wire:x?}");
    assert_eq!(values(&s, 11), [30], "{wire:x?}");
    assert!(wire.iter().any(|m| m[..] == [0xC0, 40]), "the program: {wire:x?}");
    assert!(!wire.iter().any(|m| m[0] == 0x90), "the note: {wire:x?}");
    assert_eq!(withheld(&s), 1);
    assert!(!s.worker.tracks.iter().any(Track::left), "it left");
}

/// On a port with more to send than its wire carries nothing that waits has a turn. The notes and the
/// pedals of a track that leaves end at that instant all the same, and its waiting program, which a
/// neighbor's notes are behind, is not lost.
#[test]
fn a_track_that_leaves_a_saturated_port_ends_its_notes_and_pedals_at_once() {
    for pedal in PEDALS {
        let mut s = port();
        push(&mut s, [note_on(BESIDE, B - 10 * MS, 0, 70), message(BESIDE, B - 10 * MS, [0xB0, pedal, 127])]);
        push(&mut s, opening(B, 1, Content::Full));
        push(&mut s, [program(BESIDE, B)]);
        // Two messages each millisecond, where the wire carries one.
        push(&mut s, (0..80).map(|k| note_on(APART, B + k * MS / 2, 9, 80)));
        s.at(B);
        leave(&mut s, BESIDE, B + 1);
        run(&mut s, B + 1, B + 200 * MS);
        let wire = s.clock.sent_to("Synth OUT");
        let at = |what: &[u8]| wire.iter().find(|(_, m)| m == what).map(|(t, _)| *t);
        assert_eq!(at(&[0x80, 70, 64]), Some(B + 1), "pedal {pedal}: the note-off");
        assert_eq!(at(&[0xB0, pedal, 0]), Some(B + 1), "pedal {pedal}: the pedal-up");
        assert!(at(&[0xC0, 40]).is_some(), "pedal {pedal}: the program");
        assert!(!s.worker.tracks.iter().any(Track::left), "it left");
    }
}

/// A program waits when its track leaves, and behind it the end of a note that sounds, or a note and
/// its end: each note ends once, so no second note-off cuts a neighbor's note of that key. A waiting note
/// is withheld and reported, also when a controller that queued behind the program keeps the place.
#[test]
fn a_waiting_note_off_ends_its_note_once_when_the_track_leaves() {
    let (on, off) = ([0x90, 70, 100], [0x80, 70, 64]);
    for (sounds, controller) in [(true, false), (true, true), (false, false), (false, true)] {
        let mut s = port();
        if sounds {
            push(&mut s, [message(BESIDE, B - 10 * MS, on)]);
            s.at(B - 10 * MS);
        }
        push(&mut s, opening(B, 1, Content::Full));
        push(&mut s, [program(BESIDE, B)]);
        if !sounds {
            push(&mut s, [message(BESIDE, B, on)]);
        }
        push(&mut s, [message(BESIDE, B, off)]);
        if controller {
            push(&mut s, [message(BESIDE, B, [0xB0, 7, 20])]);
        }
        s.at(B);
        leave(&mut s, BESIDE, B + 1);
        run(&mut s, B + 1, B + 50 * MS);
        let of: Vec<_> = sent(&s).into_iter().filter(|m| m[1] == 70).collect();
        let want = if sounds { vec![on.to_vec(), off.to_vec()] } else { Vec::new() };
        assert_eq!(of, want, "sounds before {sounds}, controller {controller}: {:x?}", sent(&s));
        assert_eq!(withheld(&s), u64::from(!sounds), "sounds before {sounds}, controller {controller}");
    }
}

/// A clip's all sound off, reset of the controllers or all notes off that waits when its track leaves is not
/// lost: it goes at that instant, once.
#[test]
fn a_waiting_all_notes_off_goes_as_its_track_leaves() {
    for number in [120, 121, 123] {
        let mut s = port();
        push(&mut s, opening(B, 1, Content::Full));
        push(&mut s, [program(BESIDE, B), message(BESIDE, B, [0xB0, number, 0])]);
        s.at(B);
        assert_eq!(values(&s, number), [0u8; 0], "it waits");
        leave(&mut s, BESIDE, B + 1);
        s.at(B + 1);
        assert_eq!(values(&s, number), [0], "CC {number}: {:x?}", sent(&s));
        run(&mut s, B + 2, B + 50 * MS);
        assert_eq!(values(&s, number), [0], "CC {number}: {:x?}", sent(&s));
    }
}

/// Control silences a track and ends its live route in one request: a controller that waits is not
/// sent, whether a plan plays or not.
#[test]
fn a_track_silenced_as_its_live_route_ends_sends_no_waiting_controller() {
    for playing in [false, true] {
        let mut s = port();
        if playing {
            let book = Arc::new(crate::plan_bridge::MapBook::default());
            let plan = transit_mix::PlanGeneration::from_raw(1);
            book.issue_destinations(plan, asked(&s, BESIDE, |d| d));
            s.worker.sync.set_book(book);
            let all = asked(&s, BESIDE, |d| d);
            s.worker.request(all);
            push(&mut s, [OutEvent { kind: Kind::Plan(plan), at_ns: 1, ..OutEvent::default() }]);
        }
        push(&mut s, opening(B, 1, Content::Full));
        push(&mut s, [program(BESIDE, B)]);
        s.at(B);
        live(&mut s, B + 1, BESIDE, [0xB0, 7, 99]);
        assert_eq!(values(&s, 7), [0u8; 0], "it waits");
        let now = asked(&s, BESIDE, |d| Destination { silent: true, echo: false, ..d });
        s.worker.request(now);
        run(&mut s, B + 2, B + 50 * MS);
        assert_eq!(values(&s, 7), [0u8; 0], "a plan plays {playing}: {:x?}", sent(&s));
    }
}

/// The live route moves with the track at once, so a pedal it holds goes up at the place left at once,
/// and not after the output offset of the track, when a neighbor's opening has pressed its own there.
#[test]
fn a_live_pedal_goes_up_as_its_track_leaves_and_not_an_offset_later() {
    for offset_ms in [0, 5] {
        for waits in [false, true] {
            let mut s = port();
            let late = asked(&s, BESIDE, |d| Destination { offset_ns: offset_ms * 1_000_000, ..d });
            s.worker.request(late);
            live(&mut s, B - 20 * MS, BESIDE, [0xB0, 64, 127]);
            if waits {
                // A group and a program, so the pedal-up waits.
                push(&mut s, opening(B - 15 * MS, 1, Content::Full).into_iter().filter(|e| e.bytes[1] != 64 || e.kind == Kind::Opened));
                push(&mut s, [program(BESIDE, B - 15 * MS - offset_ms as u64 * MS)]);
                s.at(B - 15 * MS);
                live(&mut s, B - 15 * MS + 1, BESIDE, [0xB0, 64, 0]);
            }
            let left = if waits { B - 15 * MS + 2 } else { B - MS };
            leave(&mut s, BESIDE, left);
            push(&mut s, opening(left, 1, Content::Small));
            run(&mut s, left, B + 50 * MS);
            assert_eq!(values(&s, 64), [127, 0, 127], "offset {offset_ms} ms, waiting {waits}: {:x?}", sent(&s));
        }
    }
}

/// An all sound off, reset of the controllers or all notes off played live on a silenced track, which
/// waits when the live route ends, still goes: it only ends things.
#[test]
fn a_waiting_all_notes_off_is_sent_from_a_silent_track_whose_live_route_ends() {
    for number in [120, 121, 123] {
        let mut s = port();
        push(&mut s, opening(B, 1, Content::Full));
        push(&mut s, [program(BESIDE, B)]);
        s.at(B);
        let now = asked(&s, BESIDE, |d| Destination { silent: true, ..d });
        s.worker.request(now);
        live(&mut s, B + 1, BESIDE, [0xB0, number, 0]);
        assert_eq!(values(&s, number), [0u8; 0], "it waits");
        s.worker.release_echo(BESIDE, 1);
        run(&mut s, B + 2, B + 50 * MS);
        assert_eq!(values(&s, number), [0], "CC {number}: {:x?}", sent(&s));
    }
}

/// A plan silences a track and ends its live route: a controller that waits is not sent.
#[test]
fn a_track_a_plan_silences_as_its_live_route_ends_sends_no_waiting_controller() {
    let mut s = port();
    let book = Arc::new(crate::plan_bridge::MapBook::default());
    let plan = |n| {
        (transit_mix::PlanGeneration::from_raw(n), OutEvent { kind: Kind::Plan(transit_mix::PlanGeneration::from_raw(n)), ..OutEvent::default() })
    };
    book.issue_destinations(plan(1).0, asked(&s, BESIDE, |d| d));
    book.issue_destinations(plan(2).0, asked(&s, BESIDE, |d| Destination { silent: true, echo: false, ..d }));
    s.worker.sync.set_book(book);
    push(&mut s, [OutEvent { at_ns: 1, ..plan(1).1 }]);
    push(&mut s, opening(B, 1, Content::Full));
    push(&mut s, [program(BESIDE, B)]);
    s.at(B);
    live(&mut s, B + 1, BESIDE, [0xB0, 7, 99]);
    assert_eq!(values(&s, 7), [0u8; 0], "it waits");
    push(&mut s, [OutEvent { at_ns: B + 2, ..plan(2).1 }]);
    run(&mut s, B + 2, B + 50 * MS);
    assert_eq!(values(&s, 7), [0u8; 0], "{:x?}", sent(&s));
}

/// How the output learns that the device is gone: from its port poll, or from the pedal-up it fails to send.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Lost {
    Polled,
    Sending,
    /// Polled, and its tracks have no output for a while.
    Unused,
}

/// A device is unplugged with a pedal down, which its synth goes on holding, and the pedal is let go
/// while it is gone: it goes up when the device returns. One that comes back with no pedal down gets
/// the two resets every port gets, and no more.
#[test]
fn a_pedal_down_at_a_device_loss_goes_up_when_the_device_returns() {
    for pedal in PEDALS {
        for played_live in [false, true] {
            for lost in [Lost::Polled, Lost::Sending, Lost::Unused] {
                let mut s = port();
                let play = |s: &mut Scheduler, at, value| {
                    if played_live {
                        live(s, at, BESIDE, [0xB0, pedal, value]);
                    } else {
                        push(s, [message(BESIDE, at, [0xB0, pedal, value])]);
                        s.at(at);
                    }
                };
                play(&mut s, B, 127);
                let mut key = s.key.clone();
                // The port watcher sees the device before it goes.
                s.worker.poll_ports();
                s.fake.remove_output(&key);
                if lost != Lost::Sending {
                    s.worker.poll_ports();
                }
                s.fake.fail_sends(true);
                play(&mut s, B + MS, 0);
                s.fake.fail_sends(false);
                if lost == Lost::Unused {
                    let all = asked(&s, BESIDE, |d| d);
                    s.worker.set_destinations(Vec::new());
                    s.worker.set_destinations(all);
                }
                key = s.fake.add_output_with_id(&key.name, &key.id);
                s.worker.poll_ports();
                let case = format!("pedal {pedal}, live {played_live}, {lost:?}");
                let got = s.fake.sent(&key);
                let ups = got.iter().filter(|m| m[..] == [0xB0, pedal, 0]).count();
                assert_eq!(ups, 1, "{case}: {got:x?}");
                if lost != Lost::Unused {
                    let mut want = vec![vec![0xB0, 64, 0], vec![0xB0, pedal, 0], vec![0xB0, 123, 0]];
                    want.dedup();
                    assert_eq!(got, want, "{case}");
                    s.fake.remove_output(&key);
                    s.worker.poll_ports();
                    key = s.fake.add_output_with_id(&key.name, &key.id);
                    s.worker.poll_ports();
                    assert_eq!(s.fake.sent(&key), [[0xB0, 64, 0], [0xB0, 123, 0]], "{case}: again, with none down");
                }
            }
        }
    }
}

/// What ends what a track holds.
#[derive(Clone, Copy, Debug)]
enum Ends {
    Stop,
    Panic,
    /// A locate or a loop wrap: what playback holds.
    Jump,
    /// Control moves the track with nothing playing.
    Asked,
    /// The plan played moves it.
    Moved,
    /// Its live route is revoked.
    Revoked,
}

/// Each of the four pedals, pressed by a clip or live, goes up with all that ends what its track holds:
/// once. A jump ends nothing played live, and the end of the live route nothing of a clip's.
#[test]
fn every_pedal_goes_up_with_what_its_track_holds() {
    for pedal in PEDALS {
        for played_live in [false, true] {
            for end in [Ends::Stop, Ends::Panic, Ends::Jump, Ends::Asked, Ends::Moved, Ends::Revoked] {
                let mut s = port();
                if played_live {
                    live(&mut s, B, BESIDE, [0xB0, pedal, 127]);
                } else {
                    push(&mut s, [message(BESIDE, B, [0xB0, pedal, 127])]);
                    s.at(B);
                }
                let at_ns = B + MS;
                match end {
                    Ends::Stop => push(&mut s, [OutEvent { kind: Kind::Stop, at_ns, ..OutEvent::default() }]),
                    Ends::Panic => s.worker.panic_now(),
                    Ends::Jump => push(&mut s, [OutEvent { kind: Kind::Release, at_ns, ..OutEvent::default() }]),
                    Ends::Asked => {
                        let now = asked(&s, BESIDE, |d| Destination { channel: MidiOutChannel::Channel(9), ..d });
                        s.worker.request(now);
                    }
                    Ends::Moved => leave(&mut s, BESIDE, at_ns),
                    Ends::Revoked => s.worker.release_echo(BESIDE, 1),
                }
                run(&mut s, at_ns, B + 50 * MS);
                let got = values(&s, pedal);
                let case = format!("pedal {pedal}, live {played_live}, {end:?}: {:x?}", sent(&s));
                let stays = matches!((end, played_live), (Ends::Jump, true) | (Ends::Revoked, false));
                assert_eq!(got.first(), Some(&127), "{case}");
                // Stop, a panic and a place control took away also reset sustain on the whole channel.
                let resets = pedal == 64 && matches!(end, Ends::Stop | Ends::Panic | Ends::Asked);
                assert_eq!(got.len(), if stays { 1 } else { 2 + usize::from(resets) }, "{case}");
                assert!(got[1..].iter().all(|v| *v == 0), "{case}");
            }
        }
    }
}

/// A live pedal-up waits behind a neighbor's group when the route ends, and then all is stopped or the
/// track's clips jump, before it had its turn: the pedal is up.
#[test]
fn a_pedal_up_that_waited_is_not_lost_to_a_stop_or_a_jump() {
    for pedal in PEDALS {
        for kind in [Kind::Stop, Kind::Release] {
            let mut s = port();
            live(&mut s, B - 10 * MS, BESIDE, [0xB0, pedal, 127]);
            let state = opening(B, 1, Content::Full).into_iter().filter(|e| e.kind == Kind::Opened || e.bytes[1] != 64);
            push(&mut s, state);
            push(&mut s, [program(BESIDE, B)]);
            s.at(B);
            live(&mut s, B + 1, BESIDE, [0xB0, pedal, 0]);
            s.worker.release_echo(BESIDE, 1);
            push(&mut s, [OutEvent { kind, at_ns: B + 2, ..OutEvent::default() }]);
            run(&mut s, B + 2, B + 50 * MS);
            let got = values(&s, pedal);
            assert_eq!(got.first(), Some(&127), "{pedal}, {kind:?}");
            assert_eq!(got.last(), Some(&0), "{pedal}, {kind:?}: {:x?}", sent(&s));
        }
    }
}

/// A sostenuto, soft or hold 2 pedal pressed in the silence is not sent, so its pedal-up is not either
/// and does not lift a clip's, as with sustain.
#[test]
fn a_pedal_up_of_a_press_the_silence_kept_is_not_sent() {
    for pedal in PEDALS {
        let mut s = port();
        push(&mut s, [message(APART, B, [0xB0, pedal, 127])]);
        s.at(B);
        let now = asked(&s, BESIDE, |d| Destination { silent: true, ..d });
        s.worker.request(now);
        live(&mut s, B + MS, BESIDE, [0xB0, pedal, 127]);
        live(&mut s, B + 2 * MS, BESIDE, [0xB0, pedal, 0]);
        assert_eq!(values(&s, pedal), [127], "pedal {pedal}");
    }
}
