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

/// A pure delay of `n` samples that reports it as its latency.
struct Late {
    n: usize,
    line: Vec<Vec<f32>>,
    at: usize,
}

impl Late {
    fn new(n: usize) -> Self {
        Late { n, line: vec![vec![0.0; n]; 2], at: 0 }
    }
}

impl Plugin for Late {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        transit_dsp::plugin_info("gain").unwrap()
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {
        self.line.iter_mut().for_each(|line| line.fill(0.0));
    }
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        for (ch, line) in io.iter_mut().zip(self.line.iter_mut()) {
            for (f, x) in ch.iter_mut().take(frames).enumerate() {
                std::mem::swap(x, &mut line[(self.at + f) % self.n]);
            }
        }
        self.at = (self.at + frames) % self.n;
    }
    fn latency(&self) -> usize {
        self.n
    }
}

/// An instrument that puts out NaN on its first block when `fails`, a steady level after, and
/// reports a processing error on its third block.
struct Faulty {
    fails: bool,
    call: u64,
    errors: u64,
}

impl Plugin for Faulty {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        transit_dsp::plugin_info("gain").unwrap()
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let value = if self.fails && self.call == 0 { f32::NAN } else { 0.5 };
        io.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = value));
        if self.call == 2 {
            self.errors += 1;
        }
        self.call += 1;
    }
    fn process_errors(&self) -> u64 {
        self.errors
    }
}

/// The reset brings back every plug-in of the chain that was taken out, not only the first: an
/// instrument and two inserts that failed in one block all play again, with an echo behind them
/// that adds nothing of its own. The instrument is as new: when it reports a processing error
/// later, that is what the meter names, not the invalid audio from before the reset.
#[test]
fn the_reset_brings_back_every_failed_plugin_of_the_chain() {
    let render = |fails: bool| {
        let mut s = synth_session(-6.0);
        let synth = s.tracks[0].id;
        s.track_mut(synth).unwrap().instrument = Some(Insert::new(TEST_ID));
        for i in 0..3 {
            s.track_mut(synth).unwrap().mixer.inserts[i] = Some(Insert::new(TEST_ID));
        }
        let mut rig = PlanRig::new(BLOCK);
        rig.fakes.push((synth, INSTRUMENT_SLOT, Box::new(Faulty { fails, call: 0, errors: 0 })));
        let pad: &'static [u64] = if fails { &[0] } else { &[] };
        rig.fakes.push((synth, 0, Box::new(failing_pad(pad))));
        rig.fakes.push((synth, 1, Box::new(failing_pad(pad))));
        rig.fakes.push((synth, 2, Box::new(Echo::new())));
        rig.publish(&s);
        let first = run(&mut rig, 0, 1);
        let named = contained_of(&rig, synth);
        let count = failures_of(&rig, synth).count;
        rig.eng.reset();
        let cleared = contained_of(&rig, synth);
        let back = run(&mut rig, 1, 1);
        let playing = contained_of(&rig, synth);
        let _ = run(&mut rig, 2, 1);
        (first, named, count, cleared, back, playing, meter_of(&rig, synth).contained)
    };
    let (first, named, count, cleared, back, playing, later) = render(true);
    let (_, never, _, _, healthy, _, healthy_later) = render(false);
    assert!(silent(&first));
    assert_eq!((named, count), (Some((INSTRUMENT_SLOT, ContainedCause::Invalid)), 3), "the instrument and both inserts failed");
    assert_eq!((never, cleared, playing), (None, None, None));
    assert!(back.iter().flatten().all(|x| *x != 0.0), "all three play again in the first block after the reset");
    // The echo plays back two blocks later, so the second block is the chain alone in both.
    assert_eq!(back, healthy, "what a chain that never failed plays in that block");
    let error = Some(Contained { slot: INSTRUMENT_SLOT, cause: ContainedCause::Error, at: None });
    assert_eq!((later, healthy_later), (error, error), "a later processing error is named as one, with no position kept from before the reset");
}

/// The reset clears every insert of the chain, before the failed one and after it: with an echo
/// on each side, the strip plays from the reset on exactly what a strip that never failed plays
/// after the same reset.
#[test]
fn the_reset_clears_the_inserts_on_both_sides_of_the_failed_one() {
    let render = |fails: &'static [u64]| {
        let mut s = quiet_session();
        let t = tone_track(&mut s, 0.5);
        for i in 0..3 {
            s.track_mut(t).unwrap().mixer.inserts[i] = Some(Insert::new(TEST_ID));
        }
        let mut rig = PlanRig::new(BLOCK);
        rig.fakes.push((t, 0, Box::new(Echo::new())));
        rig.fakes.push((t, 1, Box::new(failing_pad(fails))));
        rig.fakes.push((t, 2, Box::new(Echo::new())));
        rig.publish(&s);
        let before = run(&mut rig, 0, 5);
        let during = run(&mut rig, 5, 5);
        rig.eng.reset();
        (before, during, run(&mut rig, 10, 6))
    };
    let (before, during, after) = render(&[5]);
    let (same_before, _, reference) = render(&[]);
    assert_eq!(before, same_before);
    assert!(last(&before)[0] > 0.5 * PAD * 2.0, "both echoes hold audio: {:?}", last(&before));
    assert!(silent(&during));
    assert_eq!(after, reference, "no tail from either echo");
    assert_eq!(after[0][0], 0.5 * PAD, "the first sample after the reset is the signal alone");
}

