//! transit desktop app: the studio UI over the transit engine.
//!
//! Usage: `transit --help` lists every flag (the table is `cli::FLAGS`; unknown options are errors, #741); `transit --report [path]` writes a diagnostics file and exits (not with `--null-audio`); otherwise `transit [--demo] [--control <port>] [--no-audio | --null-audio] [--verbose] [--log <directives>] [--log-stderr] [session.transit]`
//!
//! `--null-audio` is a diagnostic: the player, the mixer and hosted plug-ins (with their editors) run
//! on a silent device (48 kHz, stereo, 512 frames, paced at real time, output discarded) and no
//! audio hardware is listed or opened; there is no recording and no MIDI port. `--no-audio` runs
//! with no player at all. Neither `--no-audio` nor `--report` (which lists the machine's audio
//! devices) can be combined with it. See `docs/troubleshooting.md`.
//!
//! `--verbose` logs debug detail for every transit target; `--log <directives>` takes `RUST_LOG` syntax
//! (`warn,transit_mix=trace`); `--log-stderr` copies the log to standard error when it is not a
//! terminal. A flag beats `RUST_LOG`, which beats the default (`logging`, `docs/troubleshooting.md`).
//!
//! `--control <port>` (or `TRANSIT_CONTROL_PORT`) starts a localhost JSON-lines control server
//! (`0` picks a free port and prints it). Connections must start with `auth <token>`, the token in the
//! `control-token` file of the settings folder (`TRANSIT_CONTROL_TOKEN_FILE` overrides). See `transit_ui_studio::control` for the methods.
//!
//! Structure copied from `apps/soundcraft/src/main.rs` at `transit` 2af868e (file last changed
//! 04e1fe8): the scan child answered first in `main`, the logger, prefs, `--control`, `--no-audio`,
//! `--demo`, and the exit order in `on_exit` (E5: `close_input` before the player is dropped).
#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod cli;
mod config;
mod control_server;
mod crash_log;
mod drop_cursor;
mod fonts;
#[cfg(any(target_os = "windows", test))]
mod graphics;
mod graphics_fallback;
mod logging;
mod report;
mod screens;
mod shutdown;
#[cfg(feature = "update-check")]
mod update_check;
mod window_place;

#[cfg(test)]
mod audio_review_tests;

use std::sync::Arc;
use transit_engine::Engine;
use transit_ui_studio::{Services, StudioApp, UiState};

/// The diagnostic flag that runs the player on the silent device (`docs/troubleshooting.md`).
const NULL_AUDIO_FLAG: &str = "--null-audio";

/// Why `--report` refuses its arguments: with `--null-audio`, which promises that no audio device is
/// listed, while the report lists the machine's devices.
fn report_refusal(args: &[String]) -> Option<&'static str> {
    args.iter().any(|a| a == NULL_AUDIO_FLAG).then_some("--report and --null-audio cannot be combined: the report lists the machine's audio devices")
}

/// The choices the launch open is handed: the saved ones, or under `--null-audio` only the silent
/// device's name for the splash (the open ignores the rest; the saved choices stay as they are).
fn launch_audio(null_audio: bool, saved: &transit_playback::AudioConfig) -> transit_playback::AudioConfig {
    if null_audio {
        transit_playback::AudioConfig { output: Some(transit_playback::backend::null::DEVICE.into()), ..Default::default() }
    } else {
        saved.clone()
    }
}

