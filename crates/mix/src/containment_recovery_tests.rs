//! What a silenced strip says about itself, and how it comes back: the strip's meter names the
//! plug-in that was taken out, why and where, from the block of the failure until the reset. The
//! reset brings back every plug-in of the chain, clears the inserts on both sides of the failed
//! one and the strip's delay lines, and releases held notes, so nothing from before it is heard
//! when the strip reopens; and a second failure silences the strip again.

use super::*;

/// A -40 dB pad that writes NaN at frame 7 on each of the calls in `at`.
fn failing_pad(at: &'static [u64]) -> Scripted {
    scripted(move |io, frames, call| {
        for ch in io.iter_mut() {
            ch.iter_mut().take(frames).for_each(|x| *x *= PAD);
            if at.contains(&call) {
                ch[7] = f32::NAN;
            }
        }
    })
}

/// The slot and the cause the strip's meter names.
fn contained_of(rig: &PlanRig, t: TrackId) -> Option<(usize, ContainedCause)> {
    meter_of(rig, t).contained.map(|c| (c.slot, c.cause))
}

/// The position the strip's meter names.
fn contained_at(rig: &PlanRig, t: TrackId) -> Option<Samples> {
    meter_of(rig, t).contained.and_then(|c| c.at)
}

const INVALID: Option<(usize, ContainedCause)> = Some((0, ContainedCause::Invalid));

/// A feedback echo of two blocks: it keeps what it was handed and plays it back, nine tenths as
/// loud each time, until it is reset.
struct Echo(Vec<Vec<f32>>, usize);

impl Echo {
    fn new() -> Self {
        Echo(vec![vec![0.0; 2 * BLOCK]; 2], 0)
    }
}

impl Plugin for Echo {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        transit_dsp::plugin_info("gain").unwrap()
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {
        self.0.iter_mut().for_each(|line| line.fill(0.0));
    }
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        for f in 0..frames {
            let at = (self.1 + f) % (2 * BLOCK);
            for (ch, line) in io.iter_mut().zip(self.0.iter_mut()) {
                ch[f] += 0.9 * line[at];
                line[at] = ch[f];
            }
        }
        self.1 = (self.1 + frames) % (2 * BLOCK);
    }
}

/// The meter says nothing while the strip plays, names the failed slot from the block of the
/// failure, keeps saying it while the strip is silent, and stops at the reset, before another
/// block is rendered. A second failure after the reset silences the strip and is named again.
#[test]
fn the_meter_names_the_plugin_that_silenced_the_strip_until_the_reset_and_again_when_it_fails_again() {
    let mut s = quiet_session();
    let t = tone_track(&mut s, 0.5);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new(TEST_ID));
    // The pad is not called while it is out: its calls 5 to 8 are the four blocks after the reset.
    let mut rig = PlanRig::new(BLOCK).fake(t, 0, failing_pad(&[4, 9]));
    rig.publish(&s);
    assert_eq!(last(&run(&mut rig, 0, 4)), [0.5 * PAD; 2]);
    assert_eq!(contained_of(&rig, t), None);
    assert!(silent(&run(&mut rig, 4, 1)));
    assert_eq!(contained_of(&rig, t), INVALID, "from the block of the failure");
    assert_eq!(contained_at(&rig, t), Some((4 * BLOCK + 7) as Samples), "with the position of the first invalid sample");
    assert!(silent(&run(&mut rig, 5, 3)));
    assert_eq!(contained_of(&rig, t), INVALID, "while the strip is silent");
    rig.eng.reset();
    assert_eq!(contained_of(&rig, t), None, "the reset says so before the next block");
    let back = run(&mut rig, 8, 4);
    assert!(back.iter().flatten().all(|x| *x == 0.5 * PAD), "the signal is back from the first block after the reset");
    assert_eq!(contained_of(&rig, t), None);
    assert!(silent(&run(&mut rig, 12, 4)), "the second failure silences the strip as the first did");
    assert_eq!(contained_of(&rig, t), INVALID);
    assert_eq!(failures_of(&rig, t).count, 2);
    assert_eq!(contained_at(&rig, t), Some((12 * BLOCK + 7) as Samples), "the second failure's own position");
    rig.eng.reset();
    assert_eq!((contained_of(&rig, t), last(&run(&mut rig, 16, 2))), (None, [0.5 * PAD; 2]));
}

