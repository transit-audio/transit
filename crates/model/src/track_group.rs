//! The tracks a group header acts on (#779): its record-arm and input-monitor buttons are a
//! shortcut for pressing each member's own button, so they need the members a press reaches.

use crate::{Session, Track, TrackId, TrackKind};

/// How deep a folder chain is followed before it is taken for a cycle in a hostile file.
const MAX_DEPTH: usize = 64;

impl Track {
    /// Whether its record-arm button works: a track that holds clips (audio, MIDI, instrument).
    #[must_use]
    pub fn can_record_arm(&self) -> bool {
        self.kind.has_playlist()
    }

    /// Whether its input-monitor button in the track header works: an audio track, or a rack
    /// (whose monitor plays its members from its MIDI input, ADR 0034).
    #[must_use]
    pub fn can_input_monitor(&self) -> bool {
        self.kind == TrackKind::Audio || self.is_rack()
    }
}

impl Session {
    /// The tracks inside the plain group `g` (a routing folder that is not a rack), at any depth,
    /// in session order: the walk goes on through the plain groups inside it, which are not
    /// members themselves. A rack inside it is one member: its instruments are its chains, played
    /// from the rack's own input, so the walk does not enter it. Empty when `g` is not a plain
    /// group.
    #[must_use]
    pub fn group_members_deep(&self, g: TrackId) -> Vec<TrackId> {
        if !self.track(g).is_some_and(|t| t.is_folder() && !t.is_rack()) {
            return Vec::new();
        }
        self.tracks
            .iter()
            .filter(|t| t.id != g && !(t.is_folder() && !t.is_rack()) && self.reaches_through_groups(t.folder, t.id, g))
            .map(|t| t.id)
            .collect()
    }

    /// Whether the folder chain from `start` (the folder of track `from`) reaches `g` through
    /// plain groups only.
    fn reaches_through_groups(&self, start: Option<TrackId>, from: TrackId, g: TrackId) -> bool {
        let mut cur = start.filter(|f| *f != from);
        for _ in 0..MAX_DEPTH {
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
    use crate::{ChannelFormat, Rack, Session, TrackKind};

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
        // A cycle in a hostile file ends the walk.
        s.track_mut(outer).unwrap().folder = Some(inner);
        assert!(s.group_members_deep(outer).len() <= 4);
    }
}
