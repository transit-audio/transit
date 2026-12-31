//! A pass's identity in the engine (ADR 0039 amendment 2026-12-08, O.4): every initial refusal
//! tags what it lists with the plan's identity, each audio take with its index in the plan as
//! planned and its track; a take the document lists for that identity is found by its index, so a
//! converted take keeps one source through any number of refusals, autosaves, saves and
//! recoveries; a pass is listed once and unlisted by its identity when placed; an older plan
//! without an identity gets one, written to its crash folder first, or keeps the path rule; for a
//! listing that is not consistent, placement and recovery do no work for the pass; and a journal
//! another offer names is never discarded with one of them. Take files and journals are written to temporary folders;
//! nothing opens a device.

use super::*;
use crate::autosave::{Autosaver, Leftover, discard, leftovers, recover};
use crate::io::{Take, UNREADABLE_KEPT};
use transit_model::{PassId, Session, SourceId, UnplacedTake};

const P: PassId = PassId::from_bits(0x5a5a_0000_1111_2222_3333_4444_5555_6666);
const Q: PassId = PassId::from_bits(0x0bad_0000_0000_0000_0000_0000_0000_0007);

/// An empty scratch folder.
fn fresh(name: &str) -> transit_test_support::TestDir {
    let d = transit_test_support::TestDir::new(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A freeze on `t` (what it renders is not read here).
fn freeze(e: &mut Engine, t: TrackId) {
    let frozen = transit_model::Frozen { source: SourceId(999), start: 0, length: 10, hash: 0, revision: 0, latency: 0 };
    e.session_mut().track_mut(t).unwrap().freeze = Some(frozen);
}

/// A mono float take file of `frames` frames at `rate`, as a recorder on an interface at `rate`
/// writes it.
fn write_take_at(path: &Path, frames: usize, rate: u32) {
    let mut bytes = transit_audio_io::wav_float_header(1, rate, frames as u64).unwrap();
    bytes.extend((0..frames).flat_map(|i| (i as f32 / frames as f32 - 0.5).to_le_bytes()));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// A journal at `path` for `plan`'s pass on `m`: its header and `n` note-on records, flushed.
fn write_journal(path: &Path, m: TrackId, plan: &Recording, n: usize) {
    let latch = crate::midi_journal::Latch { output_frame: 10_000, position: plan.start, device_rate: 48_000, session_rate: 48_000 };
    let header = crate::midi_journal::Header::new(latch, plan, None, vec![m]);
    let records: Vec<crate::midi_journal::Record> = (0..n)
        .map(|k| crate::midi_journal::Record {
            frame: 10_000 + 1_000 * k as u64,
            track: m,
            channel: 0,
            approximate: false,
            msg: Msg::NoteOn { pitch: 60, velocity: 90 },
            lead: 0,
            tempo_shift: 0,
            unmapped: false,
            press: false,
        })
        .collect();
    let mut w = crate::midi_journal::Writer::new(path.to_path_buf());
    w.append(&header, &records, records.len()).unwrap();
    w.flush().unwrap();
}

/// The leftover autosave under `root` of `s` (autosaved from the session file `origin`) while the
/// pass of `plan` recorded, as the host writes it.
fn crash(root: &Path, s: &Session, origin: Option<&Path>, plan: &Recording) -> Leftover {
    let before: Vec<PathBuf> = leftovers(root).into_iter().map(|l| l.dir).collect();
    let w = Autosaver::new(root.to_path_buf());
    w.write(std::sync::Arc::new(s.clone()), origin.map(|o| o.display().to_string()), Some(plan.clone()));
    drop(w);
    leftovers(root).into_iter().find(|l| !before.contains(&l.dir)).unwrap()
}

/// One listed entry: its identity, its path, its take (index and track) and whether it has a source.
type Listed = (Option<PassId>, String, Option<(usize, Option<TrackId>)>, bool);

/// Everything `e`'s document lists as kept but not placed.
fn listing(e: &Engine) -> Vec<Listed> {
    e.session()
        .unplaced_takes
        .iter()
        .map(|u| {
            let UnplacedTake::File { path, .. } = u else { panic!("a structured entry: {u}") };
            (u.pass(), path.clone(), u.member(), u.source().is_some())
        })
        .collect()
}

/// The entries `e`'s document lists for `pass`.
fn of_pass(e: &Engine, pass: PassId) -> Vec<Listed> {
    listing(e).into_iter().filter(|l| l.0 == Some(pass)).collect()
}

/// An audio take of `pass` listed with its source: its file, its index and its track.
fn member(pass: PassId, file: &Path, index: usize, track: TrackId) -> Listed {
    (Some(pass), file.display().to_string(), Some((index, Some(track))), true)
}

/// The journal of `pass`, listed.
fn journal_entry(pass: PassId, journal: &Path) -> Listed {
    (Some(pass), journal.display().to_string(), None, false)
}

/// The plan of a pass on `takes`, identified as `pass`, latched at 0 and ending `L` in.
fn plan_of(pass: Option<PassId>, takes: &[(TrackId, &Path)]) -> Recording {
    let takes = takes.iter().map(|(t, p)| Take::new(*t, p.to_path_buf(), 1)).collect();
    Recording { pass_id: pass, takes, ..plan(0, None, L) }
}

/// Live Stop, crash recovery and the keep-whole path for an unusable journal each tag what the
/// refusal lists with the plan's identity: each audio take with its index and track, and the
/// journal it read.
#[test]
fn every_initial_refusal_path_tags_the_pass_with_its_plan_identity() {
    let root = fresh("identity-tags");
    let mut e = Engine::default();
    let (a, m) = (track(&mut e, "A", "audio"), track(&mut e, "M", "midi"));
    freeze(&mut e, m);
    let session = e.session().clone();
    let takes = root.join("Untitled/Audio Files");
    let audio = takes.join("A_01.wav");
    write_take(&audio, L);
    let journal = takes.join("Untitled_1.midijournal");
    let p = Recording { midi_journal: Some(journal.clone()), ..plan_of(Some(P), &[(a, &audio)]) };
    write_journal(&journal, m, &p, 2);
    // Live Stop: a frozen track refuses the pass.
    let events = notes(m, &[0], 1_000);
    let live = place_pass(
        &mut e,
        &p,
        vec![(a, audio.clone())],
        true,
        Some(MidiPass { shifts: Default::default(), plan: &p, events: &events, stop: L, wrap: None, held: &[] }),
    );
    assert!(live.refused.is_some(), "the frozen track refuses the pass");
    assert_eq!(listing(&e), vec![member(P, &audio, 0, a), journal_entry(P, &journal)], "live Stop");
    // Crash recovery of the same pass, in the session before it.
    let left = crash(&root, &session, None, &p);
    assert_eq!(left.pass_id, Some(P), "the offer carries its plan's identity");
    let mut r = Engine::default();
    let rec = recover(&mut r, &left).unwrap();
    assert!(rec.refused.is_some(), "{rec:?}");
    assert_eq!(listing(&r), vec![member(P, &audio, 0, a), journal_entry(P, &journal)], "crash recovery");
    // The keep-whole path: the crash folder's plan names a journal that is gone.
    let root = fresh("identity-tags-unusable");
    let takes = root.join("Untitled/Audio Files");
    let audio = takes.join("A_01.wav");
    write_take(&audio, L);
    let gone = Recording { midi_journal: Some(takes.join("Gone_1.midijournal")), ..plan_of(Some(P), &[(a, &audio)]) };
    let left = crash(&root, &session, None, &gone);
    let mut r = Engine::default();
    let rec = recover(&mut r, &left).unwrap();
    assert!(rec.refused.as_deref().is_some_and(|why| why.contains("its MIDI journal is missing")), "{rec:?}");
    assert_eq!(listing(&r), vec![member(P, &audio, 0, a)], "kept whole, tagged");
}

/// A plan an older build wrote: `pass` is its loop length and it has no identity. It loads and its
/// laps are cut as before; a refusal gets an identity first, written to the crash folder as its
/// `recovered-pass` before anything is tagged, and a second recovery of the folder reuses it; a
/// folder whose `recovered-pass` cannot be read keeps the path behavior, untagged.
#[test]
fn an_older_cycle_plan_with_a_numeric_pass_loads_and_recovers_by_path() {
    let older = r#"{"start":0,"pass":48000,"punch":null,"rate":48000,"takes":[]}"#;
    let read: Recording = serde_json::from_str(older).unwrap();
    assert_eq!((read.pass, read.pass_id), (Some(L), None), "the loop length, no identity");
    // Placed: two laps, as before.
    let mut e = Engine::default();
    let a = track(&mut e, "A", "audio");
    let root = fresh("identity-older-placed");
    let left = crashed(&root, &e.session().clone(), a, None, Some(L), 2 * L);
    assert_eq!(left.pass_id, None);
    let mut r = Engine::default();
    assert!(recover(&mut r, &left).unwrap().refused.is_none());
    assert_eq!(r.session().track(a).unwrap().playlists.iter().map(|p| p.clips.len()).sum::<usize>(), 2, "a clip per lap");
    // Refused: an identity is established in the crash folder first, then tagged.
    let mut e = Engine::default();
    let a = track(&mut e, "A", "audio");
    freeze(&mut e, a);
    let root = fresh("identity-older-refused");
    let left = crashed(&root, &e.session().clone(), a, None, Some(L), 2 * L);
    let marker = left.dir.join(crate::kept_pass::RECOVERED_PASS);
    assert!(!marker.exists());
    let mut r = Engine::default();
    r.inject_pass_ids([Q]);
    assert!(recover(&mut r, &left).unwrap().refused.is_some());
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), Q.to_string(), "written to the crash folder");
    assert!(of_pass(&r, Q).len() == 1 && listing(&r).len() == 1, "tagged with it: {:?}", listing(&r));
    let mut again = Engine::default();
    again.inject_pass_ids([P]);
    assert!(recover(&mut again, &left).unwrap().refused.is_some());
    assert_eq!(listing(&again), listing(&r), "a second recovery reuses the folder's identity");
    // A `recovered-pass` that cannot be read: the path behavior, nothing tagged.
    let root = fresh("identity-older-damaged");
    let left = crashed(&root, &e.session().clone(), a, None, Some(L), 2 * L);
    std::fs::write(left.dir.join(crate::kept_pass::RECOVERED_PASS), b"not an identity").unwrap();
    let mut r = Engine::default();
    assert!(recover(&mut r, &left).unwrap().refused.is_some());
    assert!(listing(&r).iter().all(|l| l.0.is_none()) && !listing(&r).is_empty(), "untagged: {:?}", listing(&r));
}

/// The number of sources in `e`'s document.
fn sources(e: &Engine) -> usize {
    e.session().sources.len()
}

/// A session at 48 kHz with an audio track A, frozen, and its take: a 1 s file recorded at
/// 44.1 kHz under `root` (the unsaved session's take folder), the plan of its pass identified as P.
fn converted_pass(root: &Path) -> (Engine, TrackId, PathBuf, Recording) {
    let mut e = Engine::default();
    let a = track(&mut e, "A", "audio");
    freeze(&mut e, a);
    let audio = root.join("Untitled/Audio Files/A_01.wav");
    write_take_at(&audio, 44_100, 44_100);
    let p = Recording { rate: 44_100, ..plan_of(Some(P), &[(a, &audio)]) };
    (e, a, audio, p)
}

/// Input at 44.1 kHz, session at 48 kHz: refuse, autosave, recover (refused again), save, recover
/// again: one source each time, its entry the pass's take 0. An autosave and a save each move the
/// converted source to a copy, so its path never matches the take file's again.
#[test]
fn repeated_recovery_of_a_converted_take_reuses_its_source() {
    let root = fresh("identity-converted");
    let (mut e, a, audio, p) = converted_pass(&root);
    assert!(place_pass(&mut e, &p, vec![(a, audio.clone())], true, None).refused.is_some());
    assert_eq!(sources(&e), 1);
    let left = crash(&root.join("Autosave"), e.session(), None, &p);
    let mut r = Engine::default();
    assert!(recover(&mut r, &left).unwrap().refused.is_some());
    assert_eq!(sources(&r), 1, "recovered: the autosave's copy is the take's one source");
    assert_eq!(of_pass(&r, P).iter().map(|l| (l.2, l.3)).collect::<Vec<_>>(), vec![(Some((0, Some(a))), true)]);
    let file = root.join("Saved/Song.transit");
    crate::io::save_session(&mut r, &file.display().to_string()).unwrap();
    assert_eq!(sources(&r), 1);
    let left = crash(&root.join("Autosave 2"), r.session(), Some(&file), &p);
    let mut again = Engine::default();
    assert!(recover(&mut again, &left).unwrap().refused.is_some());
    assert_eq!(sources(&again), 1, "after a save, recovered again: one source");
    assert_eq!(of_pass(&again, P).iter().map(|l| (l.2, l.3)).collect::<Vec<_>>(), vec![(Some((0, Some(a))), true)]);
}

/// A converted take refused live, then refused again by a recovery, then placed once its track is
/// unfrozen: placed from its one source, and nothing of the pass stays listed.
#[test]
fn a_converted_take_places_after_repeated_refusals_with_one_source() {
    let root = fresh("identity-converted-placed");
    let (mut e, a, audio, p) = converted_pass(&root);
    assert!(place_pass(&mut e, &p, vec![(a, audio.clone())], true, None).refused.is_some());
    let left = crash(&root.join("Autosave"), e.session(), None, &p);
    let mut r = Engine::default();
    assert!(recover(&mut r, &left).unwrap().refused.is_some());
    let kept = r.session().sources[0].id;
    r.session_mut().track_mut(a).unwrap().freeze = None;
    let placed = place_pass(&mut r, &p, vec![(a, audio.clone())], true, None);
    assert!(placed.refused.is_none(), "{placed:?}");
    assert_eq!(sources(&r), 1, "placed from its one source");
    let clips: Vec<SourceId> = r.session().track(a).unwrap().clips().iter().filter_map(|c| c.source()).collect();
    assert_eq!(clips, vec![kept]);
    assert!(of_pass(&r, P).is_empty(), "nothing of the pass stays listed");
}

/// A pass of three takes on A, B and C whose first take cannot be used: recovery skips a take it
/// cannot repair, and Stop lists one it cannot decode without a source. Each listed take carries
/// its index in the plan as planned and its track, never its place among the takes read.
#[test]
fn member_indices_are_the_original_take_indices_when_a_take_is_unreadable() {
    let root = fresh("identity-members");
    let mut e = Engine::default();
    let (a, b, c) = (track(&mut e, "A", "audio"), track(&mut e, "B", "audio"), track(&mut e, "C", "audio"));
    freeze(&mut e, c);
    let session = e.session().clone();
    let takes = root.join("Untitled/Audio Files");
    let (fa, fb, fc) = (takes.join("A_01.wav"), takes.join("B_01.wav"), takes.join("C_01.wav"));
    std::fs::create_dir_all(&takes).unwrap();
    std::fs::write(&fa, b"not a take at all").unwrap();
    write_take(&fb, L);
    write_take(&fc, L);
    let p = plan_of(Some(P), &[(a, &fa), (b, &fb), (c, &fc)]);
    // Recovery repairs only takes it recorded: A is skipped, B and C are listed as takes 1 and 2.
    let left = crash(&root, &session, None, &p);
    let mut r = Engine::default();
    assert!(recover(&mut r, &left).unwrap().refused.is_some());
    assert_eq!(listing(&r), vec![member(P, &fb, 1, b), member(P, &fc, 2, c)], "recovery");
    // Stop supplies all three; A cannot be decoded and is listed without a source as take 0.
    let placed = place_pass(&mut e, &p, vec![(a, fa.clone()), (b, fb.clone()), (c, fc.clone())], true, None);
    assert!(placed.refused.is_some());
    let unreadable = (Some(P), fa.display().to_string(), Some((0, Some(a))), false);
    assert_eq!(listing(&e), vec![member(P, &fb, 1, b), member(P, &fc, 2, c), unreadable], "live Stop");
}

/// A document listing pass P with two entries for one take, a take past its plan's takes, or a
/// take on another track than the plan's: placement and recovery do no work for P (O.4.3, amended
/// 2026-12-08 (2)). Nothing is placed or relisted, the entries stay as they were, no take file of
/// the pass is repaired or read, and the pass shows that it could not be read; the snapshot's own
/// sources load as on every recovery.
///
/// How the two kinds of read are told apart: the listed take is converted (its audio only in
/// memory), so the snapshot names the crash folder's copy, never a take file; the take files lie in
/// the saved session's take folder, outside the autosave root, and recovery runs with reads
/// confined to that root. Opening the snapshot reads the copy, inside the root. Work for the pass
/// reads a take file through `take_audio` (its probe and its whole read both ask the read root),
/// and a refused whole read is said as an engine message naming the file, which the test looks
/// for. A repair writes the take's header without asking the root, so its check is the byte
/// identity of every take file of the pass, each written with a header that covers less than it
/// holds. A consistent listing of the same pass shows both seams see the work. Failures are
/// collected so every case and check reports.
#[test]
fn duplicate_or_inconsistent_member_indices_place_nothing_and_read_nothing() {
    let root = fresh("identity-inconsistent");
    let mut base = Engine::default();
    let (a, b) = (track(&mut base, "A", "audio"), track(&mut base, "B", "audio"));
    let song = root.join("Song/Song.transit");
    let (fa, fb) = (root.join("Song/Audio Files/A_01.wav"), root.join("Song/Audio Files/B_01.wav"));
    let p = plan_of(Some(P), &[(a, &fa), (b, &fb)]);
    let buf = || transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4_800]] };
    // Take i of the pass on track `t`, converted: the snapshot names its copy in the crash folder.
    let entry = |s: &mut Session, index: usize, t: TrackId| {
        let src = crate::io::add_source(s, "A_01", buf(), None, transit_audio_io::FileFormat::Wav);
        s.unplaced_takes.push(UnplacedTake::new(fa.display().to_string(), "refused".into(), Some(src), false).member_of(P, index, t));
    };
    // Every take file of the pass with a stale header: a repair would rewrite it.
    let stale = || -> Vec<Vec<u8>> {
        [&fa, &fb]
            .iter()
            .map(|f| {
                write_take(f, L);
                let mut bytes = std::fs::read(f).unwrap();
                bytes[..transit_audio_io::wav_float_header(1, 48_000, 0).unwrap().len()]
                    .copy_from_slice(&transit_audio_io::wav_float_header(1, 48_000, 10).unwrap());
                std::fs::write(f, &bytes).unwrap();
                bytes
            })
            .collect()
    };
    let bytes = || -> Vec<Vec<u8>> { [&fa, &fb].iter().map(|f| std::fs::read(f).unwrap()).collect() };
    // Recover `s`, autosaved from Song under `autosaves`, with reads confined to that root.
    let recover_confined = |autosaves: &Path, s: &Session| {
        let left = crash(autosaves, s, Some(&song), &p);
        let roots = crate::file_access::AutomationRoots::new(Some(autosaves), None).unwrap();
        let mut r = Engine::default();
        let rec = crate::file_access::confine(roots.as_ref(), || recover(&mut r, &left)).unwrap();
        (r, rec)
    };
    // What recovery said naming a take file of the pass: a read refused by the root.
    let take_reads = |r: &Engine, rec: &crate::autosave::Recovery| -> Vec<String> {
        let named = |m: &String| [&fa, &fb].iter().any(|f| m.contains(&f.display().to_string()));
        r.messages_since(0).iter().chain(&rec.missing).filter(|m| named(m)).cloned().collect()
    };
    let mut failed = Vec::new();
    let mut check = |ok: bool, what: String| {
        if !ok {
            failed.push(what);
        }
    };

    // Positive control: take 0 listed consistently, take 1 not listed, so recovery repairs take 1
    // and reads it to make its source; both are seen.
    let mut consistent = Engine::new(base.session().clone());
    entry(consistent.session_mut(), 0, a);
    let before = stale();
    let (r, rec) = recover_confined(&root.join("Autosave consistent"), consistent.session());
    check(bytes()[1] != before[1], "consistent: the repair of take 1 is seen".into());
    let reads = take_reads(&r, &rec);
    check(reads.iter().any(|m| m.contains(&fb.display().to_string())), format!("consistent: the read of take 1 is seen: {reads:?}"));
    check(!reads.iter().any(|m| m.contains(&fa.display().to_string())), format!("consistent: take 0 resolves to its source, unread: {reads:?}"));

    let cases: [(&str, &dyn Fn(&mut Session)); 3] = [
        ("two entries for take 0", &|s| {
            entry(s, 0, a);
            entry(s, 0, a);
        }),
        ("take 3 of a plan of two", &|s| entry(s, 3, a)),
        ("take 0 on another track", &|s| entry(s, 0, b)),
    ];
    for (n, (what, listed)) in cases.into_iter().enumerate() {
        let mut e = Engine::new(base.session().clone());
        listed(e.session_mut());
        let snapshot = e.session().clone();
        stale();
        let placed = place_pass(&mut e, &p, vec![(a, fa.clone()), (b, fb.clone())], true, None);
        check(placed.refused.as_deref() == Some(UNREADABLE_KEPT.trim_end_matches('.')), format!("{what}: placement refused"));
        check(e.messages_since(0).iter().any(|m| m == UNREADABLE_KEPT), format!("{what}: the pass shows it"));
        check(e.session() == &snapshot, format!("{what}: placement changed nothing"));

        let before = stale();
        let (r, rec) = recover_confined(&root.join(format!("Autosave {n}")), &snapshot);
        check(rec.refused.as_deref() == Some(UNREADABLE_KEPT.trim_end_matches('.')), format!("{what}: recovery refused: {:?}", rec.refused));
        check(r.session().tracks.iter().all(|t| t.clips().is_empty()), format!("{what}: nothing placed"));
        check(
            r.session().unplaced_takes == snapshot.unplaced_takes,
            format!("{what}: the entries as they were, nothing relisted: {:?}", listing(&r)),
        );
        check(bytes() == before, format!("{what}: no take file repaired"));
        check(take_reads(&r, &rec).is_empty(), format!("{what}: no take file read for the pass: {:?}", take_reads(&r, &rec)));
        let sources: Vec<SourceId> = snapshot.unplaced_takes.iter().filter_map(UnplacedTake::source).collect();
        check(sources.iter().all(|id| r.session().pool.get(*id).is_some()), format!("{what}: the snapshot's sources loaded"));
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// A converted take of pass P (its audio only in memory, as Stop keeps it, so the crash folder's
/// copy is its only one at the session's rate) whose listing is not consistent: recovery does no
/// work for the pass, and opens the snapshot as every recovery does, so the take's audio is loaded.
/// Saving the recovered document, discarding the offer and reopening the saved session gives the
/// take whole and still listed.
#[test]
fn a_recovered_inconsistent_take_survives_a_save_and_the_discard_of_its_crash_folder() {
    let root = fresh("identity-inconsistent-save");
    let mut e = Engine::default();
    let a = track(&mut e, "A", "audio");
    let take = root.join("Untitled/Audio Files/A_01.wav");
    write_take_at(&take, 44_100, 44_100);
    let p = Recording { rate: 44_100, ..plan_of(Some(P), &[(a, &take)]) };
    let buf = transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4_800]] };
    let s = e.session_mut();
    let src = crate::io::add_source(s, "A_01", buf, None, transit_audio_io::FileFormat::Wav);
    assert!(s.sources[0].unsaved, "converted: only in memory");
    // Take 3 of a plan of one: the listing is not consistent.
    s.unplaced_takes.push(UnplacedTake::new(take.display().to_string(), "refused".into(), Some(src), false).member_of(P, 3, a));
    let left = crash(&root.join("Autosave"), e.session(), None, &p);
    let mut r = Engine::default();
    let rec = recover(&mut r, &left).unwrap();
    assert_eq!(rec.refused.as_deref(), Some(UNREADABLE_KEPT.trim_end_matches('.')));
    let mut failed = Vec::new();
    let mut check = |ok: bool, what: String| {
        if !ok {
            failed.push(what);
        }
    };
    check(r.session().pool.get(src).is_some(), "recovery loads the snapshot's source".into());
    let song = root.join("Saved/Song.transit");
    crate::io::save_session(&mut r, &song.display().to_string()).unwrap();
    discard(&left);
    assert!(!left.dir.exists(), "the offer is discarded");
    let mut back = Engine::default();
    let missing = crate::io::open_session(&mut back, &song.display().to_string()).unwrap();
    check(missing.is_empty(), format!("nothing of the saved session was in the discarded folder: {missing:?}"));
    let audio = back.session().pool.get(src).map(|x| x.buffer.channels.clone());
    check(audio == Some(vec![vec![0.25; 4_800]]), "the take's audio, whole".into());
    check(of_pass(&back, P).len() == 1, "still listed".into());
    assert!(failed.is_empty(), "{failed:#?}");
}

