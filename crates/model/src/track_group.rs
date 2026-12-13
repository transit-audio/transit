//! The tracks a group header acts on (#779): its record-arm and input-monitor buttons are a
//! shortcut for pressing each member's own button, so they need the members a press reaches. Its
//! Solo is the folder's own (#818): the solo rule reads which tracks sit inside a soloed folder.

use crate::{Session, Track, TrackId, TrackKind};

/// The most folders the walk follows up from one track. A chain longer than this is not followed
/// further, which also ends a chain that loops back on itself (a hostile file).
const MAX_DEPTH: usize = 64;

impl Track {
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

    /// Whether `t` sits inside a routing folder whose own solo is on while it is active: a plain
    /// group or a rack (ADR 0034), at any depth up to 64 folders above `t`, looking only at
    /// folders. A group header's Solo plays every track inside it (#818; ADR 0058 decision 6 as
    /// amended 2026-12-13), whatever each member's own solo button says, which this leaves alone.
    /// A chain that loops back on itself (a hostile file) ends at the same 64-folder bound.
    ///
    /// Allocation-free and lock-free: the external MIDI path asks it per block on the audio thread.
    #[must_use]
    pub fn inside_soloed_folder(&self, t: &Track) -> bool {
        let mut cur = t.folder.filter(|f| *f != t.id);
        for _ in 0..MAX_DEPTH {
            let Some(f) = cur else { return false };
            match self.track(f) {
                Some(folder) if folder.is_folder() => {
                    if folder.mixer.solo && !folder.inactive {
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
