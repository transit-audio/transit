//! The states step 3a shows (ADR 0067 decision 6): empty, pending, missing, frozen, edit-locked,
//! muted and inactive, each with its tag or card (never color alone), the tags' priority and their
//! `+n` fold, the well's accessible name, and the header's format for each probe state in the UI.

use super::rig::{BAR, R};
use serde_json::json;
use std::sync::mpsc;

const SCALES: [f32; 2] = [1.0, 1.5];

/// The empty Editor: Ctrl+Alt+K (or the Editor tab) with no clip to open shows the pane with its
/// caption; a click that selects a clip then shows it.
#[test]
fn the_empty_editor_reads_its_caption_and_follows_a_click() {
    for ppp in SCALES {
        let mut r = R::new(2, 0, BAR, BAR).ppp(ppp);
        r.app.deselect_all();
        r.frames(2);
        r.key("K", json!({"cmd": true, "alt": true}));
        let l = r.l();
        assert!(l.visible && l.empty && l.clip.is_none(), "{ppp}x: the empty Editor");
        assert!(l.caption.is_some(), "{ppp}x: {}", super::EMPTY_TEXT);
        assert!(l.lanes.is_empty() && l.tags.is_empty());
        let c = r.clip_rect(r.clip);
        r.click(super::rig::mid(c));
        assert_eq!(r.l().clip, Some(r.clip.0), "{ppp}x: a click that selects one clip shows it");
    }
}

/// Every 3a state's tag, its words in the well's accessible name, and what moves: the frozen
/// track's and the edit-locked clip's tags, the inactive track's, the muted clip's (its wave at 40
/// percent, the non-color cue being the tag).
#[test]
fn each_state_shows_its_tag_and_names_it() {
    for ppp in SCALES {
        for (state, tag) in [("frozen", "frozen"), ("edit-locked", "edit-locked"), ("inactive", "track inactive"), ("muted", "muted")] {
            let mut r = R::new(2, 0, BAR, BAR).ppp(ppp);
            {
                let (track, clip, source) = (r.track, r.clip, r.source);
                let s = r.app.engine.session_mut();
                match state {
                    "frozen" => s.track_mut(track).unwrap().freeze = Some(frozen(source)),
                    "edit-locked" => s.find_clip_mut(clip).unwrap().edit_locked = true,
                    "inactive" => s.track_mut(track).unwrap().inactive = true,
                    _ => s.find_clip_mut(clip).unwrap().muted = true,
                }
            }
            let r = r.open();
            let l = r.l();
            assert_eq!(l.tags, vec![tag.to_string()], "{ppp}x {state}");
            assert_eq!(l.tags_drawn.len(), 1, "{ppp}x {state}: drawn");
            assert_eq!(l.well_name, format!("Waveform, {tag}"), "{ppp}x {state}: the accessible name");
            let muted_ink = crate::theme::TOKENS.text_muted.gamma_multiply(crate::tokens::alpha::DISABLED_SECTION).to_array();
            assert_eq!(l.region_ink == muted_ink, state == "muted", "{ppp}x {state}: the region at 40 percent only when muted");
        }
    }
}

fn frozen(source: transit_model::SourceId) -> transit_model::Frozen {
    transit_model::Frozen { source, start: 0, length: BAR, hash: 0, revision: 0, latency: 0 }
}

/// Tag priority (decision 6.2): frozen first, then track inactive, then muted, the highest drawn
/// rightmost; at most three in half the well, the rest folded into `+n` whose tooltip lists them;
/// the accessible name lists every tag in priority order.
#[test]
fn tags_draw_by_priority_and_fold() {
    for ppp in SCALES {
        let mut r = R::new(12, 0, BAR, BAR).ppp(ppp);
        {
            let (track, clip, source) = (r.track, r.clip, r.source);
            let s = r.app.engine.session_mut();
            s.track_mut(track).unwrap().freeze = Some(frozen(source));
            s.track_mut(track).unwrap().inactive = true;
            let c = s.find_clip_mut(clip).unwrap();
            c.muted = true;
            c.edit_locked = true;
        }
        let mut r = r.open();
        let l = r.l();
        assert_eq!(l.tags, ["frozen", "track inactive", "muted", "12 ch"], "{ppp}x: frozen wins over edit-locked; priority order");
        assert_eq!(l.well_name, "Waveform, frozen, track inactive, muted, 12 channels");
        assert_eq!(l.tags_drawn.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>(), ["frozen", "track inactive", "muted"], "{ppp}x: at most three");
        assert_eq!(l.tags_folded, ["12 ch"]);
        let (first, second) = (l.tags_drawn[0].1, l.tags_drawn[1].1);
        assert!(first[0] > second[2], "{ppp}x: the highest is drawn rightmost");
        let fold = l.fold_tag.expect("+1");
        assert!(fold[2] < l.tags_drawn[2].1[0], "{ppp}x: the fold left of the drawn tags");
        // Narrow: only what fits in half the well is drawn.
        r.width = 420.0;
        r.frames(4);
        let l = r.l();
        let half = (l.well[2] - l.well[0]) / 2.0;
        let used = l.tags_drawn.iter().map(|(_, rr)| rr[2] - rr[0]).sum::<f32>() + 4.0 * (l.tags_drawn.len().saturating_sub(1)) as f32;
        assert!(used <= half + 0.01, "{ppp}x: {used} in half the well {half}");
        assert_eq!(l.tags_drawn.len() + l.tags_folded.len(), 4);
        let order: Vec<&str> = l.tags_drawn.iter().map(|(t, _)| t.as_str()).chain(l.tags_folded.iter().map(String::as_str)).collect();
        assert_eq!(order, ["frozen", "track inactive", "muted", "12 ch"], "{ppp}x: the drawn are the highest");
    }
}