/// A pass refused live, retained with its own copy of the journal, then refused again by the
/// recovery of that folder: listed once, one entry per take and one journal entry, the copy the
/// recovery read; the original journal is no longer listed.
#[test]
fn a_refused_pass_is_listed_once_with_one_journal_entry() {
    let root = fresh("identity-once");
    let mut e = Engine::default();
    let (a, m) = (track(&mut e, "A", "audio"), track(&mut e, "M", "midi"));
    freeze(&mut e, m);
    let takes = root.join("Untitled/Audio Files");
    let audio = takes.join("A_01.wav");
    write_take(&audio, L);
    let journal = takes.join("Untitled_1.midijournal");
    let p = Recording { midi_journal: Some(journal.clone()), ..plan_of(Some(P), &[(a, &audio)]) };
    write_journal(&journal, m, &p, 2);
    let events = notes(m, &[0], 1_000);
    assert!(
        place_pass(
            &mut e,
            &p,
            vec![(a, audio.clone())],
            true,
            Some(MidiPass { shifts: Default::default(), plan: &p, events: &events, stop: L, wrap: None, held: &[] })
        )
        .refused
        .is_some()
    );
    let kept = crate::autosave::retain(&root.join("Autosave"), e.session(), None, &p).unwrap();
    let copy = kept.join("Untitled_1.midijournal");
    let left = leftovers(&root.join("Autosave")).into_iter().find(|l| l.dir == kept).unwrap();
    assert_eq!(left.midi_journal.as_deref(), Some(copy.as_path()));
    let mut r = Engine::default();
    assert!(recover(&mut r, &left).unwrap().refused.is_some());
    assert_eq!(of_pass(&r, P), vec![member(P, &audio, 0, a), journal_entry(P, &copy)], "listed once, naming the copy it read");
    assert_eq!(listing(&r).len(), 2, "nothing else listed: {:?}", listing(&r));
}

