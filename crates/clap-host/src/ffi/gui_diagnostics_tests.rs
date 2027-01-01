//! #289: real fixture branches and thread-local log capture, with no scheduling assertions.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use std::cell::RefCell;

thread_local! {
    static LOG: RefCell<Vec<(log::Level, String)>> = const { RefCell::new(Vec::new()) };
}
struct Capture;
impl log::Log for Capture {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, r: &log::Record<'_>) {
        LOG.with(|l| l.borrow_mut().push((r.level(), r.args().to_string())));
    }
    fn flush(&self) {}
}
fn capture() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        log::set_logger(&Capture).unwrap();
        log::set_max_level(log::LevelFilter::Info);
    });
    LOG.with(|l| l.borrow_mut().clear());
}
fn gain(mode: &str) -> Instance {
    let descriptors = crate::scan_paths(&[fixture::unregistered_fixture_dir().to_path_buf()]);
    let d = descriptors.iter().find(|d| !d.is_instrument).unwrap();
    let bundle = Bundle::load(&d.path).unwrap();
    let inst = bundle.instantiate(&d.plugin_id).unwrap();
    assert!(inst.load_state(format!("CMD:{mode}").as_bytes()));
    if mode == "no_gui" {
        drop(inst);
        bundle.instantiate(&d.plugin_id).unwrap()
    } else {
        inst
    }
}
fn failure(mode: &str, reason: &str) {
    let inst = gain(mode);
    capture();
    let result = inst.link().open("Fixture Gain");
    let warnings = LOG.with(|l| l.borrow().iter().filter(|(level, _)| *level == log::Level::Warn).map(|(_, s)| s.clone()).collect::<Vec<_>>());
    // First assertion is the negative control: the original host emitted no WARN.
    assert_eq!(warnings, vec![format!("plug-in editor not opened: Fixture Gain: {reason}")]);
    assert_eq!(result, Err(reason.to_owned()));
    assert!(!inst.link().is_open());
}
const SHOW_FALSE_WARNING: &str = "plug-in editor: Fixture Gain: show returned false; the embedded editor stays open";
const SHOW_FAILED_WARNING: &str = "plug-in editor not opened: Fixture Gain: show failed";
fn warnings() -> Vec<String> {
    LOG.with(|l| l.borrow().iter().filter(|(level, _)| *level == log::Level::Warn).map(|(_, s)| s.clone()).collect())
}
/// What `clap_host_gui.request_show` records.
fn request_show(link: &GuiLink) {
    link.host().gui_show.store(true, std::sync::atomic::Ordering::Relaxed);
}
/// Set in the run of a window test on its private `Xvfb`.
#[cfg(target_os = "linux")]
const ON_PRIVATE_XVFB: &str = "TRANSIT_CLAP_EDITOR_ON_PRIVATE_XVFB";
/// Whether the calling test of this module, named `test`, goes on to open its editor window in
/// this run ([`on_its_own_display`]).
fn opens_a_window(test: &str) -> bool {
    let module = module_path!().split_once("::").map_or(module_path!(), |(_, path)| path);
    on_its_own_display(&format!("{module}::{test}"))
}
/// Whether the calling test, `name` to the test harness, goes on to open its editor window in this
/// run. The host window of an embedded editor is a real one, and on Linux a test has it on a
/// server of its own: the test binary runs again with only this test on a private `Xvfb`, with no
/// window manager and no other client (#697, E74), and the run that started it has nothing left to
/// do. The display the tests were started on is never used: it is the machine's, and whether it
/// answers is not the test's to decide. True in the run on the private server and on Windows;
/// false with a message where there is no `Xvfb`.
pub(super) fn on_its_own_display(name: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os(ON_PRIVATE_XVFB).is_some() {
            return true;
        }
        // A name that is not the test's would run nothing on the private server and pass.
        let thread = std::thread::current();
        assert!(thread.name().is_none_or(|thread| thread == "main" || thread == name), "{name} is not the running test");
        let Some(xvfb) = transit_test_support::xvfb::PrivateXvfb::start() else {
            eprintln!("{name}: skipped: no Xvfb (install xvfb)");
            return false;
        };
        let args = [name.to_owned(), "--exact".into(), "--nocapture".into(), "--test-threads=1".into()];
        let run = xvfb.rerun_current_exe_for_output(&args, ON_PRIVATE_XVFB);
        drop(xvfb);
        let (out, err) = (String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
        print!("{out}");
        eprint!("{err}");
        assert!(run.status.success(), "{name} failed on its private Xvfb ({args:?}); its output is above");
        assert!(ran_one_test(&out), "the run on the private Xvfb ran no test named {name} ({args:?}); its output is above");
        false
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = name;
        cfg!(windows)
    }
}
/// Whether a run of the test harness for one test by its exact name ran that test and it passed,
/// from the run's output. A name that matches no test runs nothing and still ends well.
fn ran_one_test(harness_output: &str) -> bool {
    harness_output.lines().any(|line| line.starts_with("test result: ok. 1 passed; 0 failed;"))
}
#[test]
fn a_run_that_matched_no_test_did_not_run_the_test() {
    assert!(ran_one_test(
        "\nrunning 1 test\ntest a::b ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 54 filtered out; finished in 0.09s\n"
    ));
    assert!(!ran_one_test("\nrunning 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 55 filtered out; finished in 0.00s\n"));
    assert!(!ran_one_test(""));
}
#[test]
fn no_gui_warns_once() {
    failure("no_gui", "no gui extension");
    let inst = gain("no_gui");
    assert!(inst.gui().is_none(), "absence is known at load");
}
#[test]
fn neither_api_warns_once() {
    failure("neither", if cfg!(windows) { "win32 embedding not supported (neither)" } else { "x11 embedding not supported (neither)" });
}
#[test]
fn create_false_warns_once() {
    failure("create_false", "create failed");
}
#[test]
fn set_parent_false_warns_once() {
    if opens_a_window("set_parent_false_warns_once") {
        failure("set_parent_false", "set_parent failed");
    }
}
/// #963: nih-plug's `show` always returns false, also for an embedded editor that works. The host
/// owns the window the GUI is parented in, so the open keeps both and warns once.
#[test]
fn show_false_keeps_an_embedded_editor_and_warns_once() {
    if !opens_a_window("show_false_keeps_an_embedded_editor_and_warns_once") {
        return;
    }
    let inst = gain("show_false");
    let link = inst.link();
    capture();
    // Not raised: see the timer test on mapping windows on a shared display (E74).
    let result = link.open_with("Fixture Gain", |_| {});
    assert_eq!((result, warnings()), (Ok(()), vec![SHOW_FALSE_WARNING.to_owned()]));
    {
        let g = link.lock();
        assert!(g.window.is_some() && g.created && g.visible, "the window and the GUI are kept, and count as visible");
    }
    link.close();
}
/// #963: a plug-in that offers both kinds stays embedded; before, false from the embedded `show`
/// opened the floating editor instead.
#[test]
fn show_false_embedded_does_not_fall_back_to_floating() {
    if !opens_a_window("show_false_embedded_does_not_fall_back_to_floating") {
        return;
    }
    let inst = gain("show_false_embedded");
    let link = inst.link();
    capture();
    link.open_with("Fixture Gain", |_| {}).unwrap();
    assert!(!inst.load_state(b"CMD:gui-was-floating"), "the last GUI made is the embedded one");
    assert!(link.lock().window.is_some());
    assert_eq!(warnings(), [SHOW_FALSE_WARNING]);
    link.close();
}
/// #963: opening an embedded editor that is already created shows its window, also when `show`
/// returns false.
#[test]
fn show_false_on_a_second_open_raises_the_embedded_editor() {
    if !opens_a_window("show_false_on_a_second_open_raises_the_embedded_editor") {
        return;
    }
    let inst = gain("gui-embedded");
    let link = inst.link();
    link.open_with("Fixture Gain", |_| {}).unwrap();
    let window = link.lock().window.as_ref().unwrap().raw();
    assert!(!link.is_open(), "the first open here does not raise the window");
    assert!(inst.load_state(b"CMD:show_false"));
    capture();
    let result = link.open_with("Fixture Gain", |_| {});
    assert_eq!((result, warnings()), (Ok(()), vec![SHOW_FALSE_WARNING.to_owned()]));
    assert!(link.is_open(), "raised");
    assert_eq!(link.lock().window.as_ref().unwrap().raw(), window, "the same window");
    link.close();
}
/// #963: `request_show` from the plug-in, handled at idle: an embedded editor stays visible, and
/// one the plug-in had hidden is visible again, whatever `show` returns.
#[test]
fn show_false_at_idle_keeps_an_embedded_editor_visible() {
    if !opens_a_window("show_false_at_idle_keeps_an_embedded_editor_visible") {
        return;
    }
    let inst = gain("gui-embedded");
    let link = inst.link();
    link.open("Fixture Gain").unwrap();
    assert!(inst.load_state(b"CMD:show_false"));
    request_show(&link);
    link.idle();
    assert!(link.is_open(), "still visible");
    link.host().gui_hide.store(true, std::sync::atomic::Ordering::Relaxed);
    link.idle();
    assert!(!link.is_open(), "the plug-in hid it");
    request_show(&link);
    link.idle();
    assert!(link.is_open(), "visible again");
    link.close();
}
/// #963: the plug-in owns a floating window, so its `show` result is all the host knows: false
/// fails the open, fails a second open, and at idle marks the editor hidden.
#[test]
fn show_false_fails_a_floating_editor_everywhere() {
    failure("show_false_floating", "show failed");
    let inst = gain("no_x11");
    let link = inst.link();
    link.open("Fixture Gain").unwrap();
    assert!(inst.load_state(b"CMD:show_false_floating"));
    capture();
    let result = link.open("Fixture Gain");
    assert_eq!((result, warnings()), (Err("show failed".to_owned()), vec![SHOW_FAILED_WARNING.to_owned()]));
    request_show(&link);
    link.idle();
    assert!(!link.is_open(), "false marks a floating editor hidden");
    link.close();
}
/// #963: gui.h makes `show` a step of every open ("After this call, the GUI may not be visible
/// yet; don't forget to call show()", on `create`). Without the function the host cannot ask, so
/// an embedded open fails and leaves nothing behind.
#[test]
fn a_missing_show_fails_an_embedded_editor() {
    if !opens_a_window("a_missing_show_fails_an_embedded_editor") {
        return;
    }
    let inst = gain("gui-embedded");
    let link = inst.link();
    {
        let mut g = link.lock();
        let mut vt = GuiLink::vt(&g).unwrap();
        vt.show = None;
        g.gui = Box::leak(Box::new(vt));
    }
    // Embedded only: the fixture's floating GUI would be the fallback.
    assert!(inst.load_state(b"CMD:show_false"));
    capture();
    let result = link.open_with("Fixture Gain", |_| {});
    assert_eq!((result, warnings()), (Err("show failed".to_owned()), vec![SHOW_FAILED_WARNING.to_owned()]));
    let g = link.lock();
    assert!(g.window.is_none() && !g.created && !g.visible);
}
#[test]
fn zero_size_warns_once() {
    if opens_a_window("zero_size_warns_once") {
        failure("zero_size", "zero size");
    }
}
#[test]
fn floating_only_opens_with_one_probe_and_no_warning() {
    let inst = gain("no_x11");
    capture();
    inst.link().open("Fixture Gain").unwrap();
    assert!(inst.link().is_open());
    LOG.with(|l| {
        let log = l.borrow();
        assert_eq!(log.iter().filter(|(level, _)| *level == log::Level::Warn).count(), 0);
        let probes = log.iter().filter(|(_, s)| s.starts_with("plug-in editor probe:")).collect::<Vec<_>>();
        assert_eq!(probes.len(), 1);
        assert!(probes[0].1.contains("format=CLAP"));
        assert!(probes[0].1.contains("embedded=false floating=true"));
        assert!(log.iter().any(|(level, s)| *level == log::Level::Info && s == "plug-in editor opened: Fixture Gain"));
    });
    inst.link().close();
}

