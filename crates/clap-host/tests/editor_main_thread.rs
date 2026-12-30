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

fn main() {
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
    // Inside a host call the reported values wait. In a nested run loop of the plug-in's own (macOS: its
    // popup menu, a control it tracks the mouse for) each goes on, however long the loop lasts.
    // Negative control: the editor's idle returning nothing in the loop: no value arrives, and after 256
    // the queue drops them.
    assert!(p.load_state(b"CMD:edit:0.5"));
    let _ = block(&mut p);
    {
        let _call = transit_dsp::host_call::enter();
        assert!(ed.idle().is_empty());
    }
    assert_eq!(ed.idle(), vec![("7".to_string(), 0.5)]);
    {
        let _menu = transit_dsp::host_call::enter_nested_loop();
        for i in 1..=600u16 {
            let gain = f32::from(i) / 1024.0;
            assert!(p.load_state(format!("CMD:edit:{gain}").as_bytes()));
            let _ = block(&mut p);
            assert_eq!(ed.idle(), vec![("7".to_string(), gain)]);
        }
    }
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
    // cannot be made and the floating editor opens); floating elsewhere.
    let embedded = cfg!(any(windows, target_os = "macos")) || (cfg!(target_os = "linux") && std::env::var_os("DISPLAY").is_some());
    assert_eq!(p.load_state(b"CMD:gui-was-floating"), !embedded, "embedded where transit has a window");
    ed.close();
    assert!(!ed.is_open());
    drop((ed, p));
    println!("editor_main_thread: ok");
}
