//! The tracks a group header acts on (#779): its record-arm and input-monitor buttons are a
//! shortcut for pressing each member's own button, so they need the members a press reaches. Its
//! Solo is the folder's own (#818): the solo rule reads which tracks sit inside a soloed folder.

use crate::{AutoParam, AutomationLane, Session, Track, TrackId, TrackKind};

/// The most folders the walk follows up from one track. A chain longer than this is not followed
/// further, which also ends a chain that loops back on itself (a hostile file).
const MAX_DEPTH: usize = 64;

impl Track {
    /// Whether the track has a mute: every kind but the Master, whose level stage has none (ADR
    /// 0058 decision 12). A Master's `mixer.mute` and Mute lane, as an earlier build may have
    /// stored them, stay in the session as they are and are neither read nor shown.
    #[must_use]
    pub fn can_mute(&self) -> bool {
        self.kind != TrackKind::Master
    }

    /// Whether the track's own mute is on, as an interface shows it: never for the Master
    /// ([`Track::can_mute`]), whatever its stored field holds.
    #[must_use]
    pub fn muted(&self) -> bool {
        self.can_mute() && self.mixer.mute
    }

    /// Whether its record-arm button works: a track that holds clips (audio, MIDI, instrument).
    #[must_use]
    pub fn can_record_arm(&self) -> bool {
        self.kind.has_playlist()
    }

    /// Whether a press of its record-arm button can change it: a track that can record, unless it
    /// is frozen and not armed (#25). A frozen track cannot be newly armed (what it recorded could
    /// not be placed without changing what it renders); an armed one still disarms.
    #[must_use]
    pub fn arm_changeable(&self) -> bool {
        self.can_record_arm() && (self.freeze.is_none() || self.mixer.record_arm)
    }

    /// Whether its input-monitor button in the track header works: an audio track, or a rack
    /// (whose monitor plays its members from its MIDI input, ADR 0034).
    #[must_use]
    pub fn can_input_monitor(&self) -> bool {
        self.kind == TrackKind::Audio || self.is_rack()
    }
}

impl Session {
    /// The tracks inside the plain group `g` (a routing folder that is not a rack), nested up to
    /// 64 folder levels deep (`g` at most the 64th folder above the track), in session order: the
    /// walk goes on through the plain groups inside it, which are not members themselves. A rack
    /// inside it is one member: its instruments are its chains, played from the rack's own input,
    /// so the walk does not enter it. A track nested more than 64 levels down is not reached, and
    /// neither is a track whose folder chain loops back on itself (a hostile file) without passing
    /// through `g`. Empty when `g` is not a plain group.
    #[must_use]
    pub fn group_members_deep(&self, g: TrackId) -> Vec<TrackId> {
        self.group_members_counted(g, &mut || {})
    }

    /// [`Self::group_members_deep`], calling `step` once each time a walk from a track moves up one
    /// folder, so a test can count the moves.
    fn group_members_counted(&self, g: TrackId, step: &mut impl FnMut()) -> Vec<TrackId> {
        if !self.track(g).is_some_and(|t| t.is_folder() && !t.is_rack()) {
            return Vec::new();
        }
        self.tracks
            .iter()
            .filter(|t| t.id != g && !(t.is_folder() && !t.is_rack()) && self.reaches_through_groups(t.folder, t.id, g, MAX_DEPTH, step))
            .map(|t| t.id)
            .collect()
    }

    /// The tracks inside the plain group `g` that [`Self::group_members_deep`] does not reach
    /// only because they sit more than 64 folder levels down: the same walk without that limit,
    /// stopped after as many links as the session has tracks (a longer chain is a loop, which
    /// never counts as depth). Empty when `g` is not a plain group.
    #[must_use]
    pub fn group_members_beyond_depth(&self, g: TrackId) -> Vec<TrackId> {
        if !self.track(g).is_some_and(|t| t.is_folder() && !t.is_rack()) {
            return Vec::new();
        }
        self.tracks
            .iter()
            .filter(|t| t.id != g && !(t.is_folder() && !t.is_rack()))
            .filter(|t| {
                !self.reaches_through_groups(t.folder, t.id, g, MAX_DEPTH, &mut || {})
                    && self.reaches_through_groups(t.folder, t.id, g, self.tracks.len(), &mut || {})
            })
            .map(|t| t.id)
            .collect()
    }