/// Opened without raising the window: on a shared display, a top-level that a test maps and
/// closes can pass its id to the next test's window, which the window manager then moves (E74).
#[cfg(target_os = "linux")]
#[test]
fn timer_required_paints_only_after_the_host_delivers_its_registered_timer() {
    if !opens_a_window("timer_required_paints_only_after_the_host_delivers_its_registered_timer") {
        return;
    }
    let inst = gain("timer_required");
    let before = transit_rt::run_loop::counts();
    inst.link().open_with("Fixture Gain", |_| {}).unwrap();
    assert_eq!(transit_rt::run_loop::counts(), (before.0, before.1 + 1));
    assert!(!inst.load_state(b"CMD:gui-painted"));
    let callbacks = inst.link().host().timer_callbacks();
    super::run_loop::deliver_registered_timers_for_test(&inst.link());
    assert!(inst.load_state(b"CMD:gui-painted"));
    assert_eq!(inst.link().host().timer_callbacks(), callbacks + 1, "count the delivered callback, not the advertised extension");
    inst.link().close();
    assert_eq!(transit_rt::run_loop::counts(), before);
}

/// Round-trips the host thread's X connection (the host window's surface readout queries the
/// server): the server has processed every request the host sent before this returns. It orders
/// requests per connection only, so a readout on the fixture's separate connection sees a host
/// request only after the host's own round trip (E64). The host maps the child with a round
/// trip but resizes it with a request it only flushes; a readout right after the map could
/// precede the resize and fail at the size (#346).
#[cfg(target_os = "linux")]
fn settle_host(inst: &Instance) {
    let link = inst.link();
    let g = link.lock();
    assert!(g.window.as_ref().and_then(|w| w.surface_readout()).is_some(), "the host window lives on this thread");
}

