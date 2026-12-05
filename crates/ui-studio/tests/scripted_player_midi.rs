//! A scripted native Player never starts the system's MIDI backend (#777). This binary builds the
//! playback crate as a dependency (without its own `cfg(test)`), as every caller's test does. The
//! trap is armed first, so a Player that reaches the system backend by mistake is counted and
//! refused before any backend is made: the test fails without enumerating or opening a port.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use transit_audio_backend as ab;
use transit_model::Session;
use transit_playback::{AudioConfig, Backend, Player};

fn format() -> ab::Format {
    ab::Format::new(48_000, 2, ab::SampleFormat::F32)
}

#[test]
fn scripted_native_players_never_start_the_system_midi_backend() {
    Player::trap_system_midi();
    let session = || Arc::new(Session::default());

    // ASIO: a duplex driver, and the silent runtime's form.
    let asio = ab::fake::FakeBackend::new(format()).named("ASIO", "Scripted ASIO").with_capture(2, true);
    let asio_cfg = AudioConfig { backend: Backend::NativeAsio, system: Some("ASIO".into()), ..AudioConfig::default() };
    let player = Player::open_fake_native_asio(session(), &asio_cfg, &asio).unwrap();
    assert!(player.holds_input(), "the scripted driver opened");
    drop(player);
    drop(Player::with_fake_native_asio(session(), &asio_cfg, &asio));

    // JACK: a client with another input group.
    let jack = ab::fake::FakeBackend::new(format()).named("JACK", "Scripted out").with_capture(0, true).with_capture_device("Scripted in", 1);
    let jack_cfg =
        AudioConfig { backend: Backend::NativeJack, system: Some("JACK".into()), input: Some("Scripted in".into()), ..AudioConfig::default() };
    drop(Player::open_fake_native_jack(session(), &jack_cfg, &jack).unwrap());

    // JACK falling back to the (scripted) cpal factory: the policy holds through the fallback.
    let failing = ab::fake::FakeBackend::new(format()).named("JACK", "Scripted out");
    failing.fail_next_start(ab::OpenError::Other("the scripted client did not start".into()));
    let fell_back = Player::open_fake_native_jack(session(), &AudioConfig { input: None, ..jack_cfg }, &failing).unwrap();
    assert!(fell_back.backend_note.is_some(), "the open fell back");
    drop(fell_back);

    // WASAPI: a paired capture endpoint, and one step down the exclusive-mode ladder.
    let wasapi = ab::fake::FakeBackend::new(format()).named("WASAPI", "Scripted render").with_capture(2, true);
    wasapi.pair_capture(Some(("{scripted-capture}", "Scripted capture")));
    let wasapi_cfg = AudioConfig { backend: Backend::NativeWasapi, system: Some("WASAPI".into()), ..AudioConfig::default() };
    drop(Player::open_fake_native_wasapi(session(), &wasapi_cfg, &wasapi).unwrap());
    wasapi.fail_next_open(ab::OpenError::InUse("held by a scripted app".into()));
    let stepped = Player::open_fake_native_wasapi(session(), &AudioConfig { share_device: false, ..wasapi_cfg }, &wasapi).unwrap();
    assert!(stepped.backend_note.is_some(), "the ladder stepped down");
    drop(stepped);

    assert_eq!(Player::system_midi_starts(), 0, "a scripted Player asked for the system's MIDI backend");
}
