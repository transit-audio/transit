//! #1007: closing an input that opened on its own takes it out of the plan, so a track with a
//! hardware insert plays dry again, as before any input was open. An input that opened with the
//! output stays open and keeps feeding the plan when it is given back.
//!
//! A fake device with four outputs and two inputs. The track plays a constant 0.5 to outputs 1-2
//! through an insert that sends on outputs 3-4 and returns on inputs 1-2, where the capture
//! delivers a constant 0.25: outputs 1-2 then say which one is heard, and silence is neither.

use super::*;
use crate::backend::native::NativeKind;
use ab::fake::{FakeBackend, SliceSink, SliceSource};
use transit_model::{ChannelFormat, Clip, Insert, Route, SourceAudio, SourceId, TrackKind};

const BLOCK: usize = 128;
/// Blocks after which a new plan is in use and the input's converter has settled.
const SETTLE: usize = 60;
const DRY: f32 = 0.5;
const RETURN: f32 = 0.25;

fn session() -> Arc<Session> {
    let mut s = Session::default();
    s.edit.click = false;
    let len = 48_000 * 10;
    let src = SourceId(s.next_id + 10_000);
    let audio = transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![DRY; len]; 2] };
    s.pool.insert(src, Arc::new(SourceAudio::new(audio)));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Synth"));
    let clip = s.new_clip_id();
    let track = s.track_mut(t).unwrap();
    track.playlist_mut().unwrap().clips.push(Clip::audio(clip, "tone", src, 0, 0, len as i64));
    track.mixer.pan = vec![-1.0, 1.0];
    track.mixer.inserts[0] = Some(Insert::hardware("Out 3-4", "In 1-2"));
    Arc::new(s)
}

struct Rig {
    device: FakeBackend,
    player: Player,
    cfg: AudioConfig,
}

impl Rig {
    /// `paired`: the input opens with the output; otherwise it opens on its own.
    fn new(paired: bool) -> Self {
        Self::playing(session(), paired)
    }

    fn playing(session: Arc<Session>, paired: bool) -> Self {
        let device = FakeBackend::new(ab::Format::new(48_000, 4, ab::SampleFormat::F32)).named("WASAPI", "Interface").with_capture(2, paired);
        let cfg = AudioConfig::default();
        let player = Player::open_native_kind(session, &cfg, &device, &fake_factory(false), NativeKind::Wasapi).unwrap();
        player.set_io(transit_model::IoMap::for_device("WASAPI", "Interface", 2, 4)).unwrap();
        Self { device, player, cfg }
    }

    /// Opens the input (or takes the one opened with the output) and feeds the plan with it.
    fn open(&self) -> Option<record::Recorder> {
        let recorder = self.player.open_input(&self.cfg).unwrap();
        self.player.set_input(Arc::clone(&recorder.monitor)).unwrap();
        Some(recorder)
    }

    fn close(&self, recorder: &mut Option<record::Recorder>) {
        self.player.close_input(recorder).unwrap();
        assert!(recorder.is_none());
    }

    /// One callback of each running stream, without the control side: the output block.
    fn callbacks(&self) -> Vec<f32> {
        let captured = [RETURN; BLOCK * 2];
        let format = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
        let capturing = self.device.running(ab::Direction::Input);
        let pumped = self.device.pump_capture(BLOCK, ab::Stamp::INVALID, format, &mut SliceSource { data: &captured, channels: 2 });
        assert_eq!(pumped, capturing);
        let mut out = vec![0.0f32; BLOCK * 4];
        assert!(self.device.pump_render(BLOCK, ab::Stamp::INVALID, &mut SliceSink { data: &mut out, channels: 4 }));
        out
    }

    fn play(&self) {
        self.player.play(0, None, None).unwrap();
    }

    /// What outputs 1-2 play once everything asked for has settled.
    #[track_caller]
    fn assert_plays(&self, expected: f32, what: &str) {
        let mut out = Vec::new();
        for _ in 0..SETTLE {
            out = self.callbacks();
            self.player.service().unwrap();
        }
        for frame in out.chunks(4) {
            assert!(frame[..2].iter().all(|x| (x - expected).abs() < 1e-3), "{what}: expected {expected}, got {frame:?}");
        }
    }

