//! Stopped SPP (ADR 0043 section 5, slice-1 output evidence; installment 1d part 3): a completed
//! stopped position the host published produces SPP only on a port that sends Song Position and
//! whose receiver is confirmed stopped, while the latest evidence is not playing, and only for a
//! publication no older than one already taken (reset generation, then revision). Otherwise the
//! position waits for the next ordered start.
use super::*;

fn locate(reset_generation: u64, revision: u64, song_position: Option<u16>) -> StoppedLocate {
    StoppedLocate { reset_generation, revision, song_position }
}

/// The exact sixteenth of a stopped position, under the session tempo map: never floored, never
/// negative, never beyond the SPP range.
#[test]
fn a_stopped_position_has_a_song_position_only_when_exactly_representable() {
    let map = TempoMap::default();
    let rate = transit_time::SampleRate::new(48_000).unwrap();
    let spp = |s: i64| stopped_song_position(&map, rate, s);
    assert_eq!(spp(0), Some(0));
    assert_eq!(spp(8 * SIXTEENTH), Some(8));
    assert_eq!(spp(8 * SIXTEENTH + 1), None, "unaligned: no floored SPP");
    assert_eq!(spp(8 * SIXTEENTH - 1), None);
    assert_eq!(spp(-SIXTEENTH), None, "before bar 1");
    assert_eq!(spp(16_383 * SIXTEENTH), Some(16_383));
    assert_eq!(spp(16_384 * SIXTEENTH), None, "beyond the SPP range");
    let slow = TempoMap::new(90.0, 4, 4).unwrap();
    assert_eq!(stopped_song_position(&slow, rate, 8_000), Some(1), "the session map's own sixteenth");
    assert_eq!(stopped_song_position(&slow, rate, SIXTEENTH), None);
}

/// A receiver never started (stopped) gets the SPP at once; a running receiver, an owed Stop and
/// playing evidence produce nothing; after its Stop went out the receiver is confirmed stopped.
#[test]
fn a_stopped_locate_sends_spp_only_to_a_confirmed_stopped_receiver() {
    let mut rig = Rig::new(song());
    rig.sender.stopped(locate(0, 0, Some(8)), H0);
    assert_eq!(sent(&rig.run(H0, H0)), [(Message::SongPosition(8), H0)], "sent at once");
    assert_eq!(rig.sender.status(0, H0), Status::Stopped, "SPP starts nothing");

    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    assert_eq!(sent(&rig.run(H0, 3 * H0)), [(Message::Start, host(48_000) - LEAD)]);
    rig.sender.stopped(locate(0, 1, Some(4)), 3 * H0);
    assert!(rig.run(3 * H0, 3 * H0).is_empty(), "playing evidence: nothing");

    // The Stop record queues the wire Stop at its boundary: not yet confirmed stopped.
    let stop_frame = 96_000 + 48_000;
    rig.feed(record(1, AppliedKind::Stop, 96_000, false, stop_frame), 3 * H0);
    rig.sender.stopped(locate(0, 2, Some(4)), 3 * H0);
    assert!(rig.sender.scheduled().iter().all(|w| w.message == Message::Stop), "no SPP while the Stop is owed");
    assert_eq!(sent(&rig.run(3 * H0, 4 * H0)), [(Message::Stop, host(stop_frame))]);
    // Confirmed stopped now.
    rig.sender.stopped(locate(0, 3, Some(4)), 4 * H0);
    assert_eq!(sent(&rig.run(4 * H0, 4 * H0)), [(Message::SongPosition(4), 4 * H0)]);

    // A port activated while transit plays: its receiver was never started, nothing is planned on
    // it, but the latest evidence is playing, so a stopped publication sends nothing there.
    let mut sender = Sender::new(1, 16);
    let port = sender.add_port().unwrap();
    sender.set_open(port, true);
    sender.bind(1, LossWatch::detached(1));
    sender.observe(&record(0, AppliedKind::Start, 0, true, 48_000), &std::sync::Arc::new(TempoMap::default()), PlanGeneration::EMPTY, H0);
    sender.configure(port, song());
    let request = sender.guard_request();
    sender.guard_settled(request.revision, &MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() });
    assert_eq!(sender.status(port, 3 * H0), Status::Stopped, "active, idle, never started");
    sender.stopped(locate(0, 0, Some(8)), 3 * H0);
    assert!(sender.scheduled().is_empty() && sender.next_deadline().is_none(), "transit plays: no stopped SPP");
}

/// Supersession: a publication no newer than one taken does nothing (the same revision again, an
/// older one); a newer reset generation is newer whatever its revision. An unrepresentable
/// position sends nothing.
#[test]
fn an_older_or_repeated_stopped_publication_is_superseded() {
    let mut rig = Rig::new(song());
    rig.sender.stopped(locate(3, 5, Some(2)), H0);
    assert_eq!(sent(&rig.run(H0, H0)), [(Message::SongPosition(2), H0)]);
    rig.sender.stopped(locate(3, 5, Some(2)), H0);
    rig.sender.stopped(locate(3, 4, Some(7)), H0);
    rig.sender.stopped(locate(2, 9, Some(7)), H0);
    assert!(rig.run(H0, H0).is_empty(), "the same, an older revision, an older reset generation: superseded");
    rig.sender.stopped(locate(4, 0, Some(6)), H0);
    assert_eq!(sent(&rig.run(H0, H0)), [(Message::SongPosition(6), H0)], "a newer reset generation");
    rig.sender.stopped(locate(4, 1, None), H0);
    assert!(rig.run(H0, H0).is_empty(), "unaligned or out of range: the target waits for the next start");
}