/// The host window's frame and content ids, for failure messages next to the fixture's report.
#[cfg(target_os = "linux")]
fn host_ids(inst: &Instance) -> String {
    let link = inst.link();
    let g = link.lock();
    g.window.as_ref().map_or_else(|| "no host window".to_owned(), |w| format!("host frame {:#x}, content {:#x}", w.raw().addr(), w.parent().addr()))
}

/// Host passes until `command` reads true on the fixture, at most 64; returns the last readout.
/// Each pass dispatches the host's events, runs its idle, round-trips its connection and then
/// reads the fixture's state on the fixture's own connection (each load_state round-trips that
/// connection and records the plug's events). The passes count host dispatches, not time: the
/// host maps the child on the dispatch after the one that detects it (a 100 ms fallback only
/// makes that sooner), and a stalled host or server delays a pass without using one up.
#[cfg(target_os = "linux")]
fn host_passes_until(q: &transit_rt::gui_thread::MessageQueue, inst: &Instance, command: &[u8]) -> bool {
    for _ in 0..64 {
        q.dispatch(256);
        inst.link().idle();
        settle_host(inst);
        if inst.load_state(command) {
            return true;
        }
    }
    false
}

/// Maps a top-level window, so it runs in a process of its own on a
/// private `Xvfb` (#697): this test binary runs again with only this test, on a display with no
/// window manager and no other client. On a shared display a window manager configures the
/// editor's frame on its own schedule (the content follows the frame by design), and one still
/// handling a closed client's window acts on the fixture's plug when the plug got that window's
/// id: WSLg's Weston reparented it (E74, #346) or configured it with a closed editor frame's late
/// requests (E74 recurrence, #697). Neither can happen on the private server, so every configure
/// the fixture sees is the host's or the test's own, and the intruder step fails without the
/// host's restore. Without `Xvfb` the test does not run.
#[cfg(target_os = "linux")]
#[test]
fn xembed_plug_is_mapped_notified_resized_and_unmapped_by_the_host() {
    if opens_a_window("xembed_plug_is_mapped_notified_resized_and_unmapped_by_the_host") {
        xembed_embed_on_this_display();
    }
}

