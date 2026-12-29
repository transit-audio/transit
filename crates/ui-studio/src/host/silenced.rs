//! A track the engine silenced because one of its plug-ins was taken out (it put out invalid
//! audio, or an instrument reported a processing error). The engine publishes the fact with the
//! strip's meter for as long as it is true, so the marks drawn from it (the mixer strip, the
//! insert row, the device card, the arrange track header) stay after the status line has moved
//! on, and go when a Stop brings the track back or the plug-in is removed.

use crate::StudioApp;
use transit_mix::{Contained, ContainedCause, INSTRUMENT_SLOT};
use transit_model::{Track, TrackId};

/// The word the marks carry, as [`crate::devices::UNRESPONSIVE`] is for a plug-in that does not answer.
pub(crate) const SILENCED: &str = "Silenced";

/// What a mark's tooltip says: what happened, what it did to the track, and the two ways back.
pub(crate) fn notice(plugin: &str, track: &str, cause: ContainedCause) -> String {
    let what = match cause {
        ContainedCause::Invalid => "put out invalid audio",
        ContainedCause::Input => "was fed invalid or far too loud audio",
        ContainedCause::Error => "reported a processing error",
    };
    format!("{plugin} {what}. {track} is silenced. {RESTORE}")
}

/// How a silenced track comes back, as the marks' tooltips and the status line both end.
const RESTORE: &str = "Press Stop to restore it, or remove the plug-in.";

/// The status line when a plug-in is taken out: the plug-in by its name, the track it silenced,
/// and the same way back the marks' tooltips give. True while playing and while stopped.
pub(crate) fn status(plugin: &str, track: &str, cause: ContainedCause) -> String {
    let what = match cause {
        ContainedCause::Invalid => "put out invalid audio",
        ContainedCause::Input => "was fed invalid or far too loud audio",
        ContainedCause::Error => "reported a processing error",
    };
    format!("{plugin} on {track} {what}, so {track} is silenced. {RESTORE}")
}

/// The plug-in the status line names when a strip's failure count moves: the one that silenced
/// the strip, which is the first of its chain when several failed, else the one the count names.
pub(crate) fn taken_out(contained: Option<Contained>, failures: &transit_mix::PluginFailures) -> (usize, ContainedCause) {
    let last = if failures.last_input { ContainedCause::Input } else { ContainedCause::Invalid };
    contained.map_or((failures.last, last), |c| (c.slot, c.cause))
}

/// The plug-in id in `slot` of `t`: an insert index or the instrument slot.
fn plugin_at(t: &Track, slot: usize) -> Option<&str> {
    let ins = if slot == INSTRUMENT_SLOT { t.instrument.as_ref() } else { t.mixer.inserts.get(slot)?.as_ref() };
    ins.map(|i| i.plugin.as_str())
}

impl StudioApp {
    /// The plug-in that silenced `track`, as the engine last published it. Nothing once the
    /// session no longer has a plug-in in that slot: the engine says so itself a moment later.
    pub(crate) fn silenced(&self, track: TrackId) -> Option<Contained> {
        let contained = self.meters.get(&track)?.contained?;
        let t = self.engine.session().track(track)?;
        plugin_at(t, contained.slot).map(|_| contained)
    }

    /// The status line for the plug-in in `slot` of `track` taken out for `cause`; nothing when
    /// the session has no plug-in there.
    pub(crate) fn silenced_status(&mut self, track: TrackId, slot: usize, cause: ContainedCause) -> Option<String> {
        let t = self.engine.session().track(track)?;
        let (plugin, name) = (plugin_at(t, slot)?.to_string(), t.name.clone());
        let plugin = self.plugin_name(&plugin, slot == INSTRUMENT_SLOT);
        Some(status(&plugin, &name, cause))
    }

    /// The same without looking a hosted plug-in's name up: a built-in by its name, a hosted one
    /// by the name the mixer already knows, else by its id.
    pub(crate) fn silenced_status_known(&self, track: TrackId, slot: usize, cause: ContainedCause) -> Option<String> {
        let t = self.engine.session().track(track)?;
        let id = plugin_at(t, slot)?;
        let plugin =
            transit_dsp::plugin_info(id).map(|i| i.name.to_string()).or_else(|| self.mixer.names.get(id).cloned()).unwrap_or_else(|| id.to_string());
        Some(status(&plugin, &t.name, cause))
    }

    /// The tooltip for the marks of `track` while it is silenced.
    pub(crate) fn silenced_tip(&mut self, track: TrackId) -> Option<String> {
        let contained = self.silenced(track)?;
        let t = self.engine.session().track(track)?;
        let (plugin, name) = (plugin_at(t, contained.slot)?.to_string(), t.name.clone());
        let plugin = self.plugin_name(&plugin, contained.slot == INSTRUMENT_SLOT);
        Some(notice(&plugin, &name, contained.cause))
    }

    /// The same when `slot` (an insert index or the instrument slot) holds the plug-in that
    /// silenced `track`; nothing for its other slots.
    pub(crate) fn slot_silenced_tip(&mut self, track: TrackId, slot: usize) -> Option<String> {
        self.silenced(track).filter(|c| c.slot == slot).and_then(|_| self.silenced_tip(track))
    }
}

/// The 10 px circle-alert in `meter.hot` centered at `center`, the unresponsive insert's glyph
/// (`channel_strip::UNRESPONSIVE_SIZE`). Returns its rect.
pub(crate) fn paint_mark(p: &egui::Painter, center: egui::Pos2) -> egui::Rect {
    let size = crate::tokens::channel_strip::UNRESPONSIVE_SIZE;
    crate::icons::paint(p, center, crate::icons::Icon::Error, size, crate::theme::TOKENS.meter_hot);
    egui::Rect::from_center_size(center, egui::vec2(size, size))
}
