//! DAWproject import, slice 3 (#261): audio clips and their files, on hand-written archives and
//! through the real export, open and save commands.

use super::*;
use serde_json::json;
use std::io::Write as _;
use transit_audio_io::{AudioBuffer, BitDepth};
use transit_time::Range;

const RATE: u32 = 48_000;

/// 32-bit float WAV bytes of `channels` at `rate`.
fn wav(channels: &[Vec<f32>], rate: u32) -> Vec<u8> {
    let opts = EncodeOptions { bit_depth: BitDepth::Float32, ..EncodeOptions::default() };
    transit_audio_io::encode(&AudioBuffer { sample_rate: rate, channels: channels.to_vec() }, &opts).unwrap()
}

/// `n` distinct, non-zero samples scaled by `k`.
fn tone(n: usize, k: f32) -> Vec<f32> {
    (0..n).map(|i| k * ((i * 7919 % 2003) as f32 + 1.0) / 2004.0).collect()
}

fn stereo(n: usize) -> Vec<Vec<f32>> {
    vec![tone(n, 1.0), tone(n, -0.5)]
}

/// A deflated `project.xml` and stored `files`, as the export writes them.
fn zip_bytes(xml: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let deflated = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    w.start_file("project.xml", deflated).unwrap();
    w.write_all(xml.as_bytes()).unwrap();
    let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in files {
        w.start_file(*name, stored).unwrap();
        w.write_all(bytes).unwrap();
    }
    w.finish().unwrap().into_inner()
}

fn read_with(bytes: Vec<u8>, caps: audio::Caps) -> (Session, Vec<String>) {
    read_dawproject_capped(std::io::Cursor::new(bytes), "song", caps).unwrap()
}

fn read(xml: &str, files: &[(&str, &[u8])]) -> (Session, Vec<String>) {
    read_with(zip_bytes(xml, files), audio::CAPS)
}

/// A project at 90 BPM that turns 150 BPM at beat 2 (beats 0-2 are 64,000 samples, each later beat
/// 19,200), with `structure` and `lanes`.
fn project(structure: &str, lanes: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<Project version="1.0">
  <Transport><Tempo unit="bpm" value="90"/><TimeSignature numerator="4" denominator="4"/></Transport>
  <Structure>{structure}</Structure>
  <Arrangement><Lanes timeUnit="beats">{lanes}</Lanes>
    <TempoAutomation timeUnit="beats" unit="bpm"><Target/><RealPoint time="0" value="90"/><RealPoint time="2" value="150"/></TempoAutomation>
  </Arrangement>
</Project>"#
    )
}