/// A pass listed under P (its take and the original journal), beside another pass's entry and an
/// untagged one: its placement from the journal copy a recovery reads removes every entry of P,
/// the original journal's included, and no other.
#[test]
fn placing_a_pass_removes_every_entry_of_its_identity_and_no_other() {
    let root = fresh("identity-unlist");
    let mut e = Engine::default();
    let (a, m) = (track(&mut e, "A", "audio"), track(&mut e, "M", "midi"));
    freeze(&mut e, m);
    let takes = root.join("Untitled/Audio Files");
    let audio = takes.join("A_01.wav");
    write_take(&audio, L);
    let journal = takes.join("Untitled_1.midijournal");
    let p = Recording { midi_journal: Some(journal.clone()), ..plan_of(Some(P), &[(a, &audio)]) };
    write_journal(&journal, m, &p, 2);
    let events = notes(m, &[0], 1_000);
    assert!(
        place_pass(
            &mut e,
            &p,
            vec![(a, audio.clone())],
            true,
            Some(MidiPass { shifts: Default::default(), plan: &p, events: &events, stop: L, wrap: None, held: &[] })
        )
        .refused
        .is_some()
    );
    let other = UnplacedTake::new("/elsewhere/Other_01.wav".into(), "refused".into(), None, false).tagged(Q);
    let untagged = UnplacedTake::new("/elsewhere/Old_01.wav".into(), "refused".into(), None, false);
    e.session_mut().unplaced_takes.extend([other.clone(), untagged.clone()]);
    e.session_mut().track_mut(m).unwrap().freeze = None;
    // The MIDI as a recovery reads it: from a copy of the journal, which the plan of its MIDI names.
    let copy = root.join("Kept/Untitled_1.midijournal");
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    std::fs::copy(&journal, &copy).unwrap();
    let midi_plan = Recording { midi_journal: Some(copy), ..p.clone() };
    let placed = place_pass(
        &mut e,
        &p,
        vec![(a, audio.clone())],
        true,
        Some(MidiPass { shifts: Default::default(), plan: &midi_plan, events: &events, stop: L, wrap: None, held: &[] }),
    );
    assert!(placed.refused.is_none(), "{placed:?}");
    assert!(of_pass(&e, P).is_empty(), "every entry of the pass goes: {:?}", listing(&e));
    assert_eq!(e.session().unplaced_takes, vec![other, untagged], "and no other");
    assert_eq!(sources(&e), 1, "placed from the source its entry named");
}