/// Ports that may not send it: Song Position off (Pattern), Transport off, a faulted port.
#[test]
fn stopped_spp_needs_song_position_and_a_port_that_is_not_faulted() {
    let mut pattern = Rig::new(PortConfig { song_position: false, ..song() });
    pattern.sender.stopped(locate(0, 0, Some(8)), H0);
    assert!(pattern.run(H0, H0).is_empty(), "Pattern mode sends no SPP");

    let mut rig = Rig::new(song());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    rig.run(H0, 3 * H0);
    rig.watch.lose();
    let now = 3 * H0;
    // Resync sees the loss (as in the recovery tests): the port faults and owes its sticky Stop.
    rig.sender.resync(0, rig.sender.counts(0).faults, &rig.map, PlanGeneration::EMPTY, now);
    assert_eq!(sent(&rig.run(now, now)), [(Message::Stop, now)]);
    assert_eq!(rig.sender.status(0, now), Status::Fault);
    rig.sender.stopped(locate(0, 0, Some(8)), now);
    assert!(rig.run(now, now).is_empty(), "a faulted port waits for its explicit recovery");
}

/// The reset fence (round 3 review finding 3), the host's store before the fence read: a stopped
/// SPP queued for the old session, with the fence advanced between the take and the dispatch, is
/// canceled and counted, nothing sent. An old session's publication taken after the reset:
/// ignored. The new session's goes out.
#[test]
fn a_stopped_spp_whose_fence_read_follows_the_reset_is_canceled() {
    let fence = Arc::new(AtomicU64::new(3));
    let mut rig = Rig::new(song());
    rig.sender = std::mem::replace(&mut rig.sender, Sender::new(0, 0)).fenced(Arc::clone(&fence));
    rig.sender.stopped(locate(3, 5, Some(2)), H0);
    assert_eq!(rig.sender.scheduled().len(), 1, "queued for the old session");
    // The host admits a reset; the worker resumes after it.
    fence.store(4, Ordering::Release);
    assert!(rig.run(H0, H0).is_empty(), "nothing is sent");
    assert_eq!(rig.sender.counts(0).canceled, 1);
    rig.sender.stopped(locate(3, 6, Some(3)), H0);
    assert!(rig.sender.scheduled().is_empty() && rig.run(H0, H0).is_empty(), "an old session's publication taken after the reset");
    rig.sender.stopped(locate(4, 0, Some(6)), H0);
    assert_eq!(sent(&rig.run(H0, H0)), [(Message::SongPosition(6), H0)], "the new session's");
}

/// The reset fence, the host's store after a fence read (round 4 review: the in-flight exception):
/// a stopped publication queues SPP on two ports; while port 0's SPP is being sent (its fence read
/// done, inside the send) the host stores a newer reset generation. Port 0's SPP goes out (the
/// fence read is the logical cutoff, not proof of wire delivery); port 1's, read after the store,
/// is canceled and counted. Nothing else is sent.
#[test]
fn a_stopped_spp_past_its_fence_read_goes_out_and_a_later_read_cancels_the_next() {
    let fence = Arc::new(AtomicU64::new(3));
    let mut sender = Sender::new(2, 16).fenced(Arc::clone(&fence));
    for _ in 0..2 {
        let port = sender.add_port().unwrap();
        sender.set_open(port, true);
        sender.configure(port, song());
    }
    let request = sender.guard_request();
    assert_eq!(request.sending, [0, 1]);
    sender.guard_settled(request.revision, &MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() });
    sender.bind(1, LossWatch::detached(1));
    sender.stopped(locate(3, 5, Some(2)), H0);
    assert_eq!(
        sender.scheduled().iter().map(|w| (w.port, w.message)).collect::<Vec<_>>(),
        [(0, Message::SongPosition(2)), (1, Message::SongPosition(2))]
    );
    let mut sent = Vec::new();
    sender.dispatch(H0, &mut |w| {
        sent.push((w.port, w.message));
        // The host admits the reset while this send is in flight.
        fence.store(4, Ordering::Release);
        Outcome::Sent
    });
    assert_eq!(sent, [(0, Message::SongPosition(2))], "the SPP past its fence read went out; the next read canceled the other");
    assert_eq!((sender.counts(0).canceled, sender.counts(1).canceled), (0, 1));
    assert!(sender.scheduled().is_empty() && sender.next_deadline().is_none(), "nothing else is owed");
    assert_eq!((sender.status(0, H0), sender.status(1, H0)), (Status::Stopped, Status::Stopped), "an SPP starts nothing");
}
