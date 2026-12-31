//! The reading of one port's values in force for the chase (ADR 0071 C2): which scan of which track it
//! is in, continued across blocks within the per-block budget ([`CHASE_SCAN_PER_BLOCK`]).

use super::*;

/// Which scans of a port's values a [`Fill`] is in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Pass {
    /// Each reaching track in turn: its landing writes (at the landing block), what it wrote since
    /// the jump (holding cursors), then its values at the jump position.
    Values(Part),
    /// Each reaching track in turn: the bank selects that selected the programs in force.
    Banks,
    /// The port's values are complete in the chase's table.
    Done,
}

/// The scan of one track a [`Pass::Values`] is in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Part {
    Landing,
    Holding,
    Main,
}

/// The finding of one port's values in force, continued across blocks within the per-block budget
/// ([`CHASE_SCAN_PER_BLOCK`]): the port, whether it marks the landing block's writes and whether
/// it finds the values (or only marks), the scan it is in, the track (and whether it was found to
/// reach the port) and where in that track's clips; once complete, the block it completed in (its
/// values are taken anew at any later block).
#[derive(Clone, Copy, Debug)]
pub(super) struct Fill {
    pub(super) key: u64,
    pub(super) landing: bool,
    pub(super) values: bool,
    pub(super) pass: Pass,
    pub(super) track: usize,
    pub(super) reaching: bool,
    pub(super) scan: ScanAt,
    pub(super) done_at: Samples,
}

impl Fill {
    /// The next track, from its first scan.
    fn next_track(self) -> Self {
        let pass = if matches!(self.pass, Pass::Values(_)) { Pass::Values(Part::Landing) } else { self.pass };
        Self { pass, track: self.track + 1, reaching: false, scan: ScanAt::default(), ..self }
    }
}