/// Help > Debug Logging: the studio's handle on the logger.
struct LoggerControl(&'static logging::AppLogger);

impl transit_ui_studio::debug_log::LogControl for LoggerControl {
    fn debug(&self) -> bool {
        self.0.debug()
    }
    fn set_debug(&self, on: bool) {
        self.0.set_debug(on);
    }
    fn file(&self) -> Option<std::path::PathBuf> {
        self.0.file()
    }
}

/// The studio, the logger, the preferences checkpoint, the graphics device watch (issue #104)
/// and, once it has run, whether the quit order shut plug-in hosting down cleanly; the main
/// window's native handle for the cursor query at a file drop (`drop_cursor`; 0: none, off Windows);
/// last, the shutdown watchdog while the staged quit runs across frames (#789).
struct App(
    StudioApp,
    Option<&'static logging::AppLogger>,
    PrefsCheckpoint,
    Arc<shutdown::DeviceWatch>,
    Option<transit_ui_studio::host::ShutDown>,
    isize,
    Option<transit_engine::emergency::Watchdog>,
    CrumbClock,
);

impl App {
    fn new(studio: StudioApp, logger: Option<&'static logging::AppLogger>, device_watch: Arc<shutdown::DeviceWatch>) -> App {
        App(studio, logger, PrefsCheckpoint::default(), device_watch, None, 0, None, CrumbClock::default())
    }

    /// The staged quit (#789) runs in the studio's frames while the window paints; this arms the
    /// shutdown watchdog and saves the preferences when it starts (first, as the one-shot order
    /// does, so a watchdog exit keeps them) and, when it is done, saves them again only if they
    /// changed meanwhile (the window can still be moved or resized), records the result and closes
    /// the window. True once the window may close.
    fn drive_close(&mut self) -> bool {
        if !self.0.closing() {
            return false;
        }
        if self.4.is_none() && self.6.is_none() {
            self.6 = Some(transit_engine::emergency::Watchdog::arm("shutdown", transit_engine::emergency::SHUTDOWN_BOUND));
            self.2.save_now(&self.0.ui, save_prefs);
        }
        let Some(result) = self.0.closed() else { return false };
        if self.4.is_none() {
            self.2.save_if_changed(&self.0.ui, save_prefs);
            if let Some(logger) = self.1 {
                logger.report_audio_thread();
            }
            self.4 = Some(result);
            shutdown::record(result);
            // Disarmed only now: the exit hook that follows ends the process (unclean) or returns.
            self.6 = None;
        }
        true
    }

    /// The quit order, once, under the shutdown watchdog (issue #104), for the paths with no frame
    /// to come (a lost device, a panic, an exit hook before the staged quit finished): preferences,
    /// then the studio's own order run blocking (E5: autosave, input, player, plug-in hosting; a
    /// staged quit under way goes on from its step). Says whether plug-in
    /// hosting shut down cleanly and whether an autosave was written. The watchdog may end the process inside it, cutting an autosave short;
    /// the previous autosave and the last save stand then.
    fn shut_down(&mut self) -> transit_ui_studio::host::ShutDown {
        if let Some(result) = self.4 {
            return result;
        }
        let mut autosaved = false;
        let clean = transit_engine::emergency::run_bounded("shutdown", transit_engine::emergency::SHUTDOWN_BOUND, || {
            save_prefs(&self.0.ui);
            if let Some(logger) = self.1 {
                logger.report_audio_thread();
            }
            let result = self.0.shut_down();
            autosaved = result.autosaved;
            result.clean
        });
        let result = transit_ui_studio::host::ShutDown { clean, autosaved };
        self.4 = Some(result);
        self.6 = None;
        shutdown::record(result);
        result
    }

    /// The graphics device is gone: shut down, tell the user, end the process (issue #104).
    fn device_lost(&mut self, reason: &str) -> ! {
        log::error!("emergency shutdown: {reason}");
        let result = self.shut_down();
        // Closed in good order: no crash record for it at the next start.
        crash_log::finish(crash_log::Ending::GraphicsLost);
        shutdown::tell_user(reason, result);
        transit_engine::emergency::end_process(result.clean)
    }
}

/// eframe drops the app without `on_exit` when a panic unwinds out of its event loop (a lost
/// device first seen inside egui-wgpu's buffer upload, issue #104): the quit order runs here, and
/// `main` ends the process once the panic reaches it.
impl Drop for App {
    fn drop(&mut self) {
        if self.4.is_none() {
            if std::thread::panicking() {
                log::error!("a panic is unwinding out of the UI; shutting down");
            }
            self.shut_down();
        }
    }
}

/// Sends the title only when it changes (copied from `apps/soundcraft`).
fn set_title(ctx: &egui::Context, title: String) {
    let id = egui::Id::new("window_title");
    if ctx.data(|d| d.get_temp::<String>(id)).as_deref() != Some(title.as_str()) {
        ctx.data_mut(|d| d.insert_temp(id, title.clone()));
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Before egui-wgpu paints this frame: on a lost device its buffer upload would panic.
        if let Some(reason) = self.3.lost() {
            self.device_lost(&reason);
        }
        // What the realtime audio thread logged is written here, off that thread.
        if let Some(logger) = self.1 {
            logger.report_audio_thread();
        }
        self.0.guarded(|app| app.logic(ctx));
        // What the run is doing, for the crash records (`crash_log`).
        if self.0.ui.crash_records && self.7.due(self.0.engine.revision, ctx.input(|i| i.time)) {
            self.0.guarded(|app| crash_log::observe(breadcrumb(app)));
        }
        // The shared UI installs its own fonts on its first frame; ours go in right after, once.
        let id = egui::Id::new("transit_fonts");
        if ctx.data(|d| d.get_temp::<bool>(id)).is_none() {
            ctx.data_mut(|d| d.insert_temp(id, true));
            ctx.set_fonts(fonts::definitions());
        }
        // The window closes once the staged quit is done (#789); until then a close request is
        // held and asks once (the save question when there are unsaved changes, else it starts closing).
        if self.drive_close() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.0.request_close();
        }
        // Maximize (or go full screen) after the window exists: `with_maximized` on Windows only
        // sets the WS_MAXIMIZE style at creation, so the window reports maximized yet keeps its
        // normal size.
        match START.swap(START_DONE, std::sync::atomic::Ordering::Relaxed) {
            START_MAXIMIZED => ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true)),
            START_FULLSCREEN => ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true)),
            _ => {
                // The zoom is read outside `input`: the context's lock is not reentrant.
                let zoom = ctx.zoom_factor();
                let seen = ctx.input(|i| {
                    let v = i.viewport();
                    window_place::Seen { inner: v.inner_rect, outer: v.outer_rect, maximized: v.maximized, fullscreen: v.fullscreen, zoom }
                });
                window_place::record(&mut self.0.ui, &seen, cfg!(target_os = "macos"));
            }
        }
        self.2.poll(&self.0.ui, ctx.input(|i| i.time), save_prefs);
        let dirty = if self.0.engine.is_dirty() { " *" } else { "" };
        set_title(ctx, format!("{}{dirty} — transit", self.0.engine.session().name));
    }
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // A file drop carries no position (#368): ask the OS where the cursor is (Windows only).
        let hwnd = self.5;
        drop_cursor::place_drop(raw, ctx.zoom_factor(), || transit_rt::cursor_in_client(hwnd));
        self.0.raw_input_hook(raw);
    }
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.0.guarded(|app| app.ui(ui));
    }
    fn on_exit(&mut self) {
        // E5 quit order (copied from `apps/soundcraft`, now `StudioApp::shut_down`): finish any
        // take and hand the input back to the player, then release the player's plugin instances,
        // then shut plugin hosting down. The staged quit (#789) normally ran it in the frames already
        // and its result is recorded; otherwise it runs here, blocking. If that was not clean, a
        // normal exit would run the unload code of plug-in binaries that never had their module
        // exit (issue #104).
        let clean = self.shut_down().clean;
        // The run ended through the quit order: no crash record for it at the next start.
        crash_log::finish(crash_log::Ending::Quit);
        if !clean {
            transit_engine::emergency::end_process(false);
        }
    }
}

/// When the frame refreshes the crash records' breadcrumb: the document changed, or half a second
/// passed (an editor opened, a command ran).
#[derive(Default)]
struct CrumbClock {
    revision: Option<u64>,
    at: f64,
}

impl CrumbClock {
    fn due(&mut self, revision: u64, now: f64) -> bool {
        if self.revision == Some(revision) && now - self.at < 0.5 {
            return false;
        }
        self.revision = Some(revision);
        self.at = now;
        true
    }
}

