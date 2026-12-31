//! The device callback's render path: the block loop, the external MIDI block and the fill entry point.
use super::*;

/// One sample as the device gets it: within full scale, and silence for a value that is not a
/// finite number. `f32::clamp` passes NaN through and turns an infinity into a full-scale sample,
/// and either can be made after the mix's own checks (Mono folding channels at the float limit
/// overflows, and its ramp then multiplies infinity by zero), so the last step before the device
/// maps both to zero, as the mix does with every sample that is not finite. A finite value
/// beyond full scale is clamped to it as before.
#[inline]
pub(super) fn device_sample(v: f32) -> f32 {
    if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 }
}

impl Audio {
    fn render_next(&mut self, quantum: usize, actions: &mut action_lane::Budget) -> Result<(), timeline_map::MapError> {
        self.applied_basis();
        let before = (self.transport.pass, self.transport.recording, self.transport.count_in.is_some());
        if self.transport.waiting.is_some() {
            // The clock was warming up when Record arrived: try again at this block boundary.
            self.follow_latch_position();
            let mut live = self.plans.processing();
            let ahead = self.read.ahead(u64::from(self.sample_rate) * u64::from(self.transport.speed));
            // A failure is published through the ticket's stage (ADR 0062 section 6).
            if self.transport.retry_waiting(&mut live, ahead).is_some() {
                self.converter_follows_starts();
            }
        }
        if let Some(counting) = self.transport.count_in.filter(|c| c.left <= 0) {
            // The count-in ended exactly at the previous block's last sample: start Play and the
            // recording latch now, for the block about to render. The converter runs on, so
            // anything sounding across the latch stays continuous: at a converted rate the block
            // about to render is presented its lead after the next consumed frame, and that frame
            // is the latch (#724). At equal rates the lead is 0. Nothing is pending; a restart is
            // asked for only when the timeline cannot represent the lead.
            self.transport.count_in = None;
            let ahead = self.read.ahead(u64::from(self.sample_rate) * u64::from(self.transport.speed));
            let mut live = self.plans.processing();
            // A failure leaves the transport parked; `record` published it through the ticket's
            // stage (ADR 0062 section 6).
            self.transport.cause = self.transport.count_in_cause.take();
            let _ = self.transport.record_ahead(counting.ticket, counting.from, counting.end, counting.looped, &mut live, ahead);
            self.transport.cause = None;
            self.converter_follows_starts();
            self.publish_count_in();
        }
        // T1' at the two render-time latches (a waiting start, a count-in's end; qualifying review
        // 3): the look that follows every transition runs here too, before this callback ends and
        // before Main can act on the `Started` either latch published, so the pass's capture starts
        // in the callback that latched it (a later first look would find the ticket already consumed
        // by an ordinary Stop and mark an interruption that never happened). It only reads the press
        // and starts the capture: nothing it does moves a placement.
        if (self.transport.pass, self.transport.recording, self.transport.count_in.is_some()) != before {
            self.follow_press();
        }
        let gain = f32::from_bits(self.shared.metro.gain.load(Ordering::Relaxed));
        let gain = if gain.is_finite() { gain.clamp(0.0, 8.0) } else { 1.0 };
        // Clock follow: while a source is followed the cycle is the follow step's
        // (`follow_boundary`, on musical addresses); the timeline's own loop is never engaged.
        let local = !self.follow.active();
        let state = &mut self.transport;
        if local
            && state.playing
            && state.loop_engaged
            && let Some(range) = state.looped
            && state.render_position >= range.end
        {
            // The previous pending block has been consumed before render_next.
            // Timeline already advanced through that wrap; preserve its precise
            // consumed position/iteration when issuing the new event identity.
            state.change(None, state.playing, state.looped)?;
            self.plans.processing().set_transport_epoch(transit_mix::TransportEpoch(state.epoch));
            // A loop wrap, not a locate: the external chase there is quiet (ADR 0071 C2).
            if let Some(external) = &mut self.external {
                external.mark_wrap(range.end);
            }
            state.render_position = range.start;
            state.remainder = 0.0;
            let next = state.timeline.next_output();
            state.publish(applied::AppliedKind::Wrap, None, None, next);
        }
        // Never longer than the hosted plug-ins were prepared for (`player::hosted_block`): the
        // cuts below only shorten the block.
        let mut frames = quantum.clamp(1, self.plans.render_cap());
        if local
            && state.playing
            && state.loop_engaged
            && let Some(range) = state.looped
        {
            frames = frames.min(usize::try_from(range.end - state.render_position).map_err(|_| timeline_map::MapError::Arithmetic)?);
        } else if state.playing
            && let Some(end) = state.end
        {
            if state.render_position >= end {
                state.change(Some(end), false, None)?;
                state.end = None;
                self.plans.processing().set_transport_epoch(transit_mix::TransportEpoch(state.epoch));
                let next = state.timeline.next_output();
                state.publish(applied::AppliedKind::End, None, None, next);
                self.plans.reset();
            } else {
                frames = frames.min(usize::try_from(end - state.render_position).map_err(|_| timeline_map::MapError::Arithmetic)?);
            }
        }
        // Clock follow: a start or stop by the followed source at this boundary, and
        // the session samples the block covers while following plays.
        let follow_span = match self.follow_boundary(frames)? {
            Some((span, cut)) => {
                frames = cut;
                Some(span)
            }
            None => None,
        };
        let state = &mut self.transport;
        let counting = state.count_in;
        if let Some(c) = counting {
            frames = frames.min(usize::try_from(c.left).unwrap_or(usize::MAX));
        }
        self.plans.set_processing(!state.playing, state.recording, self.shared.editors_open.load(Ordering::Relaxed));
        self.plans.set_monitor_armed(self.shared.monitor_armed.load(Ordering::Relaxed));
        let click = counting.map(|c| transit_mix::CountInClick { elapsed: c.plan.frames - c.left, beat: c.plan.beat, per_bar: c.plan.per_bar });
        // A real-time render keeps Main as an offline render would: without the metronome, which is
        // never part of a bounce (ADR 0027 decision 1). The trim applies as the click line plays,
        // so a click already on its way when the render arms is silent too (#801).
        let gain = if self.render_tap.as_ref().is_some_and(|t| t.busy()) { 0.0 } else { gain };
        self.plans.set_metronome(gain, click);
        self.plans.set_follow_span(follow_span);
        if let Some(marker) = &self.marker {
            marker.enter(crate::telemetry::Phase::MidiDispatch, None);
        }
        self.midi_inbox.dispatch(
            self.read,
            state.timeline.next_output(),
            u64::from(self.sample_rate) * u64::from(self.transport.speed),
            frames,
            actions,
            &self.sources,
            &mut self.plans,
        )?;
        let external_block = if self.external.is_some() {
            let block = self.external_block(frames);
            if let Some(external) = &mut self.external {
                external.set_follow_span(follow_span);
                let (session, mut own) = self.plans.external_midi();
                external.block_owned(session, &mut own, block);
            }
            Some(block)
        } else {
            None
        };
        let state = &mut self.transport;
        let block_output = state.timeline.next_output();
        // The heard position's compensation key (ADR 0072 rule 2.2): with no block pending, the
        // output frame presenting this block's first render sample, at the speed in force for it.
        let heard_key = block_output.saturating_add(self.read.ahead(u64::from(self.sample_rate) * u64::from(state.speed)));
        // The render workers' deadline counts from the device callback's entry, not from here,
        // at the engine's share (#172): the device's callback reaches the engine first, so the
        // share follows the buffer the device runs (a compare when it is unchanged).
        self.plans.set_callback_deadline(std::time::Duration::from_nanos(frames as u64 * 1_000_000_000 / u64::from(self.sample_rate.max(1))));
        // The mixer owns each processor's suspension rules. A completed note
        // release does not prove that its envelope or any downstream tail ended.
        self.plans.render(state.render_position, frames);
        #[cfg(test)]
        {
            state.heard.log_epoch = state.epoch;
        }
        state.heard.rendered(heard_key, frames, self.plans.engine().heard_block());
        state.publish_heard_delay();
        if let Some(publisher) = &mut state.applied {
            // The compensation the engine measured in this block belongs to this plan.
            let engine = self.plans.engine();
            publisher.rendered(engine.active().generation, engine.latency as u64);
        }
        // A render-worker overrun in this block (strips were silence, ADR 0029) is marked in the
        // MIDI take journal while a pass records. The take itself is unaffected: MIDI is captured
        // at admission (`service_midi`, before any render) and audio by the input callback
        // (`record.rs`), neither of which waits on the strip render.
        let overruns = self.plans.block_overruns();
        if overruns > 0
            && state.recording
            && state.playing
            && state.count_in.is_none()
            && let Some(capture) = &mut self.capture
        {
            capture.mark_overrun(crate::midi_capture::OverrunMark { frame: block_output, strips: overruns });
        }
        // The live loudness reads Main's post-fader mix as rendered, before the preview and the
        // monitor path join it (#366). A start from a stop resets it.
        let channels = self.plans.engine().main_channels();
        let running = state.playing || state.count_in.is_some();
        let program = self.plans.engine().program_before_click().unwrap_or_else(|| self.plans.output());
        self.monitor.measure(&self.shared.monitor, program, channels, frames, running);
        // A real-time render keeps Main and the External Instruments' returns of this block, as
        // live playback renders and reads them (ADR 0027): a copy into its ring, nothing more.
        if let Some(tap) = &self.render_tap {
            tap.block(state.playing, state.render_position, frames, self.plans.engine().latency, self.plans.output(), self.plans.input());
        }
        // The browser's preview joins Main after the master section and after the render tap took
        // its copy, so it is heard and never printed, metered or routed (#211). A transport start
        // (a count-in included) stops it.
        if let Some(preview) = &mut self.preview {
            let channels = self.plans.engine().main_channels();
            preview.mix(self.plans.output_mut(), channels, frames, state.playing || state.count_in.is_some());
        }
        // The monitor path last (#366): Mono, Dim, Ref and the monitor level act on what reaches the
        // device only, after the meters, the render tap and the preview.
        self.monitor.apply(&self.shared.monitor, self.plans.output_mut(), channels, frames);
        // An External Instrument Measure records the return the plan read for this block and
        // sends the notes due at its first frame, stamped with that frame's presentation time.
        if let (Some(probe), Some(external), Some(block)) = (&self.ext_probe, &mut self.external, external_block) {
            external.measure(probe, &block, self.plans.input(), frames, self.plans.input_backlog(), self.plans.input_aligned());
        }
        // The hardware probe records the return of this block; the click for it is added as the
        // block plays (`fill_inner`).
        self.probe_aligned = self.plans.input_aligned();
        self.probe_block = self.probe.as_ref().and_then(|p| {
            p.note_alignment(self.plans.input_aligned());
            p.record_block(self.plans.input(), frames)
        });
        self.pending = frames;
        if let Some(c) = &mut state.count_in {
            c.left -= frames as i64;
            self.publish_count_in();
        }
        let state = &mut self.transport;
        // While following plays the block covers the session samples of its musical span.
        let covered = follow_span.unwrap_or(frames as i64);
        if state.playing {
            state.render_position =
                state.render_position.checked_add(covered).filter(|p| *p <= MAX_POSITION).ok_or(timeline_map::MapError::Arithmetic)?;
        }
        Ok(())
    }