/// Two offers whose plans name one journal outside both folders (a crash folder and the session's
/// own autosave left by a crash): discarding one keeps the journal; discarding the other, which no
/// other offer then names, deletes it.
#[test]
fn discarding_an_offer_never_deletes_a_journal_another_offer_names() {
    let root = fresh("identity-discard");
    let mut e = Engine::default();
    let m = track(&mut e, "M", "midi");
    let journal = root.join("Untitled/Audio Files/Untitled_1.midijournal");
    let p = Recording { midi_journal: Some(journal.clone()), ..plan_of(Some(P), &[]) };
    write_journal(&journal, m, &p, 2);
    let first = crash(&root, e.session(), None, &p);
    let second = crash(&root, e.session(), None, &p);
    let bytes = std::fs::read(&journal).unwrap();
    discard(&first);
    assert!(!first.dir.exists(), "the offer is discarded");
    assert_eq!(std::fs::read(&journal).unwrap(), bytes, "the journal another offer names stays");
    discard(&second);
    assert!(!second.dir.exists() && !journal.exists(), "named by no other offer, it goes with the last");
}

/// A document an older build left: an untagged entry names the take file's source. A pass with an
/// identity over that take file reuses that source by its path, never reading the file again; an
/// entry of another pass at the same file is not taken by path.
#[test]
fn an_untagged_older_entry_keeps_the_path_rule() {
    let root = fresh("identity-untagged");
    let mut e = Engine::default();
    let a = track(&mut e, "A", "audio");
    freeze(&mut e, a);
    let audio = root.join("Untitled/Audio Files/A_01.wav");
    write_take(&audio, L);
    let p = plan_of(None, &[(a, &audio)]);
    assert!(place_pass(&mut e, &p, vec![(a, audio.clone())], true, None).refused.is_some());
    assert!(listing(&e).iter().all(|l| l.0.is_none()), "an older build's listing: untagged");
    let older = e.session().sources[0].id;
    let tagged = Recording { pass_id: Some(P), ..p.clone() };
    assert!(place_pass(&mut e, &tagged, vec![(a, audio.clone())], true, None).refused.is_some());
    assert_eq!(sources(&e), 1, "the untagged entry's source, found by path");
    assert_eq!(listing(&e), vec![member(P, &audio, 0, a)]);
    assert_eq!(e.session().unplaced_takes[0].source(), Some(older));
    // Listed under another pass: the path does not find it.
    let other = Recording { pass_id: Some(Q), ..p.clone() };
    assert!(place_pass(&mut e, &other, vec![(a, audio.clone())], true, None).refused.is_some());
    assert_eq!(sources(&e), 2, "an entry of another pass is not found by its file's path");
}

