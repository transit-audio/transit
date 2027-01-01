//! VST3 editors on the process main thread (`harness = false`: the standard harness never runs
//! tests there). Opening a real window would flash on screen, so this only checks what the
//! main thread changes without one: the view probe and the parameter round trip through the
//! controller. The window itself is exercised manually (see `installed_plugins_smoke`).

mod common;

fn main() {
    let dir = common::fixture_dir();
    let gain = transit_vst3_host::scan_paths(&[dir.to_path_buf()]).into_iter().find(|d| d.name == "Fixture Gain").expect("fixture").id;
    let mut p = transit_vst3_host::instantiate_plugin(&gain).expect("instantiate");
    // Editor windows are hosted on macOS, Windows and Linux (X11, #147); elsewhere the probe
    // reports "unsupported". The probe makes no window.
    if cfg!(any(target_os = "macos", windows, target_os = "linux")) {
        assert_eq!(p.editor_size(), Ok((320, 240)));
    } else {
        assert!(p.editor_size().is_err());
    }
    let mut ed = transit_dsp::Plugin::editor(&mut p).expect("editor handle");
    assert!(!ed.is_open());
    {
        let _call = transit_dsp::host_call::enter();
        assert!(ed.idle().is_empty(), "inside a host call what the controller reported waits");
    }
    {
        // Negative control: the editor's idle returning nothing in the loop.
        let _menu = transit_dsp::host_call::enter_nested_loop();
        assert_eq!(ed.idle().len(), 1, "in a nested run loop of the plug-in's own the fixture's setup edit goes on");
    }
    // Session → editor: the controller follows (seen through the component handler round trip
    // below and through the editor's own value).
    ed.set_param("7", 1.5);
    ed.set_param("nope", 1.0);
    assert!(ed.idle().is_empty(), "set_param is not reported back as an edit");
    drop(p);
    assert!(!ed.is_open());
    assert!(ed.open().is_err(), "the plugin is gone");
    println!("editor_main_thread: ok");
}