/// The breadcrumb of the crash records: the session file, its hosted plug-ins, their open editors
/// and the last command.
fn breadcrumb(app: &mut StudioApp) -> crash_log::Breadcrumb {
    let format = |id: &str| match id.split_once(':').map(|(p, _)| p) {
        Some("clap") => Some("CLAP"),
        Some("vst3") => Some("VST3"),
        Some("au") => Some("AU"),
        _ => None,
    };
    let mut slots: Vec<(transit_engine::model::TrackId, usize, String)> = Vec::new();
    for t in &app.engine.session().tracks {
        let inserts = t.mixer.inserts.iter().enumerate().filter_map(|(i, s)| s.as_ref().map(|s| (i, s)));
        for (slot, insert) in t.instrument.iter().map(|s| (usize::MAX, s)).chain(inserts) {
            if insert.hardware.is_none() && format(&insert.plugin).is_some() {
                slots.push((t.id, slot, insert.plugin.clone()));
            }
        }
    }
    let mut plugins = Vec::new();
    let mut editors = Vec::new();
    for (track, slot, id) in slots {
        let name = app.plugin_name(&id, slot == usize::MAX);
        let entry = format!("{name} ({})", format(&id).unwrap_or("?"));
        if !plugins.contains(&entry) {
            plugins.push(entry);
        }
        if app.player.as_ref().is_some_and(|p| p.editor_open(track, slot)) && !editors.contains(&name) {
            editors.push(name);
        }
    }
    crash_log::Breadcrumb { session: app.engine.path.clone(), plugins, editors, last: app.engine.journal.last().map(|(id, _)| id.clone()) }
}

/// How the window starts, set in `main` (maximized on the first launch, else as it was left) and
/// sent on the first frame: [`START_MAXIMIZED`], [`START_FULLSCREEN`] or [`START_DONE`].
static START: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(START_DONE);
const START_DONE: u8 = 0;
const START_MAXIMIZED: u8 = 1;
const START_FULLSCREEN: u8 = 2;

fn prefs_path() -> Option<std::path::PathBuf> {
    config::config_dir().map(|b| b.join("ui.json"))
}

/// Runs without preferences (`TRANSIT_NO_PREFS`, agents' test runs)
/// neither read nor write them, keep no scan cache and write no log file.
fn prefs_enabled() -> bool {
    std::env::var_os("TRANSIT_NO_PREFS").is_none()
}

fn load_prefs() -> Option<UiState> {
    if !prefs_enabled() {
        return None;
    }
    match config::load_ui(&prefs_path()?) {
        Ok(state) => state,
        Err(error) => {
            log::warn!("{error}");
            None
        }
    }
}

/// Whether this run keeps crash records: Help > Keep Crash Records was on when it started. Off for a
/// first launch, for preferences from before the option and for runs without preferences.
fn keeps_crash_records(prefs: Option<&UiState>) -> bool {
    prefs.is_some_and(|ui| ui.crash_records)
}

fn save_prefs(ui: &UiState) -> bool {
    if !prefs_enabled() {
        return true;
    }
    let mut saved = ui.clone();
    // save_good_audio persists each choice after two seconds of healthy callbacks. Keep that
    // latest verified choice (or defaults on first launch), even if quit follows Apply immediately.
    saved.audio = load_prefs().map(|previous| previous.audio).unwrap_or_default();
    if let Some(path) = prefs_path()
        && let Err(error) = config::save_ui(&path, &saved)
    {
        log::warn!("{error}");
        return false;
    }
    true
}

/// Save changed preferences at most every two seconds; retry failed writes on the next interval.
#[derive(Default)]
struct PrefsCheckpoint {
    saved: Option<serde_json::Value>,
    next_attempt: f64,
}

impl PrefsCheckpoint {
    /// Saves now and remembers what was saved (the start of closing, #789).
    fn save_now(&mut self, ui: &UiState, save: impl FnOnce(&UiState) -> bool) {
        let current = serde_json::to_value(ui).ok();
        if save(ui) {
            self.saved = current;
        }
    }

    /// Saves only when the preferences differ from what was last saved (the end of closing).
    fn save_if_changed(&mut self, ui: &UiState, save: impl FnOnce(&UiState) -> bool) {
        let Ok(current) = serde_json::to_value(ui) else { return };
        if self.saved.as_ref() != Some(&current) && save(ui) {
            self.saved = Some(current);
        }
    }

    fn poll(&mut self, ui: &UiState, now: f64, save: impl FnOnce(&UiState) -> bool) {
        if now < self.next_attempt {
            return;
        }
        self.next_attempt = now + 2.0;
        let Ok(current) = serde_json::to_value(ui) else { return };
        if self.saved.as_ref() != Some(&current) && save(ui) {
            self.saved = Some(current);
        }
    }
}

fn parse_control_port(args: &[String], environment: Option<&str>) -> Result<Option<u16>, String> {
    let port = if let Some(i) = args.iter().position(|arg| arg == "--control") {
        Some(args.get(i + 1).map(String::as_str).ok_or("--control requires a port from 0 to 65535")?)
    } else {
        environment
    };
    port.map(|value| value.parse().map_err(|_| format!("Invalid control port {value:?}: expected 0 to 65535"))).transpose()
}

