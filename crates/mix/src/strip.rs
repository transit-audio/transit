use super::*;

/// Bypassed/inactive Texture inserts, and Texture Synth instruments, still answer state-capture loans. Called only while this
/// thread owns the strip, before workers can take it. Only Freeze is applied by this idle hook;
/// other bypassed inserts receive their full parameter pass later in the block. Texture's
/// destructive buffer/quality edits stay deferred until reactivation to preserve frozen state.
pub(crate) fn service_idle_states(s: &Session, t: &Track, strip: &mut Strip, pos: Samples) {
    for (i, ins) in t.mixer.inserts.iter().enumerate() {
        let (Some(ins), Some(Some(slot))) = (ins, strip.plugins.get_mut(i)) else { continue };
        if slot.failed
            || slot.plugin.idle_applies_all_parameters()
            || (!t.inactive && ins.active && !(ins.bypass || strip.mode_bypass.get(i).copied().unwrap_or(false)))
        {
            continue;
        }
        crate::automation::apply_idle_freeze(s, slot, ins, t, &strip.touch, i, pos);
        slot.plugin.service_idle_state();
    }
    // A Texture Synth (#241 slice 3) answers its frozen-state loans whether or not its strip
    // renders this block (an inactive track's instrument does not process).
    if let (Some(ins), Some(inst)) = (&t.instrument, strip.instrument.as_mut())
        && !inst.failed
        && ins.plugin == transit_dsp::plugins::texture_synth::TEXTURE_SYNTH_INFO.id
    {
        // Freeze first, as for an insert, so a toggle on an inactive track is what gets saved.
        crate::automation::apply_idle_freeze(s, inst, ins, t, &strip.touch, INSTRUMENT_SLOT, pos);
        inst.plugin.service_idle_state();
    }
}
use transit_math::gain::{TRIM_CAP_DB, db_to_gain_f64_unrounded};
use transit_rt::phase_marker::Phase;

/// Live input routed to monitored tracks.
pub(crate) struct LiveInput<'a> {
    pub(crate) input: &'a [Vec<f32>],
    pub(crate) input_offset: usize,
    pub(crate) monitor_only: bool,
    /// [`MixEngine::follow_span`] while playing: the session samples the block covers.
    pub(crate) follow_span: Option<i64>,
    pub(crate) recording: bool,
    /// [`MixEngine::monitor_armed`]: an armed audio track hears its input.
    pub(crate) monitor_armed: bool,
    /// [`MixEngine::no_suspend`]: every insert runs every block.
    pub(crate) no_suspend: bool,
    /// The block's first render frame (plan mode: instrument events are due against it).
    pub(crate) frame: u64,
    /// The sub-block's number, for the delay elements' observation (ADR 0072 definition 4).
    pub(crate) sub: u64,
    /// [`MixEngine::input_aligned`]: the block's live input was aligned with the #709 converter
    /// term in force, so hardware inserts and External Instruments report their term figures.
    pub(crate) aligned: bool,
    /// The callback's phase marker (#162), when the engine has one: strips say which they are in.
    pub(crate) marker: Option<&'a transit_rt::phase_marker::PhaseMarker>,
    /// The plan's group indexes and resolved fader lanes (ADR 0058 G1), from the same plan as the
    /// session the strip renders with.
    pub(crate) gains: &'a Arc<crate::compile::GainIndexes>,
    /// The mix's source positions and the render ordinal of the block's first sample (ADR 0058,
    /// amendment 2026-12-10, #614): a stage reads its lanes `Δ` samples of ordinal behind.
    pub(crate) history: &'a crate::read_pos::History,
    pub(crate) ordinal: i64,
}

pub(crate) struct StripRender<'a> {
    pub(crate) s: &'a Session,
    pub(crate) busses: &'a BusTable,
    pub(crate) live: &'a LiveInput<'a>,
    pub(crate) pos: Samples,
    pub(crate) frames: usize,
    pub(crate) any_solo: bool,
    pub(crate) keys: &'a KeyBank,
}

/// Source → trim → inserts → (pre-fader copy) → mute/fader for one strip. Independent of other
/// strips except that aux inputs read `busses`, so non-aux strips can run in parallel.
/// The compiled input route of `t` on the machine's table `io` (control thread; see
/// `Strip::input_route`): for a named input route, the device channel of each strip channel, all
/// `None` when the route is unavailable; `None` for any other route.
pub(crate) fn input_route(t: &Track, io: &transit_model::IoMap) -> Option<Vec<Option<u16>>> {
    let Route::Hardware(name) = &t.mixer.input else { return None };
    let width = t.channels();
    Some(transit_model::resolve_input(io, name, width).unwrap_or_else(|_| vec![None; width]))
}

pub(crate) fn process_strip(t: &Track, strip: &mut Strip, block: &StripRender<'_>) {
    if let Some(marker) = block.live.marker {
        let phase = if is_aux(t) { Phase::Auxes } else { Phase::StripRender };
        marker.enter(phase, Some(u32::from(strip.track)));
    }
    // The Touch returns go on from the samples this strip rendered, whether or not the block's
    // preparation reached it (ADR 0058, decision 8).
    strip.touch.settle();
    // Plug-ins get the song's transport at the render position; the track's material (its clips,
    // automation and clip events) is read where a samples-timebase track's continuation puts it
    // (ADR 0066 section 2: the render position plus its offset, 0 but after a tempo re-anchor).
    // While following, at the block's followed tempo (`transport_of`).
    let transport = crate::automation::transport_of(block.s, block.pos, block.frames, block.live);
    let block = &StripRender { pos: strip.cont.material(block.pos), ..*block };
    // The strip's source positions take this block's material position at its ordinal (#614, P.4).
    if !block.live.monitor_only {
        strip.cont.src.note(block.live.ordinal, block.pos);
    }
    process_strip_source(t, strip, block, &transport);
    process_strip_inserts(t, strip, block, &transport);
    process_strip_fader(t, strip, block);
    crate::write_observe::processed(t, strip, block.live.sub, block.live.ordinal);
}

/// Whether audio track `t` hears its live input this block instead of its clips: Input Monitoring,
/// or record arm while stopped or recording when Monitor Armed Tracks is on (#730). A frozen track
/// never does: it plays its render (the plan's session makes it an audio track of that render and
/// keeps its arm and Input Monitoring, `Session::with_frozen_audio`; a freeze whose render is
/// missing is cleared there and plays live, so it monitors as any track).
pub(crate) fn hears_input(t: &Track, live: &LiveInput<'_>) -> bool {
    !live.input.is_empty()
        && t.freeze.is_none()
        && (t.mixer.input_monitor || (live.monitor_armed && t.mixer.record_arm && (live.monitor_only || live.recording)))
}

/// The live input channel strip channel `k` of `t` reads (of `n_in`), or `None` when it reads
/// none: `route` is the strip's compiled input route ([`input_route`]).
pub(crate) fn input_channel(t: &Track, route: Option<&[Option<u16>]>, k: usize, n_in: usize) -> Option<usize> {
    match (&t.mixer.input, route) {
        (Route::Hardware(_), Some(route)) => route.get(k).copied().flatten().map(usize::from),
        (Route::Hardware(_), None) => None,
        _ => Some(k % n_in),
    }
}

/// An audio track's source into the zeroed strip buffer: its live input when it hears it
/// ([`hears_input`]), else its clips (nothing while stopped). The switch between the two ramps over
/// the strip's monitoring gate ([`crate::monitor_gate`], #730); at rest each is written exactly as
/// it is.
fn audio_source(t: &Track, strip: &mut Strip, block: &StripRender<'_>) {
    let StripRender { s, live, pos, frames, .. } = *block;
    if t.freeze.is_some() {
        // A frozen track never hears its input, not even through a ramp in progress.
        strip.monitor.exclude_input();
    }
    let gate = strip.monitor.begin(hears_input(t, live), live.monitor_only, switch_samples(s.sample_rate.hz()), frames);
    let steady = gate.steady();
    // The clips (and their clip effects) run for exactly the samples their weight is not zero.
    let clip_frames = gate.clip_frames(frames);
    // While following, each clip by its bar at unit speed (clock follow slice 2).
    match live.follow_span {
        Some(span) if clip_frames > 0 && !live.monitor_only => {
            crate::follow_clips::render(s, t, strip, pos, span, frames, clip_frames, live.frame);
        }
        Some(_) => {}
        None => {
            strip.follow.clear();
            if clip_frames > 0 && !live.monitor_only {
                render_audio_clips(s, t, strip, pos, clip_frames);
            }
        }
    }
    if steady == Some(false) {
        return;
    }
    if steady.is_none() {
        for c in strip.buf.iter_mut() {
            for (i, x) in c.iter_mut().take(frames).enumerate() {
                *x *= gate.other(i);
            }
        }
    }
    // A named input route reads the channels the compiler resolved (no name lookup here); an
    // unavailable one, or System Audio that does not run, is silent, never another input.
    let n_in = live.input.len().max(1);
    for (k, dst) in strip.buf.iter_mut().enumerate() {
        let Some(src) = input_channel(t, strip.input_route.as_deref(), k, n_in).and_then(|c| live.input.get(c)) else { continue };
        let src = src.iter().skip(live.input_offset);
        if steady.is_none() {
            for (i, (d, x)) in dst.iter_mut().zip(src).take(frames).enumerate() {
                *d += *x * gate.input(i);
            }
        } else {
            for (d, x) in dst.iter_mut().zip(src).take(frames) {
                *d = *x;
            }
        }
    }
}

