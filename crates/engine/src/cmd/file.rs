//! File menu commands.

use super::*;
use crate::cmd;
use serde_json::json;
use transit_model::{Session, TrackKind};
use transit_time::SampleRate;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(noundo "session.new", "New...", ["File"], Some("Cmd+N"), "{name?: 'Untitled', sample_rate?: 48000, bit_depth?: 24, template?: blank|demo}", always, new_session),
        cmd!(noundo "session.open", "Open Session...", ["File"], Some("Cmd+O"), "{path} — a .transit session, or a .dawproject opened as a new untitled one", always, |e, p| {
            let path = str_param(p, "path").ok_or_else(|| bad("session.open", "`path` required"))?.to_string();
            if crate::io::is_dawproject(&path) {
                let not_imported = crate::io::open_dawproject(e, &path)?;
                return Ok(json!({"name": e.session().name, "tracks": e.session().tracks.len(), "missing": [], "notes": e.load_notes(), "not_imported": not_imported}));
            }
            let missing = crate::io::open_session(e, &path)?;
            Ok(json!({"name": e.session().name, "tracks": e.session().tracks.len(), "missing": missing, "notes": e.load_notes()}))
        }),
        cmd!(noundo "session.close", "Close Session", ["File"], Some("Cmd+Shift+W"), "{}", always, |e, _| { e.replace_session(Session::default()); e.path = None; Ok(json!({})) }),
        cmd!(noundo "session.save", "Save Session", ["File"], Some("Cmd+S"), "{path?, replace?: false}", always, |e, p| {
            let given = str_param(p, "path").map(str::to_string);
            let path = given.clone().or_else(|| e.path.clone()).ok_or_else(|| bad("session.save", "no path yet: pass `path` (Save As)"))?;
            refuse_replacing(e, "session.save", &crate::io::session_file(&path), p)?;
            // A path naming another file than the document's own is a save to another file, as
            // Save As: the file gets a new session identity, so two files never share one
            // (ADR 0039 amendment 2026-12-08, O.4.6). A document never saved has no other file.
            let elsewhere = given.is_some() && e.path.as_deref().is_some_and(|own| !crate::io::same_session_file(own, &path));
            let written = if elsewhere { crate::io::save_session_as(e, &path)? } else { crate::io::save_session(e, &path)? };
            Ok(json!({"path": path, "audio_files_written": written}))
        }),
        cmd!(noundo "session.save_as", "Save Session As...", ["File"], Some("Cmd+Shift+S"), "{path, replace?: false}", always, |e, p| {
            let path = str_param(p, "path").ok_or_else(|| bad("session.save_as", "`path` required"))?.to_string();
            refuse_replacing(e, "session.save_as", &crate::io::session_file(&path), p)?;
            let written = crate::io::save_session_as(e, &path)?;
            Ok(json!({"path": path, "audio_files_written": written}))
        }),
        cmd!(noundo "session.save_copy", "Save Session Copy In...", ["File"], None, "{path, replace?: false}", always, |e, p| {
            let path = str_param(p, "path").ok_or_else(|| bad("session.save_copy", "`path` required"))?.to_string();
            refuse_replacing(e, "session.save_copy", &crate::io::session_file(&path), p)?;
            let written = crate::io::save_session_copy(e, &path)?;
            Ok(json!({"path": path, "audio_files_written": written}))
        }),
        cmd!(noundo "session.save_template", "Save As Template...", ["File"], None, "{path, replace?: false} — the session without clips, freezes or audio files, except the files its Sampler kits play (kept by full path); refused while a kit sample has no file yet", always, |e, p| {
            let path = str_param(p, "path").ok_or_else(|| bad("session.save_template", "`path` required"))?.to_string();
            let file = crate::io::session_file(&path);
            refuse_replacing(e, "session.save_template", &file, p)?;
            let s = crate::io::template_session(e)?;
            let text = s.to_json().map_err(|err| EngineError::Io(err.to_string()))?;
            crate::io::replace_file(&file.with_extension("transit.tmp"), &file, text.as_bytes())?;
            Ok(json!({"path": file}))
        }),
        cmd!(noundo "session.revert", "Revert Session to Saved...", ["File"], None, "{}", |e| if e.path.is_some() { Ok(()) } else { Err("the session has not been saved".into()) }, |e, _| {
            let path = e.path.clone().ok_or_else(|| bad("session.revert", "the session has not been saved"))?;
            crate::io::open_session(e, &path)?;
            Ok(json!({"notes": e.load_notes()}))
        }),
        cmd!(
            "file.import_audio",
            "Audio...",
            ["File", "Import"],
            Some("Cmd+Shift+I"),
            "{path | paths: [..], track?: target track, at?: position, name?: clip, source and new track name, new_tracks?: true (default; false uses `track` or the selected audio track)}",
            always,
            import_audio
        ),
        // Asynchronous import (L30). Prepare, progress and cancel never touch the document, so
        // they are not journaled; the commit is one undo step, "Import <name>".
        // `rate` is for tests: an item prepared at a rate other than the session's can never be
        // committed (the commit asks for a re-import), so the session rate is the only useful one.
        cmd!(query "file.prepare_import", "Prepare Audio Import", [], None, "{path, rate?: session rate | native (Sampler)} -> {id}: decode with the chosen rate policy on a worker thread", always, prepare_import),
        cmd!(query "file.import_progress", "Audio Import Progress", [], None, "{id?} -> {id, name, state: queued|running|done|failed|expired, progress: 0-100, error?, frames?, channels?, duration?} (no id: {imports: [..]})", always, import_progress),
        cmd!(query "file.import_cancel", "Cancel Audio Import", [], None, "{id} -> {canceled}", always, |e, p| {
            let id = p.get("id").and_then(Value::as_u64).ok_or_else(|| bad("file.import_cancel", "`id` required"))?;
            Ok(json!({"canceled": e.imports.cancel(id)}))
        }),
        // Journaled by hand as the equivalent `file.import_audio`: a prepare id cannot be replayed.
        cmd!(@spec false, false, false; "file.commit_import", "Commit Audio Import", [], None, "{id, track?: audio track (default: a new track), at?: position, name?}", always, commit_import),
        cmd!("file.import_midi", "MIDI...", ["File", "Import"], Some("Cmd+Alt+I"), "{path, at?}", always, |e, p| {
            let path = str_param(p, "path").ok_or_else(|| bad("file.import_midi", "`path` required"))?.to_string();
            let at = position_param(e, "file.import_midi", p, "at")?.unwrap_or(0);
            let bytes = crate::io::read_file(&path)?;
            let tracks = crate::io::import_midi_bytes(e, &bytes, at, bool_or(p, "tempo_map", true))?;
            Ok(json!({"tracks": tracks}))
        }),
        cmd!(noundo "file.bounce_mix", "Export Audio...", ["File"], Some("Cmd+Shift+R"), "{path, format?: wav|aiff|flac|opus, bit_depth?: 16|24|32f, bitrate?: kb/s (Opus: 6-510, default 160), start?, end?, source?: main|bus name, normalize?: false, dither?: true, fold_down?: stereo, mode?: realtime|offline_without_external, without_external?: false, stems?: false, uncompensated?: false} — with External Instruments, `mode: realtime` plays the range through the live device and keeps the mix (and with `stems`, each return); `offline_without_external` leaves them out", always, bounce),
        cmd!(noundo "file.bounce_stems", "Export Stems...", [], None, "{dir, format?: wav|aiff|flac|opus, bit_depth?: 16|24|32f, bitrate?: kb/s (Opus), start?, end?, fold_down?: stereo, mode?: offline_without_external, without_external?: false}", has_tracks, |e, p| {
            // On the command's thread (`transit-cli`, a script, automation): the job to completion.
            let (job, left_out) = bounce_stems_job(e, p)?;
            let silent = job.silent_stems().to_vec();
            let (files, issues) = job.run()?;
            Ok(with_silent_stems(e, stems_reply(&files, &issues, &left_out), &silent))
        }),
        cmd!(noundo "file.bounce_consolidated", "Consolidated Stems from Session Start...", [], None, "{dir, format?: wav|aiff|flac|opus, bit_depth?: 16|24|32f, bitrate?: kb/s (Opus), fold_down?: stereo, mode?: offline_without_external, without_external?: false} — full-length track stems, one MIDI file per MIDI track and a tempo-only MIDI file", has_tracks, |e, p| {
            let job = bounce_consolidated_job(e, p)?;
            let left_out = super::external_instrument::external_in_consolidated(e.session());
            let seconds = e.session().sample_rate.seconds(job.range().len());
            let dir = job.dir().to_string_lossy().into_owned();
            let done = job.run()?;
            let files: Vec<String> = done.files.iter().map(|p| p.to_string_lossy().into_owned()).collect();
            let midi_files: Vec<String> = done.midi_files.iter().map(|p| p.to_string_lossy().into_owned()).collect();
            let mut reply = json!({"dir": dir, "seconds": seconds, "files": files, "midi_files": midi_files, "tempo_file": done.tempo_file.to_string_lossy(), "left_out": left_out});
            if let Some(notice) = done.notice {
                reply["notice"] = json!(notice);
            }
            Ok(crate::io::offline_render::with_entries(reply, &done.plugin_issues))
        }),
        cmd!(noundo "file.bounce_paths", "Export Stems by Output Path...", [], None, "{dir, paths?: [output path name | main] | all (default: every routed path), format?: wav|aiff|flac|opus, bit_depth?: 16|24|32f, bitrate?: kb/s (Opus), start?, end?, normalize?: false|true|joint|each, dither?: true, mode?: offline_without_external, without_external?: false}", has_tracks, bounce_paths),
        cmd!(noundo "file.export_midi", "MIDI...", ["File", "Export"], None, "{path, tracks?}", always, |e, p| {
            let path = str_param(p, "path").ok_or_else(|| bad("file.export_midi", "`path` required"))?.to_string();
            let only = if p.get("tracks").is_some() || p.get("track").is_some() { Some(tracks_param(e, "file.export_midi", p)?) } else { None };
            let bytes = crate::io::export_midi(e, only.as_deref())?;
            crate::io::write_file(&path, &bytes)?;
            let mut reply = json!({"path": path, "bytes": bytes.len()});
            if let Some(notice) = crate::io::export_marker_notice(e.session(), false) {
                reply["notice"] = json!(notice);
            }
            Ok(reply)
        }),
        cmd!(noundo "file.export_dawproject", "DAWproject...", ["File", "Export"], None, "{path, replace?: false} — tracks, mixer, note clips and MIDI expression, tempo and meter, markers, and full-length WAV stems for audible audio/instrument tracks; External Instrument audio is left out and named", always, |e, p| {
            // On the command's thread (`transit-cli`, a script, automation): the job to completion.
            let done = export_dawproject_job(e, p)?.run()?;
            Ok(dawproject_reply(e, &done))
        }),
        cmd!(noundo "file.export_session_text", "Session Info as Text...", ["File", "Export"], None, "{path?}", always, |e, p| {
            let text = crate::inspect::session_text(e);
            if let Some(path) = str_param(p, "path") {
                crate::io::write_file(path, text.as_bytes())?;
            }
            Ok(json!({"text": text}))
        }),
        cmd!(noundo "file.export_clips", "Export Clips as Files...", [], Some("Cmd+Shift+K"), "{dir, clips?, format?: wav|aiff|flac|opus, bit_depth?: 16|24|32f (default 24), bitrate?: kb/s (Opus)}", always, |e, p| {
            let dir = str_param(p, "dir").ok_or_else(|| bad("file.export_clips", "`dir` required"))?.to_string();
            let ids = clip_ids_param(e, p);
            if ids.is_empty() {
                return Err(bad("file.export_clips", "no clips selected"));
            }
            for (t, c) in ids.iter().filter_map(|id| e.session().find_clip(*id)) {
                let channels = e.session().track(t).map_or(1, |x| x.channels());
                crate::io::refuse_longer(e.session(), "file.export_clips", &c.name, "export", c.length, crate::io::render_limit(channels))?;
            }
            let format_name = str_param(p, "format").unwrap_or("wav");
            let format = transit_audio_io::encode_format_for(format_name)
                .ok_or_else(|| bad("file.export_clips", format!("cannot write `{format_name}` files (supported: {})", transit_audio_io::ENCODE_EXTENSIONS)))?;
            let opts = transit_audio_io::EncodeOptions { dither: bool_or(p, "dither", false), ..encode_options(e, "file.export_clips", p, format)? };
            let n = crate::io::export_clips(e, &ids, &dir, &opts)?;
            Ok(json!({"written": n, "dir": dir}))
        }),
        cmd!(noundo "file.export_selected_tracks_as_session", "Selected Tracks as New Session...", ["File", "Export"], None, "{path, tracks?, replace?: false}", has_selection, |e, p| {
            let path = str_param(p, "path").ok_or_else(|| bad("file.export_selected_tracks_as_session", "`path` required"))?.to_string();
            refuse_replacing(e, "file.export_selected_tracks_as_session", &crate::io::session_file(&path), p)?;
            let keep = tracks_required(e, "file.export_selected_tracks_as_session", p)?;
            let mut s = e.session().clone();
            s.tracks.retain(|t| keep.contains(&t.id) || t.kind == transit_model::TrackKind::Master);
            // A new session is another document, with an identity of its own (O.4.6).
            s.id = None;
            crate::io::give_identity(&mut s);
            let mut tmp = crate::Engine::new(s);
            crate::io::save_session(&mut tmp, &path)?;
            Ok(json!({"path": path}))
        }),
        cmd!(noundo "file.export_sibelius", "Sibelius...", ["File", "Export"], None, "{path, tracks?} — MIDI tracks as MusicXML (.musicxml)", always, |e, p| {
            write_score(e, p, "file.export_sibelius", false)
        }),
        cmd!(noundo "file.send_to_sibelius", "Sibelius", ["File", "Send To..."], None, "{path?, tracks?} — writes MusicXML for a notation program (to the temp folder when no `path`)", always, |e, p| {
            write_score(e, p, "file.send_to_sibelius", false)
        }),
        cmd!(noundo "file.print_score", "Print Score...", ["File"], Some("Cmd+P"), "{path?, tracks?} — engraves the MIDI tracks as a printable SVG page", always, |e, p| {
            write_score(e, p, "file.print_score", true)
        }),
        cmd!(
            "file.score_setup",
            "Score Setup...",
            ["File"],
            None,
            "{title?, composer?, bars_per_system?: 1..16, show_track_names?: bool} — returns the current setup",
            always,
            |e, p| {
                let mut setup = crate::score::ScoreSetup::from_session(e.session());
                if let Some(t) = str_param(p, "title") {
                    setup.title = t.to_string();
                }
                if let Some(c) = str_param(p, "composer") {
                    setup.composer = c.to_string();
                }
                if let Some(b) = p.get("bars_per_system").and_then(serde_json::Value::as_f64) {
                    setup.bars_per_system = if b.is_finite() { b.clamp(1.0, 16.0) as u32 } else { 4 };
                }
                if let Some(b) = p.get("show_track_names").and_then(serde_json::Value::as_bool) {
                    setup.show_track_names = b;
                }
                setup.store(e.session_mut());
                Ok(
                    json!({"title": setup.title, "composer": setup.composer, "bars_per_system": setup.bars_per_system, "show_track_names": setup.show_track_names}),
                )
            }
        ),
        cmd!(noundo "file.export_clip_groups", "Export Clip Groups...", [], None, "{path, clips?} — writes a .tclips clip group file with its audio (the extension is added when the path has none)", always, |e, p| {
            let path = str_param(p, "path").ok_or_else(|| bad("file.export_clip_groups", "`path` required"))?.to_string();
            let ids = clip_ids_param(e, p);
            let n = crate::clip_group_file::export(e, &ids, &path)?;
            Ok(json!({"path": path, "clips": n}))
        }),
        cmd!("file.import_clip_groups", "Clip Groups...", ["File", "Import"], None, "{path, track?: first target track, at?}", always, |e, p| {
            let id = "file.import_clip_groups";
            let path = str_param(p, "path").ok_or_else(|| bad(id, "`path` required"))?.to_string();
            let at = position_param(e, id, p, "at")?.unwrap_or(e.session().edit.selection.start).max(0);
            let first = tracks_param(e, id, p)?.first().copied();
            let imported = crate::clip_group_file::import(e, &path, first, at)?;
            e.session_mut().edit.selected_clips.clone_from(&imported.clips);
            Ok(json!({"clips": imported.clips.iter().map(|c| c.0).collect::<Vec<_>>()}))
        }),
        cmd!(noundo "app.quit", "Quit", [], Some("Cmd+Q"), "{}", always, |_, _| Ok(json!({"quit": true}))),
    ]
}

