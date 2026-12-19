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
    // timing: stall-bound the plug-in host thread makes the fixture instance (the production hosted
    // path through `Handles::service` is what this test proves, so the thread is real); the shared
    // stall bound (`transit_rt::testing::stall`) is the only limit.
    // The fake device is stepped: each step is one block and one service, so the Player makes
    // progress only here. Each wait is for PUBLISHED state, with a yield between steps and the shared
    // stall guard as the only bound (no sleep, no count).
    let status = |player: &Player| {
        format!(
            "loading {}, slot {:?}, plan {:?}",
            player.loading(track, 0),
            player.slot_load(track, 0),
            player.path_latency_status().map(|s| s.status)
        )
    };
    // 1. The slot reads loaded: the plug-in host thread made the instance, a compile took it
    // (`take_loaded` names it) and the slot no longer reads loading.
    let deadline = transit_rt::testing::stall::deadline();
    let mut taken = false;
    loop {
        block();
        taken |= !player.take_loaded().is_empty();
        if taken && !player.loading(track, 0) {
            break;
        }
        if std::time::Instant::now() >= deadline {
            transit_rt::testing::stall::stalled(&format!("{format:?} at {buffer} frames: the slot to read loaded ({})", status(&player)));
        }
        std::thread::yield_now();
    }
    // 2. The adopted plan carries the instance: its compensation includes the fixture's latency.
    let deadline = transit_rt::testing::stall::deadline();
    loop {
        block();
        if let Some(report) = player.path_latency_status()
            && report.status.engine_latency > 0
        {
            return report.status.engine_latency;
        }
        if std::time::Instant::now() >= deadline {
            transit_rt::testing::stall::stalled(&format!("{format:?} at {buffer} frames: a plan carrying the instance ({})", status(&player)));
        }
        std::thread::yield_now();
    }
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
