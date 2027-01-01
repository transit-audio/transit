//! The Player's audio input: opening and closing it under the runtime's backend and fallback policy.
use super::*;

impl Player {
    pub fn open_input(&self, config: &AudioConfig) -> Result<record::Recorder, String> {
        self.open_input_with(config, &crate::backend::cpal::CpalFactory, &crate::backend::native::input_factory)
    }
    /// [`Self::open_input`] with `cpal` as the cpal adapter and `native_for` as the native factory of
    /// a silent runtime's input (`backend::native::input_factory`); counting fakes in tests.
    pub(super) fn open_input_with(
        &self,
        config: &AudioConfig,
        cpal: &dyn ab::BackendFactory,
        native_for: &dyn Fn(&AudioConfig) -> Option<Box<dyn ab::BackendFactory>>,
    ) -> Result<record::Recorder, String> {
        // The silent device has no input, and its Player never opens one elsewhere.
        if self.null_device {
            return Err(crate::backend::null::NO_INPUT.into());
        }
        let mut input = self.input.try_borrow_mut().map_err(|_| "input transition is busy")?;
        match &mut *input {
            HeldInput::No => {
                // The session's rate first: Windows resets an endpoint's default format when it
                // re-enumerates, and the recorder must not silently run at another rate.
                let config = AudioConfig { sample_rate: Some(self.device_rate), ..config.clone() };
                // Through the backend that serves the output (issue #3): a native output's input
                // is the native backend's too. Native WASAPI and native ASIO return their error
                // (ADR 0046); only native JACK falls back to cpal if it cannot open. A test Player
                // never reaches the machine's devices (#363).
                let recorder = match &self.native_factory {
                    Some(native) => record::Recorder::open_through(&config, &**native).or_else(|error| {
                        if self.fake_only || !self.native_kind.is_some_and(NativeKind::falls_back_to_cpal) {
                            log::warn!("the native backend's input did not open: {error}");
                            return Err(error);
                        }
                        log::warn!("the native backend's input did not open ({error}); using the cpal backend");
                        record::Recorder::open_through(&config, cpal)
                    })?,
                    None if self.fake_only => return Err(TEST_PLAYER_INPUT.into()),
                    // A silent runtime's input: on Windows the native backend of the effective backend.
                    None => {
                        let config = crate::backend::native::open_config(&config);
                        record::Recorder::open_on(&config, cfg!(windows), || native_for(&config), cpal)?
                    }
                };
                check_input_rate(recorder.sample_rate, self.device_rate)?;
                self.judge_input(&recorder.monitor);
                let system = config.system.as_deref().unwrap_or(&self.device_system);
                log_input_open(
                    &recorder,
                    self.native_backend,
                    system,
                    config.buffer_size.map_or(ab::Period::Default, ab::Period::Frames),
                    if self.device_exclusive { ab::Mode::Exclusive } else { ab::Mode::Shared },
                );
                Ok(recorder)
            }
            HeldInput::Held(slot) => {
                let recorder = slot.take().ok_or("audio input is already open")?;
                recorder.monitor.clear_monitor();
                self.judge_input(&recorder.monitor);
                Ok(*recorder)
            }
            HeldInput::Failed(error) => Err(error.clone()),
        }
    }
    /// Done with `recorder`. An input the player opened with the output goes back to the player and
    /// stays open, and the plan keeps reading it. Any other input closes here and leaves the plan,
    /// so a hardware insert plays dry again, as before an input was opened (#1007). On refusal the
    /// caller retains its recorder, including the device handle.
    pub fn close_input(&self, recorder: &mut Option<record::Recorder>) -> Result<(), PlayerError> {
        let mut input = self.input.try_borrow_mut().map_err(|_| PlayerError::Busy)?;
        if matches!(*input, HeldInput::Held(Some(_))) && recorder.is_some() {
            return Err(PlayerError::Busy);
        }
        if recorder.as_ref().is_some_and(record::Recorder::has_pending_take) {
            return Err(PlayerError::RecordingActive);
        }
        if !matches!(*input, HeldInput::Held(_))
            && let Some(closing) = recorder.as_ref()
        {
            self.detach_input(&closing.monitor)?;
        }
        let Some(recorder) = recorder.take() else { return Ok(()) };
        // The input closes for the app here, whether or not the device stays open below.
        self.judge_input(&recorder.monitor);
        if let HeldInput::Held(slot @ None) = &mut *input {
            *slot = Some(Box::new(recorder));
        }
        Ok(())
    }

    /// Takes `closing` out of the plan, with where its System Audio pair was, when it is the ring
    /// the plan reads. A faulted runtime renders nothing more, so it does not hold up the close.
    fn detach_input(&self, closing: &Arc<record::InputRing>) -> Result<(), PlayerError> {
        if !self.plan_ring.try_borrow().is_ok_and(|ring| ring.as_ref().is_some_and(|ring| Arc::ptr_eq(ring, closing))) {
            return Ok(());
        }
        let io = self.system_audio.get().map(|_| Arc::new(IoMap { system_audio: None, ..(*self.io_map()).clone() }));
        match self.owner() {
            Ok(mut owner) => {
                if let Some(io) = &io {
                    owner.use_io(Arc::clone(io));
                }
                owner.clear_input();
            }
            Err(PlayerError::Faulted) => {}
            Err(error) => return Err(error),
        }
        self.plan_input.set(false);
        self.plan_ring.replace(None);
        self.system_audio.set(None);
        if let Some(io) = io {
            self.io.replace(io);
        }
        Ok(())
    }
}

/// Refuses an input that opened at a rate other than the session's: there is no input resampler.
fn check_input_rate(input: u32, session: u32) -> Result<(), String> {
    if input == session {
        return Ok(());
    }
    Err(format!("input opened at {input} Hz for a {session} Hz session; set the device to the session rate"))
}

/// The INFO line for an input that opened beside the output (same rate, buffer and mode) or alone.
/// Logs the input's open line, and returns it.
pub(super) fn log_input_open(recorder: &record::Recorder, native: bool, system: &str, asked_period: ab::Period, mode: ab::Mode) -> String {
    let sample = recorder.sample_format.unwrap_or(ab::SampleFormat::F32);
    let channels = u16::try_from(recorder.channels).unwrap_or(u16::MAX);
    let format = ab::Format::new(recorder.sample_rate, channels, sample);
    let asked = ab::OpenRequest { format, period: asked_period, mode, origin: ab::HostOrigin::default(), calibration: None };
    let got = ab::Achieved {
        latency: recorder.latency,
        ..ab::Achieved::requested(format, recorder.buffer_frames.map_or(ab::Period::Default, ab::Period::Frames))
    };
    let line = crate::open_log::describe(&crate::open_log::OpenReport {
        direction: "input",
        backend: if native { "native" } else { "cpal" },
        host: system,
        device: &recorder.device_name,
        asked,
        got,
    });
    log::info!("{line}");
    line
}

#[cfg(test)]
mod rate_tests {
    use super::check_input_rate;

    #[test]
    fn an_input_at_another_rate_is_refused_with_a_clear_message() {
        assert!(check_input_rate(44_100, 44_100).is_ok());
        assert_eq!(
            check_input_rate(48_000, 44_100).unwrap_err(),
            "input opened at 48000 Hz for a 44100 Hz session; set the device to the session rate"
        );
    }
}
