//! Missing evidence: the veto-only comparison (design section a line 6 vi, correction 1, the
//! asymmetric veto of confirmation 1b). At a generic evidence boundary (an unusable stamp, an
//! ordinal hole, an admission failure) the placement support separates at once, but the group
//! before the boundary is retained and compared with the first complete group after it, exactly
//! as a four-point split across the missing stretch. A comparison that is not clean is an interval
//! over the missing stretch, ending at the readmission. A declared reset is exempt: nothing is
//! compared across it. The preceding segment's own comparisons are never changed by the veto.
use super::compare::{Group, displaced};
use super::history::{Class, Found, History, Interval};
use super::phase::{L_NS, Phase};

/// A veto comparison waiting for the first complete group after its boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Veto {
    /// The group before the boundary (the nearest four, or two when sparse, cut by the segment).
    pub before: Group,
    /// The end frame and host time of the last valid observation before the boundary.
    pub before_end: (u64, u64),
    /// The first entry of the missing stretch.
    pub boundary: u64,
    /// The first valid observation after the missing stretch, once seen (cleared when the segment
    /// it begins is cut before it holds two observations: the missing stretch goes on).
    pub after_start: Option<u64>,
}

impl History {
    /// The veto comparison not yet evaluated, if any (a start whose placement segment begins at
    /// its boundary waits for it).
    pub(crate) fn veto_pending(&self) -> Option<&Veto> {
        self.cmp.veto.as_ref()
    }

    /// Entry `s`, a non-evidence entry of class `class`, is passed by the comparisons.
    pub(super) fn veto_boundary(&mut self, s: u64, class: Class) {
        // The segment it cuts may complete the pending veto's after group.
        self.evaluate_veto();
        if class == Class::Declared {
            self.cmp.veto = None;
            return;
        }
        if let Some(veto) = self.cmp.veto.as_mut() {
            veto.after_start = None;
            return;
        }
        let Some(boundary) = self.entry(s).copied() else {
            return;
        };
        let Some(last) = s.checked_sub(1).and_then(|seq| self.entry(seq)).filter(|e| e.is_evidence()).copied() else {
            return;
        };
        let (k, members) = self.before_side(s - 1, i128::from(boundary.first_frame));
        if k < 2 {
            return;
        }
        let Some(mut before) = Group::of(self.scale(), &members[..k]) else {
            return;
        };
        (before.first, before.last) = (s - k as u64, s - 1);
        self.cmp.veto = Some(super::veto::Veto { before, before_end: (last.end(), last.host_ns), boundary: s, after_start: None });
    }

    /// Evidence entry `s` is passed by the comparisons: it may begin the after group.
    pub(super) fn veto_evidence(&mut self, s: u64) {
        if let Some(veto) = self.cmp.veto.as_mut()
            && veto.after_start.is_none()
        {
            veto.after_start = Some(s);
        }
    }

    /// Evaluate the pending veto once its after group is complete (k members, or cut by a
    /// boundary with at least two).
    pub(super) fn evaluate_veto(&mut self) {
        let Some(veto) = self.cmp.veto else {
            return;
        };
        let Some(first) = veto.after_start else {
            return;
        };
        let Some((k, members)) = self.after_side(first) else {
            return;
        };
        if k < 2 {
            return;
        }
        let scale = self.scale();
        let Some(mut after) = Group::of(scale, &members[..k]) else {
            return;
        };
        (after.first, after.last) = (first, first + k as u64 - 1);
        self.cmp.veto = None;
        self.cmp.vetoes += 1;
        let established = |g: &Group| g.capture.established && g.callback.established;
        let clean = established(&veto.before)
            && established(&after)
            && !displaced(scale, &veto.before, &after, Phase::Capture, L_NS)
            && !displaced(scale, &veto.before, &after, Phase::Callback, L_NS);
        if clean {
            return;
        }
        let Some(readmitted) = self.entry(first).copied() else {
            return;
        };
        let (start_frame, start_host) = veto.before_end;
        let interval = Interval { start_frame, end_frame: readmitted.first_frame, start_host, end_host: readmitted.host_ns, found_by: Found::Veto };
        self.cmp.vetoes_found += 1;
        self.report(interval, true, false);
    }
}
