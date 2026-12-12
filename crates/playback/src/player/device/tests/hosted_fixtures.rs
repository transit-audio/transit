//! End to end: the repository's VST3 and CLAP fixture plug-ins, made by the Player's own hosted
//! path (`Handles::service`'s factory, on the plug-in host thread) under a fake ASIO device with a
//! fixed buffer, are told the device's hosted block. Each fixture's Gain runs in block mode (from
//! its restored state): it reports a latency of twice the maximum it was told, so the plan's delay
//! compensation reads back what it was told. A reopen at another buffer tells the new size.
use super::*;
use ab::fake::SliceSink;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use transit_model::{ChannelFormat, Insert, TrackKind};

#[derive(Clone, Copy, Debug)]
enum Format {
    Vst3,
    Clap,
}

/// Where the fixtures are built: under the running target (`CARGO_TARGET_DIR`), never elsewhere.
fn tmp() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"), PathBuf::from).join("tmp")
}

/// Installs and registers both fixtures once (built `--locked`; registered before any `create`, so
/// no id makes a host scan the machine), and returns each Gain's id.
fn gains() -> &'static (String, String) {
    static IDS: OnceLock<(String, String)> = OnceLock::new();
    IDS.get_or_init(|| {
        let dir = tmp().join(format!("hosted-block-fixtures-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        transit_test_support::fixtures::install_vst3_named(&tmp(), &["--locked"], "hosted-block-vst3-target", &dir, "Fixture");
        transit_test_support::fixtures::install_clap_named(&tmp(), &["--locked"], "hosted-block-clap-target", &dir, "Fixture");
        assert!(transit_vst3_host::add_search_dir(&dir) > 0 && transit_clap_host::add_search_dir(&dir) > 0);
        let vst3 =
            transit_vst3_host::scan_paths(std::slice::from_ref(&dir)).into_iter().find(|d| d.name == "Fixture Gain").expect("VST3 Fixture Gain").id;
        let clap = transit_clap_host::scan_paths(&[dir]).into_iter().find(|d| d.name == "Fixture Gain").expect("CLAP Fixture Gain").id;
        (vst3, clap)
    })
}

/// A session whose one audio track holds the fixture's Gain in block mode: VST3 component state
/// -4.0, CLAP `CMD:blocks` (see each fixture).
fn session(format: Format) -> (Session, transit_model::TrackId) {
    let (vst3, clap) = gains();
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let mut insert = Insert::new(match format {
        Format::Vst3 => vst3,
        Format::Clap => clap,
    });
    match format {
        Format::Vst3 => insert.set_state_bytes(&(-4.0f64).to_le_bytes()),
        Format::Clap => insert.set_state_bytes(b"CMD:blocks"),
    }
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(insert);
    (s, t)
}

/// Opens the Player on a fake ASIO driver running `buffer` frames, lets the Player make the
/// instance and adopt the plan, and returns the plan's delay compensation in samples.
fn compensation(format: Format, fake: &ab::fake::FakeBackend) -> u32 {
    let (s, track) = session(format);
    let player = Player::open_native(Arc::new(s), &asio_config(), Box::new(fake.clone()), &fake_factory(false), NativeKind::Asio).unwrap();
    let buffer = player.device_buffer.unwrap() as usize;
    let mut output = vec![0.0f32; buffer * 2];
    let mut block = || {
        fake.pump_render(buffer, ab::Stamp::INVALID, &mut SliceSink { data: &mut output, channels: 2 });
        player.service().unwrap();
    };
    // Made on the plug-in host thread: the slot loads while blocks run, then a plan that holds it
    // is adopted by the device's blocks. While the slot loads the wait is for that thread (busy
    // with other tests' work in a parallel run), so it sleeps between blocks; the bound only
    // guards against a hang.
    let mut latency = None;
    for _ in 0..600_000 {
        block();
        if let Some(status) = player.path_latency_status()
            && status.status.engine_latency > 0
        {
            latency = Some(status.status.engine_latency);
            break;
        }
        if player.loading(track, 0) {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    latency.unwrap_or_else(|| {
        panic!(
            "{format:?} at {buffer} frames: the fixture never joined the plan (loading {}, slot {:?}, status {:?}, report {:?})",
            player.loading(track, 0),
            player.slot_load(track, 0),
            player.path_latency_status().map(|s| s.status),
            player.service(),
        )
    })
}

/// On the base every hosted instance was told 512 whatever the device ran: 1,024 here.
#[test]
fn the_vst3_and_clap_fixtures_are_told_the_device_buffer_through_the_players_own_path() {
    for format in [Format::Vst3, Format::Clap] {
        for buffer in [128u32, 64, 256] {
            let fake = ab::fake::FakeBackend::new(ab::Format::new(48_000, 2, ab::SampleFormat::F32))
                .named("ASIO", "Fixed Buffer ASIO")
                .with_fixed_buffer(buffer);
            assert_eq!(compensation(format, &fake), 2 * buffer, "{format:?} at {buffer} frames: told {buffer}, latency twice that");
            // A reopen at another buffer (the driver's panel moved): a new Player, the instance made
            // again and told the new size.
            fake.set_fixed_buffer(buffer * 2);
            assert_eq!(compensation(format, &fake), 4 * buffer, "{format:?} reopened at {} frames", buffer * 2);
        }
    }
}