/// The slot and the cause: the first failed plug-in of the chain, the instrument before the
/// inserts; an insert handed a signal already out of range; an instrument that reported an error.
#[test]
fn the_meter_says_which_slot_and_why() {
    // The second of three inserts.
    let mut s = quiet_session();
    let t = tone_track(&mut s, 0.5);
    for i in 0..3 {
        s.track_mut(t).unwrap().mixer.inserts[i] = Some(Insert::new(TEST_ID));
    }
    let mut rig = PlanRig::new(BLOCK).fake(t, 0, each(|x| x)).fake(t, 1, failing_pad(&[2])).fake(t, 2, each(|x| x));
    rig.publish(&s);
    let _ = run(&mut rig, 0, 4);
    assert_eq!(contained_of(&rig, t), Some((1, ContainedCause::Invalid)));

    // A master's insert handed an infinite mix: fed, not the cause. The tracks are not silenced.
    let burst = || {
        scripted(|io, frames, call| io.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = if call == 2 { f32::MAX } else { *x })))
    };
    let mut s = quiet_session();
    let (a, b) = (tone_track(&mut s, 0.25), tone_track(&mut s, 0.25));
    for t in [a, b] {
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new(TEST_ID));
    }
    let m = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(m).unwrap().mixer.inserts[0] = Some(Insert::new(TEST_ID));
    let mut rig = PlanRig::new(BLOCK).fake(a, 0, burst()).fake(b, 0, burst()).fake(m, 0, each(|x| x * 0.1));
    rig.publish(&s);
    let _ = run(&mut rig, 0, 2);
    assert_eq!(contained_of(&rig, m), None);
    let _ = run(&mut rig, 2, 2);
    assert_eq!(contained_of(&rig, m), Some((0, ContainedCause::Input)));
    assert_eq!((contained_of(&rig, a), contained_of(&rig, b)), (None, None));
    rig.eng.reset();
    assert_eq!(contained_of(&rig, m), None);

    // An instrument that reports a processing error, and one that puts out NaN with a failed
    // insert after it: the instrument is named.
    for (erring, cause) in [(true, ContainedCause::Error), (false, ContainedCause::Invalid)] {
        let mut s = synth_session(-6.0);
        let synth = s.tracks[0].id;
        s.track_mut(synth).unwrap().instrument = Some(Insert::new(TEST_ID));
        s.track_mut(synth).unwrap().mixer.inserts[0] = Some(Insert::new(TEST_ID));
        let gain = || transit_dsp::create("gain").unwrap();
        let instrument: Box<dyn Plugin> = if erring { Box::new(Erring { inner: gain(), failing: 1, errors: 0 }) } else { Box::new(Nan(gain())) };
        let mut rig = PlanRig::new(BLOCK);
        rig.fakes.push((synth, INSTRUMENT_SLOT, instrument));
        rig.fakes.push((synth, 0, Box::new(failing_pad(&[0]))));
        rig.publish(&s);
        let _ = run(&mut rig, 0, 2);
        assert_eq!(contained_of(&rig, synth), Some((INSTRUMENT_SLOT, cause)), "erring: {erring}");
        assert_eq!(contained_at(&rig, synth).is_some(), !erring, "a processing error has no sample position");
        rig.eng.reset();
        assert_eq!(contained_of(&rig, synth), None);
    }
}

/// A plan without the failed plug-in stops saying the strip is silenced, whether the plug-in was
/// removed or another took its slot; bypassing it changes nothing.
#[test]
fn the_meter_follows_the_plan_when_the_failed_plugin_is_bypassed_removed_or_replaced() {
    for replaced in [false, true] {
        let mut s = quiet_session();
        let t = tone_track(&mut s, 0.5);
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new(TEST_ID));
        let mut rig = PlanRig::new(BLOCK).fake(t, 0, failing_pad(&[1]));
        rig.publish(&s);
        let _ = run(&mut rig, 0, 3);
        assert_eq!(contained_of(&rig, t), INVALID);
        s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().bypass = true;
        rig.publish(&s);
        assert!(silent(&run(&mut rig, 3, 2)));
        assert_eq!(contained_of(&rig, t), INVALID, "bypassed");
        s.track_mut(t).unwrap().mixer.inserts[0] = replaced.then(|| Insert::new("gain"));
        rig.publish(&s);
        assert_eq!(last(&run(&mut rig, 5, 2)), [0.5; 2], "replaced: {replaced}");
        assert_eq!(contained_of(&rig, t), None, "replaced: {replaced}");
    }
}

