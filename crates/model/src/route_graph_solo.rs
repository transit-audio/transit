//! The downstream audio path of a set of tracks: every aux and routing folder their audio reaches
//! through outputs, sends and bus inputs, at any depth. Implied solo reads it (a track on the path of
//! a soloed track is heard, #658), and so do the stem renders that isolate one track with its busses.
//! The output path is the part of it that main outputs alone make: a solo-safe track keeps that open
//! (#818).
//!
//! The walk follows exactly the audio the render plays: the edges of [`EdgeKind::Output`],
//! [`EdgeKind::Send`] (pre- and post-fader alike), [`EdgeKind::Input`] and
//! [`EdgeKind::InstrumentOutput`] (ADR 0068), and skips every edge the render drops
//! ([`RouteScratch::dropped`]). A sidechain key and a MIDI route carry no audio to the
//! keyed or destination track's output, so they are not on the path. The match over the edge kinds
//! is exhaustive: a new kind of edge (an instrument output feeding a receiving track, ADR 0068) has
//! to say here whether audio follows it.
//!
//! It cannot loop: an edit that would close a routing loop is refused (`would_create_cycle`), a loop
//! loaded from an older file is broken by the edges the render drops, which the walk skips, and the
//! walk visits each node at most once whatever the graph holds, so it ends after at most one visit
//! per node and one look per edge.

use super::{EdgeKind, RouteGraph};

impl RouteGraph {
    /// Per track index: whether the track lies on the downstream audio path of a track that `from`
    /// picks (see the module docs), passing only through tracks that `through` accepts. A picked
    /// track is not on its own path: it is marked only when another picked track's audio reaches it.
    /// A track `through` refuses is marked when audio reaches it, but the walk does not go on past it
    /// (an inactive aux renders nothing, so nothing after it hears the source through it).
    ///
    /// Linear in the graph; control thread (it allocates the result and its queue).
    #[must_use]
    pub fn downstream(&self, from: impl Fn(usize) -> bool, through: impl Fn(usize) -> bool) -> Vec<bool> {
        self.walk(from, through, |kind| match kind {
            // An instrument output carries its source's audio to the receiving track (ADR 0068
            // decision 5.2: the source's solo includes its receiving tracks and their busses).
            EdgeKind::Output | EdgeKind::Send { .. } | EdgeKind::Input | EdgeKind::InstrumentOutput => true,
            EdgeKind::Key { .. } | EdgeKind::Midi => false,
        })
    }

    /// [`Self::downstream`] along main outputs only: the auxes and routing folders a picked track's
    /// output runs through on its way to the main mix. Sends and instrument outputs are not
    /// followed, so what only they reach is not marked.
    #[must_use]
    pub fn output_path(&self, from: impl Fn(usize) -> bool, through: impl Fn(usize) -> bool) -> Vec<bool> {
        self.walk(from, through, |kind| match kind {
            EdgeKind::Output | EdgeKind::Input => true,
            EdgeKind::Send { .. } | EdgeKind::InstrumentOutput | EdgeKind::Key { .. } | EdgeKind::Midi => false,
        })
    }

    /// The walk of [`Self::downstream`] along the edges whose kind `follow` accepts.
    fn walk(&self, from: impl Fn(usize) -> bool, through: impl Fn(usize) -> bool, follow: impl Fn(EdgeKind) -> bool) -> Vec<bool> {
        let sc = &self.scratch;
        let (tracks, nodes) = (sc.tracks, sc.nodes());
        let mut dropped = vec![false; sc.edges.len()];
        for &e in &sc.dropped {
            if let Some(d) = dropped.get_mut(e) {
                *d = true;
            }
        }
        let mut seen = vec![false; nodes];
        let mut queue: Vec<usize> = (0..tracks).filter(|&i| from(i)).collect();
        let mut head = 0;
        while let Some(&v) = queue.get(head) {
            head += 1;
            let (Some(&lo), Some(&hi)) = (sc.off.get(v), sc.off.get(v + 1)) else { continue };
            for &e in sc.adj.get(lo..hi).unwrap_or_default() {
                let followed = sc.edges.get(e).is_some_and(|x| follow(x.kind));
                let Some(&w) = sc.to.get(e) else { continue };
                if !followed || dropped.get(e).copied().unwrap_or(true) || seen.get(w).copied().unwrap_or(true) {
                    continue;
                }
                seen[w] = true;
                if w >= tracks || through(w) {
                    queue.push(w);
                }
            }
        }
        seen.truncate(tracks);
        seen
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use crate::{BusId, ChannelFormat, Insert, KeyFrom, KeySource, MidiFrom, Route, SendSlot, Session, Tap, TrackId, TrackKind};

    fn aux(s: &mut Session, name: &str, out: Route) -> (TrackId, BusId) {
        let b = s.add_bus(&format!("{name} In"), ChannelFormat::Stereo);
        let a = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some(name));
        let t = s.track_mut(a).unwrap();
        t.mixer.input = Route::Bus(b);
        t.mixer.output = out;
        (a, b)
    }

    fn track(s: &mut Session, kind: TrackKind, name: &str, out: Route) -> TrackId {
        let t = s.add_track(kind, ChannelFormat::Stereo, Some(name));
        s.track_mut(t).unwrap().mixer.output = out;
        t
    }

    /// The tracks on the downstream path of `from`, by name, in track order.
    fn path(s: &Session, from: TrackId) -> Vec<String> {
        let src = s.track_index(from).unwrap();
        let on = s.route_graph().downstream(|i| i == src, |i| !s.tracks[i].inactive);
        s.tracks.iter().zip(on).filter(|(_, on)| *on).map(|(t, _)| t.name.clone()).collect()
    }

