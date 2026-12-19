//! Helpers shared by the newer command modules: settings kept in `EditState.flags`/`values`,
//! per-track settings, target playlists, clip-gain envelopes and stretch rendering.

use super::*;
use serde_json::json;
use transit_audio_io::{AudioBuffer, FileFormat};
use transit_model::{Clip, ClipContent, EditState, Session, SourceId, TrackId};
use transit_time::Samples;

/// Toggle (or set from `value`) a flag in `edit.flags`; returns the new state.
pub fn toggle_flag(e: &mut Engine, p: &Value, id: &str) -> Result<Value> {
    let s = e.session_mut();
    let on = p.get("value").and_then(Value::as_bool).unwrap_or(!s.edit.flag(id));
    s.edit.set_flag(id, on);
    Ok(json!({"flag": id, "value": on}))
}

/// Turn `id` on and every other flag of `group` off (radio-style menu items).
pub fn exclusive_flag(e: &mut Engine, id: &str, group: &[&str]) -> Result<Value> {
    let s = e.session_mut();
    for g in group {
        s.edit.set_flag(g, false);
    }
    s.edit.set_flag(id, true);
    Ok(json!({"flag": id, "value": true}))
}

/// String settings live in `edit.flags` as `key=value` (one per key).
pub fn set_text(edit: &mut EditState, key: &str, value: Option<&str>) {
    let prefix = format!("{key}=");
    edit.flags.retain(|f| !f.starts_with(&prefix));
    if let Some(v) = value.map(str::trim).filter(|v| !v.is_empty()) {
        let v: String = v.chars().take(200).collect();
        edit.flags.insert(format!("{prefix}{v}"));
    }
}

pub fn text(edit: &EditState, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    edit.flags.iter().find_map(|f| f.strip_prefix(&prefix).map(str::to_string))
}

/// All `values` whose key starts with `prefix`, as a JSON object (prefix stripped).
pub fn values_with_prefix(edit: &EditState, prefix: &str) -> Value {
    let m: serde_json::Map<String, Value> =
        edit.values.iter().filter_map(|(k, v)| k.strip_prefix(prefix).map(|rest| (rest.to_string(), json!(v)))).collect();
    Value::Object(m)
}

/// Store a finite number from `p[key]` into `values[target]`, clamped. Returns whether it was given.
pub fn store_value(edit: &mut EditState, p: &Value, key: &str, target: &str, lo: f64, hi: f64) -> bool {
    match p.get(key).and_then(Value::as_f64).filter(|v| v.is_finite()) {
        Some(v) => {
            edit.values.insert(target.to_string(), v.clamp(lo, hi));
            true
        }
        None => false,
    }
}

/// Key for a per-track value, e.g. `rtp.12.velocity`.
pub fn track_key(prefix: &str, t: TrackId, name: &str) -> String {
    format!("{prefix}.{}.{name}", t.0)
}

/// The track's designated target playlist index, if valid.
pub fn target_playlist(s: &Session, t: TrackId) -> Option<usize> {
    let v = s.edit.values.get(&format!("playlist.target.{}", t.0)).copied()?;
    if !v.is_finite() || v < 0.0 {
        return None;
    }
    let i = v as usize;
    s.track(t).filter(|tr| i < tr.playlists.len()).map(|_| i)
}

/// Make `idx` the active playlist, remembering the previous one for Toggle Recent Playlist.
pub fn activate_playlist(s: &mut Session, t: TrackId, idx: usize) -> bool {
    let Some(tr) = s.track_mut(t) else { return false };
    if idx >= tr.playlists.len() || idx == tr.active_playlist {
        return false;
    }
    let prev = tr.active_playlist;
    tr.active_playlist = idx;
    s.edit.values.insert(format!("playlist.recent.{}", t.0), prev as f64);
    true
}

/// Absolute clip gain (static gain + envelope) in dB at `rel` samples from the clip start: the played
/// value, by the shared clip gain evaluator ([`Clip::gain_db_at`], ADR 0058 decision 13).
pub fn clip_db(c: &Clip, rel: Samples) -> f32 {
    c.gain_db_at(rel)
}