fn services(logger: Option<&'static logging::AppLogger>) -> Services {
    // User presets saved for the inherited effects retired in v0.6.0 (#264) are skipped, with a line each.
    if let Some(dir) = config::config_dir() {
        for line in transit_ui_studio::presets::retired_user_preset_lines(&dir) {
            log::info!("{line}");
        }
    }
    Services {
        log: logger.map(|l| Box::new(LoggerControl(l)) as Box<dyn transit_ui_studio::debug_log::LogControl>),
        pick_open: Some(Box::new(|purpose: &str, start: Option<&std::path::Path>| {
            // A session Open starts in the folder the studio resolved (#385); the sample, kit and
            // plug-in preset dialogs pass none and keep the OS memory.
            let d = match start.filter(|dir| dir.is_dir()) {
                Some(dir) => rfd::FileDialog::new().set_directory(dir),
                None => rfd::FileDialog::new(),
            };
            if purpose == "folder" {
                // The browser's Add Folder (slice 4).
                return d.pick_folder().map(|p| p.to_string_lossy().into_owned());
            }
            let d = match purpose {
                "session.open" => d.add_filter("Session", &["transit", "dawproject"]),
                // A hosted plug-in's header strip: Load… (issue #68).
                "plugin.preset" => d.add_filter("Plug-in preset", &["vstpreset", "clappreset"]),
                _ => d.add_filter("Audio", &["wav", "wave", "aif", "aiff", "flac", "mp3", "ogg"]),
            };
            d.pick_file().map(|p| p.to_string_lossy().into_owned())
        })),
        pick_save: Some(Box::new(|default: &str| {
            // A bounce (slice 6) asks with its audio file, a hosted plug-in's Save As… (issue #68)
            // with a preset in its user preset folder; everything else is a session. A full path
            // starts the dialog in its folder (#385: Save As starts in the session's folder rather
            // than wherever the last dialog was).
            let path = std::path::Path::new(default);
            let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
            let d = match ext.as_str() {
                "wav" | "aif" | "aiff" | "flac" | "opus" => rfd::FileDialog::new().add_filter("Audio", &[ext.as_str()]),
                "vstpreset" | "clappreset" => rfd::FileDialog::new().add_filter("Plug-in preset", &[ext.as_str()]),
                "dawproject" => rfd::FileDialog::new().add_filter("DAWproject", &["dawproject"]),
                _ => rfd::FileDialog::new().add_filter("Session", &["transit"]),
            };
            let d = match path.parent().filter(|dir| !dir.as_os_str().is_empty() && dir.is_dir()) {
                Some(dir) => d.set_directory(dir),
                None => d,
            };
            let name = path.file_name().map_or_else(|| default.to_owned(), |n| n.to_string_lossy().into_owned());
            d.set_file_name(name).save_file().map(|p| p.to_string_lossy().into_owned())
        })),
        confirm: Some(Box::new(|question: &str| {
            rfd::MessageDialog::new()
                .set_title("transit")
                .set_description(question)
                .set_buttons(rfd::MessageButtons::YesNo)
                .set_level(rfd::MessageLevel::Warning)
                .show()
                == rfd::MessageDialogResult::Yes
        })),
        config_dir: config::config_dir(),
        open_audio: None,
        ..Services::default()
    }
}

/// The new-version check (feature `update-check`); the studio decides when to run it.
#[cfg(feature = "update-check")]
fn install_update_check(services: &mut Services, ctx: &egui::Context) {
    services.update_check = update_check::for_app(ctx);
    services.update_off_by_env = update_check::disabled_by_env();
}

#[cfg(not(feature = "update-check"))]
fn install_update_check(_services: &mut Services, _ctx: &egui::Context) {}

/// The explicit AppUserModelID: Windows groups taskbar buttons and caches their icon by it. The same
/// string is the main window's app id and the `System.AppUserModel.ID` of the MSI's Start Menu
/// shortcut (`packaging/windows/transit.wxs`; a test keeps the two equal).
const APP_USER_MODEL_ID: &str = "dev.derekmwright.transit";

/// The icon handed to eframe. Inside a macOS app bundle it is `IconData::default()`, which egui
/// documents as "the OS default" (`ViewportBuilder::with_icon`): eframe then leaves the application
/// icon alone, so the Dock keeps the bundle's icon (`Assets.car` with its dark, clear and tinted
/// variants, #727) instead of a static bitmap while transit runs. Unbundled (the release tarball,
/// `cargo run`) and on every other platform it is the PNG. `exe` is the running executable's path
/// (`std::env::current_exe()`), or `None` when the OS cannot say.
fn app_icon(exe: Option<&std::path::Path>) -> egui::IconData {
    if cfg!(target_os = "macos") && exe.is_some_and(inside_app_bundle) {
        return egui::IconData::default();
    }
    png_icon()
}

/// Is `exe` the executable of an app bundle (`<name>.app/Contents/MacOS/<exe>`)?
fn inside_app_bundle(exe: &std::path::Path) -> bool {
    use std::path::Path;
    let named = |p: Option<&Path>, want: &str| p.and_then(Path::file_name).is_some_and(|n| n == want);
    let macos = exe.parent();
    let contents = macos.and_then(Path::parent);
    let bundle = contents.and_then(Path::parent);
    named(macos, "MacOS")
        && named(contents, "Contents")
        && bundle.and_then(Path::extension).and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("app"))
}

/// The window, Dock, taskbar and Alt-Tab icon as a bitmap. macOS gets Apple's icon grid
/// (transparent margin); elsewhere the full tile. Regenerate with `packaging/icons.sh`.
fn png_icon() -> egui::IconData {
    #[cfg(target_os = "macos")]
    let png: &[u8] = include_bytes!("../../../assets/app-icon/transit-macos-512.png");
    #[cfg(not(target_os = "macos"))]
    let png: &[u8] = include_bytes!("../../../assets/app-icon/hicolor/256x256/apps/transit.png");
    eframe::icon_data::from_png_bytes(png).unwrap_or_else(|e| {
        log::warn!("app icon: {e}");
        egui::IconData::default()
    })
}

/// Windows: winit sets only the small icon from `with_icon` and its window class has none, so the
/// taskbar's big icon depended on a shell lookup that sometimes came up empty (#50). Set both
/// slots from the icon resource embedded in the exe (`build.rs`). Nothing elsewhere.
#[cfg(windows)]
fn apply_exe_icons(cc: &eframe::CreationContext<'_>) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if let Ok(handle) = cc.window_handle()
        && let RawWindowHandle::Win32(h) = handle.as_raw()
        && !transit_rt::set_window_icons_from_exe(h.hwnd.get())
    {
        log::warn!("window icon: the exe has no icon resource; the PNG icon applies to the title bar only");
    }
}

/// The main window's native handle (`HWND`) for the cursor query at a file drop; 0 when eframe has
/// none to give and on every other platform (the query then answers nothing).
fn window_hwnd(cc: &eframe::CreationContext<'_>) -> isize {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(handle) = cc.window_handle()
            && let RawWindowHandle::Win32(h) = handle.as_raw()
        {
            return h.hwnd.get();
        }
    }
    let _ = cc;
    0
}