/// Writing a session over an existing file needs `replace: true` (see `io::replaces`).
pub(super) fn refuse_replacing(e: &Engine, id: &str, file: &std::path::Path, p: &Value) -> Result<()> {
    // First, so a path outside the write root is refused as such and never reported as existing.
    crate::file_access::check_write(file).map_err(EngineError::Io)?;
    if crate::io::replaces(e, id, file) && !bool_or(p, "replace", false) {
        return Err(bad(id, format!("{} already exists: pass `replace: true` to replace it", file.display())));
    }
    Ok(())
}

fn new_session(e: &mut Engine, p: &Value) -> Result<Value> {
    let name = str_param(p, "name").unwrap_or("Untitled").to_string();
    let sr =
        SampleRate::new(i64_or(p, "sample_rate", 48_000).clamp(0, i64::from(u32::MAX)) as u32).map_err(|err| bad("session.new", err.to_string()))?;
    let mut s = if str_param(p, "template") == Some("demo") { crate::demo::demo_session() } else { Session::new(name.clone(), sr) };
    s.name = name;
    if let Some(b) = p.get("bit_depth") {
        s.bit_depth = match b.to_string().trim_matches('"') {
            "16" => transit_model::BitDepthSetting::Int16,
            "32" | "32f" => transit_model::BitDepthSetting::Float32,
            _ => transit_model::BitDepthSetting::Int24,
        };
    }
    e.replace_session(s);
    e.path = None;
    Ok(json!({"name": e.session().name, "sample_rate": e.session().sample_rate.hz()}))
}

