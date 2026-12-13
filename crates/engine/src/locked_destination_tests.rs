//! A placement never cuts, splits or removes a time- or edit-locked clip (#819): where any clip of
//! a move, copy or paste would land on one, the whole operation is refused, nothing changes, and
//! the refusal names the track.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::edit::{self, LockedDestination, PasteRefused};
use transit_model::{ChannelFormat, Clip, ClipId, Session, SourceId, TrackId, TrackKind};
use transit_time::Range;

/// Track "Gtr": a locked clip L at [1000, 5000) and free clips A at [6000, 7000) and B at
/// [8000, 9000). `edit_lock` picks the lock.
fn rig(edit_lock: bool) -> (Session, TrackId, [ClipId; 3]) {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
    let ids = [s.new_clip_id(), s.new_clip_id(), s.new_clip_id()];
    let mut l = Clip::audio(ids[0], "L", SourceId(1), 1000, 1000, 4000);
    if edit_lock {
        l.edit_locked = true;
    } else {
        l.time_locked = true;
    }
    let pl = s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap();
    pl.clips = vec![l, Clip::audio(ids[1], "A", SourceId(1), 0, 6000, 1000), Clip::audio(ids[2], "B", SourceId(1), 0, 8000, 1000)];
    (s, t, ids)
}

fn spans(s: &Session, t: TrackId) -> Vec<(u64, i64, i64)> {
    s.track(t).unwrap().clips().iter().map(|c| (c.id.0, c.start, c.length)).collect()
}

fn refusal(t: TrackId, clip: ClipId) -> LockedDestination {
    LockedDestination { track: t, track_name: "Gtr".into(), clip }
}

#[test]
fn a_move_of_several_clips_is_refused_whole_when_one_would_land_on_a_locked_clip() {
    for edit_lock in [false, true] {
        let (mut s, t, [l, a, b]) = rig(edit_lock);
        let before = spans(&s, t);
        // A lands at [3500, 4500) on L; B at [5500, 6500) would be free.
        assert_eq!(edit::try_move_clips(&mut s, &[a, b], -2500, &[]), Err(refusal(t, l)));
        assert_eq!(spans(&s, t), before, "nothing moved");
        // B alone (edit lock {edit_lock}) moves over the free space where A was.
        assert_eq!(edit::try_move_clips(&mut s, &[b], -2500, &[]), Ok(1));
    }
}

#[test]
fn a_clip_that_only_touches_a_locked_clip_lands() {
    let (mut s, t, [l, a, _]) = rig(false);
    // A ends exactly where L starts, then starts exactly where L ends.
    assert_eq!(edit::try_move_clips(&mut s, &[a], -6000, &[]), Ok(1));
    assert_eq!(edit::try_move_clips(&mut s, &[a], 5000, &[]), Ok(1));
    assert_eq!(spans(&s, t)[..2], [(l.0, 1000, 4000), (a.0, 5000, 1000)]);
}

#[test]
fn a_locked_clip_in_the_moving_set_stays_and_still_protects_its_place() {
    let (mut s, t, [l, a, _]) = rig(true);
    // L does not move; A would land on L's place: refused.
    assert_eq!(edit::try_move_clips(&mut s, &[l, a], -4000, &[]), Err(refusal(t, l)));
    // Clear of it, A moves and L stays.
    assert_eq!(edit::try_move_clips(&mut s, &[l, a], 500, &[]), Ok(1));
    assert_eq!(spans(&s, t)[..2], [(l.0, 1000, 4000), (a.0, 6500, 1000)]);
}

#[test]
fn a_move_to_another_track_is_refused_by_a_locked_clip_there() {
    let (mut s, t, [l, a, _]) = rig(false);
    let other = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Keys"));
    let free = s.new_clip_id();
    s.track_mut(other).and_then(|t| t.playlist_mut()).unwrap().clips.push(Clip::audio(free, "F", SourceId(1), 0, 6000, 1000));
    // F goes to Gtr at [1500, 2500), on L.
    assert_eq!(edit::move_refusal(&s, &[free], -4500, &[(other, t)]), Some(refusal(t, l)));
    assert_eq!(edit::try_move_clips(&mut s, &[free], -4500, &[(other, t)]), Err(refusal(t, l)));
    assert_eq!(spans(&s, other), vec![(free.0, 6000, 1000)]);
    // And A from Gtr onto a locked clip on Keys names Keys.
    s.find_clip_mut(free).unwrap().time_locked = true;
    let why = edit::try_move_clips(&mut s, &[a], 0, &[(t, other)]).unwrap_err();
    assert_eq!((why.track, why.track_name.as_str(), why.clip), (other, "Keys", free));
}

#[test]
fn a_paste_is_refused_whole_and_names_the_track() {
    let (mut s, t, [l, a, _]) = rig(true);
    let before = spans(&s, t);
    let src = s.find_clip(a).unwrap().1.clone();
    // Two clips: the first at [9500, 10500) is free, the second at [10500 - 6000, ...) hits L.
    let clips = [Clip { start: 6000, ..src.clone() }, Clip { start: 0, ..src }];
    let r = edit::paste(&mut s, t, 4500, &clips, 7000, false);
    assert_eq!(r, Err(PasteRefused::Locked(refusal(t, l))));
    assert_eq!(spans(&s, t), before, "nothing pasted");
    assert_eq!(r.unwrap_err().to_string(), "Gtr has a locked clip where this would land");
}

#[test]
fn place_all_checks_every_clip_before_placing_any() {
    let (mut s, t, [l, a, _]) = rig(false);
    let src = s.find_clip(a).unwrap().1.clone();
    let free = Clip { id: ClipId(90), start: 10_000, ..src.clone() };
    let onto = Clip { id: ClipId(91), start: 4500, ..src };
    let before = spans(&s, t);
    assert_eq!(edit::place_all(&mut s, vec![(t, free), (t, onto)]), Err(refusal(t, l)));
    assert_eq!(spans(&s, t), before);
}

#[test]
fn consolidating_midi_over_a_locked_clip_is_refused() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Keys"));
    let (m, n) = (s.new_clip_id(), s.new_clip_id());
    let mut locked = Clip::midi(n, "n", 2000, 1000, transit_midi::Sequence::default());
    locked.edit_locked = true;
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips = vec![Clip::midi(m, "m", 0, 1000, transit_midi::Sequence::default()), locked];
    let why = edit::consolidate_midi(&mut s, t, Range::new(0, 4000)).unwrap_err();
    assert_eq!(why.to_string(), "Keys has a locked clip where this would land");
    assert_eq!(s.track(t).unwrap().clips().len(), 2);
    assert_eq!(edit::consolidate_midi(&mut s, t, Range::new(0, 2000)), Ok(true));
}
