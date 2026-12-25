//! Files dropped on the window from the file manager, routed once per frame (#368).
//!
//! winit 0.30 reports a drop as `WindowEvent::DroppedFile(PathBuf)` with no position, and on
//! Windows no cursor motion arrives during the OS drag, so egui's pointer position is stale or
//! gone when the drop lands. On Windows the binary asks the OS for the cursor at the drop's frame
//! and puts a `PointerMoved` there first in the frame (`apps/transit`, `drop_cursor`). Elsewhere a
//! drop is held until the pointer next reports where it is (the first `PointerMoved` in the drop's
//! frame or a later one). A `PointerGone` does not route it blind: the drop stays held, and only
//! after [`GONE_GRACE_FRAMES`] frames with no position does it go to the arrangement. Then the
//! editor window on top at that position (egui's own layer order) claims it, or the arrangement
//! imports it by the browser drag's rules: on the track under the pointer or below the tracks, else
//! at the cursor, with the reason on the status line when it can't. Exactly one claimant takes a
//! drop; a held drop never vanishes (a second drop while one is held routes with it).

use crate::StudioApp;
use crate::browser::Target;
use std::path::PathBuf;
use transit_model::TrackId;

/// Files offered to a claimant, and where they were dropped (`None`: the pointer left the window).
#[derive(Debug, Clone)]
pub struct DropOffer {
    pub paths: Vec<PathBuf>,
    pub pos: Option<egui::Pos2>,
}

#[derive(Debug, Default)]
pub(crate) struct Router {
    /// Dropped files waiting for the pointer to report a position.
    pending: Vec<PathBuf>,
    /// Frames the pending files have waited since a `PointerGone` (none: no gone seen yet).
    gone_frames: Option<u32>,
    /// The editor windows drawn last frame: each one's layer and editor key.
    pub(crate) windows: Vec<(egui::LayerId, (TrackId, usize))>,
    /// This frame's drop, claimed by the editor window `key`; its body takes it.
    offer: Option<((TrackId, usize), DropOffer)>,
    /// A browser drag released on a Sampler view's empty well (#464): next frame's offer to that
    /// window, so the view takes it as it takes a dropped file.
    next: Option<((TrackId, usize), DropOffer)>,
    /// The status line about a drop's files left out, while its session opens or the save question
    /// that raised is up: said with what the load says ([`left_out`]), and cleared when that
    /// question ends without opening the session (#771).
    left_out: Option<String>,
}

/// Frames a held drop waits for a position after the pointer is reported gone before it goes to
/// the arrangement (about half a second at 60 frames a second; the router asks for a repaint each
/// held frame so the count advances without input). Counted in frames, never wall-clock time.
pub(crate) const GONE_GRACE_FRAMES: u32 = 30;

/// What a frame does with the held drop.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Placement {
    /// Keep holding it.
    Hold,
    /// Route it now, at this position (`None`: the pointer is gone; the arrangement imports it).
    Route(Option<egui::Pos2>),
}

/// The gone rule: a position routes the drop there; a `PointerGone` starts a count of held frames,
/// and the drop goes to the arrangement only once that count passes [`GONE_GRACE_FRAMES`] with no
/// position; with neither the drop is held. `gone_frames` is the router's count, updated here.
pub(crate) fn placement(moved: Option<egui::Pos2>, gone: bool, gone_frames: &mut Option<u32>) -> Placement {
    if let Some(p) = moved {
        *gone_frames = None;
        return Placement::Route(Some(p));
    }
    if gone {
        gone_frames.get_or_insert(0);
    }
    let Some(n) = gone_frames.as_mut() else { return Placement::Hold };
    *n += 1;
    if *n > GONE_GRACE_FRAMES {
        *gone_frames = None;
        Placement::Route(None)
    } else {
        Placement::Hold
    }
}