fn process_strip_source(t: &Track, strip: &mut Strip, block: &StripRender<'_>, transport: &Transport) {
    let StripRender { s, busses, live, pos, frames, .. } = *block;
    for c in strip.buf.iter_mut() {
        c.iter_mut().take(frames).for_each(|x| *x = 0.0);
    }
    // The taken outputs (ADR 0068 decision 2.3) are silent unless the instrument writes them below:
    // no instrument, a failed or contained one, an External Instrument.
    transit_dsp::silence_taps(&mut strip.outs, frames);
    match t.kind {
        TrackKind::Audio => audio_source(t, strip, block),
        TrackKind::Aux | TrackKind::Folder => {
            if let Route::Bus(b) = &t.mixer.input
                && let Some(src) = busses.bus(*b)
            {
                let (ns, nd) = (src.buf.len(), strip.buf.len());
                let dst_fmt = strip_format(t, nd);
                let m = if src.fmt == dst_fmt && ns == nd {
                    identity_matrix(ns)
                } else if ns == 1 && nd == 2 {
                    // A mono bus feeds both sides of a stereo aux.
                    let mut m = [[0.0; MAX_CHANNELS]; MAX_CHANNELS];
                    m[0][0] = 1.0;
                    m[0][1] = 1.0;
                    m
                } else {
                    let stereo = if ns == 1 { [0.0, 0.0] } else { [-1.0, 1.0] };
                    build_matrix(src.fmt, ns, dst_fmt, nd, &PanSpec { stereo, surround: None }, PanLaw::Minus3)
                };
                apply_matrix(&src.buf, frames, &mut strip.buf, &m, 1.0);
            }
        }
        TrackKind::Instrument | TrackKind::Midi => {
            // An External Instrument: the synth's return from the live input, monitored with no
            // added delay whether or not the transport runs (ADR 0020 decision 2).
            if let Some(x) = &strip.ext {
                let gain = t.external_instrument().map_or(1.0, |e| db_to_gain(e.gain_db()));
                x.run(&mut strip.buf, live.input, frames, gain, live.input_offset);
            }
            if let Some(inst) = strip.instrument.as_mut().filter(|i| !i.failed) {
                // #152: push the instrument's stored parameter values into the live plugin
                // before processing, the same way inserts do below. Without this, the values
                // loaded from a session (or set via `mix.insert_state`) never reach the plugin
                // instance and the rendered audio matches the plugin's defaults — e.g. a saved
                // `level = -12 dB` sounds the same as `level = -6 dB`.
                if let Some(ins) = &t.instrument {
                    apply_params(Some(s), inst, ins, t, &strip.touch, INSTRUMENT_SLOT, pos, timed_span(transport, frames, live));
                }
                inst.plugin.set_transport(transport);
                // An instrument that reads its rack's macros as modulation sources (#243).
                if inst.plugin.reads_rack_macros() {
                    inst.plugin.set_rack_macros(&crate::rack::macro_values(s, t, pos));
                }
                if let Some(e) = inst.events.as_deref_mut() {
                    // A hosted MIDI effect stage's transport (4.3), parameters and lanes (8.3),
                    // before the chain runs it (ADR 0064).
                    hosted_stage_params(s, t, &mut strip.midi_fx, &strip.touch, transport, pos, timed_span(transport, frames, live));
                    // The MIDI effects (#201) take the block's events from here to `flush`.
                    // A member of a rack runs the rack's MIDI effects ahead of its own (ADR 0036).
                    let rack = t.folder.and_then(|_| s.rack_of(t)).map(|(r, _)| r);
                    // A chain edit ends the track's voices and releases its pedals here (ADR 0057, P3a).
                    e.begin_fx(
                        &mut *inst.plugin,
                        &mut strip.midi_fx,
                        &strip.midi_provision,
                        t,
                        rack,
                        pos,
                        transport,
                        s.sample_rate.as_f64(),
                        live.frame,
                        frames,
                    );
                    e.retry_releases(&mut *inst.plugin);
                    // A member that left its rack lets go of what the rack held (ADR 0034).
                    e.rack_membership(&mut *inst.plugin, rack.is_some());
                }
                // Stopped: no clips, but the instrument still plays auditioned notes.
                // An external MIDI destination (#61) takes the clips' notes and controllers; the
                // instrument still gets note-offs, so switching the destination mid-note cannot
                // leave an instrument voice stuck.
                if !live.monitor_only {
                    let internal = t.midi_output.is_internal();
                    // An edit since the last block: what the new clips no longer sound ends now.
                    if std::mem::take(&mut strip.edited) {
                        release_edited_clip_notes(s, t, pos, inst, &strip.own);
                    }
                    if std::mem::take(&mut strip.chase) && internal {
                        chase_controllers(s, t, pos, inst);
                    }
                    schedule_notes(s, t, pos, frames, live.follow_span, live.frame, inst, internal, &mut strip.own);
                }
                // Deliver the remaining live events, including when stopped (F10).
                if let Some(e) = inst.events.as_deref_mut() {
                    e.deliver(&mut *inst.plugin, live.frame, frames);
                    e.flush_fx(&mut *inst.plugin, &mut strip.midi_fx);
                }
                // The outputs the session routes from it, before the call (ADR 0068 decision 4.1): a
                // host that activates outputs (VST3) re-prepares on its main thread when they change.
                inst.plugin.route_outputs(strip.out_set);
                // The taken outputs come from the same call as the main output (ADR 0068 decision
                // 2.3); an instrument whose outputs no track takes is called as before.
                if strip.buf.len() >= 2 {
                    if strip.outs.is_empty() {
                        inst.plugin.process(&mut strip.buf, frames);
                    } else {
                        inst.plugin.process_outputs(&mut strip.buf, &mut strip.outs, frames);
                    }
                } else if let Some(c0) = strip.buf.first_mut() {
                    // Mono MIDI track: render the instrument in stereo and fold.
                    let mut st = [std::mem::take(c0), std::mem::take(&mut strip.scratch)];
                    if strip.outs.is_empty() {
                        inst.plugin.process(&mut st, frames);
                    } else {
                        inst.plugin.process_outputs(&mut st, &mut strip.outs, frames);
                    }
                    let [a, b] = st;
                    *c0 = a;
                    strip.scratch = b;
                    for (x, y) in c0.iter_mut().zip(strip.scratch.iter()).take(frames) {
                        *x = 0.5 * (*x + *y);
                    }
                }
                inst.woken = inst.plugin.params_pending();
                // An instrument that reported a processing error during this call is contained as
                // for non-finite output, until the next Stop (ADR 0059, Decision 2).
                let errored = inst.plugin.process_errors() != inst.errors_seen;
                strip.failures.note_errors(inst, INSTRUMENT_SLOT);
                if let Some(tap) = &inst.tap {
                    tap.push(&strip.buf, frames, 0.0, None);
                    if tap.enabled() {
                        tap.push_voices(inst.plugin.voice_activity());
                        tap.push_newest(inst.plugin.newest_voice());
                        // The newest voice's modulation for the knob markers (#653): a fixed
                        // record on the stack.
                        let mut live = transit_dsp::LiveMod::default();
                        tap.push_live(inst.plugin.live_modulation(&mut live).then_some(&live));
                        // A pad instrument's pads (the Sampler, #326): a fixed array on the stack.
                        let mut pads = [0u32; transit_dsp::PAD_SLOTS];
                        if inst.plugin.pad_activity(&mut pads) {
                            tap.push_pads(&pads);
                        }
                        // A sample instrument's playheads (the Sampler's Slices view, #470).
                        let mut at = [0u64; transit_dsp::VOICE_SLOTS];
                        let n = inst.plugin.voice_positions(&mut at);
                        tap.push_positions(at.get(..n).unwrap_or(&[]));
                    }
                }
                let mut invalid = contain_failure(inst, &mut strip.buf, frames);
                // A non-finite taken output contains the instrument as its main output would.
                if !invalid && strip.outs.iter().any(|o| !finite(&o.buf, frames)) {
                    silence(&mut strip.buf, frames);
                    inst.failed = true;
                    invalid = true;
                }
                if invalid {
                    strip.failures.record(INSTRUMENT_SLOT);
                } else if errored {
                    silence(&mut strip.buf, frames);
                    inst.failed = true;
                }
                if invalid || errored {
                    transit_dsp::silence_taps(&mut strip.outs, frames);
                }
                if invalid || errored {
                    // Out until the next reset: its queue is voided and what it held released at
                    // once, the MIDI effect chain's notes, carries and devices included (F10, ADR
                    // 0059, Decision 2).
                    if let Some(e) = inst.events.as_deref_mut() {
                        e.contain(&mut *inst.plugin);
                    }
                }
            }
        }
        _ => {}
    }
}