    /// The block about to render as the external MIDI scheduler sees it: its first sample's
    /// presentation time from the device clock map (else the callback-entry fallback).
    pub(super) fn external_block(&self, frames: usize) -> external::Block {
        let state = &self.transport;
        let step = u64::from(self.sample_rate) * u64::from(state.speed);
        let output = state.timeline.next_output();
        let ns_per_output = 1e9 / f64::from(self.device_rate.max(1));
        let base = match (state.clock_map, state.clock_now) {
            (Some(map), Some(now)) => map.frame_to_host(state.clock_key, output, now).ok(),
            _ => None,
        }
        .or_else(|| self.external.as_ref().and_then(|e| e.fallback_host(output, ns_per_output)));
        let ns_per_frame = self.read.ratio(step) * ns_per_output;
        let lead = self.read.lead(step) * ns_per_output;
        let host_ns = base.map(|base| if lead < 0.0 { base.saturating_sub((-lead) as u64) } else { base.saturating_add(lead as u64) });
        // The mix holds every software path back by its delay compensation A (the device latency
        // of the plan: Main's arrival plus the master inserts) before it plays: a sample rendered
        // at frame R is heard at P(R) + A / r. A bare MIDI-out track's notes for that sample go out
        // then too, so a synth heard outside the plan stays with the delayed mix. An External
        // Instrument's notes go out at P(R) with no delay: its return comes back through the plan,
        // which compensates it like any other path (ADR 0020 decision 2). `Block::host_for` picks.
        let delay = self.plans.engine().latency as f64 * ns_per_frame;
        let delay_ns = if delay.is_finite() && delay > 0.0 { delay as u64 } else { 0 };
        let plan = self.plans.engine().active().generation;
        external::Block { playing: state.playing, position: state.render_position, frames, host_ns, delay_ns, ns_per_frame, plan }
    }