/// A crash folder whose plan names a journal of zero bytes: MIDI was expected and lost, so the
/// pass is kept whole and unplaced with the reason, and the journal is left as it is.
#[test]
fn a_named_zero_byte_journal_keeps_the_pass_unplaced() {
    let mut e = Engine::default();
    let (a, m) = (track(&mut e, "A", "audio"), track(&mut e, "M", "midi"));
    let root = fresh("identity-zero-journal");
    let left = crashed(&root, &e.session().clone(), a, Some(m), None, L);
    let journal = left.midi_journal.clone().unwrap();
    std::fs::write(&journal, b"").unwrap();
    let mut r = Engine::default();
    let rec = recover(&mut r, &left).unwrap();
    assert!(rec.refused.as_deref().is_some_and(|why| why.starts_with("its MIDI journal could not be read")), "{rec:?}");
    assert!(r.session().tracks.iter().all(|t| t.clips().is_empty()), "nothing placed");
    assert!(listing(&r).iter().any(|l| l.3 && l.1.ends_with("A_01.wav")), "the take listed: {:?}", listing(&r));
    assert_eq!(std::fs::read(&journal).unwrap(), b"", "the journal is left as it is");
}

/// A journal cut off by the crash in the middle of its last record: recovery places its complete
/// records and says how many it kept.
#[test]
fn recovering_a_cut_off_journal_says_how_many_events_it_kept() {
    assert_eq!(crate::midi_journal::cut_off_note(1), "Its MIDI journal was cut off by the crash; 1 MIDI event was recovered.");
    assert_eq!(crate::midi_journal::cut_off_note(3), "Its MIDI journal was cut off by the crash; 3 MIDI events were recovered.");
    let mut e = Engine::default();
    let (a, m) = (track(&mut e, "A", "audio"), track(&mut e, "M", "midi"));
    let root = fresh("identity-cut-off");
    let left = crashed(&root, &e.session().clone(), a, Some(m), Some(L), 2 * L);
    let journal = left.midi_journal.clone().unwrap();
    let bytes = std::fs::read(&journal).unwrap();
    std::fs::write(&journal, &bytes[..bytes.len() - 5]).unwrap();
    let mut r = Engine::default();
    let mark = r.message_pushes();
    let rec = recover(&mut r, &left).unwrap();
    assert!(rec.refused.is_none(), "{rec:?}");
    let midi = rec.midi.unwrap();
    assert_eq!(midi.cut_off, Some(3), "three of the four records are whole");
    assert!(r.messages_since(mark).iter().any(|m| m == &crate::midi_journal::cut_off_note(3)), "{:?}", r.messages_since(mark));
    assert!(!midi.clips.is_empty(), "the complete records are placed");
}