/// An echo after the failed insert holds audio from before the failure. None of it is heard while
/// the strip is silent, and none of it comes out when the reset reopens the strip: from the reset
/// on the strip plays exactly what a strip that never failed plays after the same reset.
#[test]
fn an_echo_after_the_failed_insert_adds_nothing_while_silenced_or_when_the_strip_reopens() {
    let render = |fails: &'static [u64]| {
        let mut s = quiet_session();
        let t = tone_track(&mut s, 0.5);
        for i in 0..2 {
            s.track_mut(t).unwrap().mixer.inserts[i] = Some(Insert::new(TEST_ID));
        }
        let mut rig = PlanRig::new(BLOCK).fake(t, 0, failing_pad(fails));
        rig.fakes.push((t, 1, Box::new(Echo::new())));
        rig.publish(&s);
        let before = run(&mut rig, 0, 4);
        let during = run(&mut rig, 4, 6);
        rig.eng.reset();
        (before, during, run(&mut rig, 10, 6))
    };
    let (before, during, after) = render(&[4]);
    let (same_before, playing, reference) = render(&[]);
    assert_eq!(before, same_before);
    assert!(last(&before)[0] > 0.5 * PAD * 1.5, "the echo holds audio by the fourth block: {:?}", last(&before));
    assert!(playing.iter().flatten().all(|x| *x > 0.5 * PAD), "the strip that never failed plays on");
    assert!(silent(&during), "peak {}", peak_of(&during, 6 * BLOCK));
    assert_eq!(after, reference, "no tail from before the failure or from the silence");
    assert!(after[0][0] == 0.5 * PAD && last(&after)[0] > 0.5 * PAD, "and it is the signal, with a new echo");
}

/// The same at each render worker count (0: the pool with the callback rendering; `None`: the
/// host's count): named while silent, cleared by the reset wherever the strip is, the signal back
/// on the first block, silent and named again at the second failure.
#[test]
fn the_reset_reopens_a_silenced_strip_at_every_render_worker_count() {
    let _switch = crate::strip_pool::switches();
    for workers in [Some(0), Some(1), Some(2), Some(4), Some(8), None] {
        let mut s = quiet_session();
        let a = tone_track(&mut s, 0.5);
        s.track_mut(a).unwrap().mixer.inserts[0] = Some(Insert::new(TEST_ID));
        let b = tone_track(&mut s, 0.25);
        let mut rig = PlanRig::new(BLOCK).fake(a, 0, failing_pad(&[4, 9]));
        match workers {
            Some(n) => assert_eq!(rig.eng.start_render_workers_with(64, n), n),
            None => assert!(rig.eng.start_render_workers(64) > 0),
        }
        rig.eng.set_strip_deadline(Some(std::time::Duration::from_secs(60)));
        rig.publish(&s);
        // The pool admits a strip to a worker once it has a cost history.
        rig.eng.seed_strip_costs(std::time::Duration::from_nanos(1));
        let pooled = |rig: &mut PlanRig, from: usize, blocks: usize| {
            MixEngine::force_graph(false);
            MixEngine::force_tail(false);
            MixEngine::force_serial(false);
            crate::render_pool::mark_audio_thread();
            let out = run(rig, from, blocks);
            MixEngine::force_serial(true);
            crate::render_pool::unmark_audio_thread();
            assert_eq!(rig.eng.block_overruns(), 0, "{workers:?} workers: no strip may miss its deadline");
            out
        };
        let both = 0.25 + 0.5 * PAD;
        assert_eq!(last(&pooled(&mut rig, 0, 4)), [both; 2], "{workers:?} workers");
        assert!(pooled(&mut rig, 4, 4).iter().flatten().all(|x| *x == 0.25), "{workers:?} workers: silenced");
        assert_eq!((contained_of(&rig, a), contained_of(&rig, b)), (INVALID, None), "{workers:?} workers");
        rig.eng.reset();
        let back = pooled(&mut rig, 8, 4);
        assert!(back.iter().flatten().all(|x| *x == both), "{workers:?} workers: back from the first block after the reset");
        assert_eq!(contained_of(&rig, a), None, "{workers:?} workers");
        assert!(pooled(&mut rig, 12, 4).iter().flatten().all(|x| *x == 0.25), "{workers:?} workers: silenced again");
        assert_eq!(contained_of(&rig, a), INVALID, "{workers:?} workers");
        assert_eq!(failures_of(&rig, a).count, 2, "{workers:?} workers");
    }
}
