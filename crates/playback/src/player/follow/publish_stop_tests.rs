//! The display readout while the library's own publication, or the library's own attempt, is stopped
//! half way, so the library's real sequence is what the reader meets.
//!
//! The library offers the places to stop only under its `test-hooks` feature, and with that feature its
//! `publish` is not quite the shipped one. So these tests run by themselves under this crate's feature
//! for it, which is off by default; every other test run has the shipped library:
//! `cargo test -p transit-playback --lib --features publish-test-hooks publish::stop_tests`.
//!
//! One thread: the reader acts from inside the stopped publication, and the writer from inside the
//! stopped attempt. Nothing depends on scheduling, a sleep or a clock.
#![allow(clippy::unwrap_used)]
use super::*;
use transit_realtime_publish::{ReadPoint, WritePoint};

const WRITER_STOPS: [WritePoint; 2] = [WritePoint::AfterOdd, WritePoint::BeforeEven];
const READER_STOPS: [ReadPoint; 2] = [ReadPoint::AfterEven, ReadPoint::BeforeValidation];

/// A state whose every word is `n`'s: a read that mixed two would match neither.
fn state(n: u64) -> FollowState {
    let mut s = FollowState::opened(n, n);
    s.transport = Observed::Running;
    s.clock = Clock {
        period_ns: Some(n as f64),
        estimated: true,
        tracked_ns: Some(n as f64),
        shown_ns: Some(n as f64),
        ticks: Some(n),
        newest_ns: Some(n),
        received: n,
        gaps: n,
    };
    s.master_position = MasterPosition {
        origin: Some(Position { base: Base::Source, tick: n, marked: false }),
        start_seq: Some(n),
        continue_seq: Some(n),
        anchor: Some(n),
    };
    s
}

/// What is published before a collision and what collides, in each direction between a state and
/// nothing followed.
fn directions() -> [(Option<FollowState>, Option<FollowState>); 4] {
    let (old, new) = (Some(state(1)), Some(state(2)));
    [(old, new), (old, None), (None, new), (None, None)]
}

/// A readout of its own for every collision, holding `first`.
fn readout(first: Option<FollowState>) -> (Readout, ReadoutWriter) {
    let readout = Readout::default();
    let mut writer = readout.writer().unwrap();
    publish(&mut writer, first);
    (readout, writer)
}

fn publish(writer: &mut ReadoutWriter, what: Option<FollowState>) {
    match what {
        Some(state) => writer.publish(&state),
        None => writer.clear(),
    }
}

/// What a whole read of a readout holding `what` answers.
fn answer(what: Option<FollowState>) -> FollowRead {
    what.map_or(FollowRead::NothingFollowed, FollowRead::State)
}

/// Publishes `what` through the library's own publication and runs `inside` when it has reached
/// `stop`: between its two sequence stores.
fn publish_stopping(writer: &mut ReadoutWriter, what: Option<FollowState>, stop: WritePoint, mut inside: impl FnMut()) {
    let words = what.as_ref().map(encode);
    let mut stopped = 0;
    let published = writer.published.publish_with(words.as_ref(), |point| {
        if point == stop {
            stopped += 1;
            inside();
        }
    });
    assert!(published.is_ok(), "the publication completed");
    assert_eq!(stopped, 1, "the publication passed {stop:?} once");
}

/// A whole read made while a publication is under way is not readable, at either place the
/// publication can be stopped and whatever was and will be published. It is never "nothing
/// followed", not even while the readout is being emptied, and once the publication has ended the
/// read gives what it published.
#[test]
fn a_read_inside_a_publication_is_not_readable_and_never_nothing_followed() {
    for (first, second) in directions() {
        for stop in WRITER_STOPS {
            let (readout, mut writer) = readout(first);
            assert_eq!(readout.read(), answer(first));
            publish_stopping(&mut writer, second, stop, || {
                assert_eq!(readout.read(), FollowRead::NotReadableNow, "{first:?} to {second:?} at {stop:?}");
            });
            assert_eq!(readout.read(), answer(second), "{first:?} to {second:?} after {stop:?}");
        }
    }
}

/// An attempt that met a publication under way costs one pause, and the attempt after the
/// publication ended gives what it published.
#[test]
fn an_attempt_inside_a_publication_costs_one_pause_and_the_next_one_reads() {
    for (first, second) in directions() {
        for stop in WRITER_STOPS {
            let (readout, mut writer) = readout(first);
            let (mut attempts, mut pauses) = (0, 0);
            let read = Readout::read_over(
                || {
                    attempts += 1;
                    if attempts > 1 {
                        return readout.published.observe();
                    }
                    let mut met = None;
                    publish_stopping(&mut writer, second, stop, || met = Some(readout.published.observe()));
                    met.unwrap()
                },
                || pauses += 1,
            );
            assert_eq!((read, attempts, pauses), (answer(second), 2, 1), "{first:?} to {second:?} at {stop:?}");
        }
    }
}

/// A read whose every attempt is overtaken by a whole publication, `overtaken` times, at `stop`
/// inside the library's own attempt: the answer, the attempts made and the pauses taken. The
/// publications alternate between `first` and `second`, so the last one is known.
fn read_overtaken(first: Option<FollowState>, second: Option<FollowState>, stop: ReadPoint, overtaken: usize) -> (FollowRead, usize, usize) {
    let (readout, mut writer) = readout(first);
    let (mut attempts, mut pauses) = (0, 0);
    let read = Readout::read_over(
        || {
            attempts += 1;
            let overtake = attempts <= overtaken;
            let next = if attempts % 2 == 1 { second } else { first };
            readout.published.observe_with(|point| {
                if overtake && point == stop {
                    publish(&mut writer, next);
                }
            })
        },
        || pauses += 1,
    );
    (read, attempts, pauses)
}

/// A read overtaken by whole publications tries again at once, without a pause, and gives the
/// newest publication when an attempt is left alone. It survives three overtakings and not four:
/// the fourth ends the read as not readable, which is not "nothing followed" even when the readout
/// was empty before, between and after.
#[test]
fn a_read_survives_three_overtakings_and_not_four() {
    for (first, second) in directions() {
        for stop in READER_STOPS {
            for overtaken in 0..=3 {
                let newest = if overtaken % 2 == 1 { second } else { first };
                let what = format!("{first:?} and {second:?}, overtaken {overtaken} times at {stop:?}");
                assert_eq!(read_overtaken(first, second, stop, overtaken), (answer(newest), overtaken + 1, 0), "{what}");
            }
            for overtaken in [4, 5] {
                let what = format!("{first:?} and {second:?}, overtaken {overtaken} times at {stop:?}");
                assert_eq!(read_overtaken(first, second, stop, overtaken), (FollowRead::NotReadableNow, 4, 0), "{what}");
            }
        }
    }
}