    /// The tracks on the output path of `from`, by name, in track order.
    fn output_path(s: &Session, from: TrackId) -> Vec<String> {
        let src = s.track_index(from).unwrap();
        let on = s.route_graph().output_path(|i| i == src, |i| !s.tracks[i].inactive);
        s.tracks.iter().zip(on).filter(|(_, on)| *on).map(|(t, _)| t.name.clone()).collect()
    }

    #[test]
    fn the_path_follows_outputs_and_sends_through_every_aux_at_any_depth() {
        let mut s = Session::default();
        let (_, b3) = aux(&mut s, "Aux 3", Route::Main);
        let (_, b2) = aux(&mut s, "Aux 2", Route::Bus(b3));
        let (a1, b1) = aux(&mut s, "Aux 1", Route::None);
        let (_, rb) = aux(&mut s, "Reverb", Route::Bus(b3));
        aux(&mut s, "Elsewhere", Route::Main);
        let mut pre = SendSlot::new(Route::Bus(b2));
        pre.pre_fader = true;
        s.track_mut(a1).unwrap().mixer.sends[0] = Some(pre);
        let a = track(&mut s, TrackKind::Audio, "A", Route::Bus(b1));
        s.track_mut(a).unwrap().mixer.sends[1] = Some(SendSlot::new(Route::Bus(rb)));
        assert_eq!(path(&s, a), ["Aux 3", "Aux 2", "Aux 1", "Reverb"]);
        // By main outputs alone: Aux 1's output goes nowhere, and no send is followed.
        assert_eq!(output_path(&s, a), ["Aux 1"]);
        s.track_mut(a1).unwrap().mixer.output = Route::Bus(b2);
        assert_eq!(output_path(&s, a), ["Aux 3", "Aux 2", "Aux 1"]);
        // A track is not on its own path, and the path of the last aux is empty.
        assert_eq!(path(&s, s.tracks[0].id), Vec::<String>::new());
    }

    #[test]
    fn keys_and_midi_routes_are_not_on_the_path() {
        let mut s = Session::default();
        let (keyed, _) = aux(&mut s, "Keyed", Route::Main);
        let src = track(&mut s, TrackKind::Instrument, "Src", Route::Main);
        let dest = track(&mut s, TrackKind::Instrument, "Dest", Route::Main);
        let mut ins = Insert::new("compressor");
        ins.key = Some(KeySource { from: KeyFrom::Track(src), tap: Tap::Post });
        s.track_mut(keyed).unwrap().mixer.inserts[0] = Some(ins);
        s.track_mut(dest).unwrap().midi_from = Some(MidiFrom { track: src, listen: true });
        let g = s.route_graph();
        let has = |k: fn(&crate::EdgeKind) -> bool| g.edges().iter().any(|e| k(&e.kind));
        assert!(has(|k| matches!(k, crate::EdgeKind::Key { .. })) && has(|k| *k == crate::EdgeKind::Midi), "{:?}", g.edges());
        assert_eq!(path(&s, src), Vec::<String>::new());
    }

    /// A routing folder sums its members through the bus it reads: it is on the path like an aux.
    #[test]
    fn a_routing_folder_reading_a_bus_is_on_the_path() {
        let mut s = Session::default();
        let (_, b2) = aux(&mut s, "Aux 2", Route::Main);
        // "Folder" is a reserved default base name (`Session::unique_track_name` numbers it).
        let (folder, b1) = aux(&mut s, "Drums Folder", Route::Bus(b2));
        s.track_mut(folder).unwrap().kind = TrackKind::Folder;
        let a = track(&mut s, TrackKind::Audio, "A", Route::Bus(b1));
        assert_eq!(path(&s, a), ["Aux 2", "Drums Folder"]);
    }

    #[test]
    fn an_inactive_aux_is_reached_but_ends_the_path() {
        let mut s = Session::default();
        let (_, b2) = aux(&mut s, "Aux 2", Route::Main);
        let (a1, b1) = aux(&mut s, "Aux 1", Route::Bus(b2));
        let a = track(&mut s, TrackKind::Audio, "A", Route::Bus(b1));
        s.track_mut(a1).unwrap().inactive = true;
        assert_eq!(path(&s, a), ["Aux 1"]);
    }

    /// A loop loaded from an older file: Aux 2 feeds Aux 1's bus back. The loop's first track is
    /// Aux 1, so the render drops the send into its bus; the walk skips that edge and ends.
    #[test]
    fn a_loaded_loop_is_walked_without_its_dropped_edge() {
        let mut s = Session::default();
        let (a1, b1) = aux(&mut s, "Aux 1", Route::None);
        let (a2, b2) = aux(&mut s, "Aux 2", Route::Main);
        s.track_mut(a1).unwrap().mixer.output = Route::Bus(b2);
        s.track_mut(a2).unwrap().mixer.sends[0] = Some(SendSlot::new(Route::Bus(b1)));
        let a = track(&mut s, TrackKind::Audio, "A", Route::Bus(b1));
        let g = s.route_graph();
        assert_eq!(g.layering().cut.len(), 1, "the loop is cut once");
        assert!(matches!(g.layering().cut[0].kind, crate::EdgeKind::Send { .. }), "the feedback send is the cut");
        assert_eq!(path(&s, a), ["Aux 1", "Aux 2"]);
        // From Aux 2 the dropped send is not followed: Aux 1 is not downstream of it.
        assert_eq!(path(&s, a2), Vec::<String>::new());
    }
}
