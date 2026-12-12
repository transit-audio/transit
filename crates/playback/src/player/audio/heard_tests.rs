//! ADR 0072 H1 through the callback: the heard record is computed once per callback, in its last
//! chunk, without allocating, and each block's compensation is keyed before it renders.
#![allow(clippy::unwrap_used)]

use super::super::tests::{fixture, make};
use super::*;
use transit_rt::testing::measure;

/// One device callback of `frames` frames delivered in chunks of `chunk` frames, as the adapter
/// does when the callback is larger than its scratch: one callback scope, `rest` set per chunk.
fn callback(audio: &mut Audio, frames: usize, chunk: usize) {
    let mut plans = plan_bridge::callback_scope();
    let mut actions = action_lane::callback_scope();
    let mut buffer = [0.0f32; 2 * 1024];
    let mut done = 0;
    while done < frames {
        let n = chunk.min(frames - done);
        plans.set_rest(frames - done - n);
        audio.fill(&mut buffer[..2 * n], 2, &mut plans, &mut actions).unwrap();
        done += n;
    }
}

/// `the_heard_record_is_published_once_per_callback_without_allocating`: callbacks split into
/// several scratch chunks compute and publish one record each, from the last chunk; the `consumed`
/// calls before each block publish nothing; nothing is allocated. Negative control: publishing in
/// every chunk (dropping the `rest == 0` test in `fill_inner`) counts one record per chunk.
#[test]
fn the_heard_record_is_published_once_per_callback_without_allocating() {
    let (mut control, mut audio, _shared) = fixture(48_000);
    let (input, mut output) = triple_buffer::triple_buffer(&crate::heard::HeardPublication::none());
    audio.set_heard(input);
    callback(&mut audio, 64, 64);
    control.service(&mut make);
    control.send_action(Command::Play { from: 1_000, end: None, looped: None }, true).unwrap();
    let before = audio.transport.heard.computed;
    let ((), heap) = measure(|| {
        for _ in 0..8 {
            // 1,000 frames in chunks of 300: four chunks and two blocks of 512 per callback.
            callback(&mut audio, 1_000, 300);
        }
    });
    assert!(heap.is_zero(), "{heap:?}");
    assert_eq!(audio.transport.heard.computed - before, 8, "one record per callback, whatever its chunks and blocks");
    let published = *output.read();
    let record = published.record;
    assert!(record.playing);
    assert_eq!(published.ring.entries(), audio.transport.heard.entries(), "the ring goes with the record");
    assert_eq!(record.generation, 1);
    assert_eq!(record, audio.transport.heard.record(), "the record published is the record computed");
    control.retire(audio.plans, audio.actions);
}

/// `the_compensation_key_is_taken_before_the_block_renders`, through the callback at equal rates:
/// with 256-frame callbacks (one block each), the block rendered when the transport has consumed to
/// frame `k` is keyed `k`, the frame presenting its first sample. Negative control: the key taken
/// after the render (`ahead_after(pending, step)`) is one block late.
#[test]
fn the_compensation_key_is_taken_before_the_block_renders() {
    let (mut control, mut audio, _shared) = fixture(48_000);
    callback(&mut audio, 64, 64);
    control.service(&mut make);
    let start = audio.transport.timeline.next_output();
    for k in 0..4u64 {
        let next = audio.transport.timeline.next_output();
        assert_eq!(next, start + k * 256);
        callback(&mut audio, 256, 256);
        let newest = *audio.transport.heard.entries().last().unwrap();
        assert!(newest.key <= next, "the newest entry is keyed at or before the block's first frame");
        assert_eq!(audio.transport.heard.last_key, next, "keyed at the frame presenting its first sample");
    }
    control.retire(audio.plans, audio.actions);
}

/// `heard_position_without_a_presentation_map_is_approximate`: with no fitted map the presented
/// frame is the next output frame less the newest valid stamp's claimed delay (none: nothing), and
/// every record is approximate. Negative control: treating the fallback as exact.
#[test]
fn heard_position_without_a_presentation_map_is_approximate() {
    let (mut control, mut audio, _shared) = fixture(48_000);
    callback(&mut audio, 64, 64);
    control.service(&mut make);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    for _ in 0..4 {
        callback(&mut audio, 512, 512);
    }
    assert!(audio.transport.clock_map.is_none());
    assert!(audio.transport.heard.record().approximate, "no map, no earlier stamp");
    // A stamp claiming 256 frames (5.333 ms at 48 kHz) of output delay moves the presented frame back.
    let mut plans = plan_bridge::callback_scope();
    plans.set_output_delay(crate::device_clock::Stamp {
        host_callback_ns: 0,
        backend_callback_ns: 0,
        backend_frame_ns: 5_333_334,
        quality: crate::device_clock::Quality::BackendEstimate,
        offset_uncertainty_ns: None,
    });
    let mut buffer = [0.0f32; 1024];
    audio.fill(&mut buffer, 2, &mut plans, &mut action_lane::callback_scope()).unwrap();
    let record = audio.transport.heard.record();
    assert!(record.approximate);
    assert_eq!(record.output_delay_ns, Some(5_333_334));
    control.retire(audio.plans, audio.actions);
}
