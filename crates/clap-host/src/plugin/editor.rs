//! The state handle and the editor handle, driven on the plug-in's main thread.

use super::*;

impl transit_dsp::PluginStateReader for ClapState {
    /// `clap_host_state.mark_dirty` since the last call (issue #574), for a plug-in with no editor
    /// handle; the same flag the editor handle takes.
    fn take_state_changed(&mut self) -> bool {
        self.link.host().dirty.swap(false, Ordering::Relaxed)
    }

    fn save_state(&mut self) -> Option<Vec<u8>> {
        let _t = trace::scope(Thread::Ui);
        self.link.save_state()
    }

    /// `clap.state` `load` on the main thread, which CLAP allows while the plug-in processes (the
    /// plug-in synchronizes with its audio thread). The instance is held for the call, so the
    /// audio side skips the blocks meanwhile. As `Plugin::load_state`, the load is the host's own
    /// change: its values become the host's view, nothing is reported as an edit, and parameter
    /// values still queued on the audio side from before it are dropped (#78).
    fn load_state(&mut self, data: &[u8]) -> Option<transit_dsp::LoadedValues> {
        let _t = trace::scope(Thread::Ui);
        let shared = self.shared.upgrade()?;
        if std::thread::current().id() != shared.main {
            log::warn!("{}: a state load off the instance's main thread was refused", shared.info.id);
            return None;
        }
        let core = lock(&shared.core);
        let ok = core.inst.load_state(data);
        // A state load reached the processor: a new lifecycle generation (ADR 0064, decision 6).
        shared.life_out.next_generation(core.inst.is_active());
        if !ok {
            return None;
        }
        shared.loads.fetch_add(1, Ordering::AcqRel);
        let mut values = Vec::new();
        for ((p, id), view) in shared.info.params.iter().zip(&shared.ids).zip(shared.view.iter()) {
            if let Some(x) = core.inst.param_value(*id) {
                let v = p.clamp(x as f32);
                view.store(f64::from(v).to_bits(), Ordering::Relaxed);
                values.push((p.id.to_string(), v));
            }
        }
        drop(core);
        // Values the host set before the load are not news any more (as after `refresh_values`).
        shared.processed_gen.store(shared.host_gen.load(Ordering::Acquire), Ordering::Release);
        Some(values)
    }
}

/// The strip's model as the window shows it (issue #68).
fn header_view(h: &transit_dsp::EditorHeader) -> transit_rt::editor_window::HeaderView {
    transit_rt::editor_window::HeaderView {
        title: h.title.clone(),
        preset: h.preset.clone(),
        user: h.user.clone(),
        factory: h.factory.clone(),
        bypassed: h.bypassed,
        can_bypass: h.can_bypass,
        can_paste: h.can_paste,
        can_delete: h.can_delete,
        disabled: h.disabled.clone(),
        learning: h.learning,
        // Filled in by the GUI link from its scale state (issue #153).
        scale: Vec::new(),
    }
}

/// What a click in the strip asks of the host (a Scale entry is mapped by the GUI link).
fn header_action(c: transit_rt::editor_window::HeaderClick) -> Option<transit_dsp::HeaderAction> {
    use transit_dsp::HeaderAction as A;
    use transit_rt::editor_window::HeaderClick as C;
    Some(match c {
        C::User(i) => A::User(i),
        C::Factory(i) => A::Factory(i),
        C::Previous => A::Previous,
        C::Next => A::Next,
        C::Save => A::Save,
        C::SaveAs => A::SaveAs,
        C::Load => A::Load,
        C::Bypass => A::Bypass,
        C::Reset => A::Reset,
        C::Copy => A::Copy,
        C::Paste => A::Paste,
        C::Delete => A::Delete,
        C::ShowInChain => A::ShowInChain,
        C::LearnNext => A::LearnNext,
        C::Scale(_) => return None,
    })
}

impl ClapEditor {
    /// The plug-in's reported edits `raw` as the session takes them, each parameter's latest value.
    /// Calls no plug-in code.
    fn report(&self, raw: Vec<(u32, f64)>, shared: Option<&Arc<Shared>>) -> Vec<(String, f32)> {
        // Only the latest value per parameter: (index, the session's value, the plug-in's).
        let mut latest: Vec<(usize, f32, f64)> = Vec::new();
        for (cid, x) in raw {
            let Some(i) = self.ids.iter().position(|&c| c == cid) else { continue };
            let Some(p) = self.info.params.get(i) else { continue };
            let v = p.clamp(x as f32);
            match latest.iter_mut().find(|e| e.0 == i) {
                Some(e) => (e.1, e.2) = (v, x),
                None => latest.push((i, v, x)),
            }
        }
        let mut out: Vec<(String, f32)> = Vec::with_capacity(latest.len());
        for (i, v, x) in latest {
            // #651: the session sends `v` back; the audio side then recognizes it as `x`.
            if let Some(s) = shared {
                s.note_report(i, v, x);
            }
            trace::record(self.link.host().trace_id, Call::Report, self.ids.get(i).copied().unwrap_or(0), x, u64::from(v.to_bits()));
            if let Some(p) = self.info.params.get(i) {
                out.push((p.id.to_string(), v));
            }
        }
        trace::drain();
        out
    }
}