/// The frame's drop routing (called from the frame logic, before the editors are drawn).
pub(crate) fn step(app: &mut StudioApp, ctx: &egui::Context) {
    let (files, moved, gone) = ctx.input(|i| {
        let files: Vec<PathBuf> = i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect();
        let moved = i.raw.events.iter().find_map(|e| if let egui::Event::PointerMoved(p) = e { Some(*p) } else { None });
        let gone = i.raw.events.iter().any(|e| matches!(e, egui::Event::PointerGone));
        (files, moved, gone)
    });
    let r = &mut app.builtin_editor.drops;
    // An offer no editor took last frame (its window closed) is refused; a browser drag's offer
    // made since is this frame's.
    r.offer = r.next.take();
    // A dialog holds the app (#770): a file dropped now, or one still held from before it opened,
    // changes nothing. No dialog takes dropped files, and no status line names refused drops, so
    // it is let go without a word (the log notes it).
    if crate::modal::up(ctx) {
        if !files.is_empty() || !r.pending.is_empty() {
            log::info!("drop: {} file(s) ignored while a dialog is open", files.len() + r.pending.len());
        }
        r.pending.clear();
        r.gone_frames = None;
        // A browser drop queued for a Sampler view goes too: it is a drop as much as a file is.
        r.offer = None;
        return;
    }
    r.pending.extend(files);
    if r.pending.is_empty() {
        r.gone_frames = None;
        return;
    }
    let pos = match placement(moved, gone, &mut r.gone_frames) {
        Placement::Route(pos) => pos,
        Placement::Hold => {
            if r.gone_frames.is_some() {
                ctx.request_repaint();
            }
            return;
        }
    };
    let offer = DropOffer { paths: std::mem::take(&mut r.pending), pos };
    route(app, ctx, offer);
}

/// Offers `offer` to the editor window on top at its position, else imports it to the arrangement.
pub(crate) fn route(app: &mut StudioApp, ctx: &egui::Context, offer: DropOffer) {
    let r = &mut app.builtin_editor.drops;
    let top = offer.pos.and_then(|p| ctx.layer_id_at(p));
    if let Some(key) = top.and_then(|l| r.windows.iter().find(|(id, _)| *id == l).map(|(_, k)| *k)) {
        r.offer = Some((key, offer));
        return;
    }
    // A drop holding a session opens it and nothing else: its other files would land in whichever
    // document is open when their turn came, the closing one or the new one by a pointer or a
    // cursor that still names the closing one's tracks.
    if let Some(session) = offer.paths.iter().find(|p| opens_session(&p.to_string_lossy())) {
        let left = offer.paths.len() - 1;
        if left > 0 {
            // Said first, so a session that fails to open replaces it with its own reason.
            let name = session.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let line = format!(
                "{left} file{} dropped with {name} {} not imported; drop {} on the session once it is open",
                if left == 1 { "" } else { "s" },
                if left == 1 { "was" } else { "were" },
                if left == 1 { "it" } else { "them" }
            );
            app.status.set(line.clone());
            app.builtin_editor.drops.left_out = Some(line);
        }
        open_path(app, &session.to_string_lossy());
        if !matches!(app.dialog, Some(crate::Dialog::SaveChanges { .. })) {
            app.builtin_editor.drops.left_out = None;
        }
        return;
    }
    let (midi, audio): (Vec<PathBuf>, Vec<PathBuf>) = offer.paths.iter().cloned().partition(|p| is_midi(&p.to_string_lossy()));
    for p in midi {
        open_path(app, &p.to_string_lossy());
    }
    if audio.is_empty() {
        return;
    }
    // The rest lands as a browser drag's files do (`import_files`): on the track under the pointer
    // (at the pointer's time on its lane) or on a new track below the tracks, one after another;
    // anywhere else at the cursor (on the cursor's track, as before). A track that takes no audio,
    // or a file that is not audio, is refused with the reason on the status line.
    let snap = !ctx.input(|i| i.modifiers.shift);
    let cursor = app.cursor();
    let _ = match offer.pos.and_then(|p| app.drop_target(ctx, p, snap, true)).map(|(t, _)| t) {
        Some(Target::Track { track, at }) => app.import_files(&audio, Some(track), at.unwrap_or(cursor)),
        Some(Target::Below { at }) => app.import_files(&audio, None, at.unwrap_or(cursor)),
        _ => app.import_files(&audio, cursor_audio_track(app), cursor),
    };
}