/// Replace a clip's gain with an absolute envelope (sorted, deduplicated, clamped).
pub fn set_clip_env(c: &mut Clip, mut pts: Vec<(Samples, f32)>) {
    pts.retain(|(o, v)| *o >= 0 && *o <= c.length && v.is_finite());
    pts.sort_by_key(|p| p.0);
    pts.dedup_by_key(|p| p.0);
    for p in &mut pts {
        p.1 = p.1.clamp(-144.0, 36.0);
    }
    c.gain_db = 0.0;
    let flat = pts.windows(2).all(|w| w.first().map(|a| a.1) == w.get(1).map(|b| b.1));
    if flat {
        c.gain_db = pts.first().map_or(0.0, |p| p.1);
        c.gain_env.clear();
    } else {
        c.gain_env = pts;
    }
}

/// Longest audio we render in one stretch: one hour at the session rate, and no more than
/// `time_stretch` makes.
fn max_render(s: &Session) -> Samples {
    s.sample_rate.samples(3600.0).min(transit_dsp::offline::MAX_OFFLINE_SAMPLES as Samples)
}

/// Render the audio a clip plays, time-stretched (pitch preserved) to `out_len` samples, into a new
/// source. Returns `Ok(None)` for MIDI clips or missing audio.
pub fn render_stretched(s: &mut Session, cmd: &str, c: &Clip, out_len: Samples) -> Result<Option<SourceId>> {
    // Reads the file from `offset` at the clip's start: its callers refuse a re-anchored clip first
    // (ADR 0056 decision 4.4), so the anchor here is 0.
    let ClipContent::Audio { source, offset, .. } = c.content else { return Ok(None) };
    let Some(audio) = s.pool.get(source).cloned() else { return Ok(None) };
    let max = max_render(s);
    if out_len <= 0 || out_len > max {
        let secs = max as f64 / s.sample_rate.as_f64();
        return Err(bad(cmd, format!("the target length must be between 1 sample and {secs:.0} s")));
    }
    let stretch = if c.stretch.is_finite() && c.stretch > 0.0 { c.stretch } else { 1.0 };
    let src_len = ((c.length as f64) / stretch).round().max(1.0);
    let ratio = out_len as f64 / src_len;
    if !(0.1..=10.0).contains(&ratio) {
        return Err(bad(cmd, format!("stretch ratio {ratio:.3} is outside 0.1..10")));
    }
    let a = usize::try_from(offset.max(0)).unwrap_or(0);
    let n = src_len as usize;
    let channels = audio.buffer.channels.len();
    // Channel `ch`'s samples as the clip plays them, read through `get(ch, frame)`.
    let read = |get: &mut dyn FnMut(usize, usize) -> Option<f32>| -> Vec<Vec<f32>> {
        (0..channels)
            .map(|ch| {
                if c.looping.is_some() {
                    // A looped clip plays its cycles: read the file the way playback does (ADR 0019).
                    return (0..n)
                        .map(|i| {
                            // Clip time wraps in the loop; the file is read at 1 / stretch, as playback does.
                            let rel = c.content_pos((i as f64 * stretch).round() as Samples);
                            let at = offset.saturating_add((rel as f64 / stretch).round() as Samples);
                            usize::try_from(at).ok().and_then(|at| get(ch, at)).unwrap_or(0.0)
                        })
                        .collect();
                }
                (0..n).map(|i| get(ch, a.saturating_add(i)).unwrap_or(0.0)).collect()
            })
            .collect()
    };
    // A disk-backed source is read from its file here, off the audio thread (ADR 0035); a file
    // that cannot be opened or read refuses the render rather than stretch silence (#523).
    let ch = match &audio.disk {
        Some(d) => {
            let name = s.sources.iter().find(|m| m.id == source).map_or_else(|| c.name.clone(), |m| m.name.clone());
            let reads = crate::io::DiskReads::refuse_one(cmd, &name, d)?;
            let ch = d.with_sync(read);
            reads.verify(cmd)?;
            ch
        }
        None => read(&mut |ch, x| audio.buffer.channels.get(ch).and_then(|v| v.get(x)).copied()),
    };
    let sr = s.sample_rate;
    let mut out = transit_dsp::offline::time_stretch(&ch, ratio, sr.as_f64() as f32);
    let want = usize::try_from(out_len).unwrap_or(0);
    for o in &mut out {
        o.resize(want, 0.0);
    }
    let buf = AudioBuffer { sample_rate: sr.hz(), channels: out };
    Ok(Some(crate::io::add_source(s, &format!("{}-TCE", c.name), buf, None, FileFormat::Wav)))
}