/// The reset clears the strip's delay lines. A strip that waits for a slower one (2,400 samples)
/// still holds audio from before the failure when it is silenced; after the reset none of it
/// comes out, on the main mix or on a bus the strip sends to before its fader: both carry what
/// a session that never failed carries after the same reset.
#[test]
fn the_reset_clears_the_delay_lines_of_a_strip_that_waits_for_a_slower_one() {
    const WAIT: usize = 2_400;
    let render = |fails: &'static [u64]| {
        let mut s = quiet_session();
        s.edit.delay_compensation = true;
        let bus = s.add_bus("Pre", ChannelFormat::Stereo);
        let a = tone_track(&mut s, 0.5);
        let b = tone_track(&mut s, 0.25);
        for t in [a, b] {
            s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new(TEST_ID));
        }
        s.track_mut(a).unwrap().mixer.sends[0] =
            Some(transit_model::SendSlot { level_db: 0.0, pre_fader: true, ..transit_model::SendSlot::new(Route::Bus(bus)) });
        let mut rig = PlanRig::new(BLOCK).fake(a, 0, failing_pad(fails)).fake(b, 0, Late::new(WAIT));
        rig.publish(&s);
        let mut sent = Vec::new();
        let mut blocks = |rig: &mut PlanRig, from: usize, n: usize| {
            let mut main = Vec::new();
            for k in from..from + n {
                main.push(rig.render((k * BLOCK) as i64));
                let mut out = vec![vec![0.0f32; BLOCK]; 2];
                rig.eng.copy_bus_active(bus, BLOCK, &mut out);
                sent.push(out);
            }
            main
        };
        let before = blocks(&mut rig, 0, 12);
        // One block of silence behind 1,920 samples of the signal in the line, then the reset.
        let during = blocks(&mut rig, 12, 1);
        rig.eng.reset();
        let after = blocks(&mut rig, 13, 12);
        (before, during, after, sent)
    };
    let (before, _, after, sent) = render(&[12]);
    let (same_before, _, reference, reference_sent) = render(&[]);
    assert_eq!(before, same_before);
    let both = 0.25 + 0.5 * PAD;
    assert!((before[11][0][BLOCK - 1] - both).abs() < 1e-6, "both strips arrive together: {}", before[11][0][BLOCK - 1]);
    assert!(silent(&after[0]) && silent(&reference[0]), "nothing kept from before the reset comes out after it");
    assert_eq!(after, reference, "the main mix");
    assert_eq!(sent[13..], reference_sent[13..], "the bus the strip sends to before its fader");
    assert!((after[11][0][BLOCK - 1] - both).abs() < 1e-6, "and both strips are back");
}

/// The reset releases the notes an instrument holds: a note that was sounding when an insert
/// behind the instrument failed does not sound on after the reset, where the clip has no note.
#[test]
fn the_reset_releases_the_notes_held_behind_a_failed_insert() {
    let mut s = synth_session(-6.0);
    let synth = s.tracks[0].id;
    s.track_mut(synth).unwrap().mixer.inserts[0] = Some(Insert::new(TEST_ID));
    s.track_mut(synth).unwrap().mixer.inserts[1] = Some(Insert::new(TEST_ID));
    let mut rig = PlanRig::new(BLOCK).fake(synth, 0, failing_pad(&[6]));
    rig.fakes.push((synth, 1, Box::new(Echo::new())));
    rig.publish(&s);
    let before = run(&mut rig, 0, 6);
    assert!(peak_of(&before, 6 * BLOCK) > 0.0, "the note sounds through the pad");
    assert!(silent(&run(&mut rig, 6, 4)), "silenced, the note still held by the instrument");
    rig.eng.reset();
    assert_eq!(contained_of(&rig, synth), None);
    // Far past the clip: nothing is played there, so anything heard is the old note or its echo.
    let far = 400;
    let after = run(&mut rig, far, 8);
    assert!(silent(&after), "peak {}", peak_of(&after, 8 * BLOCK));
}

/// Two plug-ins of one strip are taken out at different times, the later one of the chain first.
/// The meter names the one that failed first, with its position, which is where the strip went
/// silent, and goes on naming it when the earlier one of the chain fails too.
#[test]
fn the_meter_names_the_plugin_that_failed_first_not_the_first_of_the_chain() {
    let mut s = quiet_session();
    let t = tone_track(&mut s, 0.5);
    for i in [0, 1] {
        s.track_mut(t).unwrap().mixer.inserts[i] = Some(Insert::new(TEST_ID));
    }
    let mut rig = PlanRig::new(BLOCK).fake(t, 0, failing_pad(&[8])).fake(t, 1, failing_pad(&[4]));
    rig.publish(&s);
    let first = Some((4 * BLOCK + 7) as Samples);
    assert_eq!(last(&run(&mut rig, 0, 4)), [0.5 * PAD * PAD; 2]);
    assert!(silent(&run(&mut rig, 4, 2)));
    assert_eq!((contained_of(&rig, t), contained_at(&rig, t)), (Some((1, ContainedCause::Invalid)), first));
    assert!(silent(&run(&mut rig, 6, 6)));
    assert_eq!(failures_of(&rig, t).count, 2, "the insert in front was taken out too, four blocks later");
    assert_eq!((contained_of(&rig, t), contained_at(&rig, t)), (Some((1, ContainedCause::Invalid)), first), "the strip was silent from the first");
}