/// The cursor's track when it is an audio track: where audio lands at the cursor (none: a new
/// track).
fn cursor_audio_track(app: &StudioApp) -> Option<TrackId> {
    app.cursor_track().filter(|t| app.engine.session().track(*t).is_some_and(|t| t.kind == transit_model::TrackKind::Audio))
}

/// Whether dropping `p` opens it as the session.
fn opens_session(p: &str) -> bool {
    let lower = p.to_ascii_lowercase();
    lower.ends_with(".transit") || lower.ends_with(".dawproject")
}

/// Whether `p` imports as MIDI.
fn is_midi(p: &str) -> bool {
    let lower = p.to_ascii_lowercase();
    lower.ends_with(".mid") || lower.ends_with(".midi") || lower.ends_with(".smf")
}

/// The line about the files left out of the drop whose session is opening, for the open to say
/// after what the load says.
pub(crate) fn left_out(app: &StudioApp) -> Option<String> {
    app.builtin_editor.drops.left_out.clone()
}

/// The save question ended; `ran` says whether the command it held ran. When a drop's session
/// raised it and the session was not opened (Cancel, or a save that did not happen), the line about
/// the drop's files left out no longer holds: it is cleared, as a cancelled wait's line is, unless
/// something newer has replaced it.
pub(crate) fn question_answered(app: &mut StudioApp, ran: bool) {
    if let Some(note) = app.builtin_editor.drops.left_out.take()
        && !ran
        && app.status.shown() == note
    {
        app.status.clear();
    }
}

/// Offers `path` to the editor window `key` in the next frame, as a file dropped on it at `pos` (a
/// browser drag released on a Sampler view's empty well, #464, or on its key map's keys, #492).
pub(crate) fn offer_next(app: &mut StudioApp, key: (TrackId, usize), path: PathBuf, pos: Option<egui::Pos2>) {
    app.builtin_editor.drops.next = Some((key, DropOffer { paths: vec![path], pos }));
}

/// The drop the editor window `key` claimed this frame, if any (taken once).
pub(crate) fn take(app: &mut StudioApp, key: (TrackId, usize)) -> Option<DropOffer> {
    let r = &mut app.builtin_editor.drops;
    if r.offer.as_ref().is_some_and(|(k, _)| *k == key) { r.offer.take().map(|(_, o)| o) } else { None }
}

/// Open the files named on the command line in turn; `graphics` is what starting the window said of
/// the graphics. Each keeps what it said on the status line, what a session said first: a file that
/// fails does not hide that opening a session changed it (#877).
pub fn open_named(app: &mut StudioApp, files: &[String], graphics: Option<String>) {
    let mut sessions = Vec::new();
    let mut others: Vec<String> = app.status.message().map(|m| m.text.clone()).into_iter().collect();
    for f in files {
        app.status.clear();
        open_path(app, f);
        if let Some(m) = app.status.message() {
            if opens_session(f) { &mut sessions } else { &mut others }.push(m.text.clone());
        }
    }
    let said = crate::status::together(sessions.into_iter().chain(graphics).chain(others));
    if !said.is_empty() {
        app.status.set(said);
    }
}

/// The arrangement's claim: a `.transit` or `.dawproject` file opens as the session (asking to
/// save unsaved changes first, as File > Open does), a MIDI file imports, any other file imports
/// as audio at the cursor (on the cursor's track when it is an audio track, else on a new one).
/// Used for files named on the command line; a failure's reason goes to the status line.
pub fn open_path(app: &mut StudioApp, p: &str) {
    if opens_session(p) {
        app.run_or_ask("session.open", serde_json::json!({"path": p}));
        return;
    }
    let r = if is_midi(p) {
        app.run("file.import_midi", serde_json::json!({"path": p}))
    } else {
        let at = app.cursor();
        let mut params = serde_json::json!({"path": p, "at": at});
        if let Some(t) = cursor_audio_track(app) {
            params["track"] = serde_json::json!(t.0);
        }
        app.run("file.import_audio", params)
    };
    if let Err(e) = r {
        log::warn!("{p}: {e}");
    }
}