/// Pass P records on A, B and C; B's take cannot be decoded and the frozen C refuses the pass, so
/// Stop lists B as take 1 without a source. That listing, autosaved and recovered while B is still
/// unreadable, keeps B listed as take 1 beside A and C: B takes part again as a listed take (read
/// again, not repaired as an unfinished one) and is listed again. Saved and recovered again, it is
/// still there; and recovered once B's file is gone, its entry stays (removing an entry is never
/// what a refusal of the pass does to a take it held).
#[test]
fn recovering_a_listing_keeps_a_take_listed_without_a_source() {
    let root = fresh("identity-unresolved");
    let mut e = Engine::default();
    let (a, b, c) = (track(&mut e, "A", "audio"), track(&mut e, "B", "audio"), track(&mut e, "C", "audio"));
    freeze(&mut e, c);
    let takes = root.join("Untitled/Audio Files");
    let (fa, fb, fc) = (takes.join("A_01.wav"), takes.join("B_01.wav"), takes.join("C_01.wav"));
    write_take(&fa, L);
    std::fs::write(&fb, b"not a take at all").unwrap();
    write_take(&fc, L);
    let p = plan_of(Some(P), &[(a, &fa), (b, &fb), (c, &fc)]);
    assert!(place_pass(&mut e, &p, vec![(a, fa.clone()), (b, fb.clone()), (c, fc.clone())], true, None).refused.is_some());
    let unresolved = |l: &Listed| l.0 == Some(P) && l.2 == Some((1, Some(b))) && !l.3 && l.1.ends_with("B_01.wav");
    assert_eq!(of_pass(&e, P).iter().filter(|l| unresolved(l)).count(), 1, "Stop lists B without a source: {:?}", listing(&e));
    let left = crash(&root, e.session(), None, &p);
    let mut r = Engine::default();
    let rec = recover(&mut r, &left).unwrap();
    assert!(rec.refused.is_some());
    assert!(!rec.missing.iter().any(|m| m.contains("B_01.wav")), "a listed take is not repaired as an unfinished one: {:?}", rec.missing);
    let listed = of_pass(&r, P);
    assert_eq!(listed.iter().filter(|l| unresolved(l)).count(), 1, "B stays listed as take 1: {listed:?}");
    let mut members: Vec<usize> = listed.iter().filter_map(|l| l.2.map(|(i, _)| i)).collect();
    members.sort_unstable();
    assert_eq!(members, vec![0, 1, 2], "each take once: {listed:?}");
    let file = root.join("Saved/Song.transit");
    crate::io::save_session(&mut r, &file.display().to_string()).unwrap();
    let left = crash(&root.join("Autosave"), r.session(), Some(&file), &p);
    let mut again = Engine::default();
    assert!(recover(&mut again, &left).unwrap().refused.is_some());
    let listed = of_pass(&again, P);
    assert_eq!(listed.iter().filter(|l| unresolved(l)).count(), 1, "saved and recovered again: {listed:?}");
    std::fs::remove_file(&fb).unwrap();
    let left = crash(&root.join("Autosave 2"), again.session(), Some(&file), &p);
    let mut gone = Engine::default();
    assert!(recover(&mut gone, &left).unwrap().refused.is_some());
    let listed = of_pass(&gone, P);
    assert_eq!(listed.iter().filter(|l| unresolved(l)).count(), 1, "B's file gone: its entry stays: {listed:?}");
    assert_eq!(listed.len(), 3, "{listed:?}");
}