fn process_strip_inserts(t: &Track, strip: &mut Strip, block: &StripRender<'_>, transport: &Transport) {
    let StripRender { live, pos, frames, keys, .. } = *block;
    // The static trim (ADR 0058, decisions 3 and 5): the exact conversion with its +24 dB cap, the
    // phase invert as its sign, rounded once and applied by the in-place rule (exactly 1.0 leaves
    // the input's bits; any other gain, however close to 1, is applied). A hand change glides
    // (decision 7): over 20 ms, or 5 ms when the sign changes, through zero by the same linear law.
    let trim = db_to_gain_f64_unrounded(f64::from(t.mixer.trim_db), TRIM_CAP_DB);
    let trim = if t.mixer.phase_invert { -trim } else { trim };
    let rate = block.s.sample_rate.hz();
    let (nc, ns) = (crate::hand::control_samples(rate), switch_samples(rate));
    let snapshot = live.gains.snapshot;
    let run = strip.ramps.trim.begin(snapshot, nc, |st| (trim, if trim.is_sign_negative() == st.last_target().is_sign_negative() { nc } else { ns }));
    if run.ramp.idle() {
        crate::fader::apply_constant(&mut strip.buf, frames, trim as f32);
    } else {
        for c in strip.buf.iter_mut() {
            c.iter_mut().take(frames).enumerate().for_each(|(i, x)| *x = crate::fader::apply(*x, run.at(i, trim) as f32));
        }
    }
    let last = crate::pace::Pace::of(live.monitor_only, live.follow_span, frames).at(pos, frames.saturating_sub(1));
    strip.ramps.trim.rendered(snapshot, frames, last, trim, true, [crate::hand::TouchAt::Read; 2]);
    let mut gr = 0.0f32;
    // A latent instrument delays its track like an insert does (G8), and so does an External
    // Instrument that plays (ADR 0020 decision 6).
    // A frozen track reports the latency of the chain its render replaces.
    // The MIDI effect chain's latency is not in it: the note readers' view is after the chain, so
    // their alignment never counts it; the strip's compensation does, below (ADR 0057, decision 7).
    // Each latency term observes the figure this sum counts for it (ADR 0072 definition 4 (c)),
    // and each key line its read; the strip's sums start again here.
    strip.heard.terms = 0;
    strip.heard.key_lines = 0;
    let head = head_latency(t, strip, !live.input.is_empty(), live.aligned);
    let mut latency = head;
    // The plug-in latency upstream of each insert: what its transport is shifted by (#866). Hardware
    // round trips and key alignment are not in it; the issue asks for plug-in latency only.
    let mut plugin_latency = head;
    // Every taken output arrives at the instrument slot's latency (ADR 0068 decision 2.5).
    strip.head = latency.saturating_add(midi_latency(strip)).min(MAX_LATENCY);
    strip.key_in.iter_mut().for_each(|k| k.ran = false);
    strip.hw.iter_mut().for_each(hardware::HwSlot::rest);
    // What the track's instrument accepted this block, for the inserts that read notes (#242,
    // ADR 0038): each reader delays this view to meet its own input audio.
    let notes = strip.instrument.as_ref().and_then(|x| x.events.as_deref()).map_or(&[][..], |e| e.fx.notes.events());
    let note_source = strip.instrument.as_ref().map(|x| x.generation);
    let mut notes_lost = 0u64;
    for (i, ins) in t.mixer.inserts.iter().enumerate() {
        if let Some(round_trip) = hardware::run_slot(ins, &mut strip.hw, i, &mut strip.buf, live, frames, Some(&mut strip.heard)) {
            latency = latency.saturating_add(round_trip);
            continue;
        }
        let (Some(ins), Some(Some(slot))) = (ins, strip.plugins.get_mut(i)) else { continue };
        if ins.active
            && (ins.bypass || strip.mode_bypass.get(i).copied().unwrap_or(false))
            && !slot.failed
            && slot.plugin.idle_applies_all_parameters()
        {
            // Keep block-start values flowing while dry. Hosts retain them until the first
            // active process call; no old timed breakpoint can follow the new value.
            apply_params(Some(block.s), slot, ins, t, &strip.touch, i, pos, 0);
        }
        if !ins.active || (ins.bypass || strip.mode_bypass.get(i).copied().unwrap_or(false)) || slot.failed {
            // A skipped reader misses releases: let go of its notes and pedals once.
            if let Some(delay) = &mut slot.note_delay {
                delay.skip(&mut *slot.plugin);
            }
            slot.counted.see(0, &mut strip.heard);
            continue;
        }
        if let Some(delay) = &mut slot.note_delay {
            delay.follow_source(note_source, &mut *slot.plugin);
        }
        apply_params(Some(block.s), slot, ins, t, &strip.touch, i, pos, timed_span(transport, frames, live));
        // An insert with a key detects on it when the plan made one for the slot (else on its own input).
        let key = ins.key.and_then(|_| keys.get(t.id, i));
        // A key that arrives late holds the strip's signal back to meet it (`KeyBank::align`).
        if key.is_some()
            && let Some(k) = strip.key_in.iter_mut().find(|k| usize::from(k.slot) == i)
        {
            k.ran = true;
            k.line.apply(k.want, &mut strip.buf, &mut k.scratch, frames, live.sub, &mut strip.heard);
            latency = latency.saturating_add(k.want.min(k.line.cap()));
        }
        if let Some(delay) = &mut slot.note_delay {
            notes_lost = notes_lost.saturating_add(delay.deliver(notes, latency, frames, &mut *slot.plugin));
        }
        // The audio this insert receives is `plugin_latency` behind the block: its transport is the
        // one at the position that audio was at (#866), not the block's.
        let arriving = (plugin_latency > 0).then(|| arriving_transport(block.s, transport, plugin_latency, frames, live));
        let ran = run_insert(slot, &mut strip.buf, key, frames, arriving.as_ref().unwrap_or(transport), live.no_suspend);
        strip.failures.note_errors(slot, i);
        if ran && contain_failure(slot, &mut strip.buf, frames) {
            strip.failures.record(i);
            slot.counted.see(0, &mut strip.heard);
            continue;
        }
        let fig = slot.counted.see(slot.plugin.latency(), &mut strip.heard);
        latency = latency.saturating_add(fig);
        plugin_latency = plugin_latency.saturating_add(fig);
        let slot_gr = slot.plugin.gain_reduction_db();
        if gr == 0.0 {
            gr = slot_gr;
        }
        if let Some(tap) = &slot.tap {
            tap.push(&strip.buf, frames, slot_gr, slot.plugin.detector_level_db());
            push_band_meters(tap, &*slot.plugin);
        }
        if let Some(tap) = &slot.sample_tap {
            tap.push(&strip.buf, frames);
        }
    }
    strip.key_in.iter_mut().filter(|k| !k.ran).for_each(|k| k.line.idle());
    if let Some(e) = strip.instrument.as_mut().and_then(|x| x.events.as_deref_mut()) {
        e.fx.note_view_lost(notes_lost);
        e.fx.notes.clear();
    }
    strip.gr = gr;
    strip.latency = latency.saturating_add(midi_latency(strip)).min(MAX_LATENCY);
}

