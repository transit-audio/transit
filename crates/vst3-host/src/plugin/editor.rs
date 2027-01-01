//! The controller service and editor handle, driven on the plug-in main thread.

use super::*;

impl Vst3Editor {
    /// The controller's queued `performEdit` values as the session takes them.
    fn report(&self, shared: Option<&Arc<Shared>>) -> Vec<(String, f32)> {
        let mut out = Vec::new();
        for (vid, n) in self.host.take_edits() {
            let Some(i) = self.conv.ids.iter().position(|&x| x == vid) else { continue };
            if let (Some(p), Some(v)) = (self.conv.info.params.get(i), self.conv.plain(i, n)) {
                // #651: the session sends `v` back; the audio side then recognizes it as this value.
                if let Some(s) = shared {
                    s.note_report(i, v, n);
                }
                trace::record(self.host.trace_id, Call::Report, vid, n, u64::from(v.to_bits()));
                out.push((p.id.to_string(), v));
            }
        }
        trace::drain();
        out
    }
}

impl PluginEditor for Vst3Editor {
    fn has_gui(&self) -> bool {
        self.conv.link.has_view()
    }

    fn open(&mut self) -> Result<(), String> {
        // Edits reported before the editor opened (e.g. during setup) are stale.
        let _ = self.host.take_edits();
        self.conv.link.open(self.conv.info.name)
    }

    /// Issue #153: the open of a reopen keeps the queued edits (made before the close or during
    /// it) for the next `idle`, which reports them, also when it fails. The `performEdit` calls the
    /// controller makes on this thread inside this open (the new view's initialization reports)
    /// are dropped and never replace a queued edit ([`HostContext::while_reopening`]). A
    /// `performEdit` after this returns is an edit, as after the user's open.
    fn open_again(&mut self) -> Result<(), String> {
        let link = &self.conv.link;
        let name = self.conv.info.name;
        self.host.while_reopening(|| link.open(name))
    }

    fn close(&mut self) {
        self.conv.link.close();
    }

    fn is_open(&self) -> bool {
        self.conv.link.is_open()
    }

    /// Also the UI-thread hook for the lazy curve sampling (at most `CURVE_BUDGET_TABLES` curves or
    /// `CURVE_BUDGET_TIME` per call) and for `restartComponent` (see the module docs): the host
    /// polls every editor handle each UI frame, open or not.
    fn idle(&mut self) -> Vec<(String, f32)> {
        // Issue #205: inside a host call into plug-in code on this thread nothing here may call
        // the plug-in (the service, the view's housekeeping, the curve sampling); the edits stay
        // queued for the next idle. In a nested run loop of the plug-in's own (a control it tracks
        // the mouse for) the values it reports go on at every frame, as outside one: the queue keeps
        // only the latest of each parameter. The one call that can reach the plug-in for it is the
        // controller's conversion of a value to its plain unit, for a parameter whose range is not
        // linear.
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
            return self.report(shared.as_ref());
        }
        let _t = trace::scope(Thread::Ui);
        let shared = self.shared.upgrade();
        // ADR 0018 E.3: an editor idle never services an offline instance: its render's offline
        // service does.
        if shared.as_ref().is_some_and(|s| s.offline.load(Ordering::Acquire)) {
            return Vec::new();
        }
        if let Some(s) = &shared {
            s.service(&mut Serviced::default());
        }
        self.conv.link.idle();
        self.curves.step(CURVE_BUDGET_TABLES, CURVE_BUDGET_TIME, |id, n| self.conv.link.to_plain(id, n));
        self.report(shared.as_ref())
    }

    fn set_param(&mut self, id: &str, value: f32) {
        let Some(i) = self.conv.param_index.get(id).copied() else { return };
        if let (Some(&vid), Some(n)) = (self.conv.ids.get(i), self.conv.normalized(i, value)) {
            self.conv.link.set_normalized(vid, n);
        }
    }

    fn set_header(&mut self, header: &transit_dsp::EditorHeader) {
        self.conv.link.set_header(header_view(header), header.scale);
    }

    /// Issue #153: a Scale setting the open window can take only by opening again.
    fn take_reopen(&mut self) -> bool {
        self.conv.link.take_reopen()
    }

    fn take_header_actions(&mut self) -> Vec<transit_dsp::HeaderAction> {
        let link = &self.conv.link;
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

    /// `IComponentHandler2::setDirty(true)` since the last call (issue #574): the app marks the
    /// session modified.
    fn take_state_changed(&mut self) -> bool {
        self.host.dirty.swap(false, Ordering::Relaxed)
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
        // Filled in by the editor link from its scale state (issue #153).
        scale: Vec::new(),
    }
}

/// What a click in the strip asks of the host (a Scale entry is mapped by the editor link).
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