    /// One device callback shares these budgets across all scratch chunks and mix blocks.
    /// No Session/plan owner is dropped here. The device-rate converter is the band-limited
    /// reader (#601, `phase.rs`).
    pub(in crate::player) fn fill(
        &mut self,
        out: &mut [f32],
        channels: usize,
        plans: &mut plan_bridge::CallbackBudget,
        actions: &mut action_lane::Budget,
    ) -> Result<(), RenderError> {
        self.transport.boundary_fill_begins(self.plans.engine().session());
        let was_faulted = self.faulted || self.plans.faulted();
        let mut error = if was_faulted {
            None
        } else {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.fill_inner(out, channels, plans, actions))) {
                Ok(Ok(())) => None,
                Ok(Err(error)) => Some(RenderError::Timeline(error)),
                Err(payload) => {
                    self.panic_payload.0 = Some(payload);
                    Some(RenderError::Panicked)
                }
            }
        };
        if !was_faulted && error.is_none() && (self.faulted || self.plans.faulted()) {
            error = Some(self.transport.timeline_fault.map_or(RenderError::HandlerFault, RenderError::Timeline));
        }
        #[cfg(test)]
        if std::mem::take(&mut self.fail_next_fill) && error.is_none() {
            error = Some(RenderError::HandlerFault);
        }
        // A write report is published only after the fill that rendered it succeeded (the #614
        // judgment's C1 fast path): a failed fill presented nothing, so its reports are omitted.
        if was_faulted || error.is_some() {
            self.plans.write_fill_failed();
        } else {
            self.plans.release_write_stamps();
            self.transport.boundary_fill_ends(true);
        }
        if was_faulted || error.is_some() {
            if let Some(publisher) = &mut self.transport.applied {
                // A faulted runtime publishes nothing more: its consumers treat it as loss.
                publisher.runtime_fault();
            }
            self.transport.boundary_fill_ends(false);
            self.faulted = true;
            self.transport.playing = false;
            self.shared.playing.store(false, Ordering::Release);
            self.plans.fault();
            self.actions.fault();
            self.sources.fault();
            if let Some(midi) = &mut self.midi {
                midi.fault();
                midi.service(actions, &mut self.plans, &mut |_, _| ActionResult::Timeline(timeline_map::MapError::Invalid));
            }
            // Keep returning work under the SAME callback budgets. No plugin calls
            // or successful urgent acknowledgments are fabricated after failure.
            self.actions.service(actions, &mut self.plans, &mut |_, _| ActionResult::Timeline(timeline_map::MapError::Invalid));
            self.plans.return_pending(plans);
            self.plans.clear_meters();
            out.fill(0.0);
        }
        error.map_or(Ok(()), Err)
    }

    fn fill_inner(
        &mut self,
        out: &mut [f32],
        channels: usize,
        plans: &mut plan_bridge::CallbackBudget,
        actions: &mut action_lane::Budget,
    ) -> Result<(), timeline_map::MapError> {
        // fill() excludes an already-faulted local state before entering here.
        out.fill(0.0);
        // The callback's first output frame, for the heard record without a map (rule 2.4).
        let first_output = plans.callback_start(self.transport.timeline.next_output());
        if let Some(reader) = &mut self.clock_reader {
            self.transport.clock_map = reader.poll().map;
            self.transport.clock_now = self.clock_origin.now_ns();
        }
        #[cfg(any(test, feature = "test-hooks"))]
        if let Some(base) = external::FRAME_PRESENTATION.get() {
            #[cfg(test)]
            let map = match external::FRAME_NS.get() {
                Some(per) => crate::device_clock::ClockMap::linear_ns_for_test(self.transport.clock_key, base, per),
                None => crate::device_clock::ClockMap::linear_for_test(self.transport.clock_key, base, self.device_rate),
            };
            #[cfg(not(test))]
            let map = crate::device_clock::ClockMap::linear_for_test(self.transport.clock_key, base, self.device_rate);
            self.transport.clock_now = map.frame_to_host(self.transport.clock_key, self.transport.timeline.next_output(), 0).ok();
            self.transport.clock_map = Some(map);
        }
        self.follow_entry();
        if let Some(external) = &mut self.external {
            let now = self.transport.clock_now.or_else(|| self.clock_origin.now_ns());
            #[cfg(test)]
            let now = external::frame_clock_now(self.transport.timeline.next_output(), self.device_rate).or(now);
            external.callback(now, self.transport.timeline.next_output());
        }
        let channels = channels.max(1);
        self.mark(crate::telemetry::Phase::Service);
        self.service_actions(actions);
        if self.faulted {
            return Ok(());
        }
        self.service_plans(plans, self.pending == 0);
        self.service_actions(actions);
        if self.faulted {
            return Ok(());
        }
        self.follow_speed()?;
        let mut step = u64::from(self.sample_rate) * u64::from(self.transport.speed);
        let callback_frames = out.len() / channels;
        // The device callback's last output frame, counted from the stream's start (#709): this
        // chunk's frames and those of the callback after it (`rest`).
        let rest = plans.rest();
        let last = self.output_ordinal.wrapping_add((callback_frames + rest) as u64).wrapping_sub(1);
        self.output_ordinal = self.output_ordinal.wrapping_add(callback_frames as u64);
        let mut consumed = 0;
        'frames: for (at, frame) in out.chunks_exact_mut(channels).enumerate() {
            // The next block is rendered as soon as this output frame's taps reach into it (#525,
            // #601); the frames before it that the taps still reach are kept.
            while self.read.needs(self.pending, step) {
                self.consumed(consumed)?;
                consumed = 0;
                let tail = self.read.reachable_tail(self.pending, step, self.q_max);
                self.history.keep(self.plans.output(), self.pending, tail);
                self.read.remove(self.pending)?;
                self.pending = 0;
                self.service_plans(plans, true);
                self.service_actions(actions);
                if self.faulted {
                    break 'frames;
                }
                // A speed changed since the callback began reaches the converter here, at the
                // block boundary, with no frame rendered at the old one (#522).
                self.follow_speed()?;
                step = u64::from(self.sample_rate) * u64::from(self.transport.speed);
                // Only what this callback still reads (#724): up to the converter's reach at its
                // last frame, never a whole callback started mid-callback, so the block ends with
                // the callback and its live input is not held one callback late.
                let quantum = self.read.reach(callback_frames - at, step, self.plans.render_cap())?;
                let coordinates = self.input_coordinates(last, callback_frames - at - 1 + rest, step);
                self.plans.set_input_coordinates(coordinates);
                self.render_next(quantum, actions)?;
                // A new plan with another channel layout: the kept frames are the old layout's.
                let layout = self.layout_key();
                if layout != self.layout {
                    self.history.reset();
                    self.layout = layout;
                }
            }
            let output = self.plans.output();
            // Equal rates at speed 1 and a whole position: the frame itself, as before #601.
            let whole = self.read.whole(step).filter(|i| *i < self.pending);
            let width = output.len().min(HOLD_CHANNELS);
            if whole.is_none() {
                let (x, q) = self.read.position(step);
                self.history.frame(output, self.pending, x, q, &mut self.frame[..width]);
            }
            let converted = &self.frame[..width];
            let sample = |channel: usize| match whole {
                Some(i) => output.get(channel).and_then(|c| c.get(i)).copied().unwrap_or(0.0),
                None => converted.get(channel).copied().unwrap_or(0.0),
            };
            {
                // The block holds Main's channels, then the output sinks' (ADR 0015). With sinks,
                // everything is summed per device channel first and clamped once after.
                let main_len = self.plans.main_dest().len();
                let sinks = self.plans.sink_dest();
                let limit = |v: f32| if sinks.is_empty() { device_sample(v) } else { v };
                if main_len > 2 && channels < main_len {
                    let (mut left, mut right) = (0.0f32, 0.0f32);
                    for (channel, &(l, r)) in self.plans.fold().iter().enumerate().take(main_len) {
                        let value = sample(channel);
                        left += value * l;
                        right += value * r;
                    }
                    if let Some(out) = frame.first_mut() {
                        *out = limit(left);
                    }
                    if let Some(out) = frame.get_mut(1) {
                        *out = limit(right);
                    }
                } else {
                    // The frame was zeroed above: device channels outside Main's path stay silent.
                    for (channel, &dest) in self.plans.main_dest().iter().enumerate() {
                        if let Some(out) = frame.get_mut(usize::from(dest)) {
                            *out = limit(sample(channel));
                        }
                    }
                }
                if !sinks.is_empty() {
                    for (k, &dest) in sinks.iter().enumerate() {
                        if let Some(out) = frame.get_mut(usize::from(dest)) {
                            *out += sample(main_len + k);
                        }
                    }
                    for out in frame.iter_mut() {
                        *out = device_sample(*out);
                    }
                }
            }
            // With the #709 term in force the click is read through the output converter like the
            // render (the block's frame itself where the converter passes frames through, else its
            // reader at `x`); elsewhere it is the click as before, at the render frame at or before
            // the output frame (index -1: the previous block's last frame).
            if let (Some(probe), Some(origin)) = (&self.probe, self.probe_block) {
                if self.probe_aligned {
                    let (x, q) = self.read.position(step);
                    probe.add_click(frame, origin, whole, x, q);
                } else if let Some(at) = origin.checked_add_signed(self.read.index() as i64) {
                    probe.add_click_at(frame, at);
                }
                for out in frame.iter_mut() {
                    *out = device_sample(*out);
                }
            }
            self.read.advance(step)?;
            consumed += 1;
        }
        if self.faulted {
            out.fill(0.0);
            return Ok(());
        }
        self.consumed(consumed)?;
        // The heard record, once per callback: in its last chunk's last `consumed` (ADR 0072 rule
        // 2.1), when the history holds every frame the callback produced.
        if plans.rest() == 0 {
            self.transport.publish_heard(plans.output_delay(), first_output);
        }
        Ok(())
    }
}