    /// What a musician is told: no live input, and nothing to measure an insert through.
    #[track_caller]
    fn assert_no_input(&self) {
        assert!(!self.player.duplex());
        assert_eq!(self.player.input_alignment(), transit_model::Alignment::None);
        assert!(self.player.start_hardware_probe(&[2, 3], &[0, 1]).unwrap_err().contains("no live input"));
    }
}

#[test]
fn a_hardware_insert_plays_dry_after_a_separate_input_closes() {
    let rig = Rig::new(false);
    rig.assert_no_input();
    let mut recorder = rig.open();
    assert!(rig.player.duplex());
    rig.close(&mut recorder);
    assert!(!rig.device.running(ab::Direction::Input));
    rig.assert_no_input();
    rig.play();
    rig.assert_plays(DRY, "opened and closed while stopped");
}

#[test]
fn a_separate_input_that_closes_during_playback_leaves_the_insert_dry() {
    let rig = Rig::new(false);
    rig.play();
    rig.assert_plays(DRY, "before any input");
    let mut recorder = rig.open();
    rig.assert_plays(RETURN, "input open");
    rig.close(&mut recorder);
    rig.assert_plays(DRY, "closed while playing");
    assert!(rig.player.is_playing());
}

#[test]
fn an_input_that_opens_again_brings_the_insert_return_back() {
    let rig = Rig::new(false);
    rig.play();
    rig.assert_plays(DRY, "before any input");
    for _ in 0..2 {
        let mut recorder = rig.open();
        assert!(rig.player.duplex());
        rig.assert_plays(RETURN, "input open");
        rig.close(&mut recorder);
        rig.assert_plays(DRY, "input closed");
    }
}

/// The callback lets go of the closed input without freeing anything: the control side does.
#[test]
fn a_closed_input_is_released_on_the_control_side() {
    let rig = Rig::new(false);
    let mut recorder = rig.open();
    rig.play();
    rig.assert_plays(RETURN, "input open");
    let ring = Arc::downgrade(&recorder.as_ref().unwrap().monitor);
    rig.close(&mut recorder);
    assert!(ring.upgrade().is_some(), "the plan in use still reads it");
    rig.player.service().unwrap();
    let mut out = vec![0.0f32; BLOCK * 4];
    let (pumped, heap) = measure(|| rig.device.pump_render(BLOCK, ab::Stamp::INVALID, &mut SliceSink { data: &mut out, channels: 4 }));
    assert!(pumped && heap.is_zero(), "the callback that adopts the plan without it: {heap:?}");
    assert!(ring.upgrade().is_some(), "the displaced plan still holds it");
    rig.player.service().unwrap();
    assert!(ring.upgrade().is_none());
}

#[test]
fn a_paired_input_given_back_keeps_the_output_and_the_insert_running() {
    let rig = Rig::new(true);
    let mut recorder = rig.open();
    rig.play();
    rig.assert_plays(RETURN, "input taken");
    let opens = rig.device.opens().len();
    rig.close(&mut recorder);
    assert!(rig.player.holds_input() && rig.player.duplex());
    assert!(rig.device.running(ab::Direction::Input) && rig.device.running(ab::Direction::Output));
    for _ in 0..SETTLE {
        let out = rig.callbacks();
        rig.player.service().unwrap();
        assert!(out.chunks(4).all(|f| f[..2].iter().all(|x| (x - RETURN).abs() < 1e-3)), "no block without the return");
    }
    let recorder = rig.open();
    rig.assert_plays(RETURN, "taken again");
    assert_eq!(rig.device.opens().len(), opens, "no stream opened again");
    drop(recorder);
}

/// A close is refused while the recorder holds a take: the input, and the insert, go on.
#[test]
fn a_close_refused_for_a_take_leaves_the_insert_return() {
    let rig = Rig::new(false);
    let mut recorder = rig.open();
    rig.play();
    recorder.as_mut().unwrap().arm(Vec::new()).unwrap();
    assert_eq!(rig.player.close_input(&mut recorder), Err(PlayerError::RecordingActive));
    assert!(rig.player.duplex());
    rig.assert_plays(RETURN, "the take is pending");
    assert_eq!(recorder.as_mut().unwrap().finish(), (Vec::new(), None));
    rig.close(&mut recorder);
    rig.assert_plays(DRY, "the take is collected");
}

/// A close inside another request is refused before anything changes.
#[test]
fn a_close_while_the_player_is_busy_keeps_the_input() {
    let rig = Rig::new(false);
    let mut recorder = rig.open();
    let owner = rig.player.owner().unwrap();
    assert_eq!(rig.player.close_input(&mut recorder), Err(PlayerError::Busy));
    drop(owner);
    assert!(recorder.is_some() && rig.player.duplex());
    rig.play();
    rig.assert_plays(RETURN, "the input stays");
}

