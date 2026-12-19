//! The route graph's instrument-output edges (ADR 0068 decision 2.1): a connected route is an edge
//! from its source track to its receiving track, so the receiving track renders after its source in
//! the same block; a loaded loop is cut at its bus input, else its keys, else its MIDI routes, else
//! its instrument outputs into its first track.

use super::{RouteNode, on_graph};
use crate::audio_from::{self, AudioRouteState};
use crate::{Session, Track, TrackId, TrackKind};

/// The node the instrument output taken by the track at index `i` comes from, `None` when it has no
/// connected route. `change` replaces the track's field when it is `Some`: `Some(None)` clears it,
/// `Some(Some(source))` is a route a command is about to make, checked as connected without its
/// plug-in identity (the command checks that before it asks).
pub(super) fn source_node(s: &Session, i: usize, change: Option<Option<TrackId>>) -> Option<RouteNode> {
    let k = match change {
        Some(None) => return None,
        Some(Some(id)) => {
            let t = s.tracks.get(i)?;
            let k = s.track_index(id).filter(|&k| k != i)?;
            let src = s.tracks.get(k)?;
            (t.kind == TrackKind::Aux && audio_from::source_problem(s, src).is_none()).then_some(k)?
        }
        None => match s.audio_route_state(i) {
            AudioRouteState::Connected { source } => source,
            _ => return None,
        },
    };
    s.tracks.get(k).filter(|x| on_graph(x)).map(|_| RouteNode::Track(k))
}

/// Whether two versions of a track take instrument outputs alike: the same route, and the same of
/// everything on the source side that decides whether a route is connected (its plug-in and its
/// place in a rack; the kind, frozen state and External Instrument are compared by the caller or by
/// the MIDI check beside this one).
pub(super) fn same_route(x: &Track, y: &Track) -> bool {
    let route = |t: &Track| t.audio_from.as_ref().map(|a| (a.source(), a.parked, a.plugin.clone()));
    route(x) == route(y) && x.instrument.as_ref().map(|i| &i.plugin) == y.instrument.as_ref().map(|i| &i.plugin) && x.folder == y.folder
}