/// Replace clip `old` on track `t` with `new` (overwriting whatever `new` covers). Refused, with
/// `old` kept, when another clip under `new` is locked ([`crate::edit::locked_destination`]).
pub fn replace_clip(s: &mut Session, t: TrackId, old: transit_model::ClipId, new: Clip) -> std::result::Result<(), crate::edit::LockedDestination> {
    let mut kept = Vec::new();
    if let Some(pl) = s.track_mut(t).and_then(|tr| tr.playlist_mut()) {
        let (gone, stay) = std::mem::take(&mut pl.clips).into_iter().partition(|c| c.id == old);
        (kept, pl.clips) = (gone, stay);
    }
    crate::edit::try_place_clip(s, t, new).inspect_err(|_| {
        if let Some(pl) = s.track_mut(t).and_then(|tr| tr.playlist_mut()) {
            pl.clips.append(&mut kept);
            pl.sort();
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A replacement that would land on a locked neighbor (#819) is refused and the old clip stays.
    #[test]
    fn a_replacement_over_a_locked_clip_keeps_the_old_clip() {
        use transit_model::{ChannelFormat, SourceId, TrackKind};
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
        let (old, locked) = (s.new_clip_id(), s.new_clip_id());
        let mut l = Clip::audio(locked, "L", SourceId(1), 0, 2000, 1000);
        l.time_locked = true;
        s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips = vec![Clip::audio(old, "O", SourceId(1), 0, 0, 1000), l];
        let longer = Clip::audio(s.new_clip_id(), "N", SourceId(2), 0, 0, 2500);
        let why = replace_clip(&mut s, t, old, longer).unwrap_err();
        assert_eq!((why.clip, why.to_string().as_str()), (locked, "Gtr has a locked clip where this would land"));
        let ids: Vec<_> = s.track(t).unwrap().clips().iter().map(|c| (c.id, c.start, c.length)).collect();
        assert_eq!(ids, vec![(old, 0, 1000), (locked, 2000, 1000)]);
        let fits = Clip::audio(s.new_clip_id(), "N", SourceId(2), 0, 0, 2000);
        let new = fits.id;
        replace_clip(&mut s, t, old, fits).unwrap();
        assert_eq!(s.track(t).unwrap().clips().iter().map(|c| c.id).collect::<Vec<_>>(), vec![new, locked]);
    }

    #[test]
    fn text_settings_round_trip() {
        let mut ed = EditState::default();
        set_text(&mut ed, "engine.device", Some("Built-in"));
        set_text(&mut ed, "engine.device", Some("Interface"));
        assert_eq!(text(&ed, "engine.device").as_deref(), Some("Interface"));
        set_text(&mut ed, "engine.device", None);
        assert_eq!(text(&ed, "engine.device"), None);
    }

    /// The envelope the edit commands read is the shared clip gain evaluator (ADR 0058 decision 13,
    /// slice G3): it interpolates in `f64` and rounds once, so a breakpoint reads back exactly its stored
    /// value. Re-pinned from the commands' own `f32` copy (`env_db`), which read the end of a
    /// −144 dB to `f32(0.1)` segment as 0.100006103515625.
    #[test]
    fn envelope_interpolates() {
        let env = [(0, 0.0f32), (100, -10.0)];
        assert_eq!(transit_model::envelope_db(&env, 50), -5.0);
        assert_eq!(transit_model::envelope_db(&[], 50), 0.0);
        assert_eq!(transit_model::envelope_db(&env, 500), -10.0);
        let segment = [(0, -144.0f32), (100, 0.1)];
        assert_eq!(transit_model::envelope_db(&segment, 100), 0.1f32);
        assert_eq!(f64::from(transit_model::envelope_db(&segment, 100)), 0.10000000149011612);
        let mut c = Clip::audio(transit_model::ClipId(1), "c", SourceId(1), 0, 0, 1000);
        c.gain_db = -3.0;
        c.gain_env = segment.to_vec();
        assert_eq!(clip_db(&c, 100), (-3.0f64 + f64::from(0.1f32)) as f32, "the static gain and the envelope summed in f64, rounded once");
    }

    #[test]
    fn stretches_are_no_longer_than_time_stretch_makes() {
        let mut s = Session::default();
        assert_eq!(max_render(&s), s.sample_rate.samples(3600.0));
        s.sample_rate = transit_time::SampleRate::new(96_000).unwrap();
        assert_eq!(max_render(&s), transit_dsp::offline::MAX_OFFLINE_SAMPLES as Samples);
    }
}
