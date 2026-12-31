//! Fixtures of the kept-pass tests: a pass refused through the real placement path with its
//! identity, retained as a kept folder in a test folder. Take files are synthetic, written here;
//! the latch, the identity and the retention time are fixed.

use crate::Engine;
use crate::io::{KeptPass, MidiPass, Recording, Take, place_pass_as};
use crate::kept_pass::{Retention, retain_fixture};
use crate::midi_journal::{Header, Latch, Record, Writer};
use crate::midi_take::Msg;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use transit_model::{PassId, TrackId};

/// The frames of every take, and the end of every pass.
pub(in crate::kept_pass) const FRAMES: i64 = 4_800;
/// The retention time every kept folder records.
pub(in crate::kept_pass) const KEPT_AT: u64 = 1_700_000_000_000;

/// A mono float take of `frames` frames at 48 kHz.
pub(in crate::kept_pass) fn write_take(path: &Path, frames: i64) {
    let n = usize::try_from(frames).unwrap();
    let mut bytes = transit_audio_io::wav_float_header(1, 48_000, n as u64).unwrap();
    bytes.extend((0..n).flat_map(|i| (i as f32 / 10_000.0).to_le_bytes()));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// A journal at `path` for `plan`, with `records` on its `tracks`, as the recorder writes one.
pub(in crate::kept_pass) fn write_journal(path: &Path, plan: &Recording, tracks: Vec<TrackId>, records: &[Record]) {
    let latch = Latch { output_frame: 0, position: 0, device_rate: 48_000, session_rate: 48_000 };
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let _ = std::fs::remove_file(path);
    let mut w = Writer::new(path.to_path_buf());
    w.append(&Header::new(latch, plan, plan.cycle, tracks), records, records.len()).unwrap();
    w.flush().unwrap();
}

/// A note on `track`, from frame 100 to frame 4 000.
pub(in crate::kept_pass) fn note(track: TrackId) -> [Record; 2] {
    let on = Record {
        frame: 100,
        track,
        channel: 0,
        approximate: false,
        msg: Msg::NoteOn { pitch: 60, velocity: 90 },
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press: false,
    };
    [on, Record { frame: 4_000, msg: Msg::NoteOff { pitch: 60, velocity: 0 }, ..on }]
}

/// Every file under `dir`, with its bytes (a folder's own entry with none).
pub(in crate::kept_pass) fn tree(dir: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let path = entry.path();
            if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
                out.insert(path.clone(), None);
                stack.push(path);
            } else {
                out.insert(path.clone(), std::fs::read(&path).ok());
            }
        }
    }
    out
}

/// A further take of the pass, on a track of its own.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::kept_pass) enum Extra {
    None,
    /// A take file that cannot be decoded: kept as an entry without a source.
    Undecodable,
    /// A take file of no frames: nothing to keep.
    Empty,
}

/// How the refused pass is made.
#[derive(Clone, Copy)]
pub(in crate::kept_pass) struct Setup {
    pub pass: PassId,
    pub midi: bool,
    /// The takes are played from their files (a tiny streaming threshold).
    pub disk: bool,
    pub extra: Extra,
    /// The journal's last line is cut off, as a crash leaves it.
    pub truncated: bool,
}

impl Setup {
    pub(in crate::kept_pass) fn new(pass: PassId) -> Setup {
        Setup { pass, midi: true, disk: false, extra: Extra::None, truncated: false }
    }
}

/// A refused pass, tagged and retained.
pub(in crate::kept_pass) struct Kept {
    pub e: Engine,
    pub root: PathBuf,
    pub folder: PathBuf,
    pub plan: Recording,
    pub journal: PathBuf,
    /// The audio track A and the MIDI track M (the pass also recorded on B, deleted before Stop,
    /// which refuses the whole pass).
    pub a: TrackId,
    pub m: TrackId,
    pub kept: KeptPass,
}

/// A pass recorded in `dir` on the audio tracks A and B (and on C for an extra take) and, with
/// MIDI, on the MIDI track M, whose track B was deleted before Stop: refused whole through the
/// placement path, every entry tagged with the identity, and retained under `root`.
pub(in crate::kept_pass) fn refused(dir: &Path, root: &Path, setup: Setup) -> Kept {
    let mut e = Engine::default();
    if setup.disk {
        e.session_mut().edit.values.insert(transit_model::disk::STREAM_MINUTES_KEY.to_string(), 0.001);
    }
    let track = |e: &mut Engine, name: &str, kind: &str| {
        TrackId(e.execute("track.new", &json!({"name": name, "kind": kind, "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap())
    };
    let (a, b, m) = (track(&mut e, "A", "audio"), track(&mut e, "B", "audio"), track(&mut e, "M", "midi"));
    let mut takes = vec![(a, dir.join("Audio Files/A_01.wav")), (b, dir.join("Audio Files/B_01.wav"))];
    for (_, path) in &takes {
        write_take(path, FRAMES);
    }
    if setup.extra != Extra::None {
        let c = track(&mut e, "C", "audio");
        let path = dir.join("Audio Files/C_01.wav");
        match setup.extra {
            Extra::Undecodable => std::fs::write(&path, b"not audio, but a file all the same".repeat(8)).unwrap(),
            _ => write_take(&path, 0),
        }
        takes.push((c, path));
    }
    let journal = dir.join("Audio Files/Song_1.midijournal");
    let plan = Recording {
        rate: 48_000,
        takes: takes.iter().map(|(track, path)| Take::new(*track, path.clone(), 1)).collect(),
        midi_journal: setup.midi.then(|| journal.clone()),
        end: Some(FRAMES),
        count_in: Some(0),
        ..Recording::new(0)
    };
    write_journal(&journal, &plan, vec![m], &note(m));
    if setup.truncated {
        let mut bytes = std::fs::read(&journal).unwrap();
        bytes.extend_from_slice(b"{\"frame\":4100,\"tra");
        std::fs::write(&journal, bytes).unwrap();
    }
    e.execute("track.delete", &json!({"tracks": [b.0]})).unwrap();
    let events = crate::midi_journal::read(&journal).unwrap().events();
    let midi = setup.midi.then(|| MidiPass { shifts: Default::default(), plan: &plan, events: &events, stop: FRAMES, wrap: None, held: &[] });
    let placed = place_pass_as(&mut e, &plan, takes, true, midi, Some(setup.pass));
    assert!(placed.refused.is_some(), "the pass is refused");
    let kept = placed.kept.expect("the refusal says what it tagged");
    let retention = Retention { kept: &kept, kept_at: KEPT_AT, midi_stop: setup.midi.then_some(FRAMES), end: Some(FRAMES), resume: None };
    let folder = retain_fixture(root, e.session(), None, &plan, &retention).unwrap();
    Kept { e, root: root.to_path_buf(), folder, plan, journal, a, m, kept }
}