fn import_audio(e: &mut Engine, p: &Value) -> Result<Value> {
    let mut paths: Vec<String> =
        p.get("paths").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    if let Some(one) = str_param(p, "path") {
        paths.push(one.to_string());
    }
    if paths.is_empty() {
        return Err(bad("file.import_audio", "`path` or `paths` required"));
    }
    let at = position_param(e, "file.import_audio", p, "at")?.unwrap_or(0).max(0);
    let target = import_audio_target(e, p)?;
    let name = str_param(p, "name").map(str::trim).filter(|n| !n.is_empty());
    if name.is_some() && paths.len() > 1 {
        return Err(bad("file.import_audio", "`name` names one clip, so it needs exactly one path"));
    }
    let mut out = Vec::new();
    for path in &paths {
        let bytes = crate::io::read_file(path)?;
        let file = std::path::Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or("Audio").to_string();
        let prepared = crate::io::prepare_audio_bytes(
            &file,
            &bytes,
            Some(path.as_str()),
            crate::io::ImportRate::Session(e.session().sample_rate.hz()),
            &mut |_| true,
        )?;
        out.push(crate::io::place_prepared(e, prepared, target, at, name)?);
    }
    Ok(json!({"imported": out}))
}

fn prepare_import(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "file.prepare_import";
    let path = str_param(p, "path").filter(|x| !x.is_empty()).ok_or_else(|| bad(CMD, "`path` required"))?;
    let rate = match p.get("rate") {
        None => crate::io::ImportRate::Session(e.session().sample_rate.hz()),
        Some(Value::String(v)) if v == "native" => crate::io::ImportRate::Native,
        Some(v) => v
            .as_u64()
            .and_then(|r| u32::try_from(r).ok())
            .filter(|r| (1_000..=768_000).contains(r))
            .map(crate::io::ImportRate::Session)
            .ok_or_else(|| bad(CMD, "`rate` must be native or 1000-768000 Hz"))?,
    };
    // The roots are checked here too, so a refusal comes back now rather than as a failed job.
    crate::file_access::check_read(path).map_err(EngineError::Io)?;
    let id = e.imports.prepare_with_rate(path, rate);
    Ok(json!({"id": id}))
}

fn import_progress(e: &mut Engine, p: &Value) -> Result<Value> {
    match p.get("id") {
        None => Ok(json!({"imports": e.imports.all()})),
        Some(v) => {
            let id = v.as_u64().ok_or_else(|| bad("file.import_progress", "`id` must be a number"))?;
            e.imports.progress(id).ok_or_else(|| bad("file.import_progress", format!("no import {id}")))
        }
    }
}