/// With no request credit left the close still closes, and the plan follows once there is one.
#[test]
fn a_close_with_no_request_credit_left_reaches_the_plan_later() {
    let rig = Rig::new(false);
    let mut recorder = rig.open();
    rig.play();
    rig.assert_plays(RETURN, "input open");
    let edit = session();
    while rig.player.update_session(Arc::clone(&edit)).is_ok() {}
    // Every request is compiled or superseded, and no notice is collected: none waits, none fits.
    rig.assert_plays(RETURN, "input still open");
    assert_eq!(rig.player.update_session(edit), Err(PlayerError::SessionBackpressure));
    rig.close(&mut recorder);
    rig.assert_no_input();
    while rig.player.poll_notices(&mut [None; 16]).unwrap() > 0 {}
    rig.assert_plays(DRY, "the notices are collected");
}

/// A Play waits for the plan of an edit made just before it. The input closing in between asks for
/// no other document, so the Play is not superseded.
#[test]
fn a_play_waiting_for_its_plan_outlives_the_close() {
    let rig = Rig::new(false);
    let mut recorder = rig.open();
    for _ in 0..SETTLE {
        rig.callbacks();
        rig.player.service().unwrap();
    }
    rig.player.update_session(session()).unwrap();
    rig.play();
    rig.close(&mut recorder);
    rig.assert_plays(DRY, "the edit's plan, without the input");
    assert!(rig.player.is_playing());
}

#[test]
fn a_faulted_runtime_still_closes_its_input() {
    let rig = Rig::new(false);
    let mut recorder = rig.open();
    rig.player.owner().unwrap().fault();
    rig.close(&mut recorder);
    assert!(!rig.device.running(ab::Direction::Input));
    assert!(!rig.player.duplex());
}

/// Only the input the plan reads leaves it.
#[test]
fn closing_another_input_leaves_the_one_in_the_plan() {
    let rig = Rig::new(false);
    let _recorder = rig.open();
    rig.play();
    rig.close(&mut Some(record::Recorder::detached("never handed over")));
    assert!(rig.player.duplex());
    rig.assert_plays(RETURN, "the other input closed");
}

/// Where the System Audio pair sits is a fact of the open input: it goes with it.
#[test]
fn closing_an_input_with_system_audio_clears_where_it_was() {
    let rig = Rig::new(false);
    let recorder = rig.player.open_input(&rig.cfg).unwrap();
    recorder.monitor.set_system_channel(0);
    rig.player.set_input(Arc::clone(&recorder.monitor)).unwrap();
    assert_eq!(rig.player.io_map().system_audio, Some(0));
    rig.close(&mut Some(recorder));
    assert_eq!(rig.player.io_map().system_audio, None);
    // A table the app hands over afterwards does not get the closed input's channel back.
    rig.player.set_io(transit_model::IoMap::for_device("WASAPI", "Interface", 2, 4)).unwrap();
    assert_eq!(rig.player.io_map().system_audio, None, "a table set after the close");
    rig.play();
    rig.assert_plays(DRY, "closed");
}

/// The plan's own table forgets the pair too: an input without one that opens next is not read as
/// System Audio by a track that monitors it.
#[test]
fn an_input_without_system_audio_is_not_read_as_the_closed_one_was() {
    let monitoring = |input: &str| {
        let mut s = Session::default();
        s.edit.click = false;
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Monitor"));
        let mixer = &mut s.track_mut(t).unwrap().mixer;
        mixer.pan = vec![-1.0, 1.0];
        mixer.input = Route::Hardware(input.into());
        mixer.input_monitor = true;
        Arc::new(s)
    };
    let rig = Rig::playing(monitoring("System Audio"), false);
    let recorder = rig.player.open_input(&rig.cfg).unwrap();
    recorder.monitor.set_system_channel(0);
    rig.player.set_input(Arc::clone(&recorder.monitor)).unwrap();
    rig.close(&mut Some(recorder));
    let _recorder = rig.open();
    rig.assert_plays(0.0, "this input has no System Audio");
    rig.player.update_session(monitoring("In 1-2")).unwrap();
    rig.assert_plays(RETURN, "the same input by its own name");
}