/// Prints one line for a command-line mode (`--report`, `--version`). Normally that is standard
/// output. A Windows release build started from a terminal has none (`console`: it attached to the
/// parent's), so the line goes to the console device. Started without a terminal (a shortcut) there
/// is nowhere to print, so a small message box carries it.
fn say(console: bool, text: &str) {
    use std::io::Write as _;
    if !transit_rt::stdout_is_missing() {
        let _ = writeln!(std::io::stdout(), "{text}");
    } else if console {
        if let Ok(mut out) = std::fs::OpenOptions::new().write(true).open("CONOUT$") {
            let _ = writeln!(out, "{text}");
        }
    } else {
        rfd::MessageDialog::new().set_title("transit").set_description(text).show();
    }
}

fn main() -> eframe::Result {
    // A plugin scan's child process: load one file, answer, exit. First, before anything else
    // (E1/E2: otherwise every scan child starts a whole app).
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(reply) = transit_ui_studio::plugin_scan::scan_child(&args) {
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), "{reply}");
        let _ = std::io::stdout().flush();
        // Run the module exits now, from `main`, not from the exit handler: a plugin whose
        // `ExitDll` waits for its own threads deadlocks inside `exit()`.
        transit_engine::shutdown_plugin_hosts();
        return Ok(());
    }
    // Classify the arguments before anything with a side effect (#741): help, version, report and
    // usage errors answer here and start no window, audio device, plug-in scan or log file.
    // A release build on Windows has no console of its own: attach to the terminal that started it so
    // the answers can print there (without one, a message box carries the text).
    let command = cli::classify(&args, std::env::var("TRANSIT_CONTROL_PORT").ok().as_deref(), cfg!(windows), cfg!(target_os = "macos"));
    let launch = match command {
        cli::Command::Run(launch) => launch,
        cli::Command::Help => {
            let console = transit_rt::attach_parent_console();
            say(console, cli::help_text().trim_end());
            return Ok(());
        }
        cli::Command::Version => {
            let console = transit_rt::attach_parent_console();
            say(console, &format!("transit {}", env!("CARGO_PKG_VERSION")));
            return Ok(());
        }
        cli::Command::Error(text) => {
            let console = transit_rt::attach_parent_console();
            say(console, &text);
            std::process::exit(1);
        }
        // `--report`: write the diagnostics file and exit, before the logger (so the log it reads is
        // not rotated), the window and any audio device.
        cli::Command::Report(target) => {
            let console = transit_rt::attach_parent_console();
            let prefs = load_prefs();
            let profile_mappings = prefs.as_ref().map_or(0, |ui| ui.midi_profile.len());
            let settings = prefs.map(|ui| ui.audio).unwrap_or_default();
            let log_dir = if prefs_enabled() { config::config_dir().map(|d| d.join(logging::LOG_DIR)) } else { None };
            match report::run(target, log_dir, settings, profile_mappings) {
                Ok(path) => {
                    say(console, &path.display().to_string());
                    std::process::exit(0);
                }
                Err(e) => {
                    say(console, &format!("transit --report: {e}"));
                    std::process::exit(1);
                }
            }
        }
    };
    let cli::Launch { demo, no_audio, null_audio, control_port, files } = launch;
    let log_args = logging::LogArgs::parse(&args).unwrap_or_default();
    let (logger, resolved) = match logging::install(&log_args) {
        Some((logger, resolved)) => (Some(logger), Some(resolved)),
        None => (None, None),
    };
    log::info!("transit {} ({} {})", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH);
    if prefs_enabled() {
        config::migrate_legacy_config();
    }
    if let Some(logger) = logger {
        match config::config_dir() {
            _ if !prefs_enabled() => logger.no_file(),
            Some(dir) => match logger.attach_dir(&dir.join(logging::LOG_DIR)) {
                Ok(path) => log::info!("log file {}", path.display()),
                Err(e) => log::warn!("no log file: {e}"),
            },
            None => {
                logger.no_file();
                log::warn!("no log file: no settings directory");
            }
        }
    }

    let loaded = load_prefs();
    // Crash records (`crash_log`), when Help > Keep Crash Records is on: the panic hook before the
    // engine's, which chains it; a dead run's marker becomes an `unclean-exit` record now.
    if keeps_crash_records(loaded.as_ref())
        && let Some(dir) = config::config_dir()
    {
        crash_log::install_panic_hook();
        let info = crash_log::RunInfo {
            version: env!("CARGO_PKG_VERSION").into(),
            build: env!("TRANSIT_BUILD").into(),
            pid: std::process::id(),
            started: std::time::SystemTime::now(),
            log: logger.and_then(|l| l.file()),
        };
        for record in crash_log::start(&dir.join(logging::LOG_DIR), info) {
            log::warn!("the previous run did not exit cleanly (a crash, a forced quit or a power loss): {}", record.display());
        }
    }
    if let (Some(logger), Some(resolved)) = (logger, &resolved) {
        log::info!(
            "logging: filter \"{}\" from {}, debug for transit targets {}, copy to standard error {}",
            resolved.spec,
            resolved.source.describe(),
            if logger.debug() { "on" } else { "off (Help > Debug Logging turns it on)" },
            if logger.mirrors_stderr() { "on" } else { "off (--log-stderr turns it on)" },
        );
    }
    // ADR 0018 F.2 (macOS): this thread, the process main thread, runs the window and is the plug-in
    // main thread; other threads' plug-in jobs wait for its frames. Nothing elsewhere.
    transit_playback::adopt_plugin_main_thread();
    let engine = if demo { transit_engine::demo::demo_engine() } else { Engine::default() };
    // First launch (no preferences yet) opens maximized; later ones as the window was left, on a
    // screen that is there (`window_place`).
    let mut prefs = loaded.unwrap_or_else(|| UiState { window_maximized: true, ..UiState::default() });
    let place = window_place::placement(&prefs, screens::list().as_deref());
    let start = match place.start {
        window_place::Start::Normal => START_DONE,
        window_place::Start::Maximized => START_MAXIMIZED,
        window_place::Start::Fullscreen => START_FULLSCREEN,
    };
    START.store(start, std::sync::atomic::Ordering::Relaxed);
    prefs.window_maximized = false;
    prefs.window_fullscreen = false;
    // Before the first window exists, so the taskbar button is created under our ID and icon.
    if !transit_rt::set_app_user_model_id(APP_USER_MODEL_ID) && cfg!(windows) {
        log::warn!("could not set the AppUserModelID");
    }
    // The main window's icon for eframe; on Windows `apply_exe_icons` also sets the big taskbar icon from the exe resource.
    let icon = Arc::new(app_icon(std::env::current_exe().ok().as_deref()));
    let base_options = move || {
        let viewport = egui::ViewportBuilder::default()
            .with_icon(icon.clone())
            .with_title("transit")
            .with_inner_size(place.size)
            .with_min_inner_size(window_place::MIN_SIZE)
            .with_drag_and_drop(true)
            .with_app_id(APP_USER_MODEL_ID);
        let viewport = match place.position {
            Some(at) => viewport.with_position(at),
            None => viewport,
        };
        eframe::NativeOptions { viewport, ..Default::default() }
    };
    // Keep the owner alive until the app and its autosave workers have shut down.
    let mut temporary_autosave =
        if prefs_enabled() { None } else { Some(config::TemporaryAutosave::new().map_err(|error| eframe::Error::AppCreation(error.into()))?) };
    let autosave_dir = if let Some(temporary) = &temporary_autosave {
        Some(temporary.path().join("Autosave"))
    } else {
        prefs_path().and_then(|p| p.parent().map(|d| d.join("Autosave")))
    };
    // What the app creator takes. It stays here when the window fails before the creator runs
    // (no surface, no adapter), so a retry with other backends can build the app from it (#762).
    let startup = std::rc::Rc::new(std::cell::RefCell::new(Some(Startup { engine, prefs, files, autosave_dir })));
    let plan = graphics_fallback::Plan::new(eframe::wgpu::Backends::from_env());
    let log_path = logger.and_then(|l| l.file());
    let run = || {
        graphics_fallback::run(&plan, log_path.as_deref(), |backends, fallback| {
            let mut options = base_options();
            // Before eframe creates the wgpu instance: Windows defaults to DirectX 12 with FXC (see
            // graphics.rs); a retry asks for the platform default by name.
            #[cfg(target_os = "windows")]
            graphics::configure(&mut options, backends, eframe::wgpu::Dx12Compiler::from_env());
            #[cfg(not(target_os = "windows"))]
            if let Some(backends) = backends {
                graphics_fallback::set_backends(&mut options, backends);
            }
            let notice = fallback.map(graphics_fallback::Fallback::notice);
            let state = startup.clone();
            let run = eframe::run_native(
                "transit",
                options,
                Box::new(move |cc| {
                    let Some(Startup { engine, prefs, files, autosave_dir }) = state.borrow_mut().take() else {
                        return Err("the window was created twice".into());
                    };
                    // The device opens on the frame after the splash first says so (`splash::advance_open`).
                    // The window exists: give it (and, by class, the Mix window) the exe's icon in both slots.
                    #[cfg(windows)]
                    apply_exe_icons(cc);
                    // wgpu reports a lost device only to this callback (issue #104).
                    let device_watch = Arc::new(shutdown::DeviceWatch::default());
                    if let Some(render_state) = &cc.wgpu_render_state {
                        shutdown::watch_device(&render_state.device, &device_watch, &cc.egui_ctx);
                    }
                    let mut app = StudioApp::new(engine, None, services(logger));
                    app.null_audio = null_audio;
                    if null_audio {
                        log::info!("{NULL_AUDIO_FLAG}: the silent device runs; no audio hardware is listed or opened");
                    }
                    if !no_audio {
                        app.splash.defer_open(launch_audio(null_audio, &prefs.audio));
                    }
                    // Our own autosave folder: the two apps must not recover each other's sessions. Runs
                    // without preferences (agents' tests) autosave into a folder of their own, so they
                    // neither offer the user's leftovers nor leave theirs for the user.
                    app.autosave_dir = autosave_dir;
                    app.leftovers = app.autosave_dir.as_deref().map(transit_engine::autosave::leftovers).unwrap_or_default();
                    app.ui = prefs;
                    // ADR 0051: engine message text names notes in the saved Middle C setting.
                    app.apply_middle_c();
                    // The plug-in scan cache lives in our own settings folder; runs without preferences keep none.
                    let cache = config::plugin_cache_dir().filter(|_| prefs_enabled());
                    transit_ui_studio::plugin_scan::start(&app.ui.plugin_dirs, cache.as_deref(), std::env::current_exe().ok());
                    app.splash.arm();
                    install_update_check(&mut app.services, &cc.egui_ctx);
                    app.about.app_version = env!("CARGO_PKG_VERSION").to_string();
                    app.about.build = env!("TRANSIT_BUILD").to_string();
                    if let Some(port) = control_port {
                        let rx = control_server::start(port, cc.egui_ctx.clone());
                        app = app.with_control(rx);
                    }
                    // `notice`: the graphics fell back to the platform default (#762), said in the
                    // window with what opening the files says.
                    transit_ui_studio::drops::open_named(&mut app, &files, notice);
                    let mut app = App::new(app, logger, device_watch);
                    app.5 = window_hwnd(cc);
                    Ok(Box::new(app))
                }),
            );
            match run {
                Ok(()) => Ok(()),
                // The creator never ran: the window failed on its surface, adapter or device.
                Err(eframe::Error::Wgpu(error)) if startup.borrow().is_some() => {
                    Err(graphics_fallback::Failure::Graphics { reason: error.to_string(), error: eframe::Error::Wgpu(error) })
                }
                Err(error) => Err(graphics_fallback::Failure::Other(error)),
            }
        })
    };
    match shutdown::run_to_the_end(run, || drop(temporary_autosave.take())) {
        Ok(()) => Ok(()),
        Err(stop) => {
            if let Some(message) = &stop.message {
                graphics_fallback::show_failure(message, graphics_fallback::Channel::for_launch(control_port));
            }
            drop(temporary_autosave);
            Err(stop.error)
        }
    }
}