fn track(id: &str, name: &str, channels: u32) -> String {
    format!(r#"<Track contentType="audio" id="{id}" name="{name}"><Channel role="regular" audioChannels="{channels}" id="c-{id}"/></Track>"#)
}

fn clip(attrs: &str, path: &str) -> String {
    format!(r#"<Clip {attrs}><Audio channels="2" sampleRate="48000" timeUnit="seconds"><File path="{path}"/></Audio></Clip>"#)
}

fn lane(track: &str, clips: &str) -> String {
    format!(r#"<Lanes track="{track}"><Clips>{clips}</Clips></Lanes>"#)
}

fn line(what: &str) -> String {
    format!("Not imported from the DAWproject: {what}")
}

/// `(start, length, file offset)` of every clip on the track named `name`.
fn clips_of(s: &Session, name: &str) -> Vec<(Samples, Samples, Samples)> {
    let t = s.tracks.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("no track {name}"));
    t.clips().iter().map(|c| (c.start, c.length, c.source_offset())).collect()
}

fn track_id(s: &Session, name: &str) -> TrackId {
    s.tracks.iter().find(|t| t.name == name).unwrap().id
}

/// Every clip on the track named `name` renders exactly `file` from its offset, channel for
/// channel, through the playback code (`transit_mix::render_clips`).
fn assert_plays(s: &Session, name: &str, file: &[Vec<f32>]) {
    let t = s.tracks.iter().find(|t| t.name == name).unwrap();
    assert!(!t.clips().is_empty(), "{name} has no clips");
    for c in t.clips() {
        assert!(c.is_audio() && c.gain_db == 0.0 && c.stretch == 1.0, "{c:?}");
        let got = transit_mix::render_clips(s, t.id, c.range());
        let off = usize::try_from(c.source_offset()).unwrap();
        let len = usize::try_from(c.length).unwrap();
        let want: Vec<Vec<f32>> =
            (0..t.channels()).map(|ch| (0..len).map(|i| file[ch % file.len()].get(off + i).copied().unwrap_or(0.0)).collect()).collect();
        assert!(want.iter().flatten().any(|x| *x != 0.0), "the expected audio is not silence");
        assert!(got == want, "{name}: clip at {} does not play its file from {off}", c.start);
    }
}

#[test]
fn a_beats_lane_places_time_length_and_play_start_through_a_tempo_change() {
    let file = stereo(96_000);
    let bytes = wav(&file, RATE);
    // Beat 6 is 64,000 + 4 x 19,200; the content starts a beat (19,200 samples at 150 BPM) before
    // it. The second clip's content is in seconds: a quarter second in.
    let lanes = lane(
        "t1",
        &[
            clip(r#"time="6" duration="2" playStart="1" contentTimeUnit="beats" name="Take""#, "audio/vox.wav"),
            clip(r#"time="3" duration="1" playStart="0.25" contentTimeUnit="seconds""#, "audio/vox.wav"),
        ]
        .concat(),
    );
    let (s, report) = read(&project(&track("t1", "Vox", 2), &lanes), &[("audio/vox.wav", &bytes)]);
    assert!(report.is_empty(), "{report:?}");
    let t = &s.tracks[0];
    assert_eq!((t.kind, t.format), (TrackKind::Audio, ChannelFormat::Stereo));
    assert_eq!(clips_of(&s, "Vox"), vec![(83_200, 19_200, 12_000), (140_800, 38_400, 19_200)]);
    assert_eq!(t.clips().iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Vox", "Take"], "an unnamed clip takes its track's name");
    assert_plays(&s, "Vox", &file);
    assert_eq!(s.sources.len(), 1, "one file, one source");
    let src = &s.sources[0];
    assert_eq!((src.path.as_str(), src.channels, src.frames, src.sample_rate, src.unsaved), ("Audio Files/Vox.wav", 2, 96_000, RATE, true));
}

#[test]
fn a_seconds_lane_reads_seconds_and_beats_content() {
    let file = stereo(192_000);
    let bytes = wav(&file, RATE);
    // 2.0 s is beat 3 2/3; a beat of content before it starts at beat 2 2/3, 0.4 s earlier.
    let lanes = format!(
        r#"<Lanes track="t1" timeUnit="seconds"><Clips>{}{}<Clip time="3" duration="1"><Notes><Note time="0" duration="1" key="60"/></Notes></Clip></Clips></Lanes>"#,
        clip(r#"time="1.5" duration="0.5" playStart="0.1" contentTimeUnit="seconds""#, "audio/a.wav"),
        clip(r#"time="2" duration="0.25" playStart="1" contentTimeUnit="beats""#, "audio/a.wav"),
    );
    let (s, report) = read(&project(&track("t1", "Vox", 2), &lanes), &[("audio/a.wav", &bytes)]);
    assert_eq!(report, vec![line("1 clips timed in seconds")], "a note clip in seconds is still left out");
    assert_eq!(clips_of(&s, "Vox"), vec![(72_000, 24_000, 4_800), (96_000, 12_000, 19_200)]);
    assert_plays(&s, "Vox", &file);
}

#[test]
fn the_arrangement_itself_may_be_timed_in_seconds() {
    let file = stereo(48_000);
    let xml = project(&track("t1", "Vox", 2), &lane("t1", &clip(r#"time="0.5" duration="0.5""#, "audio/a.wav")))
        .replace(r#"<Lanes timeUnit="beats">"#, r#"<Lanes timeUnit="seconds">"#);
    let (s, report) = read(&xml, &[("audio/a.wav", &wav(&file, RATE))]);
    assert!(report.is_empty(), "{report:?}");
    assert_eq!(clips_of(&s, "Vox"), vec![(24_000, 24_000, 0)], "the clip's content takes its lane's unit");
    assert_plays(&s, "Vox", &file);
}

#[test]
fn mono_and_stereo_files_keep_their_channels() {
    let (mono, two) = (vec![tone(48_000, 0.75)], stereo(48_000));
    let structure = [track("t1", "Bass", 1), track("t2", "Keys", 2)].concat();
    let lanes =
        [lane("t1", &clip(r#"time="0" duration="2""#, "audio/bass.wav")), lane("t2", &clip(r#"time="0" duration="2""#, "audio/keys.wav"))].concat();
    let (s, report) = read(&project(&structure, &lanes), &[("audio/bass.wav", &wav(&mono, RATE)), ("audio/keys.wav", &wav(&two, RATE))]);
    assert!(report.is_empty(), "{report:?}");
    let formats: Vec<_> = s.tracks.iter().map(|t| (t.name.as_str(), t.kind, t.format)).collect();
    assert_eq!(formats, vec![("Bass", TrackKind::Audio, ChannelFormat::Mono), ("Keys", TrackKind::Audio, ChannelFormat::Stereo)]);
    let channels: Vec<_> = s.sources.iter().map(|x| (x.name.as_str(), x.channels)).collect();
    assert_eq!(channels, vec![("Bass", 1), ("Keys", 2)]);
    assert_plays(&s, "Bass", &mono);
    assert_plays(&s, "Keys", &two);
}

#[test]
fn a_file_at_another_rate_is_converted_as_the_ordinary_import_converts_it() {
    let file = stereo(44_100);
    let bytes = wav(&file, 44_100);
    let (s, report) =
        read(&project(&track("t1", "Vox", 2), &lane("t1", &clip(r#"time="0" duration="1""#, "audio/a.wav"))), &[("audio/a.wav", &bytes)]);
    assert!(report.is_empty(), "{report:?}");
    let ordinary = prepare_audio_bytes("a.wav", &bytes, None, ImportRate::Session(RATE), &mut |_| true).unwrap();
    let src = &s.sources[0];
    assert_eq!((src.sample_rate, src.frames), (RATE, ordinary.frames() as u64));
    assert_eq!(s.pool.get(src.id).unwrap().buffer.channels, ordinary.audio.buffer.channels, "the same samples the ordinary import makes");
    assert_ne!(ordinary.frames(), 44_100, "the file was converted");
}

#[test]
fn two_clips_naming_one_file_share_one_copy() {
    let file = stereo(48_000);
    let structure = [track("t1", "Lead", 2), track("t2", "Double", 2)].concat();
    let lanes = [lane("t1", &clip(r#"time="0" duration="1""#, "audio/x.wav")), lane("t2", &clip(r#"time="2" duration="1""#, "audio/x.wav"))].concat();
    let (s, report) = read(&project(&structure, &lanes), &[("audio/x.wav", &wav(&file, RATE))]);
    assert!(report.is_empty(), "{report:?}");
    assert_eq!(s.sources.len(), 1);
    let used: Vec<_> = s.tracks.iter().flat_map(|t| t.clips()).map(|c| c.source()).collect();
    assert_eq!(used, vec![Some(s.sources[0].id); 2]);
    assert_eq!(s.sources[0].name, "Lead", "named after the first track that plays it, never the entry");
    assert_plays(&s, "Lead", &file);
    assert_plays(&s, "Double", &file);
}

#[test]
fn fades_are_counted_and_not_applied() {
    let file = stereo(48_000);
    let lanes = lane("t1", &clip(r#"time="0" duration="1" fadeTimeUnit="beats" fadeInTime="0.5" fadeOutTime="0.25""#, "audio/a.wav"));
    let (s, report) = read(&project(&track("t1", "Vox", 2), &lanes), &[("audio/a.wav", &wav(&file, RATE))]);
    assert_eq!(report, vec![line("1 fades and crossfades on audio clips (the clips play without them)")]);
    let c = &s.tracks[0].clips()[0];
    assert_eq!((c.fade_in, c.fade_out), (transit_model::Fade::default(), transit_model::Fade::default()));
    assert_plays(&s, "Vox", &file);
    // A negative fade-in is a crossfade: counted the same way.
    let lanes = lane("t1", &clip(r#"time="0" duration="1" fadeTimeUnit="beats" fadeInTime="-0.25""#, "audio/a.wav"));
    let (_, report) = read(&project(&track("t1", "Vox", 2), &lanes), &[("audio/a.wav", &wav(&file, RATE))]);
    assert_eq!(report, vec![line("1 fades and crossfades on audio clips (the clips play without them)")]);
}

#[test]
fn a_warp_that_only_moves_the_file_imports_and_a_stretch_is_counted() {
    let file = stereo(96_000);
    let warped = |points: &str| {
        format!(
            r#"<Clip time="2" duration="1" contentTimeUnit="beats" playStart="0"><Warps timeUnit="beats" contentTimeUnit="seconds"><Audio channels="2" sampleRate="48000" timeUnit="seconds"><File path="audio/a.wav"/></Audio>{points}</Warps></Clip>"#
        )
    };
    // At 150 BPM a beat is 0.4 s: half a second in at both points is a move; 0.8 s at a beat is a stretch.
    let lanes = [
        lane("t1", &warped(r#"<Warp time="0" contentTime="0.5"/><Warp time="1" contentTime="0.9"/>"#)),
        lane("t2", &warped(r#"<Warp time="0" contentTime="0"/><Warp time="1" contentTime="0.8"/>"#)),
    ]
    .concat();
    let structure = [track("t1", "Moved", 2), track("t2", "Stretched", 2)].concat();
    let (s, report) = read(&project(&structure, &lanes), &[("audio/a.wav", &wav(&file, RATE))]);
    assert_eq!(report, vec![line("1 warped audio clips")]);
    assert_eq!(clips_of(&s, "Moved"), vec![(64_000, 19_200, 24_000)]);
    assert_plays(&s, "Moved", &file);
    assert!(clips_of(&s, "Stretched").is_empty());
}

#[test]
fn files_outside_the_archive_are_never_read() {
    let file = stereo(48_000);
    let bytes = wav(&file, RATE);
    let paths = ["../a.wav", "audio/../a.wav", "/audio/a.wav", "C:/audio/a.wav", "audio\\a.wav"];
    let mut clips: String = paths.iter().enumerate().map(|(i, p)| clip(&format!(r#"time="{i}" duration="1""#), p)).collect();
    // Marked external: not read even though the archive has an entry by that name.
    clips.push_str(r#"<Clip time="8" duration="1"><Audio channels="2" sampleRate="48000"><File path="audio/a.wav" external="true"/></Audio></Clip>"#);
    // Every one of those names is in the archive, with audio in it.
    let mut files: Vec<(&str, &[u8])> = paths.iter().map(|p| (*p, bytes.as_slice())).collect();
    files.push(("audio/a.wav", &bytes));
    let (s, report) = read(&project(&track("t1", "Vox", 2), &lane("t1", &clips)), &files);
    assert_eq!(report, vec![line("6 audio files outside the project file")]);
    assert!(s.sources.is_empty() && s.tracks[0].clips().is_empty());
}

/// `bytes` with the byte after the first run of `marker` flipped.
fn flip_after(mut bytes: Vec<u8>, marker: &[u8]) -> Vec<u8> {
    let at = bytes.windows(marker.len()).position(|w| w == marker).unwrap() + marker.len();
    bytes[at] ^= 0x40;
    bytes
}

#[test]
fn missing_damaged_and_undecodable_files_skip_their_clips() {
    let good = stereo(48_000);
    let marked: Vec<f32> = vec![0.123_456; 4_000];
    let marker: Vec<u8> = marked.iter().take(8).flat_map(|x| x.to_le_bytes()).collect();
    let clips = [
        clip(r#"time="0" duration="1""#, "audio/none.wav"),
        clip(r#"time="2" duration="1""#, "audio/bad.wav"),
        clip(r#"time="4" duration="1""#, "audio/text.wav"),
        clip(r#"time="6" duration="1""#, "audio/good.wav"),
    ]
    .concat();
    let xml = project(&track("t1", "Vox", 2), &lane("t1", &clips));
    let archive = zip_bytes(
        &xml,
        &[("audio/bad.wav", &wav(&[marked.clone(), marked], RATE)), ("audio/text.wav", b"not audio at all"), ("audio/good.wav", &wav(&good, RATE))],
    );
    let (s, report) = read_with(flip_after(archive, &marker), audio::CAPS);
    assert_eq!(
        report,
        vec![
            line("1 audio files damaged or cut short in the project file"),
            line("1 audio files missing from the project file"),
            line("1 audio files transit cannot decode"),
        ]
    );
    assert_eq!(clips_of(&s, "Vox"), vec![(140_800, 19_200, 0)], "the good file still comes in");
    assert_plays(&s, "Vox", &good);
}

/// The archive's claimed uncompressed size of `name` set to `claim`, in its local header and
/// its central directory record.
fn claim_size(mut bytes: Vec<u8>, name: &str, claim: u32) -> Vec<u8> {
    let mut patched = 0;
    for (sig, size_at, name_at) in [(0x0403_4b50u32, 22, 30), (0x0201_4b50, 24, 46)] {
        let mut i = 0;
        while i + name_at + name.len() <= bytes.len() {
            if bytes[i..i + 4] == sig.to_le_bytes() && bytes[i + name_at..i + name_at + name.len()] == *name.as_bytes() {
                bytes[i + size_at..i + size_at + 4].copy_from_slice(&claim.to_le_bytes());
                patched += 1;
            }
            i += 1;
        }
    }
    assert_eq!(patched, 2, "both records of {name}");
    bytes
}

#[test]
fn a_size_claim_over_the_cap_is_refused_unread_and_a_false_one_stops_the_read() {
    let file = stereo(4_000);
    let bytes = wav(&file, RATE);
    let len = bytes.len() as u64;
    let xml = project(&track("t1", "Vox", 2), &lane("t1", &clip(r#"time="0" duration="1""#, "audio/a.wav")));
    // Deflated, so the entry's size is only a claim.
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    w.start_file("project.xml", zip::write::SimpleFileOptions::default()).unwrap();
    w.write_all(xml.as_bytes()).unwrap();
    w.start_file("audio/a.wav", zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated)).unwrap();
    w.write_all(&bytes).unwrap();
    let honest = w.finish().unwrap().into_inner();
    let caps = audio::Caps { files: 10, file_bytes: len - 1, total_bytes: 1 << 40, decoded_bytes: 1 << 40 };
    let read_counted = |archive: Vec<u8>, caps| {
        let before = entry_bytes();
        let (s, report) = read_with(archive, caps);
        (s, report, entry_bytes() - before)
    };
    // Over the cap by its claim: refused with not one byte of it read.
    let (s, report, read) = read_counted(honest.clone(), caps);
    assert_eq!(report, vec![line("1 audio files over the size limit")]);
    assert_eq!(read, 0, "refused unread");
    assert!(s.sources.is_empty());
    let (s, report, read) = read_counted(honest.clone(), audio::Caps { file_bytes: len, ..caps });
    assert!(report.is_empty(), "{report:?}");
    assert_eq!(read, len);
    assert_plays(&s, "Vox", &file);
    // The importer's own bound stops the read, whatever the archive would hand over: with 40
    // bytes of room left it reads 41 and stops, honest claim or false.
    let room = audio::Caps { file_bytes: len, total_bytes: 40, ..caps };
    let (s, report, read) = read_counted(honest.clone(), room);
    assert_eq!((report, read), (vec![line("1 audio files past the total size limit")], 41));
    assert!(s.sources.is_empty());
    let (_, report, read) = read_counted(claim_size(honest.clone(), "audio/a.wav", 100), room);
    assert_eq!((report, read), (vec![line("1 audio files past the total size limit")], 41), "stopped before the archive's own bound at 100");
    // A claim of 100 bytes with room to spare: the archive reader stops at its claim (the entry
    // expands past it, a bomb's shape) and the file is left out, never decoded.
    let (s, report, read) = read_counted(claim_size(honest, "audio/a.wav", 100), caps);
    assert_eq!(report, vec![line("1 audio files damaged or cut short in the project file")]);
    assert!(read <= 100, "{read}");
    assert!(s.sources.is_empty() && s.tracks[0].clips().is_empty());
}

fn entry_bytes() -> u64 {
    audio::ENTRY_BYTES.with(std::cell::Cell::get)
}

#[test]
fn file_count_size_and_total_caps_skip_and_count() {
    let small = wav(&stereo(1_000), RATE);
    let big = wav(&stereo(2_000), RATE);
    let len = small.len() as u64;
    let structure = [track("t1", "A", 2), track("t2", "B", 2), track("t3", "C", 2), track("t4", "D", 2)].concat();
    let lanes = [
        lane("t1", &clip(r#"time="0" duration="1""#, "audio/a.wav")),
        lane("t2", &clip(r#"time="0" duration="1""#, "audio/big.wav")),
        lane("t3", &clip(r#"time="0" duration="1""#, "audio/c.wav")),
        lane("t4", &clip(r#"time="0" duration="1""#, "audio/d.wav")),
    ]
    .concat();
    let files: [(&str, &[u8]); 4] = [("audio/a.wav", &small), ("audio/big.wav", &big), ("audio/c.wav", &small), ("audio/d.wav", &small)];
    let archive = zip_bytes(&project(&structure, &lanes), &files);
    // Three files may be read, each no larger than the small one.
    let (s, report) = read_with(archive.clone(), audio::Caps { files: 3, file_bytes: len, total_bytes: 1 << 40, decoded_bytes: 1 << 40 });
    assert_eq!(report, vec![line("1 audio files over the size limit"), line("1 audio files past the limit")]);
    let with_clips: Vec<_> = s.tracks.iter().filter(|t| !t.clips().is_empty()).map(|t| t.name.as_str()).collect();
    assert_eq!(with_clips, ["A", "C"]);
    // Room for the first two files and one byte short of the third: the third and fourth are past the total.
    let (s, report) = read_with(
        archive,
        audio::Caps { files: 10, file_bytes: big.len() as u64, total_bytes: len + big.len() as u64 + len - 1, decoded_bytes: 1 << 40 },
    );
    assert_eq!(report, vec![line("2 audio files past the total size limit")], "the bytes read of the one that did not fit count too");
    let with_clips: Vec<_> = s.tracks.iter().filter(|t| !t.clips().is_empty()).map(|t| t.name.as_str()).collect();
    assert_eq!(with_clips, ["A", "B"]);
}

#[test]
fn a_track_with_notes_keeps_them_and_its_audio_clips_are_counted() {
    let file = stereo(48_000);
    let structure = r#"<Track contentType="audio notes" id="t1" name="Keys"><Channel role="regular" audioChannels="2" id="c1"/></Track>
      <Track contentType="notes" id="t2" name="Loop"><Channel role="regular" audioChannels="2" id="c2"/></Track>"#;
    let lanes = [
        lane(
            "t1",
            &[
                clip(r#"time="0" duration="1""#, "audio/a.wav"),
                r#"<Clip time="2" duration="1"><Notes><Note time="0" duration="1" key="60"/></Notes></Clip>"#.into(),
            ]
            .concat(),
        ),
        lane("t2", &clip(r#"time="0" duration="1""#, "audio/a.wav")),
    ]
    .concat();
    let (s, report) = read(&project(structure, &lanes), &[("audio/a.wav", &wav(&file, RATE))]);
    assert_eq!(report, vec![line("1 audio clips on tracks that also hold notes (the notes are kept)")]);
    let kinds: Vec<_> = s.tracks.iter().map(|t| (t.name.as_str(), t.kind, t.clips().len(), t.clips().iter().all(Clip::is_audio))).collect();
    assert_eq!(
        kinds,
        vec![("Keys", TrackKind::Instrument, 1, false), ("Loop", TrackKind::Audio, 1, true)],
        "a notes track holding only audio clips is an audio track"
    );
    assert_plays(&s, "Loop", &file);
}

// ─── Through the real commands ───────────────────────────────────────────────────────────────

/// A session with two stereo audio tracks of known audio (one clip later than the start and into
/// its file) and an instrument track with a note.
fn original() -> (Engine, Vec<Vec<f32>>, Vec<Vec<f32>>) {
    let mut s = Session::new("Song", transit_time::SampleRate::HZ_48000);
    let (drums, bass) = (stereo(60_000), vec![tone(50_000, 0.8), tone(50_000, 0.3)]);
    for (name, audio, start, offset, volume) in [("Drums", &drums, 4_800, 0, -6.0), ("Bass", &bass, 0, 1_000, 0.0)] {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some(name));
        s.track_mut(t).unwrap().mixer.volume_db = volume;
        let src = add_source(&mut s, &format!("{name}.wav"), AudioBuffer { sample_rate: RATE, channels: audio.clone() }, None, FileFormat::Wav);
        let id = s.new_clip_id();
        let len = audio[0].len() as i64 - offset;
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, name, src, offset, start, len));
    }
    let keys = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
    let mut ins = transit_model::Insert::new(transit_model::DEFAULT_INSTRUMENT);
    crate::cmd::fill_builtin_defaults(&mut ins);
    s.track_mut(keys).unwrap().instrument = Some(ins);
    let notes = transit_midi::Sequence {
        notes: vec![Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 960 }].into(),
        ctrls: vec![],
    };
    let id = s.new_clip_id();
    s.track_mut(keys).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(id, "Keys", 0, 24_000, notes));
    (Engine::new(s), drums, bass)
}

/// The stem a written archive holds at `entry`, decoded.
fn stem(path: &Path, entry: &str) -> Vec<Vec<f32>> {
    use std::io::Read as _;
    let mut z = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let mut bytes = Vec::new();
    z.by_name(entry).unwrap().read_to_end(&mut bytes).unwrap();
    transit_audio_io::decode(&bytes, Some("wav")).unwrap().1.channels
}

#[test]
fn an_exported_session_opens_with_its_audio_sample_for_sample() {
    let dir = transit_test_support::TestDir::created("dawproject-audio-round-trip");
    let path = dir.join("song.dawproject");
    let (mut a, drums, bass) = original();
    a.execute("file.export_dawproject", &json!({"path": path})).unwrap();
    let mut b = Engine::default();
    let v = b.execute("session.open", &json!({"path": path})).unwrap();
    assert_eq!(
        v["not_imported"],
        json!([line("1 audio clips on tracks that also hold notes (the notes are kept)")]),
        "no audio track's clip is skipped"
    );
    let s = b.session();
    let kinds: Vec<_> = s.tracks.iter().map(|t| (t.name.as_str(), t.kind)).collect();
    assert_eq!(kinds, vec![("Drums", TrackKind::Audio), ("Bass", TrackKind::Audio), ("Keys", TrackKind::Instrument)]);
    assert!((s.tracks[0].mixer.volume_db - -6.0).abs() < 1e-6, "the fader comes from the channel, not the stem");
    assert!(matches!(&s.tracks[2].clips()[0].content, ClipContent::Midi { sequence } if sequence.notes.len() == 1));
    let end = a.session().content_end();
    for (i, (name, audio, start, offset)) in [("Drums", &drums, 4_800usize, 0usize), ("Bass", &bass, 0, 1_000)].into_iter().enumerate() {
        let stem = stem(&path, &format!("audio/track-{i}.wav"));
        assert_eq!(stem[0].len() as i64, end, "{name}: a full-length stem");
        // The stem is the track's audio as the session played it, at unity.
        let played = transit_mix::render_clips(a.session(), track_id(a.session(), name), Range::new(0, end));
        assert!(played == stem, "{name}: the stem is the original track's render");
        assert!(stem[0][start..start + 10] == audio[0][offset..offset + 10], "{name}: the stem holds the known audio");
        // One clip at the session start that plays the stem, through the playback code.
        assert_eq!(clips_of(s, name), vec![(0, end, 0)], "{name}");
        let got = transit_mix::render_clips(s, track_id(s, name), Range::new(0, end));
        assert!(got == stem, "{name}: the imported track renders the stem sample for sample");
        assert_plays(s, name, &stem);
    }
    assert_eq!(s.sources.len(), 2, "the instrument track's stem is not copied in");
    assert!(s.sources.iter().all(|x| x.unsaved && x.path.starts_with("Audio Files/")), "{:?}", s.sources);
    // The whole mix, through faders, pans and the main bus, with the instrument track (whose
    // sound is not imported) muted on both sides.
    let muted = |s: &Session| {
        let mut s = s.clone();
        s.tracks.iter_mut().filter(|t| t.name == "Keys").for_each(|t| t.mixer.mute = true);
        transit_mix::render_range(&s, Range::new(0, end), 512)
    };
    let (want, got) = (muted(a.session()), muted(s));
    assert!(want.iter().flatten().any(|x| *x != 0.0));
    let db = level_db(&got, &want);
    assert!(got == want, "the imported session's mix differs from the original's, at {db:+.3} dB");
}

#[test]
fn an_imported_session_saves_and_reopens_with_the_same_clips_and_audio() {
    let dir = transit_test_support::TestDir::created("dawproject-audio-save");
    let path = dir.join("song.dawproject");
    let file = stereo(48_000);
    let structure = [track("t1", "Lead", 2), track("t2", "Double", 2)].concat();
    let lanes = [
        lane("t1", &clip(r#"time="6" duration="2" playStart="1" contentTimeUnit="beats""#, "audio/x.wav")),
        lane("t2", &clip(r#"time="2" duration="1""#, "audio/x.wav")),
    ]
    .concat();
    std::fs::write(&path, zip_bytes(&project(&structure, &lanes), &[("audio/x.wav", &wav(&file, RATE))])).unwrap();
    let mut e = Engine::default();
    e.execute("session.open", &json!({"path": path})).unwrap();
    assert_eq!(e.path, None, "untitled");
    let saved = dir.join("Song/Song.transit");
    std::fs::create_dir_all(dir.join("Song")).unwrap();
    let v = e.execute("session.save", &json!({"path": saved})).unwrap();
    assert_eq!(v["audio_files_written"], 1, "the shared file is written once");
    let written: Vec<_> =
        std::fs::read_dir(dir.join("Song/Audio Files")).unwrap().map(|f| f.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(written, ["Lead.wav"]);
    let mut back = Engine::default();
    back.execute("session.open", &json!({"path": saved})).unwrap();
    let (before, after) = (e.session(), back.session());
    for name in ["Lead", "Double"] {
        assert_eq!(clips_of(after, name), clips_of(before, name), "{name}");
        assert_plays(after, name, &file);
    }
    assert_eq!(clips_of(after, "Lead"), vec![(140_800, 38_400, 19_200)]);
    assert!(after.sources.iter().all(|x| !x.unsaved && x.path == "Audio Files/Lead.wav"), "{:?}", after.sources);
}

#[test]
fn play_stop_ends_the_content_inside_a_longer_window() {
    let file = stereo(192_000);
    let lanes = format!(
        r#"<Lanes track="t1" timeUnit="seconds"><Clips>{}</Clips></Lanes>"#,
        clip(r#"time="0" duration="4" playStart="0" playStop="1" contentTimeUnit="seconds""#, "audio/a.wav")
    );
    let (s, report) = read(&project(&track("t1", "Vox", 2), &lanes), &[("audio/a.wav", &wav(&file, RATE))]);
    assert!(report.is_empty(), "{report:?}");
    // The four-second window plays one second of the file, then silence.
    let got = transit_mix::render_clips(&s, track_id(&s, "Vox"), Range::new(0, 192_000));
    let want: Vec<Vec<f32>> = file.iter().map(|ch| ch.iter().enumerate().map(|(i, x)| if i < 48_000 { *x } else { 0.0 }).collect()).collect();
    assert!(got[0][47_999] != 0.0 && got[0][48_000..].iter().all(|x| *x == 0.0), "the content stops at playStop");
    assert!(got == want, "exactly the first second of the file");
}

#[test]
fn a_warp_across_a_tempo_change_is_counted_even_when_its_points_agree() {
    // 120 BPM to beat 2, then 60 BPM: beat 4 is 3 s in, so both points match unwarped playback,
    // but the format interpolates linearly between them (beat 1 would be 0.75 s, not 0.5 s).
    let file = stereo(192_000);
    let clip = r#"<Clip time="0" duration="4" contentTimeUnit="beats" playStart="0"><Warps timeUnit="beats" contentTimeUnit="seconds"><Audio channels="2" sampleRate="48000" timeUnit="seconds"><File path="audio/a.wav"/></Audio><Warp time="0" contentTime="0"/><Warp time="4" contentTime="3"/></Warps></Clip>"#;
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<Project version="1.0">
  <Transport><Tempo unit="bpm" value="120"/><TimeSignature numerator="4" denominator="4"/></Transport>
  <Structure>{}</Structure>
  <Arrangement><Lanes timeUnit="beats">{}</Lanes>
    <TempoAutomation timeUnit="beats" unit="bpm"><Target/><RealPoint time="0" value="120"/><RealPoint time="2" value="60"/></TempoAutomation>
  </Arrangement>
</Project>"#,
        track("t1", "Vox", 2),
        lane("t1", clip)
    );
    let (s, report) = read(&xml, &[("audio/a.wav", &wav(&file, RATE))]);
    assert_eq!(report, vec![line("1 warped audio clips")]);
    assert!(s.tracks[0].clips().is_empty() && s.sources.is_empty());
}

fn decodes() -> usize {
    audio::DECODES.with(std::cell::Cell::get)
}

fn two_files(a: &[u8], b: &[u8], caps: audio::Caps) -> (Session, Vec<String>, usize) {
    let structure = [track("t1", "A", 2), track("t2", "B", 2)].concat();
    let lanes = [lane("t1", &clip(r#"time="0" duration="1""#, "audio/a.wav")), lane("t2", &clip(r#"time="0" duration="1""#, "audio/b.wav"))].concat();
    let before = decodes();
    let (s, report) = read_with(zip_bytes(&project(&structure, &lanes), &[("audio/a.wav", a), ("audio/b.wav", b)]), caps);
    (s, report, decodes() - before)
}

#[test]
fn the_decoded_budget_is_checked_from_the_header_before_decoding() {
    // 1,000 stereo frames hold 8,000 bytes as 32-bit samples, and their overview 1,032 more (per
    // channel 32 + 8 + 2 + 1 blocks of 12 bytes): 9,032 bytes kept.
    let file = wav(&stereo(1_000), RATE);
    let caps = audio::Caps { files: 10, file_bytes: 1 << 30, total_bytes: 1 << 40, decoded_bytes: 9_032 + 9_031 };
    let (s, report, decoded) = two_files(&file, &file, caps);
    assert_eq!(report, vec![line("1 audio files past the total size limit")]);
    assert_eq!(decoded, 1, "the file past the budget was never decoded");
    let with_clips: Vec<_> = s.tracks.iter().filter(|t| !t.clips().is_empty()).map(|t| t.name.as_str()).collect();
    assert_eq!(with_clips, ["A"]);
    let (_, report, decoded) = two_files(&file, &file, audio::Caps { decoded_bytes: 18_064, ..caps });
    assert!(report.is_empty(), "{report:?}");
    assert_eq!(decoded, 2);
    // At 44.1 kHz the conversion's copy counts too: 1,000 frames become at most 1,089 at 48 kHz,
    // so the file is budgeted 8,000 + 8,712 bytes of samples and 1,152 of overview (35 + 9 + 3 + 1
    // blocks per channel): 17,864.
    let slow = wav(&stereo(1_000), 44_100);
    let (s, report, decoded) = two_files(&slow, &file, audio::Caps { decoded_bytes: 17_863, ..caps });
    assert_eq!(report, vec![line("1 audio files past the total size limit")]);
    assert_eq!(decoded, 1, "only the second file was decoded");
    assert_eq!(s.sources.len(), 1);
    let (s, report, _) = two_files(&slow, &file, audio::Caps { decoded_bytes: 17_864 + 9_032, ..caps });
    assert!(report.is_empty(), "{report:?}");
    // The budget rounds the converted length up (1,089 frames); the converter makes 1,088.
    assert_eq!(s.sources.iter().map(|x| x.frames).collect::<Vec<_>>(), [1_088, 1_000]);
}

#[test]
fn a_header_shorter_than_the_audio_cannot_get_past_the_budget() {
    // A FLAC file whose stream header claims 100 frames and holds 4,096.
    let audio = AudioBuffer { sample_rate: RATE, channels: vec![tone(4_096, 0.5)] };
    let mut flac = transit_audio_io::encode(&audio, &EncodeOptions { format: FileFormat::Flac, ..EncodeOptions::default() }).unwrap();
    assert_eq!(&flac[..4], b"fLaC");
    // STREAMINFO: the 36-bit total sample count is the low nibble of byte 21 and bytes 22 to 25.
    flac[21] &= 0xF0;
    flac[22..26].copy_from_slice(&100u32.to_be_bytes());
    assert_eq!(transit_audio_io::probe(&flac, Some("flac")).unwrap().frames, 100, "the header now claims 100 frames");
    let structure = track("t1", "Vox", 1);
    let lanes = lane("t1", &clip(r#"time="0" duration="1""#, "audio/a.flac"));
    let before = decodes();
    let (s, report) = read(&project(&structure, &lanes), &[("audio/a.flac", &flac)]);
    assert_eq!(decodes() - before, 1);
    assert_eq!(report, vec![line("1 audio files damaged or cut short in the project file")]);
    assert!(s.sources.is_empty() && s.tracks[0].clips().is_empty());
}

#[test]
fn channel_layouts_import_at_their_width_and_are_never_folded() {
    let six: Vec<Vec<f32>> = (0..6).map(|c| tone(24_000, 0.1 * (c as f32 + 1.0))).collect();
    let (mono, two) = (vec![tone(24_000, 0.6)], stereo(24_000));
    let structure =
        [track("t1", "Surround", 6), track("t2", "Narrow", 2), track("t3", "Wide", 10), track("t4", "Fold", 1), track("t5", "Spread", 2)].concat();
    let at0 = r#"time="0" duration="1""#;
    let lanes = [
        lane("t1", &clip(at0, "audio/six.wav")),
        lane("t2", &clip(at0, "audio/six.wav")),
        // A file only a clip that does not fit plays: decoded, then left out with its clip.
        lane("t3", &clip(at0, "audio/six-b.wav")),
        lane("t4", &clip(at0, "audio/two.wav")),
        lane("t5", &clip(at0, "audio/mono.wav")),
    ]
    .concat();
    let six_bytes = wav(&six, RATE);
    let files: [(&str, &[u8]); 4] =
        [("audio/six.wav", &six_bytes), ("audio/six-b.wav", &six_bytes), ("audio/two.wav", &wav(&two, RATE)), ("audio/mono.wav", &wav(&mono, RATE))];
    let (s, report) = read(&project(&structure, &lanes), &files);
    assert_eq!(
        report,
        vec![
            line("2 audio clips whose channels do not match their track (more than two on either side)"),
            "Changed on import from the DAWproject: 1 stereo audio clips on mono tracks, which play the average of both sides (a one-sided or uncorrelated signal is quieter)".to_string(),
        ]
    );
    let widths: Vec<_> = s.tracks.iter().map(|t| (t.name.as_str(), t.format, t.clips().len())).collect();
    assert_eq!(
        widths,
        vec![
            ("Surround", ChannelFormat::Surround51, 1),
            ("Narrow", ChannelFormat::Stereo, 0),
            ("Wide", ChannelFormat::Stereo, 0),
            ("Fold", ChannelFormat::Mono, 1),
            ("Spread", ChannelFormat::Stereo, 1)
        ],
        "a declared width transit has is kept; ten channels has none"
    );
    assert_plays(&s, "Surround", &six);
    assert_plays(&s, "Spread", &mono);
    // A stereo file on a mono track plays the average of its sides, as on any mono track.
    let got = transit_mix::render_clips(&s, track_id(&s, "Fold"), Range::new(0, 24_000));
    let want: Vec<f32> = two[0].iter().zip(&two[1]).map(|(l, r)| (l + r) / 2.0).collect();
    assert!(got == vec![want], "the mono track plays (L + R) / 2");
    assert_eq!(s.sources.len(), 3, "every source is played by a clip");
    assert_eq!(s.pool.len(), 3, "and nothing else is held");
}

/// The level of `got` against `want` in dB (RMS over every channel).
fn level_db(got: &[Vec<f32>], want: &[Vec<f32>]) -> f64 {
    let rms = |x: &[Vec<f32>]| (x.iter().flatten().map(|v| f64::from(*v).powi(2)).sum::<f64>()).sqrt();
    20.0 * (rms(got) / rms(want)).log10()
}

#[test]
fn mono_and_stereo_tracks_come_back_at_their_level_through_export_and_open() {
    let dir = transit_test_support::TestDir::created("dawproject-audio-level");
    let path = dir.join("level.dawproject");
    let mut s = Session::new("Level", transit_time::SampleRate::HZ_48000);
    let tracks = [
        ("Lead", ChannelFormat::Mono, -6.0, vec![-0.5], vec![tone(30_000, 0.7)]),
        ("Pad", ChannelFormat::Stereo, -6.0, vec![-1.0, 0.5], stereo(30_000)),
        ("Center", ChannelFormat::Mono, 0.0, vec![0.0], vec![tone(30_000, -0.4)]),
    ];
    for (i, (name, format, volume, pan, audio)) in tracks.iter().enumerate() {
        let t = s.add_track(TrackKind::Audio, *format, Some(name));
        let m = &mut s.track_mut(t).unwrap().mixer;
        (m.volume_db, m.pan) = (*volume, pan.clone());
        let src = add_source(&mut s, &format!("{name}.wav"), AudioBuffer { sample_rate: RATE, channels: audio.clone() }, None, FileFormat::Wav);
        let id = s.new_clip_id();
        let start = 1_000 * i as i64;
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, *name, src, 0, start, 30_000));
    }
    let mut a = Engine::new(s);
    a.execute("file.export_dawproject", &json!({"path": path})).unwrap();
    let mut b = Engine::default();
    let v = b.execute("session.open", &json!({"path": path})).unwrap();
    let end = a.session().content_end();
    let original = transit_mix::render_range(a.session(), Range::new(0, end), 512);
    let imported = transit_mix::render_range(b.session(), Range::new(0, end), 512);
    assert!(original.iter().flatten().any(|x| *x != 0.0));
    if imported != original {
        // Each track alone, for the figure of the one that is off.
        let alone = |s: &Session, name: &str| {
            let mut s = s.clone();
            s.tracks.iter_mut().for_each(|t| t.mixer.mute = t.name != name);
            transit_mix::render_range(&s, Range::new(0, end), 512)
        };
        let per: Vec<String> =
            ["Lead", "Pad", "Center"].iter().map(|n| format!("{n} {:+.3} dB", level_db(&alone(b.session(), n), &alone(a.session(), n)))).collect();
        panic!("the full mix differs, at {:+.3} dB ({})", level_db(&imported, &original), per.join(", "));
    }
    assert_eq!(stem(&path, "audio/track-0.wav").len(), 1, "a mono track's stem is one channel");
    assert_eq!(v["not_imported"], json!([]));
    let formats: Vec<_> = b.session().tracks.iter().map(|t| (t.name.as_str(), t.format)).collect();
    assert_eq!(formats, vec![("Lead", ChannelFormat::Mono), ("Pad", ChannelFormat::Stereo), ("Center", ChannelFormat::Mono)]);
}

#[test]
fn a_mono_track_with_stereo_processing_after_it_exports_as_a_stereo_pair_and_is_named() {
    let dir = transit_test_support::TestDir::created("dawproject-audio-wide-mono");
    let path = dir.join("wide.dawproject");
    let mut s = Session::new("Wide", transit_time::SampleRate::HZ_48000);
    // The mono track feeds a mono bus whose aux returns centered: both sides sound after the strip.
    let bus = s.add_bus("Mono bus", ChannelFormat::Mono);
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vocal"));
    s.track_mut(t).unwrap().mixer.output = transit_model::Route::Bus(bus);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Return"));
    s.track_mut(aux).unwrap().mixer.input = transit_model::Route::Bus(bus);
    let src = add_source(&mut s, "v.wav", AudioBuffer { sample_rate: RATE, channels: vec![tone(20_000, 0.5)] }, None, FileFormat::Wav);
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "Vocal", src, 0, 0, 20_000));
    let mut a = Engine::new(s);
    let reply = a.execute("file.export_dawproject", &json!({"path": path})).unwrap();
    let notes = reply["notes"].as_array().unwrap();
    assert!(
        notes.iter().any(|n| n == "Mono tracks exported with stereo stems (not routed straight to a plain main output, so their panned level may not come back the same): Vocal."),
        "{notes:?}"
    );
    let stem = stem(&path, "audio/track-0.wav");
    assert!(stem.len() == 2 && stem[1].iter().any(|x| *x != 0.0), "a two-channel stem");
    let mut b = Engine::default();
    b.execute("session.open", &json!({"path": path})).unwrap();
    let vocal = b.session().tracks.iter().find(|t| t.name == "Vocal").unwrap();
    assert_eq!(vocal.format, ChannelFormat::Stereo, "declared as wide as its stem");
    assert_plays(b.session(), "Vocal", &stem);
}

#[test]
fn an_empty_content_window_still_covers_the_clip_under_it() {
    let file = stereo(192_000);
    let bytes = wav(&file, RATE);
    // The empty clip names a file no other clip plays: it is never read.
    let lanes = format!(
        r#"<Lanes track="t1" timeUnit="seconds"><Clips>{}{}</Clips></Lanes>"#,
        clip(r#"time="0" duration="4" playStart="0" contentTimeUnit="seconds""#, "audio/a.wav"),
        clip(r#"time="1" duration="2" playStart="0.5" playStop="0.5" contentTimeUnit="seconds""#, "audio/other.wav")
    );
    let (bytes_before, decodes_before) = (entry_bytes(), decodes());
    let (s, report) = read(&project(&track("t1", "Vox", 2), &lanes), &[("audio/a.wav", &bytes), ("audio/other.wav", &bytes)]);
    // The earlier clip sounds from 0 to 1 s and from 3 to 4 s; the later one plays nothing.
    assert_silence_from_1_to_3(&s, &file);
    assert_eq!((entry_bytes() - bytes_before, decodes() - decodes_before), (bytes.len() as u64, 1), "only the audible clip's file was read");
    assert_eq!(s.sources.len(), 1);
    assert_eq!(report, vec![line("1 overlapping clips (the later one covers the earlier)")]);
}

/// The track Vox plays `file` from 0 to 1 s and from 3 to 4 s, silence between.
fn assert_silence_from_1_to_3(s: &Session, file: &[Vec<f32>]) {
    let got = transit_mix::render_clips(s, track_id(s, "Vox"), Range::new(0, 192_000));
    let want: Vec<Vec<f32>> =
        file.iter().map(|ch| ch.iter().enumerate().map(|(i, x)| if (48_000..144_000).contains(&i) { 0.0 } else { *x }).collect()).collect();
    assert!(got[0][48_000..144_000].iter().all(|x| *x == 0.0), "silence from 1 to 3 s");
    assert!(got == want);
    assert_eq!(clips_of(s, "Vox"), vec![(0, 48_000, 0), (144_000, 48_000, 144_000)]);
}

#[test]
fn a_clip_that_cannot_be_imported_still_covers_as_silence() {
    let file = stereo(192_000);
    let under = clip(r#"time="0" duration="4" playStart="0" contentTimeUnit="seconds""#, "audio/a.wav");
    let stretched = r#"<Clip time="1" duration="2" contentTimeUnit="seconds" playStart="0"><Warps timeUnit="seconds" contentTimeUnit="seconds"><Audio channels="2" sampleRate="48000" timeUnit="seconds"><File path="audio/a.wav"/></Audio><Warp time="0" contentTime="0"/><Warp time="1" contentTime="2"/></Warps></Clip>"#;
    let cases = [
        (clip(r#"time="1" duration="2" contentTimeUnit="seconds""#, "audio/missing.wav"), "1 audio files missing from the project file"),
        (stretched.to_string(), "1 warped audio clips"),
    ];
    for (over, counted) in cases {
        let lanes = format!(r#"<Lanes track="t1" timeUnit="seconds"><Clips>{under}{over}</Clips></Lanes>"#);
        let (s, report) = read(&project(&track("t1", "Vox", 2), &lanes), &[("audio/a.wav", &wav(&file, RATE))]);
        assert_silence_from_1_to_3(&s, &file);
        // The report lists each kind in name order, the changes after what was left out.
        let mut want = vec![line(counted), line("1 overlapping clips (the later one covers the earlier)")];
        want.sort();
        want.push(
            "Changed on import from the DAWproject: 1 audio clips that could not be imported leave silence where they covered other clips".into(),
        );
        assert_eq!(report, want);
    }
}

#[test]
fn a_warp_must_be_a_move_over_the_whole_clip_and_rise_in_both_times() {
    let file = stereo(96_000);
    let warped = |points: &str| {
        format!(
            r#"<Clip time="0" duration="1" contentTimeUnit="seconds" playStart="0"><Warps timeUnit="seconds" contentTimeUnit="seconds"><Audio channels="2" sampleRate="48000" timeUnit="seconds"><File path="audio/a.wav"/></Audio>{points}</Warps></Clip>"#
        )
    };
    // Within half a sample of a move at its two points, but a slope of 2: a second in, the file is
    // a second ahead of unwarped playback.
    let cases = [
        ("Steep", r#"<Warp time="0" contentTime="0"/><Warp time="0.00001" contentTime="0.00002"/>"#),
        ("Same time", r#"<Warp time="0" contentTime="0"/><Warp time="0" contentTime="0.5"/>"#),
        ("Backward", r#"<Warp time="0" contentTime="0.5"/><Warp time="0.5" contentTime="0.25"/>"#),
        ("Flat", r#"<Warp time="0" contentTime="0.5"/><Warp time="0.5" contentTime="0.5"/>"#),
        // A move over the clip, then a point after it that goes back: not a mapping that rises.
        (
            "Back after",
            r#"<Warp time="0" contentTime="0.25"/><Warp time="0.5" contentTime="0.75"/><Warp time="1" contentTime="1.25"/><Warp time="3" contentTime="1"/>"#,
        ),
    ];
    let structure: String = cases.iter().enumerate().map(|(i, (name, _))| track(&format!("t{i}"), name, 2)).collect();
    let mut lanes: String = cases.iter().enumerate().map(|(i, (_, points))| lane(&format!("t{i}"), &warped(points))).collect();
    // A true move in a seconds lane still imports: a quarter second in throughout.
    let structure = format!("{structure}{}", track("tm", "Moved", 2));
    lanes.push_str(&lane("tm", &warped(r#"<Warp time="0" contentTime="0.25"/><Warp time="0.5" contentTime="0.75"/>"#)));
    let xml = project(&structure, &lanes).replace(r#"<Lanes timeUnit="beats">"#, r#"<Lanes timeUnit="seconds">"#);
    let (s, report) = read(&xml, &[("audio/a.wav", &wav(&file, RATE))]);
    for (name, _) in cases {
        assert!(clips_of(&s, name).is_empty(), "{name} was imported");
    }
    assert_eq!(report, vec![line("5 warped audio clips")]);
    assert_eq!(clips_of(&s, "Moved"), vec![(0, 48_000, 12_000)]);
    assert_plays(&s, "Moved", &file);
}

#[test]
fn a_surround_track_in_a_stereo_session_exports_at_its_stem_width_and_comes_back() {
    let dir = transit_test_support::TestDir::created("dawproject-audio-surround");
    let path = dir.join("surround.dawproject");
    let mut s = Session::new("Surround", transit_time::SampleRate::HZ_48000);
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Surround51, Some("Bed"));
    s.track_mut(t).unwrap().mixer.volume_db = -6.0;
    let six: Vec<Vec<f32>> = (0..6).map(|c| tone(20_000, 0.1 * (c as f32 + 1.0))).collect();
    let src = add_source(&mut s, "bed.wav", AudioBuffer { sample_rate: RATE, channels: six }, None, FileFormat::Wav);
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "Bed", src, 0, 0, 20_000));
    let mut a = Engine::new(s);
    let reply = a.execute("file.export_dawproject", &json!({"path": path})).unwrap();
    let mut b = Engine::default();
    let v = b.execute("session.open", &json!({"path": path})).unwrap();
    let end = a.session().content_end();
    let original = transit_mix::render_range(a.session(), Range::new(0, end), 512);
    let imported = transit_mix::render_range(b.session(), Range::new(0, end), 512);
    assert!(original.iter().flatten().any(|x| *x != 0.0));
    // The original applies the fader to six channels and folds them to stereo; the reopened track
    // applies it to the folded pair. The same arithmetic in another order: the two mixes may differ
    // by float rounding only, a few units in the last place of the loudest sample.
    let worst = original.iter().flatten().zip(imported.iter().flatten()).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
    let peak = original.iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()));
    let db = level_db(&imported, &original);
    assert!(
        worst <= 4.0 * f32::EPSILON * peak && db.abs() < 1e-4,
        "the full mix differs beyond rounding: {db:+.6} dB, worst sample {worst:e} against a peak of {peak}"
    );
    assert_eq!(original.len(), imported.len());
    assert_eq!(v["not_imported"], json!([]), "the clip is not left out");
    let notes = reply["notes"].as_array().unwrap();
    assert!(notes.iter().any(|n| n == "Tracks exported at their stem's channel count rather than their own: Bed (6 to 2 channels)."), "{notes:?}");
    assert_eq!(b.session().tracks[0].format, ChannelFormat::Stereo);
}

#[test]
fn a_mono_track_through_a_bus_and_a_panned_aux_takes_the_fallback() {
    // A centered mono track into a mono bus, returned by a mono aux panned hard left: its right
    // side is silent, but its left side is not the strip's unpanned output.
    let dir = transit_test_support::TestDir::created("dawproject-audio-aux-left");
    let path = dir.join("aux.dawproject");
    let mut s = Session::new("Aux", transit_time::SampleRate::HZ_48000);
    let bus = s.add_bus("Mono bus", ChannelFormat::Mono);
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vocal"));
    s.track_mut(t).unwrap().mixer.output = transit_model::Route::Bus(bus);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Return"));
    s.track_mut(aux).unwrap().mixer.input = transit_model::Route::Bus(bus);
    s.track_mut(aux).unwrap().mixer.pan = vec![-1.0];
    let src = add_source(&mut s, "v.wav", AudioBuffer { sample_rate: RATE, channels: vec![tone(20_000, 0.5)] }, None, FileFormat::Wav);
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "Vocal", src, 0, 0, 20_000));
    let mut a = Engine::new(s);
    let reply = a.execute("file.export_dawproject", &json!({"path": path})).unwrap();
    let mut b = Engine::default();
    b.execute("session.open", &json!({"path": path})).unwrap();
    let end = a.session().content_end();
    let original = transit_mix::render_range(a.session(), Range::new(0, end), 512);
    let imported = transit_mix::render_range(b.session(), Range::new(0, end), 512);
    assert!(original[0].iter().any(|x| *x != 0.0) && original[1].iter().all(|x| *x == 0.0), "the original sounds on the left only");
    let db = level_db(&imported, &original);
    assert!(imported == original, "the reopened mix differs, at {db:+.3} dB");
    let notes = reply["notes"].as_array().unwrap();
    assert!(
        notes.iter().any(|n| n == "Mono tracks exported with stereo stems (not routed straight to a plain main output, so their panned level may not come back the same): Vocal."),
        "{notes:?}"
    );
    assert!(notes.iter().any(|n| n == "Tracks exported at their stem's channel count rather than their own: Vocal (1 to 2 channels)."), "{notes:?}");
}

/// Mono FLAC of `frames` frames (`channels` channels), its STREAMINFO patched by `patch`.
fn flac(channels: usize, frames: usize, patch: impl Fn(&mut Vec<u8>)) -> Vec<u8> {
    let audio = AudioBuffer { sample_rate: RATE, channels: (0..channels).map(|c| tone(frames, 0.3 + 0.2 * c as f32)).collect() };
    let mut bytes = transit_audio_io::encode(&audio, &EncodeOptions { format: FileFormat::Flac, ..EncodeOptions::default() }).unwrap();
    assert_eq!(&bytes[..4], b"fLaC");
    patch(&mut bytes);
    bytes
}

#[test]
fn a_short_file_claiming_a_huge_length_keeps_only_what_it_holds() {
    // 5,000 frames whose STREAMINFO claims 2^27: within the budget, so it is decoded, and the
    // source keeps exactly the frames it decoded (no room reserved from the claim, no growth slack).
    let bytes = flac(1, 5_000, |b| {
        b[21] &= 0xF0;
        b[22..26].copy_from_slice(&(1u32 << 27).to_be_bytes());
    });
    assert_eq!(transit_audio_io::probe(&bytes, Some("flac")).unwrap().frames, 1 << 27);
    let lanes = lane("t1", &clip(r#"time="0" duration="1""#, "audio/a.flac"));
    let (s, report) = read(&project(&track("t1", "Vox", 1), &lanes), &[("audio/a.flac", &bytes)]);
    assert!(report.is_empty(), "{report:?}");
    let audio = s.pool.get(s.sources[0].id).unwrap();
    assert_eq!((audio.buffer.frames(), audio.buffer.channels[0].capacity()), (5_000, 5_000), "kept without spare room");
}

#[test]
fn a_file_whose_channels_differ_from_its_header_is_never_decoded_past_the_budget() {
    // Stereo audio whose STREAMINFO says mono, and mono audio whose STREAMINFO says stereo: the
    // decoder refuses both shapes when it opens them, so neither is decoded. This proves the
    // probe's refusal only: it would pass with the per-packet and post-decode budget checks
    // removed, which no input built here reaches.
    let cases = [flac(2, 4_096, |b| b[20] &= !0b0000_1110), flac(1, 4_096, |b| b[20] |= 0b0000_0010)];
    for bytes in cases {
        assert!(transit_audio_io::probe(&bytes, Some("flac")).is_err(), "the decoder refuses the shape");
        let lanes = lane("t1", &clip(r#"time="0" duration="1""#, "audio/a.flac"));
        let before = decodes();
        let (s, report) = read(&project(&track("t1", "Vox", 2), &lanes), &[("audio/a.flac", &bytes)]);
        assert_eq!(report, vec![line("1 audio files transit cannot decode")]);
        assert_eq!(decodes() - before, 0, "never decoded");
        assert!(s.sources.is_empty());
    }
}

#[test]
fn a_linked_or_fileless_audio_clip_covers_as_silence() {
    let file = stereo(192_000);
    let under = r#"<Clip time="0" duration="4" playStart="0" contentTimeUnit="seconds"><Audio id="audio-id" channels="2" sampleRate="48000" timeUnit="seconds"><File path="audio/a.wav"/></Audio></Clip>"#;
    let cases = [
        (r#"<Clip time="1" duration="2" contentTimeUnit="seconds" reference="audio-id"/>"#, "1 linked clips"),
        (
            r#"<Clip time="1" duration="2" contentTimeUnit="seconds"><Audio channels="2" sampleRate="48000" timeUnit="seconds"/></Clip>"#,
            "1 audio clips",
        ),
    ];
    for (over, counted) in cases {
        let lanes = format!(r#"<Lanes track="t1" timeUnit="seconds"><Clips>{under}{over}</Clips></Lanes>"#);
        let (s, report) = read(&project(&track("t1", "Vox", 2), &lanes), &[("audio/a.wav", &wav(&file, RATE))]);
        assert_silence_from_1_to_3(&s, &file);
        let mut want = vec![line(counted), line("1 overlapping clips (the later one covers the earlier)")];
        want.sort();
        want.push(
            "Changed on import from the DAWproject: 1 audio clips that could not be imported leave silence where they covered other clips".into(),
        );
        assert_eq!(report, want);
    }
}

#[test]
fn linked_clips_keep_their_side_and_linked_audio_alone_makes_an_audio_track() {
    let structure = r#"<Track contentType="notes" id="t1" name="Keys"><Channel role="regular" audioChannels="2" id="c1"/></Track>
      <Track contentType="notes" id="t2" name="Linked"><Channel role="regular" audioChannels="2" id="c2"/></Track>
      <Track contentType="audio" id="t3" name="Source"><Channel role="regular" audioChannels="2" id="c3"/></Track>"#;
    let lanes = [
        // A note clip and a linked note clip: the notes side, as before.
        lane("t1", r#"<Clip time="0" duration="1"><Notes id="n1"><Note time="0" duration="1" key="60"/></Notes></Clip><Clip time="2" duration="1" reference="n1"/>"#),
        // Only a linked audio clip: an audio track, not a notes track.
        lane("t2", r#"<Clip time="0" duration="1" reference="audio-id"/>"#),
        lane("t3", r#"<Clip time="4" duration="1"><Audio id="audio-id" channels="2" sampleRate="48000"><File path="audio/a.wav"/></Audio></Clip>"#),
    ]
    .concat();
    let (s, report) = read(&project(structure, &lanes), &[("audio/a.wav", &wav(&stereo(48_000), RATE))]);
    assert_eq!(report, vec![line("2 linked clips")]);
    let kinds: Vec<_> = s.tracks.iter().map(|t| (t.name.as_str(), t.kind, t.clips().len())).collect();
    assert_eq!(kinds, vec![("Keys", TrackKind::Instrument, 1), ("Linked", TrackKind::Audio, 0), ("Source", TrackKind::Audio, 1)]);
}

#[test]
fn a_linked_note_only_track_and_a_notes_plus_linked_audio_track_keep_the_notes_side() {
    let structure = r#"<Track contentType="notes" id="t1" name="Keys"><Channel role="regular" audioChannels="2" id="c1"/></Track>
      <Track contentType="notes" id="t2" name="Echo"><Channel role="regular" audioChannels="2" id="c2"/></Track>
      <Track contentType="audio notes" id="t3" name="Mixed"><Channel role="regular" audioChannels="2" id="c3"/></Track>
      <Track contentType="audio" id="t4" name="Source"><Channel role="regular" audioChannels="2" id="c4"/></Track>"#;
    let lanes = [
        lane("t1", r#"<Clip time="0" duration="1"><Notes id="n1"><Note time="0" duration="1" key="60"/></Notes></Clip>"#),
        // Only a linked note clip: still a notes track.
        lane("t2", r#"<Clip time="0" duration="1" reference="n1"/>"#),
        // A note clip and a linked audio clip: the notes are kept, the audio counted.
        lane("t3", r#"<Clip time="0" duration="1"><Notes><Note time="0" duration="1" key="62"/></Notes></Clip><Clip time="2" duration="1" reference="audio-id"/>"#),
        lane("t4", r#"<Clip time="4" duration="1"><Audio id="audio-id" channels="2" sampleRate="48000"><File path="audio/a.wav"/></Audio></Clip>"#),
    ]
    .concat();
    let (s, report) = read(&project(structure, &lanes), &[("audio/a.wav", &wav(&stereo(48_000), RATE))]);
    assert_eq!(report, vec![line("1 audio clips on tracks that also hold notes (the notes are kept)"), line("1 linked clips")]);
    let kinds: Vec<_> = s.tracks.iter().map(|t| (t.name.as_str(), t.kind, t.clips().len())).collect();
    assert_eq!(
        kinds,
        vec![
            ("Keys", TrackKind::Instrument, 1),
            ("Echo", TrackKind::Instrument, 0),
            ("Mixed", TrackKind::Instrument, 1),
            ("Source", TrackKind::Audio, 1)
        ]
    );
}