/// Place a prepared import: a new source and a clip, as one undo step "Import <name>". The
/// staging entry stays when the commit is refused (a missing or non-audio track), so it can be
/// committed elsewhere or canceled.
fn commit_import(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "file.commit_import";
    let id = p.get("id").and_then(Value::as_u64).ok_or_else(|| bad(CMD, "`id` required (from file.prepare_import)"))?;
    e.imports.ready(id)?;
    let track = track_param(e, CMD, p, "track")?;
    if let Some(t) = track.and_then(|t| e.session().track(t)).filter(|t| t.kind != TrackKind::Audio) {
        return Err(bad(CMD, format!("{} is not an audio track", t.name)));
    }
    let at = position_param(e, CMD, p, "at")?.unwrap_or(0).max(0);
    let name = str_param(p, "name").map(str::trim).filter(|n| !n.is_empty());
    let session_rate = e.session().sample_rate.hz();
    if let Some(rate) = e.imports.prepared_rate(id).filter(|r| *r != session_rate) {
        return Err(bad(CMD, format!("prepared at {rate} Hz; the session is now {session_rate} Hz: re-import")));
    }
    let before = e.session_arc();
    // Read, not taken: a refused placement (a locked clip there, #819) leaves the job staged.
    let prepared = e.imports.peek(id)?;
    let file = prepared.name.clone();
    let path = prepared.path.clone();
    let r = crate::io::place_prepared(e, prepared, track, at, name)?;
    // The checks after every edit run now, before the job is taken and the undo step and journal
    // line are written: a refusal by them (a frozen track) leaves the job staged (#819).
    e.validate_now(CMD, &before)?;
    e.imports.take(id)?;
    let shown = name.unwrap_or(&file);
    let stem = std::path::Path::new(shown).file_stem().and_then(|x| x.to_str()).unwrap_or(shown);
    e.push_undo(&format!("Import {stem}"), before);
    // Journal what a replay can run: the same import by path, onto the track it landed on.
    if let Some(path) = path {
        let mut j = json!({"path": path, "at": at});
        // A track the commit made is made again on replay; only a track it was given is named.
        if let Some(t) = track {
            j["track"] = json!(t);
        }
        if let Some(n) = name {
            j["name"] = json!(n);
        }
        e.journal.push(("file.import_audio".into(), j));
    }
    Ok(r)
}

/// Destination for `file.import_audio`: an explicit `track` wins; otherwise `new_tracks`
/// (default true) creates a new track per file, and `new_tracks: false` uses the selected
/// audio track or errors when none is selected.
fn import_audio_target(e: &Engine, p: &Value) -> Result<Option<TrackId>> {
    if let Some(t) = track_param(e, "file.import_audio", p, "track")? {
        // As `file.commit_import`: audio never lands on a MIDI, instrument or other track.
        if let Some(tr) = e.session().track(t).filter(|tr| tr.kind != TrackKind::Audio) {
            return Err(bad("file.import_audio", format!("{} is not an audio track", tr.name)));
        }
        return Ok(Some(t));
    }
    if bool_or(p, "new_tracks", true) {
        return Ok(None);
    }
    let s = e.session();
    let selected = s.edit.selected_tracks.iter().find_map(|id| s.track(*id).filter(|t| t.kind == TrackKind::Audio).map(|t| t.id));
    selected.map(Some).ok_or_else(|| bad("file.import_audio", "`new_tracks: false` needs `track` or a selected audio track"))
}

/// `source` omitted or `main` is the main mix. Any other name is a bus, and an unknown bus is an error.
fn bounce_bus(e: &Engine, p: &Value) -> Result<Option<transit_model::BusId>> {
    let Some(name) = str_param(p, "source").map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if name.eq_ignore_ascii_case("main") {
        return Ok(None);
    }
    e.session().bus_by_name(name).map(|b| Some(b.id)).ok_or_else(|| bad("file.bounce_mix", format!("unknown bus `{name}`")))
}

/// The encoding a bounce command asks for in `format`: `bit_depth` (16, 24 or 32f, default 24) and
/// `dither` (default on) for the lossless formats, `bitrate` in kb/s for Opus (default 160; Opus
/// takes 6 to 510), and the session's name as the title tag.
pub(crate) fn encode_options(e: &Engine, id: &str, p: &Value, format: transit_audio_io::FileFormat) -> Result<transit_audio_io::EncodeOptions> {
    let bit_depth = match p.get("bit_depth").map(|b| b.to_string().trim_matches('"').to_string()).as_deref() {
        Some("16") => transit_audio_io::BitDepth::Int16,
        Some("32") | Some("32f") => transit_audio_io::BitDepth::Float32,
        _ => transit_audio_io::BitDepth::Int24,
    };
    let bitrate_kbps = match p.get("bitrate") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let k = v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().trim_end_matches("kbps").trim_end_matches("k").trim().parse().ok()));
            match k.and_then(|k| u16::try_from(k).ok()).filter(|k| (6..=510).contains(k)) {
                Some(k) => Some(k),
                None => return Err(bad(id, format!("`bitrate` is in kb/s, 6 to 510 (the dialog offers 96, 128, 160, 192, 256), not {v}"))),
            }
        }
    };
    let name = e.session().name.trim();
    Ok(transit_audio_io::EncodeOptions {
        format,
        bit_depth,
        dither: bool_or(p, "dither", true),
        bwf: None,
        bitrate_kbps,
        title: (!name.is_empty()).then(|| name.to_string()),
    })
}

/// `fold_down: "stereo"` bounces an ITU stereo fold-down of a surround mix.
fn fold_down_param(p: &Value, id: &str) -> Result<bool> {
    match str_param(p, "fold_down").map(str::trim) {
        None | Some("") | Some("none") => Ok(false),
        Some(f) if f.eq_ignore_ascii_case("stereo") => Ok(true),
        Some(f) => Err(bad(id, format!("unknown fold_down `{f}` (use \"stereo\")"))),
    }
}

fn bounce(e: &mut Engine, p: &Value) -> Result<Value> {
    if super::realtime_render::mode_param("file.bounce_mix", p)? == super::realtime_render::RenderMode::Realtime {
        return super::realtime_render::realtime(e, p);
    }
    let mut job = bounce_job(e, p)?;
    let left_out = super::external_instrument::external_in_render(e.session());
    let (path, seconds) = (job.path().to_string_lossy().into_owned(), e.session().sample_rate.seconds(job.range().len()));
    // On the command's thread, waiting for the plug-in main thread between polls (ADR 0018 E.2).
    let (done, issues) = job.run_until(&|| false)?;
    // ADR 0064, 7.5: one entry per hosted MIDI effect stage that was silent for part of the render.
    let silent: Vec<String> = job.silent_midi_effects().iter().map(|st| super::silent_stage_entry(e.session(), st)).collect();
    let issues: Vec<String> = issues.iter().map(|x| crate::io::issue_entry(e.session(), x)).collect();
    let mut out = json!({
        "path": path,
        "bytes": done.bytes,
        "seconds": seconds,
        "peak_db": done.peak_db,
        "lufs": done.lufs,
        "true_peak_db": done.true_peak_db,
        "left_out": left_out,
    });
    // Only when there is something to report: otherwise the result is the object it always was.
    if !silent.is_empty() {
        out["silent_midi_effects"] = json!(silent);
    }
    // ADR 0018 E.4: the hosted inserts and instruments, likewise.
    if !issues.is_empty() {
        out["plugin_issues"] = json!(issues);
    }
    Ok(out)
}