/// A band dynamics device's meter values into its insert's tap (ADR 0053 decision 6.2): only while
/// the tap is enabled and only when the device reports them; a fixed record on the stack.
fn push_band_meters(tap: &crate::scope::ScopeTap, plugin: &dyn transit_dsp::Plugin) {
    if tap.enabled() {
        let mut m = transit_dsp::BandMeters::default();
        if plugin.band_meters(&mut m) {
            tap.push_band_meters(&m);
        }
    }
}

/// The fader stage's offset `Δ_f = in + L` (ADR 0058, amendment 2026-12-10, #614, P.5): the latency
/// the strip's audio carries when it reaches the fader this block, its input's arrival (an aux's or
/// a group's bus) plus the strip's own latency as its inserts applied it. 0 with delay compensation
/// off (limit L1) and while stopped.
pub(crate) fn fader_offset(t: &Track, strip: &Strip, busses: &BusTable, s: &Session, stopped: bool) -> usize {
    if stopped || !s.edit.delay_compensation {
        return 0;
    }
    let arrival = match &t.mixer.input {
        Route::Bus(b) if is_aux(t) => busses.bus(*b).map_or(0, |x| x.arrival),
        _ => 0,
    };
    arrival.saturating_add(strip.latency)
}

fn process_strip_fader(t: &Track, strip: &mut Strip, block: &StripRender<'_>) {
    let StripRender { s, busses, pos, frames, any_solo, live, .. } = *block;
    let gains: &crate::compile::GainIndexes = live.gains;
    let track = usize::from(strip.track);
    // Solo (ADR 0058 decision 6, amended for #658 and #818): heard when soloed, solo-safe, inside an
    // active soloed routing folder, on the downstream path of an active soloed track or such a
    // folder's member, or on the output path of an active solo-safe track, resolved once per plan
    // (`compile::gain_index::implied_solo`). A strip past the plan's table (none in a compiled plan)
    // has no implied solo.
    // Mute follows membership (the rulings of 2026-12-22): a track inside a muted folder, by the
    // folder's own Mute or its active VCA's, is closed whatever its routing, soloed or not. No Solo
    // opens it, and no solo-safe, which protects from solo exclusion and not from a Mute. The external
    // MIDI output asks the same (`chase::external_silent`).
    let implied = gains.track(track).is_some_and(|e| e.implied_solo);
    let folder_muted = gains.track(track).map_or_else(|| s.inside_muted_folder(t), |e| e.folder_muted);
    let soloed_out = any_solo && !(t.mixer.solo || t.mixer.solo_safe || implied);
    if strip.key_pre || t.mixer.sends.iter().flatten().any(|x| x.pre_fader) {
        for (d, src) in strip.pre.iter_mut().zip(strip.buf.iter()) {
            d.clear();
            d.extend_from_slice(src.get(..frames.min(d.capacity())).unwrap_or(&[]));
        }
    }
    // VCA master, while active (an inactive VCA controls nothing, amended 2026-12-14): its fader
    // offsets the member's (a term of the fader's dB sum), and its mute mutes the member. The VCA's return ramp lives on its own strip, so a released VCA fader goes back to
    // its lane without one here.
    let vca = match gains.track(track) {
        Some(e) => e.vca.and_then(|i| s.tracks.get(i)),
        None => s.active_vca_of(t),
    };
    // The gate (ADR 0058, decision 6): the hand gate steps toward closed while the track is muted by
    // hand, inside a muted folder, soloed out or behind a muted VCA, and the gate of the Mute lanes
    // that reach the track, its own and those of the folders and VCAs whose buttons do, counts
    // its window, each over the 5 ms switch ramp; the fader multiplies its level by their ratio.
    let n = switch_samples(s.sample_rate.hz());
    let open = !(t.mixer.mute || folder_muted || soloed_out || vca.is_some_and(|v| v.mixer.mute));
    let hand = strip.gains.begin(t, open, n, frames, live.monitor_only);
    strip.gains.nc = crate::hand::control_samples(s.sample_rate.hz());
    // While following, every lane at its musical place (`crate::pace`); the routing reads it too.
    let pace = crate::pace::Pace::of(live.monitor_only, live.follow_span, frames);
    strip.gains.pace = pace;
    // The fader stage and its Mute lane read at the position the audio reaching them came from,
    // `Δ_f` samples of render ordinal behind (#614, P.4 to P.6); the hand gate is live state and
    // is not offset (P.10). While following, at the block's musical place with no offset (`paced`).
    let delta = fader_offset(t, strip, busses, s, live.monitor_only);
    // A copy of the strip's own source positions (the render below borrows the strip).
    let src = strip.cont.src;
    let reads = crate::read_pos::Reads::new(src.history(), live.ordinal, pos, delta, live.monitor_only);
    #[cfg(test)]
    let reads = if crate::read_pos::PLAIN.with(std::cell::Cell::get) { crate::read_pos::Reads::plain(pos, live.monitor_only) } else { reads };
    let reads = reads.paced(pace);
    let lane = crate::gate::mute_lane(t, gains, track);
    let gate = crate::gate::GateRun::new(hand, lane, n, reads.at(0), frames, pace);
    let gate = if reads.straight(frames) { gate } else { gate.across_pieces() };
    // Another plan's lanes move the gate as the button does, over the switch ramp, and open nothing that
    // is muted before and after.
    strip.gains.before = strip.ramps.gate.value();
    let gate = strip.ramps.gate.resume(gate, gains.snapshot, None);
    let mut seg_end = reads.segment(0, frames).1;
    strip.ramps.gate.rendered(gate, gains.snapshot, frames, reads.at(frames.saturating_sub(1)), |i| {
        if i < seg_end {
            return None;
        }
        let (x, end) = reads.segment(i, frames);
        seg_end = end;
        Some(x)
    });
    // The fader stage per sample (ADR 0058, decisions 4 and 5): constant blocks take one gain; a hand
    // change of its target glides over 20 ms before the gate (decision 7).
    // A relative grab takes its origin from the Volume in force here (ADR 0058 P.8 and P.11).
    let grabbed = crate::fader::grabbed(t, gains, gains.track(track), &strip.touch, reads.at(0), live.ordinal, &mut strip.grab);
    let level = crate::fader::Level::track(s, t, gains, track, &strip.touch, gate, grabbed);
    render_level(level, strip, reads, frames, live, s.sample_rate.hz(), |g, buf| g.apply_in_place(buf, frames));
}

