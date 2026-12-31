//! Fresh-context review regression: the actual exit handler must keep verified audio preferences.

use super::*;

/// Fails unless the child process passed. The message says how it ended: a shutdown that ends the
/// process fails no assertion, so its exit code (`transit_engine::emergency`) or signal is the
/// evidence, with the log lines on its standard error ([`log_to_stderr`]).
fn assert_child_passed(child: &std::process::Output) {
    assert!(
        child.status.success(),
        "the child process ended with {}\n--- child stdout\n{}\n--- child stderr\n{}",
        child.status,
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
}

/// In the child: log lines go to standard error, which the parent prints when the child fails. They
/// name the closing step reached and what ended the process, each with its time.
fn log_to_stderr() {
    let args = logging::LogArgs { log: Some(logging::DEFAULT_FILTER.into()), stderr: true, ..Default::default() };
    assert!(logging::install(&args).is_some(), "the child has no other logger");
}

#[test]
fn review_quit_before_verification_keeps_previous_good_audio() {
    const CHILD: &str = "TRANSIT_AUDIO_REVIEW_QUIT_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let dir = transit_test_support::TestDir::new("audio-review-quit");
        std::fs::create_dir_all(&dir).unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "audio_review_tests::review_quit_before_verification_keeps_previous_good_audio", "--nocapture"])
            .env(CHILD, "1")
            .env("TRANSIT_CONFIG_DIR", &dir)
            .env_remove("TRANSIT_NO_PREFS")
            .output()
            .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_child_passed(&result);
        return;
    }

    log_to_stderr();
    let path = prefs_path().unwrap();
    let mut studio = StudioApp::new(Engine::default(), None, Services::default());
    studio.ui.audio.output = Some("previous verified output".into());
    config::save_ui(&path, &studio.ui).unwrap();
    let previous = studio.ui.audio.clone();
    studio.audio_devices.fake = transit_ui_studio::audio_devices::fake_from_json(&serde_json::json!({
        "systems": [{"name": "WASAPI", "is_default": true, "outputs": [{"name": "untested output", "is_default": true}]}]
    }))
    .unwrap();
    studio.apply_audio(transit_playback::AudioConfig { output: Some("untested output".into()), ..Default::default() }).unwrap();
    assert_eq!(config::load_ui(&path).unwrap().unwrap().audio, previous, "Apply itself preserves the last good choice");
    assert!(studio.player.is_none(), "no real audio device may open in this review");
    studio.ui.window_size = [1234.0, 789.0];
    studio.ui.count_in = !studio.ui.count_in;
    let mut expected = studio.ui.clone();
    expected.audio = previous.clone();
    // Zero callbacks, zero elapsed frames: execute the real desktop exit handler.
    let mut app = App::new(studio, None, Arc::default());
    eframe::App::on_exit(&mut app);
    assert_eq!(config::load_ui(&path).unwrap().unwrap().audio, previous, "quit must not bypass callback verification");
    assert_eq!(
        serde_json::to_value(config::load_ui(&path).unwrap().unwrap()).unwrap(),
        serde_json::to_value(expected).unwrap(),
        "quit still saves the current values of every other preference"
    );
}

#[test]
fn desktop_logic_saves_preferences_before_exit_and_keeps_future_audio() {
    const CHILD: &str = "TRANSIT_PREFS_CHECKPOINT_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let dir = config::TemporaryAutosave::new().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "audio_review_tests::desktop_logic_saves_preferences_before_exit_and_keeps_future_audio", "--nocapture"])
            .env(CHILD, "1")
            .env("TRANSIT_CONFIG_DIR", dir.path())
            .env_remove("TRANSIT_NO_PREFS")
            .output()
            .unwrap();
        assert_child_passed(&output);
        return;
    }
    log_to_stderr();
    let path = prefs_path().unwrap();
    let future_audio = serde_json::json!({"backend": "future-driver", "future_calibration": [1, 2, 3]});
    std::fs::write(&path, serde_json::to_vec(&serde_json::json!({"audio": future_audio})).unwrap()).unwrap();
    let mut app = App::new(StudioApp::new(Engine::default(), None, Services::default()), None, Arc::default());
    app.0.ui.window_size = [1234.0, 789.0];
    app.0.ui.browser.locations.push("test-location".into());
    let song = path.with_file_name("song.transit");
    app.0.run("session.save_as", serde_json::json!({"path": song, "replace": true})).unwrap();
    let ctx = egui::Context::default();
    let mut frame = eframe::Frame::_new_kittest();
    let mut output = ctx.run_ui(egui::RawInput { time: Some(3.0), ..Default::default() }, |ui| {
        eframe::App::logic(&mut app, ui.ctx(), &mut frame);
    });
    output.textures_delta.clear();
    let saved = config::load_ui(&path).unwrap().unwrap();
    assert_eq!(saved.window_size, app.0.ui.window_size);
    assert_eq!(saved.recent_files, app.0.ui.recent_files);
    assert_eq!(saved.browser.locations, app.0.ui.browser.locations);
    let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(raw["audio"], future_audio);
    assert!(app.0.player.is_none(), "the handler test opens no device");
}