    /// Whether `t` sits inside a routing folder whose own solo is on while it is active (or which
    /// is on an active soloed VCA, [`Self::on_soloed_vca`]): a plain group or a rack (ADR 0034), at
    /// any depth up to 64 folders above `t`, looking only at folders. A group header's Solo plays every track inside it (#818; ADR 0058 decision 6 as
    /// amended 2026-12-13), whatever each member's own solo button says, which this leaves alone.
    /// A chain that loops back on itself (a hostile file) ends at the same 64-folder bound.
    ///
    /// Allocation-free and lock-free: the external MIDI path asks it per block on the audio thread.
    #[must_use]
    pub fn inside_soloed_folder(&self, t: &Track) -> bool {
        self.any_enclosing_folder(t, |folder| !folder.inactive && (folder.mixer.solo || self.on_soloed_vca(folder)))
    }

    /// Whether `t` is assigned to an active VCA Master whose Solo is on. A VCA's Solo plays the
    /// tracks assigned to it as if each were soloed (#818 review ruling; ADR 0058 decision 6 as
    /// amended 2026-12-13), without writing their own solo buttons; a group assigned to it is
    /// soloed by it, so the group plays its members. One level, as the VCA's level and mute: a VCA
    /// assigned to another VCA is not followed. Allocation-free (the external MIDI path asks it).
    #[must_use]
    pub fn on_soloed_vca(&self, t: &Track) -> bool {
        self.active_vca_of(t).is_some_and(|v| v.mixer.solo)
    }

    /// Whether `t` sits inside an active routing folder that is solo-safe (a group or a rack, at any
    /// depth up to 64 folders above `t`). A group header's solo-safe protects every track inside it from
    /// another track's Solo (#818; the maintainer's ruling of 2026-12-22), and from no Mute; it solos
    /// nothing. `t`'s own solo-safe is not looked at. Allocation-free and lock-free, as
    /// [`Self::inside_soloed_folder`].
    #[must_use]
    pub fn inside_solo_safe_folder(&self, t: &Track) -> bool {
        self.any_enclosing_folder(t, |folder| !folder.inactive && folder.mixer.solo_safe)
    }

    /// Whether `t` sits inside an active routing folder that is muted, by its own stored mute or by the
    /// mute of the active VCA Master it is directly assigned to (a group or a rack, at any depth up to
    /// 64 folders above `t`; one level of assignment, a VCA's VCA is not followed). A deactivated folder
    /// passes no mute on to its members, its own or its VCA's, as a deactivated VCA controls nothing;
    /// the walk goes on above it, so an active folder around it still reaches them. Mute follows membership (#818; ADR 0058 decision 6,
    /// amended 2026-12-22): such a track is silent whatever its audio routing, its Solo and its
    /// solo-safe, and its own mute button is left alone. The mix and the external MIDI output both ask
    /// this. `t`'s own mute and VCA are not looked at. Allocation-free and lock-free (the external MIDI
    /// path asks it per block).
    #[must_use]
    pub fn inside_muted_folder(&self, t: &Track) -> bool {
        self.any_enclosing_folder(t, |folder| !folder.inactive && (folder.mixer.mute || self.active_vca_of(folder).is_some_and(|v| v.mixer.mute)))
    }

    /// The most tracks [`Self::mute_controllers`] visits: a VCA, and each folder it walks with its own.
    pub const MOST_MUTE_CONTROLLERS: usize = 1 + 2 * MAX_DEPTH;