/// What the app creator takes from `main`.
struct Startup {
    engine: Engine,
    prefs: UiState,
    files: Vec<String>,
    autosave_dir: Option<std::path::PathBuf>,
}

#[cfg(test)]
mod tests {
    use super::{APP_USER_MODEL_ID, NULL_AUDIO_FLAG, app_icon, inside_app_bundle, keeps_crash_records, launch_audio, png_icon, report_refusal};

    #[test]
    fn crash_records_are_kept_only_once_they_are_turned_on() {
        assert!(!keeps_crash_records(None), "a first launch");
        let read = |text: &str| serde_json::from_str::<transit_ui_studio::UiState>(text).unwrap();
        assert!(!keeps_crash_records(Some(&read(r#"{"check_for_updates":true}"#))), "preferences from before the option");
        assert!(keeps_crash_records(Some(&read(r#"{"crash_records":true}"#))));
    }

    /// `--report` lists the machine's audio devices, so it refuses `--null-audio`; nothing else.
    #[test]
    fn the_report_refuses_null_audio_and_nothing_else() {
        let args = |values: &[&str]| values.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for refused in [&["--report", "--null-audio"][..], &["--report", "out.json", "--null-audio"], &["--null-audio", "--report"]] {
            let refusal = report_refusal(&args(refused));
            assert!(refusal.is_some_and(|r| r.contains("--null-audio") && r.contains("cannot be combined")), "{refused:?}: {refusal:?}");
        }
        for allowed in [&["--report"][..], &["--report", "out.json"], &["--report", "--no-audio"]] {
            assert_eq!(report_refusal(&args(allowed)), None, "{allowed:?}");
        }
    }

    /// Without `--null-audio` the launch open gets the saved choices unchanged; with it, only the
    /// silent device's name for the splash (the open ignores the rest).
    #[test]
    fn the_launch_open_gets_the_saved_choices_unless_null_audio_is_given() {
        let saved = transit_playback::AudioConfig {
            system: Some("ASIO".into()),
            output: Some("Interface".into()),
            buffer_size: Some(64),
            ..Default::default()
        };
        assert_eq!(launch_audio(false, &saved), saved, "no change without the flag");
        let null = launch_audio(true, &saved);
        assert_eq!(null.output.as_deref(), Some(transit_playback::backend::null::DEVICE));
        assert_eq!((null.system, null.buffer_size), (None, None), "nothing of the saved device");
        assert_eq!(NULL_AUDIO_FLAG, "--null-audio");
    }

    #[test]
    fn embedded_ico_holds_the_expected_sizes() {
        let ico: &[u8] = include_bytes!("../../../assets/app-icon/transit.ico");
        let count = usize::from(u16::from_le_bytes([ico[4], ico[5]]));
        assert_eq!(&ico[..4], &[0, 0, 1, 0], "not an icon file");
        let sizes: Vec<u8> = (0..count).map(|i| ico[6 + 16 * i]).collect();
        // 0 means 256. The shell needs 16/32/48 and a large one for the taskbar at high DPI.
        for want in [16u8, 32, 48, 0] {
            assert!(sizes.contains(&want), "missing {want} in {sizes:?}");
        }
    }

    #[test]
    fn app_icon_decodes_to_a_square_rgba_image() {
        // Outside an app bundle (or with no path) the icon is the PNG on every platform.
        let unbundled = std::path::Path::new("/usr/local/bin/transit");
        for icon in [app_icon(std::env::current_exe().ok().as_deref()), app_icon(Some(unbundled)), app_icon(None), png_icon()] {
            assert!(icon.width >= 128 && icon.width == icon.height, "{}x{}", icon.width, icon.height);
            assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
            assert!(icon.rgba.chunks(4).any(|p| p[3] > 0), "fully transparent icon");
        }
    }

    /// Inside an app bundle macOS gets the OS default icon (the bundle's own), every other platform
    /// the PNG (#727).
    #[test]
    fn a_bundled_executable_gets_the_os_default_icon_on_macos_only() {
        let bundled = std::path::Path::new("/Applications/transit.app/Contents/MacOS/transit");
        let icon = app_icon(Some(bundled));
        if cfg!(target_os = "macos") {
            assert!(icon.is_empty(), "{}x{}", icon.width, icon.height);
        } else {
            assert_eq!(icon, png_icon());
        }
    }

    /// Only the executable of an app bundle leaves the Dock icon to the bundle (#727).
    #[test]
    fn only_an_app_bundle_executable_counts_as_bundled() {
        use std::path::Path;
        for bundled in [
            "/Applications/transit.app/Contents/MacOS/transit",
            "/Volumes/transit/transit.app/Contents/MacOS/transit",
            "build/Transit.APP/Contents/MacOS/transit",
        ] {
            assert!(inside_app_bundle(Path::new(bundled)), "{bundled}");
        }
        for unbundled in [
            "/usr/local/bin/transit",
            "target/release/transit",
            "/Applications/transit.app/Contents/Resources/transit",
            "/Applications/transit/Contents/MacOS/transit",
            "/Applications/transit.app/MacOS/transit",
            "Contents/MacOS/transit",
            "transit",
            "/",
        ] {
            assert!(!inside_app_bundle(Path::new(unbundled)), "{unbundled}");
        }
    }

    /// The bundled icon is what eframe 0.36 and egui-winit treat as no icon: eframe skips
    /// `setApplicationIconImage` for an icon equal to `IconData::default()`, and egui-winit gives
    /// winit no window icon for an empty one (`ViewportBuilder::with_icon` documents
    /// `IconData::default()` as the OS default). Recheck both on an eframe upgrade.
    #[test]
    fn the_bundled_icon_is_the_documented_os_default() {
        let os_default = egui::IconData::default();
        assert!(os_default.is_empty());
        assert_eq!((os_default.width, os_default.height), (0, 0));
    }

    #[test]
    fn msi_shortcut_carries_the_same_app_user_model_id() {
        let wxs = include_str!("../../../packaging/windows/transit.wxs");
        assert!(wxs.contains("System.AppUserModel.ID"), "the Start Menu shortcut sets no AppUserModelID");
        assert!(wxs.contains(&format!("Value=\"{APP_USER_MODEL_ID}\"")), "the MSI's AppUserModelID differs from the app's");
    }

    /// The macOS bundle names its icon `transit` under both keys: CFBundleIconName is the icon actool
    /// compiles from `transit.icon` (named after the folder), CFBundleIconFile is `transit.icns`.
    /// The .icon's one layer is a file in its Assets folder (#727).
    #[test]
    fn the_macos_bundle_icon_names_match_the_icon_sources() {
        let plist = include_str!("../../../packaging/macos/Info.plist.in");
        let value = |key: &str| {
            let tag = format!("<key>{key}</key>");
            let at = plist.find(&tag).unwrap_or_else(|| panic!("Info.plist.in has no {key}")) + tag.len();
            let rest = plist[at..].trim_start();
            rest.strip_prefix("<string>").and_then(|r| r.split_once("</string>")).map(|(v, _)| v.to_owned())
        };
        assert_eq!(value("CFBundleIconName").as_deref(), Some("transit"));
        assert_eq!(value("CFBundleIconFile").as_deref(), Some("transit"));
        let json = include_str!("../../../assets/app-icon/transit.icon/icon.json");
        assert!(json.contains("\"image-name\" : \"t.svg\""), "icon.json names another layer");
        let layer = include_str!("../../../assets/app-icon/transit.icon/Assets/t.svg");
        assert!(layer.contains("id=\"approved-t\""), "the layer is not the t");
    }

    /// The session MIME type at its five registration points (ADR 0049).
    const SESSION_MIME: &str = "application/x-transit-session";

    /// Does a registration file name `mime` in the place its format registers a session type?
    fn registers(text: &str, before: &str, mime: &str, after: &str) -> bool {
        text.contains(&format!("{before}{mime}{after}"))
    }

    #[test]
    fn every_registration_point_names_the_transit_session_mime_type() {
        let points = [
            (include_str!("../../../packaging/linux/transit.mime.xml"), "<mime-type type=\"", "\">"),
            (include_str!("../../../packaging/linux/transit.desktop"), "MimeType=", ";"),
            (include_str!("../../../packaging/linux/transit.metainfo.xml.in"), "<mediatype>", "</mediatype>"),
            (include_str!("../../../packaging/macos/Info.plist.in"), "<array><string>", "</string></array>"),
            (include_str!("../../../packaging/windows/transit.wxs"), "ContentType=\"", "\""),
        ];
        let old = ["application/x-", "soundcraft-session"].concat();
        for (i, (text, before, after)) in points.iter().enumerate() {
            assert!(registers(text, before, SESSION_MIME, after), "registration point {i} does not name {SESSION_MIME}");
            // Negative control: the same check finds no registration of the inherited type.
            assert!(!registers(text, before, &old, after), "registration point {i} still names {old}");
        }
        // Nothing under packaging/ names the inherited type.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging");
        let mut stack = vec![root];
        let mut scanned = 0;
        while let Some(path) = stack.pop() {
            if path.is_dir() {
                stack.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
            } else if let Ok(text) = std::fs::read_to_string(&path) {
                assert!(!text.contains(&old), "{} names {old}", path.display());
                scanned += 1;
            }
        }
        assert!(scanned >= 5, "the scan found the packaging files ({scanned})");
        // The check itself: an old registration is caught.
        assert!(registers(&format!("MimeType={old};"), "MimeType=", &old, ";"));
        assert!(!registers(&format!("MimeType={old};"), "MimeType=", SESSION_MIME, ";"));
    }
}

#[cfg(test)]
mod issue14_tests {
    use super::*;

    #[test]
    fn invalid_control_ports_are_errors_and_cli_takes_precedence() {
        let args = |values: &[&str]| values.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for value in ["abc", "65536", "-1", "--demo"] {
            assert!(parse_control_port(&args(&["--control", value]), Some("1234")).is_err());
        }
        assert!(parse_control_port(&args(&["--control"]), None).is_err());
        assert!(parse_control_port(&[], Some("bad")).is_err());
        assert_eq!(parse_control_port(&args(&["--control", "0"]), Some("bad")), Ok(Some(0)));
        assert_eq!(parse_control_port(&[], Some("65535")), Ok(Some(65535)));
        assert_eq!(parse_control_port(&[], None), Ok(None));
    }

    #[test]
    fn preferences_checkpoint_before_exit_and_retry_failed_writes() {
        let dir = config::TemporaryAutosave::new().unwrap();
        let path = dir.path().join("ui.json");
        let mut checkpoint = PrefsCheckpoint::default();
        let mut ui = UiState::default();
        checkpoint.poll(&ui, 0.0, |ui| config::save_ui(&path, ui).is_ok());
        ui.window_size = [1234.0, 789.0];
        ui.remember_recent(std::path::Path::new("song.transit"), 1);
        checkpoint.poll(&ui, 1.0, |_| panic!("writes are throttled"));
        checkpoint.poll(&ui, 2.0, |_| false);
        assert_ne!(config::load_ui(&path).unwrap().unwrap().window_size, ui.window_size);
        checkpoint.poll(&ui, 4.0, |ui| config::save_ui(&path, ui).is_ok());
        let saved = config::load_ui(&path).unwrap().unwrap();
        assert_eq!(saved.window_size, ui.window_size);
        assert_eq!(saved.recent_files, ui.recent_files);
        checkpoint.poll(&ui, 6.0, |_| panic!("unchanged prefs do not write"));
        // #789: closing saves first, then at its end only what changed meanwhile.
        ui.window_size = [1300.0, 800.0];
        checkpoint.save_now(&ui, |ui| config::save_ui(&path, ui).is_ok());
        assert_eq!(config::load_ui(&path).unwrap().unwrap().window_size, ui.window_size, "saved when closing starts");
        checkpoint.save_if_changed(&ui, |_| panic!("unchanged at the end of closing: no second write"));
        ui.window_size = [1310.0, 810.0];
        checkpoint.save_if_changed(&ui, |ui| config::save_ui(&path, ui).is_ok());
        assert_eq!(config::load_ui(&path).unwrap().unwrap().window_size, ui.window_size, "a change during closing is saved at its end");
    }
}
