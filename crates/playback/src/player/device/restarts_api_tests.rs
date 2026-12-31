//! What each Record is given for its boundaries and events, and when it goes back.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::*;
use transit_model::{ChannelFormat, Insert, TrackKind};
use transit_rt::testing::measure;

/// A Player with no device, its callback run by hand.
struct ByHand {
    player: Player,
    output: RefCell<DeviceOutput>,
}

impl std::ops::Deref for ByHand {
    type Target = Player;
    fn deref(&self) -> &Player {
        &self.player
    }
}

impl ByHand {
    fn block(&self) {
        let _ = self.player.poll_notices(&mut [const { None }; 8]);
        self.output.borrow_mut().fill_f32(&mut [0.0; 1_024]);
    }
}

/// With an instrument track.
fn player() -> (ByHand, TrackId) {
    let mut s = Session::default();
    s.edit.click = false;
    let track = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(track).unwrap().instrument = Some(Insert::new("macro_oscillator"));
    let (player, access, _clock) = Player::prepare(Arc::new(s), 48_000, IoMap::default()).unwrap();
    let output = RefCell::new(DeviceOutput::new(access, &player, 2));
    (ByHand { player, output }, track)
}

/// Record pressed for a pass of MIDI alone; its ticket.
fn prepare(p: &Player, track: TrackId) -> Result<u64, String> {
    p.begin_midi_capture(&[track])?;
    p.prepare_midi_recording(vec![track], None)?;
    Ok(p.midi_recording_reader().unwrap().ticket().sequence())
}

fn submit(p: &Player) {
    p.record_midi_with_count_in(Some(0), None, None, None).unwrap();
}

fn blocks(p: &ByHand, n: usize) {
    for _ in 0..n {
        p.block();
    }
}

/// The next Record cannot have its rings while the audio thread holds those of one that did not start. It takes
/// them back, says that it waits, and has used up no ticket; the end of one block frees them.
#[test]
fn a_record_waits_a_block_for_what_a_canceled_one_was_given() {
    let two_tickets = || {
        let (p, track) = player();
        blocks(&p, 2);
        [prepare(&p, track).unwrap(), prepare(&p, track).unwrap()]
    };
    let without = two_tickets();
    let _kept = KeptForTest::new();
    let (p, track) = player();
    blocks(&p, 2);
    let first = prepare(&p, track).unwrap();
    assert!(p.record_waits_for_earlier(), "the first one's rings are with the audio thread");
    assert_eq!(prepare(&p, track), Err(WAITS.to_string()));
    p.block();
    assert!(!p.record_waits_for_earlier(), "the end of a block gave them back");
    assert_eq!([first, prepare(&p, track).unwrap()], without, "waiting used up a ticket");
}

/// A Record refused before its start reached the audio thread gives its rings back without being asked.
#[test]
fn a_refused_record_gives_back_what_it_was_given() {
    let _kept = KeptForTest::new();
    let (p, track) = player();
    blocks(&p, 2);
    prepare(&p, track).unwrap();
    p.refuse_record_start();
    p.block();
    let ready = p.restarts(|r| r.staging.ready());
    assert_eq!(ready, Some(true));
}

/// A recording that follows no clock has no parts: it is over for these rings as it begins, and is read as any.
#[test]
fn a_recording_that_follows_no_clock_has_no_boundaries() {
    let _kept = KeptForTest::new();
    let (p, track) = player();
    blocks(&p, 2);
    prepare(&p, track).unwrap();
    assert_eq!(p.poll_kept_recording(), Some(KeptNews::default()));
    submit(&p);
    blocks(&p, 4);
    assert!(p.midi_recording_latch().is_some() && !p.recording_kept());
    assert_eq!(p.poll_kept_recording(), Some(KeptNews { latched: true, closed: true, ..KeptNews::default() }));
    p.end_kept_recording();
    assert_eq!(p.poll_kept_recording(), None);
}

/// What a Record allocates on Main for its rings is one figure, whatever is recorded: six and a half
/// megabytes at most, and nothing where recordings are not kept over restarts.
#[test]
fn a_record_allocates_a_fixed_amount_for_its_rings() {
    let alone = || {
        let (p, track) = player();
        blocks(&p, 2);
        p.begin_midi_capture(&[track]).unwrap();
        measure(|| p.prepare_midi_recording(vec![track], None).unwrap()).1.bytes
    };
    let without = alone();
    let _kept = KeptForTest::new();
    let (p, track) = player();
    blocks(&p, 2);
    let mut each = Vec::new();
    for _ in 0..3 {
        p.begin_midi_capture(&[track]).unwrap();
        each.push(measure(|| p.prepare_midi_recording(vec![track], None).unwrap()).1.bytes);
        submit(&p);
        blocks(&p, 3);
        p.finish_midi_recording();
        p.end_kept_recording();
        p.stop().unwrap();
        blocks(&p, 3);
    }
    println!("rings {} bytes, a Record in all {each:?}, without them {without}", bytes());
    assert!(each.iter().all(|&b| b == each[0]), "{each:?}");
    let more = usize::try_from(each[0] - without).unwrap();
    assert!((bytes()..bytes() + 2_048).contains(&more), "{more} bytes, the rings are {}", bytes());
    assert!(bytes() <= 6_500_000, "{}", bytes());
}