/// Two offers name one journal outside both folders, the second in a folder nested deeper under
/// the autosave root, or naming the journal by another spelling of its path; or another plan under
/// the root names a journal whose path cannot be resolved, or cannot be read, or lies deeper than
/// the search goes: discarding the first keeps the journal each time, since the check could not
/// rule out that another offer needs it.
#[test]
fn discard_keeps_a_journal_a_nested_or_unresolvable_plan_may_name() {
    let mut e = Engine::default();
    let m = track(&mut e, "M", "midi");
    let other_plan = |dir: &Path, journal: &Path| {
        std::fs::create_dir_all(dir).unwrap();
        let p = Recording { midi_journal: Some(journal.to_path_buf()), ..plan_of(Some(Q), &[]) };
        std::fs::write(dir.join("recording.json"), serde_json::to_string(&p).unwrap()).unwrap();
    };
    let deep = |root: &Path| (0..20).fold(root.to_path_buf(), |d, k| d.join(format!("d{k}")));
    let cases: [(&str, &dyn Fn(&Path, &Path)); 5] = [
        ("a nested folder", &|root, journal| other_plan(&root.join("archive/Older"), journal)),
        ("another spelling", &|root, journal| {
            let parent = journal.parent().unwrap();
            other_plan(&root.join("Other"), &parent.join("..").join(parent.file_name().unwrap()).join(".").join(journal.file_name().unwrap()))
        }),
        ("an unresolvable path", &|root, journal| other_plan(&root.join("Odd"), &journal.with_file_name("Untitled\0_1.midijournal"))),
        ("an unreadable nested plan", &|root, _| {
            std::fs::create_dir_all(root.join("archive/Broken")).unwrap();
            std::fs::write(root.join("archive/Broken/recording.json"), b"{ not a plan").unwrap();
        }),
        ("a plan deeper than the search", &|root, journal| other_plan(&deep(root), journal)),
    ];
    let mut lost = Vec::new();
    for (n, (what, other)) in cases.into_iter().enumerate() {
        let root = fresh(&format!("identity-discard-walk-{n}"));
        let journal = root.join("Untitled/Audio Files/Untitled_1.midijournal");
        let p = Recording { midi_journal: Some(journal.clone()), ..plan_of(Some(P), &[]) };
        write_journal(&journal, m, &p, 2);
        let first = crash(&root, e.session(), None, &p);
        other(&root, &journal);
        discard(&first);
        assert!(!first.dir.exists(), "{what}: the offer is discarded");
        if !journal.is_file() {
            lost.push(what);
        }
    }
    assert!(lost.is_empty(), "the journal is kept in every case; deleted with: {lost:?}");
}