/// A missing file: the well hatched with the card naming the file; the header shows the channels
/// and the length only (no rate, no depth); zoom and locating still work.
#[test]
fn a_missing_file_hatches_the_well_and_names_it() {
    for ppp in SCALES {
        let mut r = R::new(2, 0, BAR, BAR).ppp(ppp);
        let src = r.source;
        r.app.engine.session_mut().sources.iter_mut().find(|x| x.id == src).unwrap().unsaved = false;
        r.set_audio(None);
        let mut r = r.open();
        let l = r.l();
        assert!(l.hatched, "{ppp}x: hatched");
        assert_eq!(l.missing.as_deref(), Some("breaks_120.wav is missing"));
        assert_eq!((l.probe.as_str(), l.format.as_str()), ("missing", "stereo"), "{ppp}x: channels only");
        assert_eq!(l.file_full, "breaks_120.wav · stereo · 0:08.000");
        assert!(l.columns.is_empty(), "{ppp}x: nothing drawn under the hatch");
        let v = l.view;
        r.key("Plus", json!({}));
        assert!(r.l().view.spp < v.spp, "{ppp}x: zoom still works");
    }
}

/// The header's format for each probe state in the UI (ADR 0056 decision 2.9): a recording not
/// yet written shows the stored rate and `not saved yet`; a saved file read through the worker is
/// pending (channels and length only) until its answer; a file with no readable path is unknown.
/// The pending read is held by a handshake (the opener waits on the test), never by a clock.
#[test]
fn the_header_format_follows_the_probe_state() {
    for ppp in SCALES {
        // Not saved yet (the rig's sources are recordings in memory).
        let r = R::new(2, 0, BAR, BAR).ppp(ppp).open();
        assert_eq!((r.l().probe.as_str(), r.l().format.as_str()), ("unsaved", "48 kHz · stereo · not saved yet"), "{ppp}x");
        // Saved, a relative path and no session folder: nothing to read it from, unknown.
        let mut r = R::new(2, 0, BAR, BAR).ppp(ppp);
        let src = r.source;
        r.app.engine.session_mut().sources.iter_mut().find(|x| x.id == src).unwrap().unsaved = false;
        let r = r.open();
        assert_eq!((r.l().probe.as_str(), r.l().format.as_str()), ("unknown", "stereo"), "{ppp}x");
        // Saved at an absolute path: the read is asked for once and is pending until answered.
        let mut r = R::new(2, 0, BAR, BAR).ppp(ppp);
        let path = if cfg!(windows) { "C:/media/breaks_120.wav" } else { "/media/breaks_120.wav" };
        {
            let src = r.source;
            let s = r.app.engine.session_mut();
            let x = s.sources.iter_mut().find(|x| x.id == src).unwrap();
            x.unsaved = false;
            x.path = path.to_string();
        }
        let (release, held) = mpsc::channel::<()>();
        let asked = r.app.clip_editor.probes.request(
            (r.source, path.to_string()),
            Some("wav"),
            Box::new(move || {
                let _ = held.recv();
                Err(std::io::Error::other("released by the test"))
            }),
        );
        assert!(asked);
        let r = r.open();
        assert_eq!((r.l().probe.as_str(), r.l().format.as_str()), ("pending", "stereo"), "{ppp}x: pending");
        assert_eq!(r.l().file_full, "breaks_120.wav · stereo · 0:08.000", "{ppp}x: channels and length only");
        assert!(r.app.clip_editor.probes.pending(), "the editor asked nothing more: the held read is the one");
        assert!(r.l().probe_repaint, "{ppp}x: a pending read repaints at first");
        // N1: past the bound (stepped UI time, 1/60 s a frame) the pane stops asking for repaints
        // and keeps showing the pending state.
        let mut r = r;
        r.frames((super::draw::PROBE_REPAINT_SECS * 60.0) as usize + 30);
        assert!(!r.l().probe_repaint, "{ppp}x: no repaint loop on a held read");
        assert_eq!(r.l().probe, "pending", "{ppp}x: still pending");
        drop(release);
    }
}