impl PluginEditor for ClapEditor {
    fn open(&mut self) -> Result<(), String> {
        // Edits reported before the editor opened are stale.
        let _ = self.link.idle_headless();
        self.link.open(self.info.name)
    }

    /// Issue #153: the open of a reopen keeps the queued edits for the next `idle` (which reports
    /// them), also when it fails.
    ///
    /// Compatibility policy for reports around the new GUI. This host receives parameter values
    /// through process output events and through value rescans requested by the plug-in. The audio
    /// thread appends the output-event values to the edit queue (`HostState::edits`, `try_lock`,
    /// never blocking or growing) after its `process` returns; the value rescan of
    /// `Shared::service` runs in the next `idle` on this thread, never inside this call. So no
    /// report reaches the queue from the GUI calls themselves (`create`, `set_scale`, `set_parent`,
    /// `show`): there is no synchronous initialization report to drop. A report the audio side
    /// queues while this open runs, or after it returns, cannot be told from an edit (a GUI that
    /// hands its values to the audio side as it is made looks like an edit made before the close
    /// and reported a block late) and is treated as one, as after the user's open: queued after the
    /// edits already there, and the latest value per parameter is reported. The host treats the
    /// reported value as authoritative and publishes it to the session; it cannot establish whether
    /// the report originated in GUI initialization.
    fn open_again(&mut self) -> Result<(), String> {
        self.link.open(self.info.name)
    }

    fn close(&mut self) {
        self.link.close();
    }

    fn is_open(&self) -> bool {
        self.link.is_open()
    }

    fn idle(&mut self) -> Vec<(String, f32)> {
        // Issue #205: inside a host call into plug-in code on this thread nothing here may call
        // the plug-in (the service, `on_main_thread`); the edits stay queued for the next idle.
        // In a nested run loop of the plug-in's own the edits go on (no plug-in code runs for
        // that): the audio side adds each block's to a queue that drops what it has no room for.
        if transit_dsp::host_call::active() {
            transit_dsp::host_call::defer();
            if !transit_dsp::host_call::edits_only() {
                return Vec::new();
            }
            let _t = trace::scope(Thread::Ui);
            let shared = self.shared.upgrade();
            if shared.as_ref().is_some_and(|s| s.offline.load(Ordering::Acquire)) {
                return Vec::new();
            }
            return self.report(self.link.take_edits(), shared.as_ref());
        }
        let _t = trace::scope(Thread::Ui);
        let shared = self.shared.upgrade();
        // ADR 0018 E.3: an editor idle never services an offline instance (`on_main_thread`
        // included): its render's offline service does.
        if shared.as_ref().is_some_and(|s| s.offline.load(Ordering::Acquire)) {
            return Vec::new();
        }
        if let Some(s) = &shared {
            s.service(&mut Serviced::default());
        }
        self.report(self.link.idle(), shared.as_ref())
    }

    fn set_header(&mut self, header: &transit_dsp::EditorHeader) {
        self.link.set_header(header_view(header), header.scale);
    }

    /// Issue #153: a Scale setting the open window can take only by opening again.
    fn take_reopen(&mut self) -> bool {
        self.link.take_reopen()
    }

    fn take_header_actions(&mut self) -> Vec<transit_dsp::HeaderAction> {
        let link = &self.link;
        link.header()
            .take_clicks()
            .into_iter()
            .filter_map(|c| match c {
                // Issue #153: the Scale entry's index, as the setting it stores.
                transit_rt::editor_window::HeaderClick::Scale(i) => link.scale_pick(i).map(transit_dsp::HeaderAction::Scale),
                c => header_action(c),
            })
            .collect()
    }

    /// `clap_host_state.mark_dirty` since the last call (issue #574): the app marks the session
    /// modified.
    fn take_state_changed(&mut self) -> bool {
        self.link.host().dirty.swap(false, Ordering::Relaxed)
    }
}