/// The XEmbed test's body, on the display it was given (see the test). The host owns a plug it
/// mapped: it sizes it to the content at (0, 0) and puts it back when another client moves it, so
/// the embed is read as one state that ends the passes, and a third client then plays a window
/// manager acting on a reused id. A reparent the host cannot undo; it fails `xembed-hosted`. On
/// any failure the fixture prints the plug's ids, parent, geometry and events (#349).
#[cfg(target_os = "linux")]
fn xembed_embed_on_this_display() {
    let q = transit_rt::gui_thread::MessageQueue::attach();
    let inst = gain("xembed_plug");
    inst.link().open("XEmbed Fixture").unwrap();
    let ids = host_ids(&inst);
    let explain = |what: &str| {
        inst.load_state(b"CMD:xembed-report");
        format!("{what}; the fixture printed the plug's state; {ids}")
    };
    // Mapped, not VIEWABLE: a window manager maps the top-level on its own schedule (WSLg's XWM
    // after an idle wake, #289).
    if !host_passes_until(&q, &inst, b"CMD:xembed-embedded") {
        let report = explain("the embed did not complete");
        assert!(inst.load_state(b"CMD:xembed-hosted"), "the plug left the content window (another client, E74); {report}");
        assert!(inst.load_state(b"CMD:xembed-mapped"), "the fixture never maps itself; the host must honor XEMBED_MAPPED; {report}");
        assert!(inst.load_state(b"CMD:xembed-notified"), "the actual EMBEDDED_NOTIFY has the content ID and negotiated version 0; {report}");
        panic!("the child's initial 123x45 size follows the resized content; {report}");
    }
    // Another client moving and resizing the mapped plug, as a window manager acting on a reused
    // id would: the intruder's request is checked, and `settle_host` then puts the ConfigureNotify
    // it caused in front of the host's next dispatch. `xembed-restored` requires the content at
    // its size from before the intrusion, which rejects the window following the plug's new size
    // instead. That holds only where nothing but the host configures the frame: with a window
    // manager, a late grant of the frame's size moves the content too (chain hw's starved run,
    // #697), and a late frame configure can lay the plug out again without the restore. On the
    // private Xvfb neither happens, so this step fails without the restore.
    assert!(inst.load_state(b"CMD:xembed-intrude"));
    settle_host(&inst);
    assert!(host_passes_until(&q, &inst, b"CMD:xembed-restored"), "{}", explain("the host puts back a plug another client moved and resized"));
    assert!(inst.load_state(b"CMD:xembed-unmap"));
    // The host unmaps with a request it only flushes, as it resizes.
    assert!(host_passes_until(&q, &inst, b"CMD:xembed-unmapped"), "{}", explain("the host unmaps the plug that cleared XEMBED_MAPPED"));
    inst.link().close();
}
