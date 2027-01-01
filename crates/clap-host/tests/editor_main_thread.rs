//! Plugin editors must be driven from the process main thread, which the standard test harness
//! never uses, so this test binary has its own `main` (`harness = false`). The fixture's GUI draws
//! nothing; the host's own window for an embedded editor (Windows, macOS, Linux on X11) flashes
//! on screen.

mod common;

use transit_dsp::Plugin;

const GAIN: &str = "clap:org.soundcraft.test.gain";

fn block(p: &mut Box<dyn Plugin>) -> Vec<Vec<f32>> {
    let mut io = vec![vec![1.0f32; 64]; 2];
    p.process(&mut io, 64);
    io
}

/// Set in the run whose display this test chose.
#[cfg(target_os = "linux")]
const DISPLAY_CHOSEN: &str = "TRANSIT_CLAP_EDITOR_MAIN_THREAD_DISPLAY_CHOSEN";

/// Linux: the host makes an embedded editor's window on the X display, so this binary runs again
/// on a private `Xvfb`, or with no display where there is no `Xvfb` (the editors are then the
/// floating ones). The display the test was started on is the machine's and is never used. True in
/// the run that started the other one, which has nothing left to do.
#[cfg(target_os = "linux")]
fn ran_again_on_a_display_of_its_own() -> bool {
    if std::env::var_os(DISPLAY_CHOSEN).is_some() {
        return false;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let status = if let Some(xvfb) = transit_test_support::xvfb::PrivateXvfb::start() {
        xvfb.rerun_current_exe(&args, DISPLAY_CHOSEN)
    } else {
        let exe = std::env::current_exe().expect("the current test executable");
        let mut again = std::process::Command::new(exe);
        again.args(&args).env(DISPLAY_CHOSEN, "1").env_remove("DISPLAY").env_remove("WAYLAND_DISPLAY");
        again.status().expect("the test executable starts again")
    };
    assert!(status.success(), "editor_main_thread failed in the run on its own display; its output is above");
    true
}

fn main() {
    #[cfg(target_os = "linux")]
    if ran_again_on_a_display_of_its_own() {
        return;
    }
    common::fixture_dir();
    let mut p = transit_clap_host::create(GAIN).expect("fixture");
    p.prepare(48_000.0, 64, 2);
    let mut ed = p.editor().expect("editor handle");
    assert!(!ed.is_open());
    ed.open().expect("open on the main thread");
    assert!(ed.is_open());
    ed.open().expect("opening again just raises it");
    // The fixture "edits" the gain in its GUI; the edit arrives as an output event of the next
    // block and is reported (in SoundCraft units) by idle.
    let io = block(&mut p);
    assert!((io[0][10] - 0.25).abs() < 1e-6, "{}", io[0][10]);
    assert_eq!(ed.idle(), vec![("7".to_string(), 0.25)]);
    assert!(ed.idle().is_empty(), "drained");
    ed.close();
    assert!(!ed.is_open());
    // Through the Plugin trait as well.
    p.open_editor().expect("open via the trait");
    assert!(ed.is_open(), "the handle sees the same editor");
    p.close_editor();
    assert!(!ed.is_open());
    // Dropping the instance with its editor open destroys the GUI first (the fixture asserts
    // that); the handle then refuses politely.
    ed.open().expect("reopen");
    drop(p);
    assert!(!ed.is_open());
    assert!(ed.open().is_err());
    assert!(ed.idle().is_empty());
    ed.close();

    // Issue #68: embedded first where this host has its own window (with the header strip);
    // a plug-in whose embedded editor fails still gets its floating one.
    let mut p = transit_clap_host::create(GAIN).expect("fixture");
    p.prepare(48_000.0, 64, 2);
    assert!(p.load_state(b"CMD:gui-embedded-fails"));
    let mut ed = p.editor().expect("editor handle");
    ed.open().expect("the embedded editor fails: the floating one opens");
    assert!(ed.is_open());
    assert!(p.load_state(b"CMD:gui-was-floating"), "the fallback is the floating editor");
    ed.close();
    drop((ed, p));
    let mut p = transit_clap_host::create(GAIN).expect("fixture");
    p.prepare(48_000.0, 64, 2);
    assert!(p.load_state(b"CMD:gui-embedded"));
    let mut ed = p.editor().expect("editor handle");
    ed.open().expect("the embedded editor opens");
    assert!(ed.is_open());
    let _ = ed.idle(); // the fixture's resize request reaches the window
    assert!(ed.is_open());
    // Embedded on Windows, macOS, and on Linux with an X server (#147; without one the window
    // cannot be made and the floating editor opens); floating elsewhere. On Linux `DISPLAY` is
    // what the run that started this one set or removed.
    let embedded = cfg!(any(windows, target_os = "macos")) || (cfg!(target_os = "linux") && std::env::var_os("DISPLAY").is_some());
    assert_eq!(p.load_state(b"CMD:gui-was-floating"), !embedded, "embedded where transit has a window");
    ed.close();
    assert!(!ed.is_open());
    drop((ed, p));
    println!("editor_main_thread: ok");
}