/// The bounce `file.bounce_mix` runs for `p`, not rendered yet.
pub fn bounce_job(e: &Engine, p: &Value) -> Result<crate::io::Bounce> {
    let path = str_param(p, "path").ok_or_else(|| bad("file.bounce_mix", "`path` required"))?.to_string();
    super::external_instrument::render_guard(e, "file.bounce_mix", p)?;
    let r = range_param(e, "file.bounce_mix", p)?;
    let r = if r.is_empty() { crate::io::default_render_range(e.session()) } else { r };
    let ext = std::path::Path::new(&path).extension().and_then(|x| x.to_str()).unwrap_or("wav").to_ascii_lowercase();
    let format_name = str_param(p, "format").unwrap_or(ext.as_str());
    let format = transit_audio_io::encode_format_for(format_name)
        .ok_or_else(|| bad("file.bounce_mix", format!("cannot write `{format_name}` files (supported: {})", transit_audio_io::ENCODE_EXTENSIONS)))?;
    let opts = encode_options(e, "file.bounce_mix", p, format)?;
    let normalize = bool_or(p, "normalize", false);
    let fold = fold_down_param(p, "file.bounce_mix")?;
    let bus = bounce_bus(e, p)?;
    crate::io::Bounce::with_options(
        e.session_arc(),
        std::path::Path::new(&path),
        r,
        &opts,
        crate::io::BounceOptions { bus, normalize, fold_stereo: fold },
    )
}

/// `file.bounce_paths`: one file per output path, in one pass.
fn bounce_paths(e: &mut Engine, p: &Value) -> Result<Value> {
    let job = bounce_paths_job(e, p)?;
    let left_out = super::external_instrument::external_in_render(e.session());
    let seconds = e.session().sample_rate.seconds(job.range().len());
    let dir = job.dir().to_string_lossy().into_owned();
    let done = job.run()?;
    let files: Vec<Value> = done
        .stems
        .iter()
        .map(|s| {
            json!({
                "path": s.path,
                "file": s.file.to_string_lossy(),
                "bytes": s.bytes,
                "channels": s.channels,
                "peak_db": s.peak_db,
                "routed": s.routed,
                "empty": s.empty,
            })
        })
        .collect();
    let empty: Vec<&str> = done.stems.iter().filter(|s| s.empty).map(|s| s.path.as_str()).collect();
    let reply = json!({"dir": dir, "seconds": seconds, "files": files, "empty": empty, "joint_gain_db": done.joint_gain_db, "left_out": left_out});
    Ok(crate::io::offline_render::with_entries(reply, &done.plugin_issues))
}

/// The Export Stems job `file.bounce_stems` runs for `p`, not rendered yet, and the External
/// Instrument tracks it leaves out (ADR 0018 G.2: the studio steps it per frame; the command form
/// runs it to completion).
pub fn bounce_stems_job(e: &Engine, p: &Value) -> Result<(crate::io::StemsJob, Vec<String>)> {
    let dir = str_param(p, "dir").ok_or_else(|| bad("file.bounce_stems", "`dir` required"))?.to_string();
    let left_out = super::external_instrument::render_guard(e, "file.bounce_stems", p)?;
    let r = range_param(e, "file.bounce_stems", p)?;
    let r = if r.is_empty() { crate::io::default_render_range(e.session()) } else { r };
    let format = match str_param(p, "format") {
        Some("aiff") | Some("aif") => transit_audio_io::FileFormat::Aiff,
        Some("flac") => transit_audio_io::FileFormat::Flac,
        Some("opus") => transit_audio_io::FileFormat::Opus,
        _ => transit_audio_io::FileFormat::Wav,
    };
    let opts = transit_audio_io::EncodeOptions { dither: true, ..encode_options(e, "file.bounce_stems", p, format)? };
    let fold = fold_down_param(p, "file.bounce_stems")?;
    Ok((crate::io::StemsJob::new(e, &dir, r, &opts, fold)?, left_out))
}

/// `file.bounce_stems`'s reply: the files, what was left out and (only when there is any) the
/// plug-in report (ADR 0018 E.4).
pub fn stems_reply(files: &[String], issues: &[String], left_out: &[String]) -> Value {
    let mut out = json!({"files": files, "left_out": left_out});
    if !issues.is_empty() {
        out["plugin_issues"] = json!(issues);
    }
    out
}

/// The DAWproject export `file.export_dawproject` runs for `p`, not rendered yet (the studio steps
/// it per frame; the command form runs it to completion).
pub fn export_dawproject_job(e: &Engine, p: &Value) -> Result<crate::io::DawprojectJob> {
    let requested = str_param(p, "path").ok_or_else(|| bad("file.export_dawproject", "`path` required"))?;
    let path = crate::io::dawproject_file(requested);
    refuse_replacing(e, "file.export_dawproject", &path, p)?;
    crate::io::DawprojectJob::new(e, &path.to_string_lossy())
}

/// `reply` of a finished stem export with what is said of the stems a muted group, VCA or aux left silent
/// (#942): its `notice`, after any other the reply has, and every such stem with its cause in
/// `silent_stems`. Unchanged when there is none.
fn with_silent_stems(e: &mut Engine, mut reply: Value, silent: &[crate::silent_stem_notice::SilentStem]) -> Value {
    let Some(said) = e.say_silent_stems(silent) else { return reply };
    let notice = match reply["notice"].as_str() {
        Some(other) => format!("{other} {said}"),
        None => said,
    };
    reply["notice"] = json!(notice);
    reply["silent_stems"] = silent.iter().map(|x| format!("{}: {}", x.name, x.why)).collect();
    reply
}

/// `file.export_dawproject`'s reply to a finished export, its silent stems said ([`Engine::say_silent_stems`]).
pub fn dawproject_reply(e: &mut Engine, r: &crate::io::DawprojectReport) -> Value {
    let mut reply = json!({"path": r.path, "tracks": r.tracks, "clips": r.clips, "stems": r.stems, "notes": r.notes, "left_out": r.left_out});
    if let Some(notice) = &r.notice {
        reply["notice"] = json!(notice);
    }
    with_silent_stems(e, reply, &r.silent_stems)
}

/// The consolidated export `file.bounce_consolidated` runs for `p`, not rendered yet.
pub fn bounce_consolidated_job(e: &Engine, p: &Value) -> Result<crate::io::ConsolidatedBounce> {
    const ID: &str = "file.bounce_consolidated";
    let dir = str_param(p, "dir").ok_or_else(|| bad(ID, "`dir` required"))?.to_string();
    super::external_instrument::consolidated_render_guard(e, p)?;
    let format_name = str_param(p, "format").unwrap_or("wav");
    let format = transit_audio_io::encode_format_for(format_name)
        .ok_or_else(|| bad(ID, format!("cannot write `{format_name}` files (supported: {})", transit_audio_io::ENCODE_EXTENSIONS)))?;
    let opts = encode_options(e, ID, p, format)?;
    let fold = fold_down_param(p, ID)?;
    crate::io::ConsolidatedBounce::new(e.session_arc(), std::path::Path::new(&dir), &opts, fold)
}

