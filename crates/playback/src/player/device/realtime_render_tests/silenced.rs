//! A plug-in taken out and a real-time render: the files hold the silenced track as live playback
//! plays it, and the render's report says which plug-in silenced which track and where, as an
//! offline export's does.
use super::*;
use crate::realtime_render::{RenderReport, SilencedTrack};
use transit_mix::{Contained, ContainedCause};

/// [`rig_with`] for a session `edit` changed first.
pub(super) fn rig_of(edit: impl FnOnce(&mut Session)) -> Rig {
    let midi = Fake::default();
    let (mut s, synth, key) = session(&midi, false);
    edit(&mut s);
    let audio = ab::fake::FakeBackend::new(ab::Format::new(SR, 2, ab::SampleFormat::F32)).with_capture(2, true);
    let fallback = ab::fake::FakeBackend::new(ab::Format::new(SR, 2, ab::SampleFormat::F32));
    let cfg = AudioConfig::default();
    let mut player = Player::open_native_or_cpal(Arc::new(s.clone()), &cfg, &audio, &fallback).unwrap();
    player.midi.get_mut().as_mut().unwrap().enable(midi.io());
    player.set_io(IoMap::for_device("test", "fake duplex", 2, 2)).unwrap();
    let recorder = player.open_input(&cfg).expect("the duplex input");
    player.set_input(Arc::clone(&recorder.monitor)).unwrap();
    let dir = transit_test_support::TestDir::new("rt-render-silenced");
    std::fs::create_dir_all(&dir).unwrap();
    let rig = Rig { player, audio, midi, key, synth, session: s, _recorder: recorder, dir };
    until("the destination opens", || {
        let _ = feed(&rig, 1, 0.0);
        rig.player.midi_status().unwrap().output.track(synth) == Some(&crate::player::midi_out::DestinationState::Connected)
    });
    rig
}

/// A Gain at +6 dB: handed the largest float it puts out infinity.
pub(super) fn gain6() -> transit_model::Insert {
    let mut g = transit_model::Insert::new("gain");
    g.params.insert("gain".into(), 6.0);
    g
}

/// Pumps `blocks` blocks with `level` on both inputs; the peak of the last block the device got.
pub(super) fn feed(rig: &Rig, blocks: usize, level: f32) -> f32 {
    let format = ab::Format::new(SR, 2, ab::SampleFormat::F32);
    let (mut output, input) = (vec![0.0f32; BLOCK * 2], vec![level; BLOCK * 2]);
    let mut peak = 0.0f32;
    for _ in 0..blocks {
        rig.audio.pump_capture(BLOCK, ab::Stamp::INVALID, format, &mut SliceSource { data: &input, channels: 2 });
        rig.audio.pump_render(BLOCK, ab::Stamp::INVALID, &mut SliceSink { data: &mut output, channels: 2 });
        rig.player.service().unwrap();
        peak = output.iter().fold(0.0, |m, x| if x.abs() > m || x.is_nan() { x.abs() } else { m });
    }
    peak
}

/// Renders the range with `level` on the inputs throughout: the report that carries the result.
pub(super) fn render_with(rig: &Rig, level: f32, sink: Box<dyn RenderSink>) -> RenderReport {
    rig.player.start_realtime_render(&spec(rig, LEN), sink).unwrap_or_else(|e| panic!("{e}"));
    let mut done = RenderReport::default();
    until("the render completes while the device runs", || {
        let _ = feed(rig, 1, level);
        done = rig.player.realtime_render_poll();
        done.result.is_some()
    });
    until("the stop is applied by the device", || {
        let _ = feed(rig, 1, level);
        !rig.player.is_playing()
    });
    done
}

/// The software track plays 0.25 with one sample at the largest float at `bad` (none when
/// `None`), through a Gain at +6 dB and a reverb.
fn overflowing(bad: Option<usize>) -> (Rig, TrackId) {
    let mut track = None;
    let rig = rig_of(|s| {
        let id = s.tracks[0].id;
        track = Some(id);
        let mut sig = vec![0.25f32; 4 * SR as usize];
        if let Some(bad) = bad {
            sig[bad] = f32::MAX;
        }
        let src = transit_model::SourceId(s.next_id + 30_000);
        s.pool.insert(
            src,
            Arc::new(transit_model::SourceAudio::new(transit_audio_io::AudioBuffer { sample_rate: SR, channels: vec![sig.clone(), sig] })),
        );
        let cid = s.new_clip_id();
        let t = s.track_mut(id).unwrap();
        t.playlist_mut().unwrap().clips[0] = Clip::audio(cid, "loud", src, 0, 0, 4 * i64::from(SR));
        t.mixer.inserts[0] = Some(gain6());
        t.mixer.inserts[1] = Some(transit_model::Insert::new("plate_reverb"));
    });
    (rig, track.unwrap())
}

/// A plug-in that overflows inside the range: the file has the track up to there and nothing of
/// it after, reverb included, and the report names the track, the slot and the sample. A render
/// in which nothing fails reports nothing. A plug-in that overflows in the pre-roll leaves the
/// track out of the whole file, and is reported with its position before the range. One that
/// overflows after the range's end, while the device still runs toward the Stop, is not in the
/// file and not in the report.
#[test]
fn a_render_reports_the_track_a_plugin_silenced_and_where() {
    let grid = AT - START as usize;
    let by = |at: usize| Contained { slot: 0, cause: ContainedCause::Invalid, at: Some(at as i64) };

    let (rig, track) = overflowing(Some(AT));
    let (sink, mix, _) = file_sink(&rig, LEN);
    let done = render_with(&rig, 0.0, Box::new(sink));
    assert!(matches!(done.result, Some(Ok(_))), "{:?}", done.result);
    assert_eq!(done.silenced, [SilencedTrack { track, by: by(AT) }]);
    let mix = read(&mix);
    assert!(mix[0][100] > 0.1, "the track before the failure: {}", mix[0][100]);
    assert!(mix[0][grid + BLOCK..].iter().all(|x| *x == 0.0), "nothing of it after the failing block");
    // The Stop that ended the render brought the track back: nothing is silenced now.
    let mut meters = MeterSnapshot::default();
    rig.player.copy_meters(&mut meters).unwrap();
    assert_eq!(meters.tracks[&track].contained, None);

    let (rig, _) = overflowing(None);
    let (sink, mix, _) = file_sink(&rig, LEN);
    let done = render_with(&rig, 0.0, Box::new(sink));
    assert!(matches!(done.result, Some(Ok(_))) && done.silenced.is_empty(), "{done:?}");
    assert!(read(&mix)[0][grid + 2 * BLOCK] > 0.1, "the track plays through");

    let early = START as usize - 100;
    let (rig, track) = overflowing(Some(early));
    let (sink, mix, _) = file_sink(&rig, LEN);
    let done = render_with(&rig, 0.0, Box::new(sink));
    assert_eq!(done.silenced, [SilencedTrack { track, by: by(early) }], "taken out in the pre-roll");
    assert!(read(&mix)[0].iter().all(|x| *x == 0.0), "the track is missing from the whole file");

    let late = START as usize + LEN as usize + 100;
    let (rig, _) = overflowing(Some(late));
    let (sink, mix, _) = file_sink(&rig, LEN);
    let done = render_with(&rig, 0.0, Box::new(sink));
    assert!(matches!(done.result, Some(Ok(_))) && done.silenced.is_empty(), "taken out after the range: {done:?}");
    assert!(read(&mix)[0][LEN as usize - 1] > 0.1, "the track plays to the end of the file");
}