impl ExternalChase {
    /// The values in force for `port` at its jump position, into `self.table`: every reaching
    /// track scanned (at its time offset), the landing block's own first-sample writes marked at
    /// the landing block, and a cursor-holding track's writes since the jump left to playback.
    /// With `values` false, only the landing marks. Within `budget`, continuing the port's reading
    /// from an earlier block; values completed in this block (`pos`) are used again. True when
    /// complete.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn fill(
        &mut self,
        s: &Session,
        own: &mut ExternalOwnership<'_>,
        port: &mut PortChase,
        pos: Samples,
        end: Samples,
        solo: bool,
        values: bool,
        budget: &mut usize,
    ) -> bool {
        let landing = port.landing(pos) && !port.marked;
        let mut f = match self.fill {
            Some(f) if f.key == port.key && f.pass == Pass::Done && f.done_at == pos && (f.values || !values) && !landing => return true,
            Some(f) if f.key == port.key && f.pass != Pass::Done && f.values == values => f,
            _ => {
                if !take(budget, SCAN_COST) {
                    return false;
                }
                self.table.fill(Write::NONE);
                let first = Pass::Values(Part::Landing);
                Fill { key: port.key, landing, values, pass: first, track: 0, reaching: false, scan: ScanAt::default(), done_at: pos }
            }
        };
        let done = self.read(s, own, port, &mut f, pos, end, solo, budget);
        if done {
            port.marked |= f.landing;
            f.pass = Pass::Done;
            f.done_at = pos;
        }
        self.fill = Some(f);
        done
    }

    /// [`Self::fill`]'s scans from where `f` stands, within `budget`; true when complete. A track is
    /// left out while it is silent at `pos`, where playback is, not where the jump landed: a reading that
    /// goes on past a Mute, by the button or by a lane, sends nothing of the silenced track.
    #[allow(clippy::too_many_arguments)]
    fn read(
        &mut self,
        s: &Session,
        own: &mut ExternalOwnership<'_>,
        port: &mut PortChase,
        f: &mut Fill,
        pos: Samples,
        end: Samples,
        solo: bool,
        budget: &mut usize,
    ) -> bool {
        // The reference track's port, if it still plays to the port (one hash a block).
        let reference =
            usize::try_from(port.reference).ok().and_then(|r| s.tracks.get(r)).filter(|r| reaches(r) == Some(port.key)).map(|r| &r.midi_output);
        while let Pass::Values(part) = f.pass {
            let Some(t) = s.tracks.get(f.track).filter(|_| f.track < self.served) else {
                // No program in force: no bank selected one.
                if !f.values || bank_cutoffs(&self.table, 0, 0).1 == Samples::MIN {
                    return true;
                }
                *f = Fill { pass: Pass::Banks, track: 0, reaching: false, scan: ScanAt::default(), ..*f };
                break;
            };
            let index = u32::try_from(f.track).unwrap_or(u32::MAX);
            if !f.reaching {
                if !take(budget, TRACK_COST) {
                    return false;
                }
                if !plays_to(t, port.key, reference) || !port.reads(t) || crate::external_silent_at(s, t, solo, pos) {
                    *f = f.next_track();
                    continue;
                }
                f.reaching = true;
            }
            let dest = Destination::of(t);
            // A samples-timebase track's events are read where its sound is (ADR 0066 section 2):
            // at the render position plus its time offset, as playback reads them.
            let (shift, holding) = own.of(t.id).map_or((0, false), |o| (o.material(0), o.holding()));
            let offset = midi_offset(s, t).saturating_sub(shift);
            let next = match part {
                // What the landing block writes on its first sample goes from playback there.
                Part::Landing if f.landing => {
                    let at = port.at.saturating_add(shift).saturating_add(1);
                    if !scan_track(s, t, dest, at, &mut self.last, &mut f.scan, budget) {
                        return false;
                    }
                    mark_landing(port.at, offset, &mut port.sent, &mut port.landing_program, &self.last);
                    if !f.values {
                        *f = f.next_track();
                        continue;
                    }
                    Pass::Values(Part::Holding)
                }
                Part::Landing if !f.values => {
                    *f = f.next_track();
                    continue;
                }
                Part::Landing => Pass::Values(Part::Holding),
                Part::Holding if holding => {
                    if !scan_track(s, t, dest, end.saturating_add(shift), &mut self.last, &mut f.scan, budget) {
                        return false;
                    }
                    for (k, l) in self.last.written() {
                        // A bank select or program the output keeps behind the group cancels nothing.
                        let queued = is_bank_or_program(k % IDS) && port.queued & (1 << (k / IDS)) != 0;
                        if l.at.saturating_add(offset) >= port.at && !queued {
                            mark(&mut port.sent, k / IDS, k % IDS);
                        }
                    }
                    Pass::Values(Part::Main)
                }
                Part::Holding => Pass::Values(Part::Main),
                Part::Main => {
                    if !scan_track(s, t, dest, port.at.saturating_add(shift), &mut self.last, &mut f.scan, budget) {
                        return false;
                    }
                    if self.heard.contains(&(port.key, t.id.0)) {
                        port.wrote |= self.last.touched;
                    }
                    merge(&self.last, offset, port.at, index, &mut self.table);
                    *f = f.next_track();
                    continue;
                }
            };
            *f = Fill { pass: next, scan: ScanAt::default(), ..*f };
        }
        // The banks that selected the programs in force, once every track's program is known.
        while f.pass == Pass::Banks {
            let Some(t) = s.tracks.get(f.track).filter(|_| f.track < self.served) else { return true };
            let index = u32::try_from(f.track).unwrap_or(u32::MAX);
            if !f.reaching {
                if !take(budget, TRACK_COST) {
                    return false;
                }
                if !plays_to(t, port.key, reference) || !port.reads(t) || crate::external_silent_at(s, t, solo, pos) {
                    *f = f.next_track();
                    continue;
                }
                f.reaching = true;
            }
            let shift = own.of(t.id).map_or(0, |o| o.material(0));
            let offset = midi_offset(s, t).saturating_sub(shift);
            let (cutoff, most) = bank_cutoffs(&self.table, shift, index);
            if most == Samples::MIN {
                return true;
            }
            if !scan_banks(s, t, Destination::of(t), cutoff, most, &mut self.last, &mut f.scan, budget) {
                return false;
            }
            merge(&self.last, offset, port.at, index, &mut self.table);
            *f = f.next_track();
        }
        f.pass == Pass::Done
    }
}