    /// Visits every other track whose Mute reaches `t` while it is on (ADR 0058 decision 6): `t`'s active
    /// VCA, each active routing folder around it, and each such folder's active VCA (see
    /// [`Self::inside_muted_folder`]). A VCA on several of these is visited once for each. Allocation-free
    /// and lock-free.
    pub fn mute_controllers<'s>(&'s self, t: &'s Track, mut visit: impl FnMut(&'s Track)) {
        if let Some(v) = self.active_vca_of(t) {
            visit(v);
        }
        self.any_enclosing_folder(t, |folder| {
            if !folder.inactive {
                visit(folder);
                if let Some(v) = self.active_vca_of(folder) {
                    visit(v);
                }
            }
            false
        });
    }

    /// In a render copy: takes every Mute off `groups` that their membership passes on, button and lane,
    /// so the tracks inside them play as with the groups released (ADR 0058 decision 6, #818). Each
    /// group's own Mute goes; a VCA on it with a Mute keeps what else it controls, so the group moves to a
    /// copy of that VCA without the Mute, at the end of the track list. Levels and Solo stay. Allocates:
    /// for the control thread.
    pub fn release_group_mutes(&mut self, groups: &[TrackId]) {
        let mute = |l: &AutomationLane| l.param == AutoParam::Mute;
        for &g in groups {
            let vca = self.track(g).and_then(|t| self.vca_of(t)).filter(|v| v.mixer.mute || v.automation.iter().any(mute)).cloned();
            let copy = vca.map(|mut v| {
                v.id = TrackId(self.alloc());
                v.mixer.mute = false;
                v.automation.retain(|l| !mute(l));
                let id = v.id;
                self.tracks.push(v);
                id
            });
            let Some(t) = self.track_mut(g) else { continue };
            t.mixer.mute = false;
            t.automation.retain(|l| !mute(l));
            if let Some(id) = copy {
                t.mixer.vca = Some(id.0);
            }
        }
    }

    /// The routing folders around `t`, innermost first, by the walk of [`Self::inside_muted_folder`].
    /// Allocates: for the control thread.
    #[must_use]
    pub fn enclosing_folders(&self, t: &Track) -> Vec<TrackId> {
        let mut found = Vec::new();
        self.any_enclosing_folder(t, |folder| {
            found.push(folder.id);
            false
        });
        found
    }

    /// The VCA Master `t` is assigned to (`mixer.vca` naming a track of kind VCA), if any. One level:
    /// the mix applies a member's own VCA's level and mute, never a VCA's VCA.
    #[must_use]
    pub fn vca_of(&self, t: &Track) -> Option<&Track> {
        let v = t.mixer.vca?;
        self.tracks.iter().find(|x| x.id.0 == v && x.kind == TrackKind::Vca)
    }

    /// The VCA Master `t` is assigned to while that VCA is active: the one that controls `t`. An
    /// inactive VCA controls nothing, its level, Mute and Solo apply to no member, while its
    /// assignments and stored values are kept, so reactivating it restores its control (ADR 0058
    /// decision 6, amended 2026-12-14). One level, as [`Self::vca_of`]. Allocation-free.
    #[must_use]
    pub fn active_vca_of(&self, t: &Track) -> Option<&Track> {
        self.vca_of(t).filter(|v| !v.inactive)
    }

    /// Whether a routing folder above `t` (up to 64 folders, looking only at folders) satisfies
    /// `hit`. A chain that loops back on itself ends at the bound. Allocation-free.
    fn any_enclosing_folder<'s>(&'s self, t: &Track, mut hit: impl FnMut(&'s Track) -> bool) -> bool {
        let mut cur = t.folder.filter(|f| *f != t.id);
        for _ in 0..MAX_DEPTH {
            let Some(f) = cur else { return false };
            match self.track(f) {
                Some(folder) if folder.is_folder() => {
                    if hit(folder) {
                        return true;
                    }
                    cur = folder.folder.filter(|x| *x != f);
                }
                _ => return false,
            }
        }
        false
    }

    /// Whether the folder chain from `start` (the folder of track `from`) reaches `g` through
    /// plain groups only, looking at no more than `limit` folders.
    fn reaches_through_groups(&self, start: Option<TrackId>, from: TrackId, g: TrackId, limit: usize, step: &mut impl FnMut()) -> bool {
        let mut cur = start.filter(|f| *f != from);
        for _ in 0..limit {
            step();
            let Some(f) = cur else { return false };
            if f == g {
                return true;
            }
            match self.track(f) {
                Some(t) if t.is_folder() && !t.is_rack() => cur = t.folder.filter(|x| *x != f),
                _ => return false,
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use crate::{ChannelFormat, Rack, Session, TrackId, TrackKind};

    /// The Master has no mute (#944): what a session stores on it stays, and never counts.
    #[test]
    fn every_kind_but_the_master_has_a_mute() {
        let mut s = Session::default();
        for kind in TrackKind::ALL {
            let id = s.add_track(kind, ChannelFormat::Stereo, None);
            let t = s.track_mut(id).unwrap();
            assert!(!t.muted(), "{kind:?}: not muted until its mute is on");
            t.mixer.mute = true;
            let has = kind != TrackKind::Master;
            assert_eq!((t.can_mute(), t.muted()), (has, has), "{kind:?}");
            assert!(t.mixer.mute, "{kind:?}: the stored field is as it was");
        }
    }

    #[test]
    fn a_group_reaches_its_nested_members_but_not_a_racks_chains_or_itself() {
        let mut s = Session::default();
        let outer = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Band"));
        let a = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Kick"));
        let inner = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Guitars"));
        let b = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
        let keys = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let rack = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Rack"));
        let chain = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Chain"));
        let outside = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Click"));
        for (t, f) in [(a, outer), (inner, outer), (b, inner), (keys, outer), (rack, inner), (chain, rack)] {
            s.track_mut(t).unwrap().folder = Some(f);
        }
        s.track_mut(rack).unwrap().rack = Some(Rack::default());
        assert_eq!(s.group_members_deep(outer), vec![a, b, keys, rack]);
        assert_eq!(s.group_members_deep(inner), vec![b, rack]);
        assert!(s.group_members_deep(rack).is_empty(), "a rack is not a plain group");
        assert!(s.group_members_deep(a).is_empty(), "a track is not a group");
        assert!(!s.group_members_deep(outer).contains(&outside));
    }

    /// The walk over `s` for group `g`, counting each move up one folder. The test fails if the count
    /// passes the number of tracks times the 64-folder limit, which a walk that stops at the limit
    /// cannot reach.
    fn bounded_members(s: &Session, g: TrackId) -> (Vec<TrackId>, usize) {
        let bound = s.tracks.len() * super::MAX_DEPTH;
        let mut steps = 0usize;
        let members = s.group_members_counted(g, &mut || {
            steps += 1;
            assert!(steps <= bound, "the folder walk followed more than {bound} links: a cycle was not stopped");
        });
        (members, steps)
    }

    #[test]
    fn a_folder_cycle_that_never_reaches_the_queried_group_ends_the_walk() {
        let mut s = Session::default();
        // The queried group, unrelated to the cycle, with one member.
        let band = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Band"));
        let kick = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Kick"));
        // A hostile file: two groups that are each other's folder, and a track inside the loop.
        let left = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Left"));
        let right = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Right"));
        let lost = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Lost"));
        for (t, f) in [(kick, band), (left, right), (right, left), (lost, left)] {
            s.track_mut(t).unwrap().folder = Some(f);
        }
        let (members, steps) = bounded_members(&s, band);
        assert_eq!(members, vec![kick]);
        // Kick reaches Band in one link; Lost goes round the loop until the guard stops it.
        assert_eq!(steps, 1 + super::MAX_DEPTH, "Lost's walk is cut at the depth guard");
        // Inside the loop each group still reaches the track below it.
        assert_eq!(bounded_members(&s, left).0, vec![lost]);
        assert_eq!(bounded_members(&s, right).0, vec![lost]);
    }

    #[test]
    fn members_beyond_the_depth_limit_are_found_and_a_loop_is_not_depth() {
        let mut s = Session::default();
        let mut folders = Vec::new();
        for i in 0..65 {
            let f = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some(&format!("G{i}")));
            if let Some(&above) = folders.last() {
                s.track_mut(f).unwrap().folder = Some(above);
            }
            folders.push(f);
        }
        let leaf = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Deep"));
        s.track_mut(leaf).unwrap().folder = folders.last().copied();
        assert_eq!(s.group_members_beyond_depth(folders[0]), vec![leaf]);
        assert!(s.group_members_beyond_depth(folders[1]).is_empty(), "64 levels down is reached, not beyond");
        assert!(s.group_members_beyond_depth(leaf).is_empty(), "a track is not a group");
        // A loop that never reaches the queried group is not depth.
        let band = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Band"));
        let left = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Left"));
        let right = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Right"));
        let lost = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Lost"));
        for (t, f) in [(left, right), (right, left), (lost, left)] {
            s.track_mut(t).unwrap().folder = Some(f);
        }
        assert!(s.group_members_beyond_depth(band).is_empty());
    }

    /// #818: a soloed group or rack plays every track inside it, at any depth; an inactive soloed
    /// folder solos nothing; the members' own solo buttons are not read or needed.
    #[test]
    fn a_track_is_inside_a_soloed_folder_at_any_depth_through_groups_and_racks() {
        let mut s = Session::default();
        let outer = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Band"));
        let a = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Kick"));
        let inner = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Guitars"));
        let b = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
        let rack = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Rack"));
        let chain = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Chain"));
        let outside = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Click"));
        for (t, f) in [(a, outer), (inner, outer), (b, inner), (rack, inner), (chain, rack)] {
            s.track_mut(t).unwrap().folder = Some(f);
        }
        s.track_mut(rack).unwrap().rack = Some(Rack::default());
        let inside = |s: &Session| -> Vec<TrackId> { s.tracks.iter().filter(|t| s.inside_soloed_folder(t)).map(|t| t.id).collect() };
        let solo = |s: &mut Session, t: TrackId, v: bool| s.track_mut(t).unwrap().mixer.solo = v;
        assert!(inside(&s).is_empty(), "nothing soloed");
        solo(&mut s, outer, true);
        assert_eq!(inside(&s), vec![a, inner, b, rack, chain], "the outer group: everything inside it, not itself");
        solo(&mut s, outer, false);
        solo(&mut s, inner, true);
        assert_eq!(inside(&s), vec![b, rack, chain], "the inner group");
        solo(&mut s, inner, false);
        solo(&mut s, rack, true);
        assert_eq!(inside(&s), vec![chain], "a rack's chains");
        solo(&mut s, rack, false);
        solo(&mut s, b, true);
        assert!(inside(&s).is_empty(), "a member's solo puts nothing inside a soloed folder");
        solo(&mut s, b, false);
        solo(&mut s, outer, true);
        s.track_mut(outer).unwrap().inactive = true;
        assert!(inside(&s).is_empty(), "an inactive soloed folder solos nothing");
        // A folder pointer at a track that is not a folder is not a group.
        s.track_mut(outer).unwrap().inactive = false;
        s.track_mut(outside).unwrap().folder = Some(a);
        solo(&mut s, a, true);
        assert!(!s.inside_soloed_folder(s.track(outside).unwrap()), "a soloed audio track holds nothing");
    }

    /// #818 review: the external MIDI path's mutes. A muted folder at any depth above a track while it
    /// is active (the ruling of 2026-12-22); not a muted non-folder parent; a member's own VCA, one level only.
    #[test]
    fn a_track_inside_a_muted_folder_and_its_vca() {
        let mut s = Session::default();
        let outer = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Band"));
        let inner = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Guitars"));
        let b = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, Some("Gtr"));
        let other = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Click"));
        let v1 = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("VCA 1"));
        let v2 = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("VCA 2"));
        for (t, f) in [(inner, outer), (b, inner)] {
            s.track_mut(t).unwrap().folder = Some(f);
        }
        let muted = |s: &Session, t: TrackId| s.inside_muted_folder(s.track(t).unwrap());
        assert!(!muted(&s, b));
        s.track_mut(outer).unwrap().mixer.mute = true;
        s.track_mut(outer).unwrap().inactive = true;
        assert!(!muted(&s, b) && !muted(&s, inner), "a deactivated folder's stored mute reaches no member");
        s.track_mut(outer).unwrap().inactive = false;
        assert!(muted(&s, b) && muted(&s, inner), "active again: a muted folder two levels up");
        s.track_mut(inner).unwrap().inactive = true;
        assert!(muted(&s, b), "an active folder above a deactivated one still reaches its members");
        s.track_mut(inner).unwrap().inactive = false;
        assert_eq!(s.enclosing_folders(s.track(b).unwrap()), [inner, outer], "innermost first");
        assert!(!muted(&s, outer) && !muted(&s, other), "not the folder itself, not a track outside");
        s.track_mut(outer).unwrap().mixer.mute = false;
        s.track_mut(other).unwrap().mixer.mute = true;
        s.track_mut(b).unwrap().folder = Some(other);
        assert!(!muted(&s, b), "a muted parent that is not a folder is not a group");
        assert!(s.vca_of(s.track(b).unwrap()).is_none());
        s.track_mut(b).unwrap().mixer.vca = Some(v1.0);
        s.track_mut(v1).unwrap().mixer.vca = Some(v2.0);
        assert_eq!(s.vca_of(s.track(b).unwrap()).map(|v| v.id), Some(v1), "its own VCA, not the VCA's VCA");
        s.track_mut(v1).unwrap().inactive = true;
        assert_eq!(s.vca_of(s.track(b).unwrap()).map(|v| v.id), Some(v1), "an inactive VCA keeps its assignment");
        assert!(s.active_vca_of(s.track(b).unwrap()).is_none(), "and controls nothing");
        s.track_mut(v1).unwrap().inactive = false;
        assert_eq!(s.active_vca_of(s.track(b).unwrap()).map(|v| v.id), Some(v1), "reactivated, it controls again");
        s.track_mut(b).unwrap().mixer.vca = Some(other.0);
        assert!(s.vca_of(s.track(b).unwrap()).is_none(), "an id that names no VCA");
        // A folder on a muted VCA mutes its hardware members as the folder's own mute does.
        s.track_mut(b).unwrap().folder = Some(inner);
        assert!(!muted(&s, b));
        s.track_mut(inner).unwrap().mixer.vca = Some(v2.0);
        s.track_mut(v2).unwrap().mixer.mute = true;
        assert!(muted(&s, b), "the enclosing group's VCA is muted");
        s.track_mut(v2).unwrap().inactive = true;
        assert!(!muted(&s, b), "an inactive VCA's stored mute does not apply");
    }

    /// The VCA ruling under #818: a track on an active soloed VCA, and a track inside a group on one.
    #[test]
    fn a_track_on_a_soloed_vca_and_inside_a_group_on_one() {
        let mut s = Session::default();
        let g = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Band"));
        let a = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Kick"));
        let b = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Click"));
        let v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("VCA"));
        let outer = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("Outer"));
        s.track_mut(a).unwrap().folder = Some(g);
        s.track_mut(b).unwrap().mixer.vca = Some(v.0);
        s.track_mut(v).unwrap().mixer.solo = true;
        let on = |s: &Session, t: TrackId| s.on_soloed_vca(s.track(t).unwrap());
        let inside = |s: &Session, t: TrackId| s.inside_soloed_folder(s.track(t).unwrap());
        assert!(on(&s, b) && !on(&s, a) && !inside(&s, a));
        s.track_mut(g).unwrap().mixer.vca = Some(v.0);
        assert!(inside(&s, a), "a group on the soloed VCA plays its member");
        s.track_mut(v).unwrap().inactive = true;
        assert!(!on(&s, b) && !inside(&s, a), "an inactive VCA's solo solos nothing");
        s.track_mut(v).unwrap().inactive = false;
        s.track_mut(v).unwrap().mixer.solo = false;
        s.track_mut(v).unwrap().mixer.vca = Some(outer.0);
        s.track_mut(outer).unwrap().mixer.solo = true;
        assert!(!on(&s, b), "a VCA's VCA is not followed");
    }

    /// The maintainer's VCA ruling of 2026-12-14: a track inside a folder on an active muted VCA, at
    /// any depth; not through a VCA's VCA, not by its own assignment, not when the VCA or the folder on
    /// it is inactive (the ruling of 2026-12-22) or the VCA unmuted; overlapping assignments each count.
    #[test]
    fn a_track_in_a_folder_on_a_muted_vca() {
        let mut s = Session::default();
        let outer = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Band"));
        let inner = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Guitars"));
        let b = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
        let other = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Click"));
        let v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("V"));
        let w = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("W"));
        for (t, f) in [(inner, outer), (b, inner)] {
            s.track_mut(t).unwrap().folder = Some(f);
        }
        let on = |s: &Session, t: TrackId| s.inside_muted_folder(s.track(t).unwrap());
        s.track_mut(outer).unwrap().mixer.vca = Some(v.0);
        assert!(!on(&s, b), "V unmuted");
        s.track_mut(v).unwrap().mixer.mute = true;
        assert!(on(&s, b) && on(&s, inner), "two levels down, and the inner folder itself");
        assert!(!on(&s, outer) && !on(&s, other), "not the folder on V itself, not a track outside");
        s.track_mut(outer).unwrap().inactive = true;
        assert!(!on(&s, b), "a deactivated folder passes no mute on, its VCA's included");
        s.track_mut(outer).unwrap().inactive = false;
        s.track_mut(v).unwrap().inactive = true;
        assert!(!on(&s, b), "an inactive VCA controls nothing");
        s.track_mut(v).unwrap().inactive = false;
        s.track_mut(outer).unwrap().mixer.vca = None;
        s.track_mut(b).unwrap().mixer.vca = Some(v.0);
        assert!(!on(&s, b), "its own assignment is not a folder's");
        s.track_mut(inner).unwrap().mixer.vca = Some(w.0);
        s.track_mut(w).unwrap().mixer.vca = Some(v.0);
        assert!(!on(&s, b), "a VCA's VCA is not followed");
        s.track_mut(w).unwrap().mixer.mute = true;
        assert!(on(&s, b), "overlap: its own V and its folder's W each count");
    }

    /// The walk's documented bound, for solo and mute alike: a folder 64 folders above a track is
    /// reached, one 65 above is not.
    #[test]
    fn a_soloed_or_muted_folder_64_folders_up_is_reached_and_65_is_not() {
        let mut s = Session::default();
        let mut folders = Vec::new();
        for i in 0..65 {
            let f = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some(&format!("G{i}")));
            if let Some(&above) = folders.last() {
                s.track_mut(f).unwrap().folder = Some(above);
            }
            folders.push(f);
        }
        let leaf = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, Some("Deep"));
        s.track_mut(leaf).unwrap().folder = folders.last().copied();
        let at = |s: &Session| (s.inside_soloed_folder(s.track(leaf).unwrap()), s.inside_muted_folder(s.track(leaf).unwrap()));
        // folders[64] is the first folder above the leaf, folders[1] the 64th, folders[0] the 65th.
        for (i, want) in [(1, true), (0, false)] {
            let mut x = s.clone();
            x.track_mut(folders[i]).unwrap().mixer.solo = true;
            x.track_mut(folders[i]).unwrap().mixer.mute = true;
            assert_eq!(at(&x), (want, want), "the folder {} levels up", 65 - i);
        }
    }

    #[test]
    fn a_folder_loop_ends_the_soloed_folder_walk() {
        let mut s = Session::default();
        let left = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Left"));
        let right = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Right"));
        let lost = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Lost"));
        for (t, f) in [(left, right), (right, left), (lost, left)] {
            s.track_mut(t).unwrap().folder = Some(f);
        }
        assert!(!s.inside_soloed_folder(s.track(lost).unwrap()), "no folder soloed: the walk ends at the bound");
        s.track_mut(right).unwrap().mixer.solo = true;
        assert!(s.inside_soloed_folder(s.track(lost).unwrap()), "the soloed folder above it in the loop");
    }

    #[test]
    fn a_group_reaches_a_track_64_folders_down_but_not_65() {
        let mut s = Session::default();
        let mut folders = Vec::new();
        for i in 0..65 {
            let f = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some(&format!("G{i}")));
            if let Some(&above) = folders.last() {
                s.track_mut(f).unwrap().folder = Some(above);
            }
            folders.push(f);
        }
        let leaf = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Deep"));
        s.track_mut(leaf).unwrap().folder = folders.last().copied();
        // folders[64] is the first folder above the leaf, folders[1] the 64th, folders[0] the 65th.
        assert_eq!(s.group_members_deep(folders[1]), vec![leaf]);
        assert!(s.group_members_deep(folders[0]).is_empty(), "beyond the 64-level bound");
    }
}
