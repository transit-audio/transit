//! When the piano roll follows (ADR 0067 decision 9, amended for #966): for the clips that sound,
//! and until the view is moved by hand.

use super::*;
use transit_model::Session;

/// What stops a clip from sounding while the transport plays.
#[derive(Debug, Clone, Copy)]
enum Silence {
    Muted,
    Inactive,
}

impl T {
    fn silence(&mut self, clip: ClipId, by: Silence, on: bool) {
        let s: &mut Session = self.app.engine.session_mut();
        match by {
            Silence::Muted => s.find_clip_mut(clip).unwrap().muted = on,
            Silence::Inactive => {
                let track = s.find_clip(clip).unwrap().0;
                s.track_mut(track).unwrap().inactive = on;
            }
        }
    }

    /// The bar 1 clip looped to bar 4 in front, and a one-bar clip at bar 3 and one at bar 6, each
    /// on a track of its own. Returns those two and the bar.
    fn three_open(&mut self) -> ([ClipId; 2], i64) {
        let bar = self.loop_to_bars(0, 4);
        let clips = [2, 5].map(|at| {
            let track = self.app.run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
            let (a, b) = (self.samples(at * bar), self.samples((at + 1) * bar));
            let r = self.app.run("midi.new_clip", json!({"tracks": [track], "start": a, "end": b})).unwrap();
            ClipId(r["clip"].as_u64().unwrap())
        });
        let first = self.clip;
        self.app.run("edit.select", json!({"clips": [first.0, clips[0].0, clips[1].0]})).unwrap();
        assert!(self.app.open_keys(first));
        self.frames(3);
        assert_eq!((self.app.keys.layout.clip, self.app.keys.layout.clips.len()), (Some(first.0), 3));
        (clips, bar)
    }

    fn no_playhead(&self) -> bool {
        self.app.keys.layout.playhead.is_none() && self.app.keys.layout.playhead_repeat.is_none()
    }
}

/// A clip that makes no sound shows no moving playhead and is not followed, as in the audio editor;
/// from the frame it sounds again, it is.
#[test]
fn a_muted_clip_or_an_inactive_track_shows_no_moving_playhead_and_is_not_followed() {
    for by in [Silence::Muted, Silence::Inactive] {
        for looped in [false, true] {
            let mut t = T::open();
            let bar = if looped { t.loop_to_bars(0, 4) } else { t.clip_ticks() };
            t.view_bars(0.5);
            let held = t.view();
            let clip = t.clip;
            t.silence(clip, by, true);
            t.play();
            for k in 0..=40 {
                let rel = t.playhead_at(k * bar / 8);
                assert!(t.no_playhead(), "{by:?}, looped {looped}: no moving playhead at {rel}");
                assert_eq!(t.view(), held, "{by:?}, looped {looped}: the view stays at {rel}");
            }
            t.silence(clip, by, false);
            t.playhead_at(bar * 3 / 4);
            assert!(!t.no_playhead(), "{by:?}, looped {looped}: heard again");
            assert_ne!(t.view(), held, "{by:?}, looped {looped}: and followed");
        }
    }
}

/// Several clips open: a silent foreground folds nothing, and the clips that do sound are followed
/// at the transport's own position, from the earliest one's start up to the latest one's end, the
/// gap between them included.
#[test]
fn the_open_clips_that_sound_are_followed_when_the_foreground_does_not() {
    for by in [Silence::Muted, Silence::Inactive] {
        let mut t = T::open();
        let ([third, sixth], bar) = t.three_open();
        let first = t.clip;
        t.view_bars(1.01);
        let held = t.view();
        t.silence(first, by, true);
        t.play();
        // Bar 2: a repeat of the silent foreground, before the clips that sound.
        let rel = t.playhead_at(bar + bar / 2);
        assert_eq!(t.view(), held, "{by:?}: not followed at {rel}");
        assert!((t.drawn_playhead() - rel as f64).abs() < 2.0, "{by:?}: shown unfolded, at {}", t.drawn_playhead());
        assert_eq!(t.drawn_repeat(), None, "{by:?}");
        assert_eq!(t.view(), held);
        // The first tick of the bar 3 clip, the gap, the last tick of the bar 6 clip.
        for at in [2 * bar, 4 * bar + bar / 2, 6 * bar - bar / 16] {
            t.app.keys.scroll = 0.0;
            let rel = t.playhead_at(at);
            assert!(t.on_screen(rel), "{by:?}: followed at {rel}: {:?}", t.view());
        }
        // The bar 6 clip's end is outside.
        t.app.keys.scroll = 0.0;
        t.playhead_at(6 * bar);
        assert_eq!(t.view().0, 0.0, "{by:?}: past the last clip that sounds");
        // The bar 6 clip silent too: only the bar 3 clip's bar is followed.
        t.silence(sixth, by, true);
        t.playhead_at(5 * bar + bar / 2);
        assert_eq!(t.view().0, 0.0, "{by:?}: the bar 6 clip is silent");
        assert!(!t.no_playhead(), "{by:?}: another clip sounds, so the playhead moves");
        let rel = t.playhead_at(2 * bar + bar / 2);
        assert!(t.on_screen(rel), "{by:?}: {rel}");
        // None left.
        t.silence(third, by, true);
        let held = t.view();
        t.playhead_at(bar / 2);
        assert!(t.no_playhead(), "{by:?}: nothing open sounds");
        assert_eq!(t.view(), held, "{by:?}");
        // The foreground heard again folds and is followed on its cycle.
        t.silence(first, by, false);
        let rel = t.playhead_at(2 * bar + bar / 2);
        assert!(t.on_screen(rel - 2 * bar), "{by:?}: {rel}: {:?}", t.view());
    }
}