/// A placed pass unlists a journal entry by its path only when the entry is untagged (an older
/// build's), whatever identity the plan has; an entry tagged with another pass naming the same
/// journal stays.
#[test]
fn a_placed_pass_unlists_an_untagged_journal_entry_by_path_and_never_a_tagged_one() {
    for (n, pass) in [Some(P), None].into_iter().enumerate() {
        let root = fresh(&format!("identity-unlist-untagged-{n}"));
        let mut e = Engine::default();
        let (a, m) = (track(&mut e, "A", "audio"), track(&mut e, "M", "midi"));
        let takes = root.join("Untitled/Audio Files");
        let audio = takes.join("A_01.wav");
        write_take(&audio, L);
        let journal = takes.join("Untitled_1.midijournal");
        let p = Recording { midi_journal: Some(journal.clone()), ..plan_of(pass, &[(a, &audio)]) };
        write_journal(&journal, m, &p, 2);
        let untagged = UnplacedTake::new(journal.display().to_string(), "refused".into(), None, false);
        let other = untagged.clone().tagged(Q);
        e.session_mut().unplaced_takes.extend([untagged, other.clone()]);
        let events = notes(m, &[0], 1_000);
        let placed = place_pass(
            &mut e,
            &p,
            vec![(a, audio.clone())],
            true,
            Some(MidiPass { shifts: Default::default(), plan: &p, events: &events, stop: L, wrap: None, held: &[] }),
        );
        assert!(placed.refused.is_none(), "{pass:?}: {placed:?}");
        assert_eq!(e.session().unplaced_takes, vec![other], "{pass:?}: the untagged entry goes by its path, the tagged one stays");
    }
}

/// R2 (a refusal adds to the report and never replaces it), review delta4 section 5C: a journal cut
/// off by the crash of a pass whose audio track was deleted: the pass is refused, and recovery still
/// says how many MIDI events the journal kept. Base: the refusal suppressed the cut-off.
#[test]
fn a_refused_recovery_still_says_its_journal_was_cut_off() {
    let mut e = Engine::default();
    let (a, m) = (track(&mut e, "A", "audio"), track(&mut e, "M", "midi"));
    e.execute("track.delete", &serde_json::json!({"tracks": [a.0]})).unwrap();
    let root = fresh("identity-cut-off-refused");
    let left = crashed(&root, &e.session().clone(), a, Some(m), Some(L), 2 * L);
    let journal = left.midi_journal.clone().unwrap();
    let bytes = std::fs::read(&journal).unwrap();
    std::fs::write(&journal, &bytes[..bytes.len() - 5]).unwrap();
    let mut r = Engine::default();
    let mark = r.message_pushes();
    let rec = recover(&mut r, &left).unwrap();
    assert!(rec.refused.is_some(), "refused: {rec:?}");
    let midi = rec.midi.unwrap();
    assert_eq!(midi.cut_off, Some(3), "the cut-off is reported with the refusal");
    assert!(r.messages_since(mark).iter().any(|m| m == &crate::midi_journal::cut_off_note(3)), "{:?}", r.messages_since(mark));
}