/// The bounce `file.bounce_paths` runs for `p`, not rendered yet.
pub fn bounce_paths_job(e: &Engine, p: &Value) -> Result<crate::io::PathBounce> {
    use crate::io::PathNormalize;
    const ID: &str = "file.bounce_paths";
    let dir = str_param(p, "dir").ok_or_else(|| bad(ID, "`dir` required"))?.to_string();
    super::external_instrument::render_guard(e, ID, p)?;
    let r = range_param(e, ID, p)?;
    let r = if r.is_empty() { crate::io::default_render_range(e.session()) } else { r };
    let format_name = str_param(p, "format").unwrap_or("wav");
    let format = transit_audio_io::encode_format_for(format_name)
        .ok_or_else(|| bad(ID, format!("cannot write `{format_name}` files (supported: {})", transit_audio_io::ENCODE_EXTENSIONS)))?;
    let opts = encode_options(e, ID, p, format)?;
    let normalize = match p.get("normalize") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => PathNormalize::Off,
        Some(Value::Bool(true)) => PathNormalize::Joint,
        Some(Value::String(m)) if m.eq_ignore_ascii_case("joint") => PathNormalize::Joint,
        Some(Value::String(m)) if m.eq_ignore_ascii_case("each") => PathNormalize::Each,
        Some(Value::String(m)) if m.eq_ignore_ascii_case("off") || m.is_empty() => PathNormalize::Off,
        Some(other) => return Err(bad(ID, format!("`normalize` is true, false, \"joint\" or \"each\", not {other}"))),
    };
    let paths: Vec<String> = match p.get("paths") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(a)) if a.eq_ignore_ascii_case("all") => Vec::new(),
        Some(Value::Array(a)) => {
            a.iter().map(|v| v.as_str().map(str::to_string).ok_or_else(|| bad(ID, "`paths` holds names"))).collect::<Result<_>>()?
        }
        Some(_) => return Err(bad(ID, "`paths` is a list of output path names, or \"all\"")),
    };
    if matches!(p.get("paths"), Some(Value::Array(a)) if a.is_empty()) {
        return Err(bad(ID, "`paths` is empty: name at least one output path, or use \"all\""));
    }
    crate::io::PathBounce::new(e.session_arc(), e.io_map(), std::path::Path::new(&dir), r, &opts, &paths, normalize)
}