/// Renders a level stage (a track's fader or the master's) with its hand ramp, writing through
/// `apply`, and keeps the hand state (ADR 0058, decision 7).
fn render_level(
    mut level: crate::fader::Level<'_>,
    strip: &mut Strip,
    reads: crate::read_pos::Reads<'_>,
    frames: usize,
    live: &LiveInput<'_>,
    rate: u32,
    mut apply: impl FnMut(crate::fader::Gain<'_>, &mut [Vec<f32>]),
) {
    let (snapshot, nc) = (live.gains.snapshot, crate::hand::control_samples(rate));
    let run = strip.ramps.fader.begin(snapshot, nc, |st| {
        let (p, touch, exact) = st.at();
        (level.with_touch(touch).target_at(p, 0, exact), nc)
    });
    let li = frames.saturating_sub(1);
    let touch = level.touch_at(li);
    let Strip { buf, level: curve, gate, .. } = &mut *strip;
    let (t, exact) = level.render(reads, frames, run, curve, gate, |g| apply(g, buf));
    // The hand state keeps the stage's last read position (P.10: G4's detection compares there;
    // while following, the block's last musical place).
    let last = reads.at(li);
    strip.ramps.fader.rendered(snapshot, frames, last, t, exact, touch);
    strip.ramps.fader_last = run;
    strip.touch.rendered(frames);
}

/// A master fader over the main mix: copies the mix into the strip, runs its inserts and writes
/// it back through the fader.
pub(crate) fn process_master(
    t: &Track,
    strip: &mut Strip,
    main: &mut [Vec<f32>],
    pos: Samples,
    frames: usize,
    transport: &Transport,
    live: &LiveInput<'_>,
    rate: u32,
) {
    strip.touch.settle();
    for (dst, src) in strip.buf.iter_mut().zip(main.iter()) {
        if let (Some(d), Some(sr)) = (dst.get_mut(..frames), src.get(..frames)) {
            d.copy_from_slice(sr);
        }
    }
    strip.hw.iter_mut().for_each(hardware::HwSlot::rest);
    for (i, ins) in t.mixer.inserts.iter().enumerate() {
        if hardware::run_slot(ins, &mut strip.hw, i, &mut strip.buf, live, frames, None).is_some() {
            continue;
        }
        if let (Some(ins), Some(Some(slot))) = (ins, strip.plugins.get_mut(i))
            && ins.active
            && !slot.failed
        {
            if (ins.bypass || strip.mode_bypass.get(i).copied().unwrap_or(false)) && !slot.plugin.idle_applies_all_parameters() {
                continue; // Its freeze-only idle hook preserves captured buffer contents.
            }
            let span = if ins.bypass || strip.mode_bypass.get(i).copied().unwrap_or(false) { 0.into() } else { timed_span(transport, frames, live) };
            apply_params(None, slot, ins, t, &strip.touch, i, pos, span);
            if ins.bypass || strip.mode_bypass.get(i).copied().unwrap_or(false) {
                continue;
            }
            let ran = run_insert(slot, &mut strip.buf, None, frames, transport, live.no_suspend);
            strip.failures.note_errors(slot, i);
            if ran && contain_failure(slot, &mut strip.buf, frames) {
                strip.failures.record(i);
            } else if let Some(tap) = &slot.tap {
                tap.push(&strip.buf, frames, slot.plugin.gain_reduction_db(), slot.plugin.detector_level_db());
                push_band_meters(tap, &*slot.plugin);
                if let Some(samples) = &slot.sample_tap {
                    samples.push(&strip.buf, frames);
                }
            }
        }
    }
    // The master's level stage per sample (ADR 0058, decision 12): its Volume term with its +12 dB
    // cap and the in-place rule, written into the main mix, with its hand ramp (decision 7).
    let level = crate::fader::Level::master(t, live.gains, usize::from(strip.track), &strip.touch);
    // The master's level stage reads at the render position until installment A2 offsets it (#614).
    let reads = crate::read_pos::Reads::plain(pos, live.monitor_only).paced(crate::pace::Pace::of(live.monitor_only, live.follow_span, frames));
    render_level(level, strip, reads, frames, live, rate, |g, buf| g.apply_into(buf, main, frames));
    crate::write_observe::processed(t, strip, live.sub, live.ordinal);
}

/// Below this magnitude (about -120 dBFS) a sample counts as silence for insert suspension.
const SILENCE_THRESHOLD: f32 = 1e-6;

/// Gives each hosted MIDI effect stage of `t`'s own chain, for the block of `frames` at `pos`, the
/// transport the built-in stages see (ADR 0064, 4.3), then its stored values and its slot's lanes
/// (8.3), as a hosted insert gets them: lane breakpoints inside the block at their offsets while
/// the transport plays. A bypassed stage is not processed, so it gets the block-start values only,
/// as a bypassed insert does.
fn hosted_stage_params(
    s: &Session,
    t: &Track,
    cells: &mut [Option<PluginSlot>],
    touch: &TouchRamps,
    transport: &Transport,
    pos: Samples,
    timed: crate::pace::Timed,
) {
    for (i, cell) in cells.iter_mut().enumerate() {
        let (Some(slot), Some(fx), Some(lane)) = (cell.as_mut(), t.midi_effects.get(i), AutoParam::midi_effect_slot(i)) else { continue };
        if slot.failed || slot.midi_stage.as_ref().is_none_or(|m| m.uid != fx.uid.get()) {
            continue;
        }
        slot.plugin.set_transport(transport);
        let span = if fx.bypass { 0.into() } else { timed };
        crate::automation::apply_slot_params(Some(s), slot, &fx.params, t, touch, lane, pos, span);
    }
}

/// The transport of the audio an insert receives after `latency` samples of latency upstream of it
/// (#866): the block's transport at the position that audio was at, with tempo and meter taken
/// there, as [`crate::automation::transport_of`] takes them.
fn arriving_transport(s: &Session, transport: &Transport, latency: usize, frames: usize, live: &LiveInput<'_>) -> Transport {
    let back = Samples::try_from(latency).unwrap_or(Samples::MAX);
    crate::automation::transport_of(s, transport.samples.saturating_sub(back), frames, live)
}

/// The span whose automation breakpoints `apply_params` sends at their offsets: the block while
/// the transport plays, none while it is stopped. Stopped, every block renders at the same
/// position, so sending a breakpoint inside it would flip the parameter between the playhead's
/// value and the breakpoint's every block (#117 review C1). While following, at the block's pace:
/// each breakpoint at the frame where the block reaches it (`crate::pace`).
fn timed_span(transport: &Transport, frames: usize, live: &LiveInput<'_>) -> crate::pace::Timed {
    if transport.playing { crate::pace::Timed { frames, pace: crate::pace::Pace::of(live.monitor_only, live.follow_span, frames) } } else { 0.into() }
}

/// True when every sample of every channel in the block is exactly 0.0: no threshold, because
/// CLAP's `CLAP_PROCESS_SLEEP` means "sleep until a non-zero input", however quiet.
fn is_all_zero(buf: &[Vec<f32>], frames: usize) -> bool {
    buf.iter().all(|c| c.get(..frames).unwrap_or(c).iter().fold(true, |ok, x| ok & (*x == 0.0)))
}

/// True when every sample of every channel in the block is below [`SILENCE_THRESHOLD`].
fn is_silent(buf: &[Vec<f32>], frames: usize) -> bool {
    // A branch-free fold vectorizes (see `contain_failure`).
    buf.iter().all(|c| c.get(..frames).unwrap_or(c).iter().fold(true, |ok, x| ok & (x.abs() < SILENCE_THRESHOLD)))
}

/// Runs one insert over the block, or leaves it unprocessed when it is a hosted effect, its
/// input is silent and its [`ProcessStatus`] allows that (`Sleep` while the input is exactly
/// zero, any nonzero sample wakes it; `ContinueIfNotQuiet` once its last output was silent too; `Tail` once `tail_samples()` of
/// silence have gone through and its last output was silent). The buffers are then left as they
/// are: silent in, silent out. Any non-silent block resumes it, and a parameter change wakes it
/// until a block delivers the value ([`Plugin::params_pending`], #78), without restarting its tail
/// count. `no_suspend` runs every insert. A `key`
/// (sidechain) counts as input: a silent block with a loud key is not silent. True when the
/// plugin processed the block.
fn run_insert(slot: &mut PluginSlot, buf: &mut [Vec<f32>], key: Option<&[Vec<f32>]>, frames: usize, transport: &Transport, no_suspend: bool) -> bool {
    if slot.suspendable {
        // Exactly zero implies below the threshold, so the second scan runs only when it must.
        let all_zero = is_all_zero(buf, frames) && key.is_none_or(|k| is_all_zero(k, frames));
        let silent = all_zero || (is_silent(buf, frames) && key.is_none_or(|k| is_silent(k, frames)));
        if silent {
            let skip = !no_suspend
                && !slot.woken
                && match slot.plugin.process_status() {
                    ProcessStatus::Continue => false,
                    ProcessStatus::ContinueIfNotQuiet => slot.output_silent,
                    ProcessStatus::Sleep => all_zero,
                    ProcessStatus::Tail => slot.output_silent && slot.quiet >= slot.plugin.tail_samples(),
                };
            if skip {
                return false;
            }
            slot.quiet = slot.quiet.saturating_add(frames);
        } else {
            slot.quiet = 0;
        }
        // The flag asserts true silence (VST3 `silenceFlags`, CLAP `constant_mask`), so a quiet but
        // nonzero block must not set it.
        slot.plugin.set_input_silent(all_zero);
    }
    slot.plugin.set_transport(transport);
    match key {
        Some(k) => slot.plugin.process_with_key(buf, k, frames),
        None => slot.plugin.process(buf, frames),
    }
    // Cleared only once the plug-in holds no undelivered value (#78): a host that skipped the
    // block keeps the value queued, and the slot stays awake until a block delivers it.
    slot.woken = slot.plugin.params_pending();
    if slot.suspendable {
        slot.output_silent = is_silent(buf, frames);
    }
    true
}

/// Silences a block the plugin filled with NaN or infinity and takes the plugin out until the
/// next [`MixEngine::reset`]. True then.
fn contain_failure(slot: &mut PluginSlot, buf: &mut [Vec<f32>], frames: usize) -> bool {
    // A branch-free fold vectorizes; `all` runs about 8 times slower here.
    if buf.iter().all(|c| c.get(..frames).unwrap_or(c).iter().fold(true, |ok, x| ok & x.is_finite())) {
        return false;
    }
    silence(buf, frames);
    slot.failed = true;
    true
}

/// Whether the first `frames` of every channel are finite (the fold `contain_failure` uses).
fn finite(buf: &[Vec<f32>], frames: usize) -> bool {
    buf.iter().all(|c| c.get(..frames).unwrap_or(c).iter().fold(true, |ok, x| ok & x.is_finite()))
}

/// Zeroes the first `frames` of every channel.
fn silence(buf: &mut [Vec<f32>], frames: usize) {
    for c in buf.iter_mut() {
        c.iter_mut().take(frames).for_each(|x| *x = 0.0);
    }
}

/// Record insert latency without processing audio, so this block can compensate for it.
/// The latency at the head of a strip, before its inserts: a frozen track's chain, a latent
/// instrument's, and an External Instrument's when it plays (`duplex`: live input is open; `aligned`:
/// with the #709 term in force). Each term observes its figure (ADR 0072 definition 4 (c)).
pub(crate) fn head_latency(t: &Track, strip: &mut Strip, duplex: bool, aligned: bool) -> usize {
    let Strip { instrument, ext, frozen_term, heard, .. } = strip;
    let frozen = frozen_term.see(frozen_latency(t), heard);
    let instrument = instrument.as_mut().map_or(0, |i| {
        let fig = if i.failed { 0 } else { i.plugin.latency() };
        i.counted.see(fig, heard)
    });
    let ext = ext.as_mut().map_or(0, |x| {
        let fig = x.latency(duplex, aligned);
        x.counted.see(fig, heard)
    });
    frozen.saturating_add(instrument).saturating_add(ext)
}

/// The figure [`head_latency`] counts, read WITHOUT observing its terms: for the block's
/// preparation (#837, [`note_chain_latency`]), which reads the chain between renders. Only a render
/// observes (and first starts the strip's sum again), so a render that misses the block never adds
/// the strip's terms to its part of `S` a second time.
pub(crate) fn head_figure(t: &Track, strip: &Strip, duplex: bool, aligned: bool) -> usize {
    frozen_latency(t)
        .saturating_add(strip.instrument.as_ref().filter(|i| !i.failed).map_or(0, |i| i.plugin.latency()))
        .saturating_add(strip.ext.as_ref().map_or(0, |x| x.latency(duplex, aligned)))
}

/// The latency the adopted plan provisions for the track's MIDI effect chain, `L_midi` (ADR 0057,
/// decision 7): the chain delays what reaches the instrument by it, so the strip's compensation and
/// key alignment count it ahead of the instrument's own; the note readers' alignment never does.
/// Nothing while the instrument does not run (no chain runs then), as for its own latency. The
/// chain's term observes its figure (ADR 0072 definition 4 (c)).
pub(crate) fn midi_latency(strip: &mut Strip) -> usize {
    let fig = midi_figure(strip);
    strip.midi_term.see(fig, &mut strip.heard)
}

/// The figure [`midi_latency`] counts, read without observing it (as [`head_figure`]).
pub(crate) fn midi_figure(strip: &Strip) -> usize {
    strip.instrument.as_ref().filter(|i| !i.failed && i.events.is_some()).map_or(0, |_| crate::midi_fx::latency::sum(&strip.midi_provision))
}

/// The latency in samples a frozen track reports (0 for any other).
pub(crate) fn frozen_latency(t: &Track) -> usize {
    t.freeze.as_ref().map_or(0, |f| f.latency as usize)
}

/// The latency of a master strip's inserts as [`note_insert_latency`] counts it, read only: no
/// parameter is applied and the strip's `latency` is left alone (ADR 0072 rule 2.16, delay
/// compensation off). Each term observes its figure (definition 4 (c)).
pub(crate) fn master_chain_latency(t: &Track, strip: &mut Strip, duplex: bool, aligned: bool) -> usize {
    strip.heard.terms = 0;
    let mut latency = strip.frozen_term.see(frozen_latency(t), &mut strip.heard);
    for (i, ins) in t.mixer.inserts.iter().enumerate() {
        if let Some(l) = hardware::slot_latency(ins, &mut strip.hw, i, duplex, aligned, &mut strip.heard) {
            latency = latency.saturating_add(l);
            continue;
        }
        let (Some(ins), Some(Some(slot))) = (ins, strip.plugins.get_mut(i)) else { continue };
        if !ins.active || (ins.bypass || strip.mode_bypass.get(i).copied().unwrap_or(false)) || slot.failed {
            slot.counted.see(0, &mut strip.heard);
            continue;
        }
        latency = latency.saturating_add(slot.counted.see(slot.plugin.latency(), &mut strip.heard));
    }
    latency.min(MAX_LATENCY)
}

pub(crate) fn note_insert_latency(t: &Track, strip: &mut Strip, pos: Samples, duplex: bool, aligned: bool) {
    // Each term observes the figure counted here (ADR 0072 definition 4 (c)).
    strip.heard.terms = 0;
    let mut latency = strip.frozen_term.see(frozen_latency(t), &mut strip.heard);
    for (i, ins) in t.mixer.inserts.iter().enumerate() {
        // As `process_strip`: a hardware insert that runs (live input, resolved paths) adds its round trip.
        if let Some(l) = hardware::slot_latency(ins, &mut strip.hw, i, duplex, aligned, &mut strip.heard) {
            latency = latency.saturating_add(l);
            continue;
        }
        let (Some(ins), Some(Some(slot))) = (ins, strip.plugins.get_mut(i)) else { continue };
        // As `process_strip`: a failed insert is skipped, so its latency no longer counts.
        if !ins.active || (ins.bypass || strip.mode_bypass.get(i).copied().unwrap_or(false)) || slot.failed {
            slot.counted.see(0, &mut strip.heard);
            continue;
        }
        // Block-start values only: processing sends the breakpoints inside the block.
        apply_params(None, slot, ins, t, &strip.touch, i, pos, 0);
        // The delay `KeyBank::align` gave the signal before a keyed insert (0 without one).
        if ins.key.is_some()
            && let Some(k) = strip.key_in.iter().find(|k| usize::from(k.slot) == i)
        {
            latency = latency.saturating_add(k.want.min(k.line.cap()));
        }
        latency = latency.saturating_add(slot.counted.see(slot.plugin.latency(), &mut strip.heard));
    }
    strip.latency = latency.min(MAX_LATENCY);
}

/// A phase-1 strip's figures as its chain reports them now, counted as `process_strip_inserts`
/// counts them after a render, without rendering (#837): its latency and its taken outputs'
/// arrival (`head`). The block's preparation notes them for every home strip, so a strip whose
/// render misses the block (taken back unrendered, or held by a worker it was sent to with these
/// figures) keeps its own chain's latency in the delay walk: never 0 before its first render and
/// never a replaced chain's after an adoption. Each running slot first gets its block-start
/// parameter values at `pos` (as `KeyBank::align` and the aux pass do; processing sends the
/// breakpoints inside the block), so a value that moves the reported latency (a lookahead held by
/// its lane from the block's start) counts as the render of this block counts it, never the
/// value the instance held before. No plug-in runs; allocation-free; per running slot one
/// block-start parameter pass (a set only on a change) and one `latency` read.
///
/// Every figure is read WITHOUT observing it (ADR 0072 definition 4 (c): only a render observes
/// its terms, after starting the strip's sum again): a preparation that observed would add the
/// strip's terms to its part of `S` once more in every block whose render it misses, with no
/// render's reset, and so widen the approximate bound past any delay the strip holds.
pub(crate) fn note_chain_latency(s: &Session, t: &Track, strip: &mut Strip, pos: Samples, duplex: bool, aligned: bool) {
    let midi = midi_figure(strip);
    let mut latency = head_figure(t, strip, duplex, aligned);
    strip.head = latency.saturating_add(midi).min(MAX_LATENCY);
    for (i, ins) in t.mixer.inserts.iter().enumerate() {
        // As `process_strip`: a hardware insert that runs adds its round trip.
        if let Some(l) = hardware::slot_figure(ins, &strip.hw, i, duplex, aligned) {
            latency = latency.saturating_add(l);
            continue;
        }
        let (Some(ins), Some(Some(slot))) = (ins, strip.plugins.get_mut(i)) else { continue };
        // As `process_strip`: a skipped or failed insert's latency does not count.
        if !ins.active || (ins.bypass || strip.mode_bypass.get(i).copied().unwrap_or(false)) || slot.failed {
            continue;
        }
        // Block-start values only: processing sends the breakpoints inside the block.
        apply_params(Some(s), slot, ins, t, &strip.touch, i, pos, 0);
        // The delay `KeyBank::align` gave the signal before a keyed insert (0 without one).
        if ins.key.is_some()
            && let Some(k) = strip.key_in.iter().find(|k| usize::from(k.slot) == i)
        {
            latency = latency.saturating_add(k.want.min(k.line.cap()));
        }
        latency = latency.saturating_add(slot.plugin.latency());
    }
    strip.latency = latency.saturating_add(midi).min(MAX_LATENCY);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{PlanRig, add_dc_track, render_block, session_with_dc, synth_session};
    use transit_model::Insert;

    /// An effect that reports a fixed [`ProcessStatus`] and tail, counts its `process` calls and
    /// records what it was told with `set_input_silent`. After its input goes silent it rings on:
    /// it outputs 0.5 for `decay` more processed blocks.
    struct Sleepy {
        inner: Box<dyn Plugin>,
        status: ProcessStatus,
        tail: usize,
        decay: usize,
        /// Ringing blocks left.
        left: usize,
        /// `set_param` calls.
        sets: Arc<std::sync::atomic::AtomicUsize>,
        calls: Arc<std::sync::atomic::AtomicUsize>,
        told: Arc<std::sync::Mutex<Vec<bool>>>,
    }

    impl Plugin for Sleepy {
        fn info(&self) -> &'static transit_dsp::PluginInfo {
            self.inner.info()
        }
        fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
            self.inner.prepare(sr, mb, ch);
        }
        fn reset(&mut self) {
            self.inner.reset();
        }
        fn set_param(&mut self, id: &str, v: f32) -> bool {
            self.sets.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.inner.set_param(id, v)
        }
        fn param(&self, id: &str) -> Option<f32> {
            self.inner.param(id)
        }
        fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let silent_in = io.iter().all(|c| c.iter().take(frames).all(|x| *x == 0.0));
            self.inner.process(io, frames);
            if !silent_in {
                self.left = self.decay;
            } else if self.left > 0 {
                self.left -= 1;
                io.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = 0.5));
            }
        }
        fn tail_samples(&self) -> usize {
            self.tail
        }
        fn process_status(&self) -> ProcessStatus {
            self.status
        }
        fn set_input_silent(&mut self, silent: bool) {
            self.told.lock().unwrap().push(silent);
        }
    }

    /// A hosted effect that sleeps on silence and counts plain and keyed blocks.
    struct Ducker {
        plain: Arc<std::sync::atomic::AtomicUsize>,
        keyed: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl Plugin for Ducker {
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
        fn process(&mut self, _: &mut [Vec<f32>], _: usize) {
            self.plain.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        fn process_with_key(&mut self, _: &mut [Vec<f32>], _: &[Vec<f32>], _: usize) {
            self.keyed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        fn process_status(&self) -> ProcessStatus {
            ProcessStatus::Sleep
        }
    }

    #[test]
    fn a_loud_key_wakes_a_sleeping_insert_whose_own_input_is_silent() {
        use std::sync::atomic::Ordering::Relaxed;
        let (plain, keyed) = (Arc::<std::sync::atomic::AtomicUsize>::default(), Arc::<std::sync::atomic::AtomicUsize>::default());
        let mut slot = PluginSlot::new(Box::new(Ducker { plain: plain.clone(), keyed: keyed.clone() }), "clap:test.ducker".into(), 2, 0);
        assert!(slot.suspendable);
        let mut buf = vec![vec![0.0f32; 64]; 2];
        let (silent, loud) = (vec![vec![0.0f32; 64]; 2], vec![vec![0.5f32; 64]; 2]);
        let t = Transport::default();
        // Silent main, silent key (or none): asleep.
        assert!(!run_insert(&mut slot, &mut buf, None, 64, &t, false));
        assert!(!run_insert(&mut slot, &mut buf, Some(&silent), 64, &t, false));
        // Silent main, loud key: the ducker runs, and gets the key.
        assert!(run_insert(&mut slot, &mut buf, Some(&loud), 64, &t, false));
        assert_eq!((plain.load(Relaxed), keyed.load(Relaxed)), (0, 1));
        // Loud main and no key: plain processing, as before keys existed.
        buf.iter_mut().for_each(|c| c.fill(0.5));
        assert!(run_insert(&mut slot, &mut buf, None, 64, &t, false));
        assert_eq!((plain.load(Relaxed), keyed.load(Relaxed)), (1, 1));
    }

    #[test]
    fn hosted_effects_are_suspended_by_their_own_status() {
        use ProcessStatus::*;
        // DC at 0.5 for the first 1024 samples, silence after: blocks at 4096.. are silent input.
        const LOUD: i64 = 0;
        const QUIET: [i64; 4] = [4096, 4608, 5120, 5632];
        struct Row {
            status: ProcessStatus,
            tail: usize,
            /// Blocks the fake rings on (outputs 0.5) after its input goes silent.
            decay: usize,
            /// Before this block, the session changes one of the insert's parameters.
            param_at: Option<usize>,
            no_suspend: bool,
            instrument: bool,
            /// Level of the DC clip that feeds the insert (0.5 unless a row needs a tiny one).
            dc: f32,
            /// Block positions rendered, in order.
            blocks: &'static [i64],
            /// `process` calls after each block.
            calls: &'static [usize],
            /// Everything passed to `set_input_silent`, in order.
            told: &'static [bool],
        }
        let rows = [
            Row {
                status: Continue,
                tail: 0,
                decay: 0,
                param_at: None,
                no_suspend: false,
                instrument: false,
                dc: 0.5,
                blocks: &[QUIET[0]],
                calls: &[1],
                told: &[true],
            },
            Row {
                status: ContinueIfNotQuiet,
                tail: 0,
                decay: 0,
                param_at: None,
                no_suspend: false,
                instrument: false,
                dc: 0.5,
                blocks: &[QUIET[0], LOUD],
                calls: &[0, 1],
                told: &[false],
            },
            Row {
                status: Sleep,
                tail: 0,
                decay: 0,
                param_at: None,
                no_suspend: false,
                instrument: false,
                dc: 0.5,
                blocks: &[QUIET[0], LOUD],
                calls: &[0, 1],
                told: &[false],
            },
            Row {
                status: Tail,
                tail: 1024,
                decay: 0,
                param_at: None,
                no_suspend: false,
                instrument: false,
                dc: 0.5,
                blocks: &[QUIET[0], QUIET[1], QUIET[2], LOUD],
                calls: &[1, 2, 2, 3],
                told: &[true, true, false],
            },
            Row {
                status: Sleep,
                tail: 0,
                decay: 0,
                param_at: None,
                no_suspend: true,
                instrument: false,
                dc: 0.5,
                blocks: &[QUIET[0]],
                calls: &[1],
                told: &[true],
            },
            // Output, not input: a decaying ContinueIfNotQuiet effect is processed while its output
            // rings after the input went silent, and suspended once it came out silent.
            Row {
                status: ContinueIfNotQuiet,
                tail: 0,
                decay: 2,
                param_at: None,
                no_suspend: false,
                instrument: false,
                dc: 0.5,
                blocks: &[LOUD, QUIET[0], QUIET[1], QUIET[2], QUIET[3]],
                calls: &[1, 2, 3, 4, 4],
                told: &[false, true, true, true],
            },
            // Tail: the tail counter alone (0 here) does not suspend an effect still ringing.
            Row {
                status: Tail,
                tail: 0,
                decay: 1,
                param_at: None,
                no_suspend: false,
                instrument: false,
                dc: 0.5,
                blocks: &[LOUD, QUIET[0], QUIET[1], QUIET[2]],
                calls: &[1, 2, 3, 3],
                told: &[false, true, true],
            },
            // A parameter change wakes a sleeping effect for that block only, so the change reaches it.
            Row {
                status: Sleep,
                tail: 0,
                decay: 0,
                param_at: Some(1),
                no_suspend: false,
                instrument: false,
                dc: 0.5,
                blocks: &[QUIET[0], QUIET[1], QUIET[2]],
                calls: &[0, 1, 1],
                told: &[true],
            },
            Row {
                status: Sleep,
                tail: 0,
                decay: 0,
                param_at: None,
                no_suspend: false,
                instrument: true,
                dc: 0.5,
                blocks: &[QUIET[0], QUIET[1]],
                calls: &[1, 2],
                told: &[],
            },
            // Sleep wakes on any nonzero sample, even one below SILENCE_THRESHOLD, and sleeps on exact zero.
            Row {
                status: Sleep,
                tail: 0,
                decay: 0,
                param_at: None,
                no_suspend: false,
                instrument: false,
                dc: 1e-7,
                blocks: &[LOUD],
                calls: &[1],
                told: &[false],
            },
            // Exact zero is told it is silent.
            Row {
                status: Continue,
                tail: 0,
                decay: 0,
                param_at: None,
                no_suspend: false,
                instrument: false,
                dc: 0.0,
                blocks: &[LOUD],
                calls: &[1],
                told: &[true],
            },
            Row {
                status: Sleep,
                tail: 0,
                decay: 0,
                param_at: None,
                no_suspend: false,
                instrument: false,
                dc: 0.0,
                blocks: &[LOUD],
                calls: &[0],
                told: &[],
            },
        ];
        for (n, row) in rows.iter().enumerate() {
            let (mut s, mut t) = session_with_dc(row.dc, 1024);
            let id = "clap:test.sleepy";
            let slot = if row.instrument {
                t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
                s.track_mut(t).unwrap().instrument = Some(Insert::new(id));
                INSTRUMENT_SLOT
            } else {
                s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new(id));
                0
            };
            let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let told = Arc::new(std::sync::Mutex::new(Vec::new()));
            let sets = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let fake = Sleepy {
                inner: transit_dsp::create("gain").unwrap(),
                status: row.status,
                tail: row.tail,
                decay: row.decay,
                left: 0,
                sets: Arc::clone(&sets),
                calls: Arc::clone(&calls),
                told: Arc::clone(&told),
            };
            let mut rig = PlanRig::new(512).fake(t, slot, fake);
            rig.eng.no_suspend = row.no_suspend;
            rig.publish(&s);
            for (b, (&pos, &want)) in row.blocks.iter().zip(row.calls).enumerate() {
                if row.param_at == Some(b)
                    && let Some(Some(ins)) = s.track_mut(t).unwrap().mixer.inserts.get_mut(0)
                {
                    ins.params.insert("gain".into(), -6.0);
                    rig.publish(&s);
                }
                let out = render_block(&mut rig, pos);
                assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), want, "row {n} ({:?}), block {b} at {pos}", row.status);
                if pos != LOUD && row.decay == 0 {
                    assert_eq!(out, 0.0, "row {n}: silent in, silent out");
                }
            }
            assert_eq!(*told.lock().unwrap(), row.told, "row {n} ({:?}): set_input_silent", row.status);
            let want_sets = usize::from(row.param_at.is_some());
            assert_eq!(sets.load(std::sync::atomic::Ordering::Relaxed), want_sets, "row {n} ({:?}): set_param", row.status);
        }
    }

    struct Nan(Box<dyn Plugin>);

    impl Plugin for Nan {
        fn info(&self) -> &'static transit_dsp::PluginInfo {
            self.0.info()
        }
        fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
            self.0.prepare(sr, mb, ch);
        }
        fn reset(&mut self) {
            self.0.reset();
        }
        fn set_param(&mut self, id: &str, v: f32) -> bool {
            self.0.set_param(id, v)
        }
        fn param(&self, id: &str) -> Option<f32> {
            self.0.param(id)
        }
        fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
            io.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = f32::NAN));
        }
    }

    #[test]
    fn an_insert_that_puts_out_nan_is_taken_out_until_the_next_reset() {
        let (mut s, a) = session_with_dc(0.5, 48_000);
        let b = add_dc_track(&mut s, 0.5, 48_000);
        s.track_mut(a).unwrap().mixer.inserts[2] = Some(Insert::new("clap:test.nan"));
        // Without the instance the slot passes audio through.
        let mut dry = PlanRig::new(512);
        dry.publish(&s);
        let both = render_block(&mut dry, 0);
        let mut rig = PlanRig::new(512).fake(a, 2, Nan(transit_dsp::create("gain").unwrap()));
        rig.publish(&s);
        let only_b = render_block(&mut rig, 512);
        assert!(only_b > 0.3 && (only_b - both / 2.0).abs() < 1e-6, "{only_b} vs {both}");
        let failures = |rig: &PlanRig, t: TrackId| rig.eng.meters().find(|(id, _)| *id == t).map(|(_, m)| m.plugin_failures).unwrap();
        assert_eq!(failures(&rig, a), PluginFailures { count: 1, last: 2, ..PluginFailures::default() });
        assert_eq!(failures(&rig, b), PluginFailures::default());
        assert_eq!(render_block(&mut rig, 1024), both);
        rig.eng.reset();
        assert_eq!(render_block(&mut rig, 1536), only_b);
        assert_eq!(failures(&rig, a).count, 2);
    }

    #[test]
    fn nan_from_an_instrument_or_a_master_insert_is_contained() {
        let mut s = synth_session(-6.0);
        let synth = s.tracks[0].id;
        s.track_mut(synth).unwrap().instrument = Some(Insert::new("clap:test.nan"));
        let b = add_dc_track(&mut s, 0.5, 48_000);
        let m = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        s.track_mut(m).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.nan"));
        let mut rig = PlanRig::new(512).fake(synth, INSTRUMENT_SLOT, Nan(transit_dsp::create("gain").unwrap()));
        // The master insert is absent in the first plan.
        let mut without = s.clone();
        without.track_mut(m).unwrap().mixer.inserts[0] = None;
        rig.publish(&without);
        let failures = |rig: &PlanRig, t: TrackId| rig.eng.meters().find(|(id, _)| *id == t).map(|(_, m)| m.plugin_failures).unwrap();
        let only_b = render_block(&mut rig, 0);
        assert!(only_b > 0.3, "{only_b}");
        assert_eq!(failures(&rig, synth), PluginFailures { count: 1, last: INSTRUMENT_SLOT, ..PluginFailures::default() });
        assert_eq!(failures(&rig, b), PluginFailures::default());
        rig.fakes.push((m, 0, Box::new(Nan(transit_dsp::create("gain").unwrap()))));
        rig.publish(&s);
        assert_eq!(render_block(&mut rig, 512), 0.0);
        assert_eq!(failures(&rig, m), PluginFailures { count: 1, last: 0, ..PluginFailures::default() });
        assert_eq!(render_block(&mut rig, 1024), only_b);
    }

    /// Reports a processing error on each of its first `failing` blocks, as a CLAP host does
    /// for `CLAP_PROCESS_ERROR` (its host already put the block out as silence).
    struct Erring {
        inner: Box<dyn Plugin>,
        failing: u64,
        errors: u64,
    }

    impl Plugin for Erring {
        fn info(&self) -> &'static transit_dsp::PluginInfo {
            self.inner.info()
        }
        fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
            self.inner.prepare(sr, mb, ch);
        }
        fn reset(&mut self) {
            self.inner.reset();
        }
        fn set_param(&mut self, id: &str, v: f32) -> bool {
            self.inner.set_param(id, v)
        }
        fn param(&self, id: &str) -> Option<f32> {
            self.inner.param(id)
        }
        fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
            self.inner.process(io, frames);
            if self.failing > 0 {
                self.failing -= 1;
                self.errors += 1;
            }
        }
        fn process_errors(&self) -> u64 {
            self.errors
        }
    }

    /// #284: a plug-in-reported processing error reaches the strip's meter (the status line reads
    /// it), and the plug-in stays in the signal path, unlike one that puts out NaN.
    #[test]
    fn a_reported_processing_error_is_counted_and_leaves_the_plugin_in() {
        let (mut s, a) = session_with_dc(0.5, 48_000);
        s.track_mut(a).unwrap().mixer.inserts[1] = Some(Insert::new("clap:test.erring"));
        let mut rig = PlanRig::new(512).fake(a, 1, Erring { inner: transit_dsp::create("gain").unwrap(), failing: 2, errors: 0 });
        rig.publish(&s);
        let failures = |rig: &PlanRig| rig.eng.meters().find(|(id, _)| *id == a).map(|(_, m)| m.plugin_failures).unwrap();
        let first = render_block(&mut rig, 0);
        assert_eq!(failures(&rig), PluginFailures { errors: 1, error_slot: 1, ..PluginFailures::default() });
        assert_eq!(render_block(&mut rig, 512), first);
        assert_eq!(failures(&rig).errors, 2);
        assert_eq!(render_block(&mut rig, 1024), first, "the plug-in stays in after its error");
        assert_eq!(failures(&rig), PluginFailures { errors: 2, error_slot: 1, ..PluginFailures::default() }, "no new error, nothing taken out");
    }
}