/// Write the score of the chosen MIDI tracks as MusicXML (or SVG when `svg`).
fn write_score(e: &mut Engine, p: &Value, id: &str, svg: bool) -> Result<Value> {
    let tracks = if p.get("tracks").is_some() || p.get("track").is_some() { tracks_param(e, id, p)? } else { Vec::new() };
    let parts = crate::score::layout(e.session(), &tracks).map_err(|why| bad(id, why))?;
    if parts.is_empty() {
        return Err(bad(id, "no MIDI or instrument tracks to notate"));
    }
    let setup = crate::score::ScoreSetup::from_session(e.session());
    let (text, ext) = if svg { (crate::score::svg(&parts, &setup), "svg") } else { (crate::score::musicxml(&parts, &setup), "musicxml") };
    let path = match str_param(p, "path") {
        Some(p) => p.to_string(),
        None => std::env::temp_dir().join(format!("{}.{ext}", crate::io::sanitize_name(&setup.title))).to_string_lossy().to_string(),
    };
    crate::io::write_file(&path, text.as_bytes())?;
    let measures = parts.iter().map(|p| p.measures.len()).max().unwrap_or(0);
    Ok(json!({"path": path, "parts": parts.len(), "measures": measures}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;
    use transit_audio_io::{AudioBuffer, EncodeOptions};
    use transit_model::ChannelFormat;

    fn tone_wav(dir: &std::path::Path, name: &str) -> String {
        let tone: Vec<f32> = (0..4_800).map(|i| (i as f32 * 0.1).sin() * 0.2).collect();
        let buf = AudioBuffer { sample_rate: 48_000, channels: vec![tone] };
        let bytes = transit_audio_io::encode(&buf, &EncodeOptions::default()).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn import_audio_honours_new_tracks() {
        let dir = transit_test_support::TestDir::new("import-new-tracks");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wav = tone_wav(&dir, "tone.wav");

        // Default / new_tracks:true: create a new track even when one is selected.
        let mut e = Engine::default();
        e.execute("track.new", &json!({"count": 1, "name": "Target", "format": "mono"})).unwrap();
        let target = e.session().tracks[0].id;
        e.session_mut().edit.selected_tracks = vec![target];
        e.execute("file.import_audio", &json!({"path": wav, "new_tracks": true})).unwrap();
        assert_eq!(e.session().tracks.len(), 2);
        assert_eq!(e.session().track(target).unwrap().clips().len(), 0);
        assert_eq!(e.session().tracks[1].clips().len(), 1);

        // new_tracks:false with a selected audio track: import onto it.
        let mut e = Engine::default();
        e.execute("track.new", &json!({"count": 1, "name": "Target", "format": "mono"})).unwrap();
        let target = e.session().tracks[0].id;
        e.session_mut().edit.selected_tracks = vec![target];
        e.execute("file.import_audio", &json!({"path": wav, "new_tracks": false})).unwrap();
        assert_eq!(e.session().tracks.len(), 1);
        assert_eq!(e.session().track(target).unwrap().clips().len(), 1);

        // new_tracks:false with no selection and no track: clear error.
        let mut e = Engine::default();
        let err = e.execute("file.import_audio", &json!({"path": wav, "new_tracks": false})).unwrap_err();
        assert!(err.to_string().contains("new_tracks: false"), "{err}");

        // Explicit track wins over new_tracks:true.
        let mut e = Engine::default();
        e.execute("track.new", &json!({"count": 1, "name": "Target", "format": "mono"})).unwrap();
        e.execute("file.import_audio", &json!({"path": wav, "track": "Target", "new_tracks": true})).unwrap();
        assert_eq!(e.session().tracks.len(), 1);
        assert_eq!(e.session().tracks[0].clips().len(), 1);

        // Omitted new_tracks still creates a track on a blank session.
        let mut e = Engine::default();
        e.execute("file.import_audio", &json!({"path": wav})).unwrap();
        assert_eq!(e.session().tracks.len(), 1);
        assert_eq!(e.session().tracks[0].kind, TrackKind::Audio);
        assert_eq!(e.session().tracks[0].format, ChannelFormat::Mono);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn bounce_refuses_formats_it_cannot_write() {
        let mut e = Engine::default();
        let dir = transit_test_support::TestDir::new("bounce-ext");
        assert!(std::fs::create_dir_all(&dir).is_ok());
        for name in ["mix.mp3", "mix.ogg", "mix.xyz"] {
            let path = dir.join(name);
            let err = e.execute("file.bounce_mix", &json!({"path": path.to_string_lossy(), "start": 0, "end": 480})).map(|_| ()).unwrap_err();
            assert!(err.to_string().contains("supported: wav"), "{name}: {err}");
            assert!(!path.exists(), "{name} must not be written");
        }
        let ok = dir.join("mix.flac");
        assert!(e.execute("file.bounce_mix", &json!({"path": ok.to_string_lossy(), "start": 0, "end": 480})).is_ok());
        assert!(std::fs::remove_dir_all(&dir).is_ok());
    }

    #[test]
    fn bounce_source_renders_the_named_bus() {
        let dir = transit_test_support::TestDir::new("bounce-source");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wav = tone_wav(&dir, "tone.wav");
        let mut e = Engine::default();
        e.execute("file.import_audio", &json!({"path": wav})).unwrap();
        let stem = e.session_mut().add_bus("Stem", ChannelFormat::Stereo);
        e.session_mut().add_bus("Empty", ChannelFormat::Stereo);
        let track = e.session().tracks[0].id;
        {
            let tr = e.session_mut().track_mut(track).unwrap();
            let mut send = transit_model::SendSlot::new(transit_model::Route::Bus(stem));
            send.level_db = -12.0;
            tr.mixer.sends[0] = Some(send);
        }
        let bounce = |e: &mut Engine, name: &str, source: Option<&str>| {
            let path = dir.join(name);
            let mut params = json!({"path": path.to_string_lossy(), "start": 0, "end": 4800, "bit_depth": "32f", "dither": false});
            if let Some(source) = source {
                params["source"] = json!(source);
            }
            let value = e.execute("file.bounce_mix", &params).unwrap();
            let peak = value.get("peak_db").and_then(serde_json::Value::as_f64).unwrap_or(0.0);
            (std::fs::read(&path).unwrap(), peak)
        };
        let (main_bytes, main_peak) = bounce(&mut e, "main.wav", None);
        let (named_main, named_peak) = bounce(&mut e, "named-main.wav", Some("main"));
        let (stem_bytes, stem_peak) = bounce(&mut e, "stem.wav", Some("STEM"));
        let (empty_bytes, empty_peak) = bounce(&mut e, "empty.wav", Some("Empty"));
        assert_eq!(main_bytes, named_main);
        assert!((main_peak - named_peak).abs() < 1e-4, "{main_peak} vs {named_peak}");
        assert!(main_peak > -20.0, "{main_peak}");
        assert_ne!(stem_bytes, main_bytes);
        assert!(main_peak - stem_peak > 6.0 && main_peak - stem_peak < 18.0, "main {main_peak} stem {stem_peak}");
        assert_ne!(empty_bytes, main_bytes);
        assert!(empty_peak < -100.0, "{empty_peak}");
        let missing = dir.join("missing.wav");
        let err = e
            .execute("file.bounce_mix", &json!({"path": missing.to_string_lossy(), "source": "NoSuchBus", "start": 0, "end": 4800, "dither": false}))
            .unwrap_err();
        assert!(err.to_string().contains("unknown bus"), "{err}");
        assert!(!missing.exists());
        assert!(std::fs::remove_dir_all(&dir).is_ok());
    }

    fn remove_media(dir: &std::path::Path) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = entry.path();
            if p.is_dir() {
                remove_media(&p);
            } else if p.extension().is_some() && !transit_model::is_session_file(&p) {
                let _ = std::fs::remove_file(&p);
            }
        }
    }

    #[test]
    fn session_open_reports_missing_media() {
        let mut e = crate::demo::demo_engine();
        let dir = transit_test_support::TestDir::new("open-missing");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Gone.transit").to_string_lossy().into_owned();
        e.execute("session.save_as", &json!({"path": path})).unwrap();
        let mut ok = Engine::default();
        assert!(ok.execute("session.open", &json!({"path": path})).unwrap()["missing"].as_array().is_some_and(Vec::is_empty));
        remove_media(&dir);
        let mut r = Engine::default();
        let res = r.execute("session.open", &json!({"path": path})).unwrap();
        assert!(res["missing"].as_array().is_some_and(|m| !m.is_empty()), "{res}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_a_session_without_audio_creates_its_folder() {
        let dir = transit_test_support::TestDir::new("new-folder");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Song").join("Song.transit");
        Engine::default().execute("session.save_as", &json!({"path": path.to_string_lossy()})).unwrap();
        assert!(path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn tone_engine() -> (Engine, u64) {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"count": 1, "name": "Tone", "format": "mono"})).unwrap();
        let track = e.session().tracks[0].id;
        let tone: Vec<f32> = (0..4_800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let buf = AudioBuffer { sample_rate: 48_000, channels: vec![tone] };
        let src = crate::io::add_source(e.session_mut(), "tone", buf, None, transit_audio_io::FileFormat::Wav);
        let id = e.session_mut().new_clip_id();
        assert!(crate::edit::place_clip(e.session_mut(), track, transit_model::Clip::audio(id, "tone", src, 0, 0, 4_800)));
        e.session_mut().edit.selected_tracks = vec![track];
        (e, track.0)
    }

    #[test]
    fn same_named_clips_export_as_separate_files() {
        let (mut e, track) = tone_engine();
        let first = e.session().tracks[0].clips()[0].id;
        let src = e.session().tracks[0].clips()[0].source().unwrap();
        let second = e.session_mut().new_clip_id();
        assert!(crate::edit::place_clip(
            e.session_mut(),
            transit_model::TrackId(track),
            transit_model::Clip::audio(second, "tone", src, 0, 10_000, 4_800)
        ));
        for id in [first, second] {
            e.session_mut().find_clip_mut(id).unwrap().name = "Take".into();
        }
        let dir = transit_test_support::TestDir::new("export-clips");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let n = e.execute("file.export_clips", &json!({"dir": dir.to_string_lossy(), "clips": [first.0, second.0]})).unwrap();
        assert_eq!(n["written"], 2);
        let mut wavs: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        wavs.sort();
        assert_eq!(wavs, vec!["Take-2.wav".to_string(), "Take.wav".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exports_the_selected_clips_and_refuses_an_empty_selection() {
        let mut e = crate::demo::demo_engine();
        let dir = transit_test_support::TestDir::new("clips");
        let p = json!({"dir": dir.to_string_lossy()});
        e.execute("edit.select_none", &json!({})).unwrap();
        assert!(e.execute("file.export_clips", &p).is_err());
        e.execute("edit.select", &json!({"tracks": ["Kick"], "start": {"seconds": 10.0}, "end": {"seconds": 11.0}})).unwrap();
        let r = e.execute("file.export_clips", &p).unwrap();
        let files = std::fs::read_dir(&dir).map_or(0, Iterator::count);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(files >= 1 && r["written"] == files, "{r}, {files} files");
    }

    fn midi_engine() -> Engine {
        use transit_midi::{CtrlEvent, CtrlKind, Note, Sequence};
        use transit_model::{ChannelFormat, Clip, TrackKind};
        let mut s = Session::default();
        let keys = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Keys"));
        let drums = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Drums"));
        let _audio = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Room"));
        let mut keys_seq = Sequence::default();
        keys_seq.notes.push(Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 480 });
        keys_seq.ctrls.push(CtrlEvent { tick: 10, channel: 0, kind: CtrlKind::Cc(7), value: 90 });
        let mut drum_seq = Sequence::default();
        drum_seq.notes.push(Note { pitch: 36, velocity: 110, release_velocity: 64, channel: 9, start: 0, length: 120 });
        drum_seq.ctrls.push(CtrlEvent { tick: 20, channel: 9, kind: CtrlKind::Cc(11), value: 40 });
        let a = s.new_clip_id();
        let b = s.new_clip_id();
        assert!(crate::edit::place_clip(&mut s, keys, Clip::midi(a, "Keys", 0, 48_000, keys_seq)));
        assert!(crate::edit::place_clip(&mut s, drums, Clip::midi(b, "Drums", 0, 48_000, drum_seq)));
        Engine::new(s)
    }

    fn cc_numbers(bytes: &[u8]) -> Vec<(String, u8, i32)> {
        let smf = transit_midi::read_smf(bytes).unwrap();
        let mut out = Vec::new();
        for t in &smf.tracks {
            for c in &t.sequence.ctrls {
                if let transit_midi::CtrlKind::Cc(n) = c.kind {
                    out.push((t.name.clone(), n, c.value));
                }
            }
        }
        out
    }

    #[test]
    fn midi_export_keeps_controllers_and_honours_tracks() {
        let mut e = midi_engine();
        let dir = transit_test_support::TestDir::new("midi-export");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let all = dir.join("all.mid");
        e.execute("file.export_midi", &json!({"path": all.to_string_lossy()})).unwrap();
        let ctrls = cc_numbers(&std::fs::read(&all).unwrap());
        assert!(ctrls.iter().any(|(n, cc, v)| n == "Keys" && *cc == 7 && *v == 90), "{ctrls:?}");
        assert!(ctrls.iter().any(|(n, cc, v)| n == "Drums" && *cc == 11 && *v == 40), "{ctrls:?}");
        assert!(ctrls.iter().all(|(n, _, _)| n != "Room"));

        let keys = dir.join("keys.mid");
        e.execute("file.export_midi", &json!({"path": keys.to_string_lossy(), "tracks": ["Keys"]})).unwrap();
        let ctrls = cc_numbers(&std::fs::read(&keys).unwrap());
        assert_eq!(ctrls.len(), 1, "{ctrls:?}");
        assert_eq!(ctrls[0].0, "Keys");

        let err = e.execute("file.export_midi", &json!({"path": dir.join("nope.mid").to_string_lossy(), "tracks": ["Room"]})).unwrap_err();
        assert!(err.to_string().contains("none of the requested tracks hold MIDI"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_surround_creates_a_matching_track() {
        let channels: Vec<Vec<f32>> = (0..6).map(|ch| vec![0.1 * (ch as f32 + 1.0); 32]).collect();
        let buf = AudioBuffer { sample_rate: 48_000, channels };
        let bytes = transit_audio_io::encode(&buf, &EncodeOptions::default()).unwrap();
        let mut e = Engine::default();
        let v = crate::io::import_audio_bytes(&mut e, "bed.wav", &bytes, None, None, 0).unwrap();
        assert_eq!(v["channels"], 6);
        assert_eq!(e.session().tracks.len(), 1);
        assert_eq!(e.session().tracks[0].format, ChannelFormat::Surround51);
        let src = e.session().sources[0].id;
        let audio = e.session().pool.get(src).unwrap();
        assert_eq!(audio.buffer.channels.len(), 6);
        assert!((audio.buffer.channels[5][0] - 0.6).abs() < 1e-3);

        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Bed", "format": "5.1"})).unwrap();
        let id = e.session().tracks[0].id;
        crate::io::import_audio_bytes(&mut e, "bed.wav", &bytes, None, Some(id), 0).unwrap();
        assert_eq!(e.session().tracks.len(), 1);
        assert_eq!(e.session().tracks[0].format, ChannelFormat::Surround51);
        assert_eq!(e.session().tracks[0].clips().len(), 1);
    }

    #[test]
    fn repeated_consolidate_keeps_distinct_audio_files() {
        let (mut e, track) = tone_engine();
        e.execute("edit.consolidate", &json!({"track": track, "start": 0, "end": 4800})).unwrap();
        let cid = e.session().tracks[0].clips()[0].id;
        e.execute("clip.gain", &json!({"clip": cid.0, "db": -24.0})).unwrap();
        e.execute("edit.consolidate", &json!({"track": track, "start": 0, "end": 4800})).unwrap();
        let consolidated: Vec<_> = e.session().sources.iter().filter(|s| s.name.contains("consolidated")).map(|s| s.path.clone()).collect();
        assert_eq!(consolidated.len(), 2, "{consolidated:?}");
        assert_ne!(consolidated[0], consolidated[1]);

        let dir = transit_test_support::TestDir::new("consolidate");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Tone.transit");
        e.execute("session.save_as", &json!({"path": path.to_string_lossy()})).unwrap();
        let mut opened = Engine::default();
        opened.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
        let files: Vec<_> = opened.session().sources.iter().filter(|s| s.name.contains("consolidated")).map(|s| dir.join(&s.path)).collect();
        assert_eq!(files.len(), 2, "{:?}", opened.session().sources);
        let a = std::fs::read(&files[0]).unwrap();
        let b = std::fs::read(&files[1]).unwrap();
        assert_ne!(a, b, "the second consolidation replaced the first file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_copy_leaves_the_open_session_alone() {
        let (mut e, _) = tone_engine();
        let dir = transit_test_support::TestDir::new("save-copy");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let original = dir.join("Original.transit");
        e.execute("session.save_as", &json!({"path": original.to_string_lossy()})).unwrap();
        e.execute("track.new", &json!({"count": 1, "name": "Extra", "format": "mono"})).unwrap();
        assert!(e.is_dirty());
        let copy_dir = dir.join("copy");
        std::fs::create_dir_all(&copy_dir).unwrap();
        let copy = copy_dir.join("Copy.transit");
        e.execute("session.save_copy", &json!({"path": copy.to_string_lossy()})).unwrap();
        assert_eq!(e.path.as_deref(), Some(original.to_string_lossy().as_ref()));
        assert_eq!(e.session().name, "Original");
        assert!(e.is_dirty());
        assert_eq!(e.session().tracks.len(), 2);

        let mut from_original = Engine::default();
        from_original.execute("session.open", &json!({"path": original.to_string_lossy()})).unwrap();
        assert_eq!(from_original.session().tracks.len(), 1);
        let mut from_copy = Engine::default();
        from_copy.execute("session.open", &json!({"path": copy.to_string_lossy()})).unwrap();
        assert_eq!(from_copy.session().tracks.len(), 2);
        assert!(from_copy.session().track_by_name("Extra").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
