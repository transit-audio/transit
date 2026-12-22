//! A plug-in that reports a parameter change from its very first `process` call (#874): the host
//! queues it for the UI under `HostState.edits`, whose lock the audio thread then takes. On macOS
//! std's `Mutex` makes its pthread mutex at the first lock (a 64-byte allocation), so the lock
//! must have been taken once before the instance reaches the audio thread. In this crate's tests
//! that first lock makes a 64-byte box on every platform (`HostState::edits_first_use`), so the
//! measured first call shows a missing pre-lock on any CI runner.

use super::*;
use clap_sys::process::CLAP_PROCESS_CONTINUE;

/// Pushes one parameter value to the host's output list, as a plug-in reporting an edit does.
unsafe extern "C" fn emit_param(_: *const clap_plugin, p: *const clap_process) -> i32 {
    let ev = clap_event_param_value {
        header: clap_event_header {
            size: size_of::<clap_event_param_value>() as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: CLAP_EVENT_PARAM_VALUE,
            flags: 0,
        },
        param_id: 1,
        cookie: std::ptr::null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value: 0.5,
    };
    // SAFETY: the host calls this with its process struct, whose output list is valid for the call.
    unsafe {
        let out = &*(*p).out_events;
        let pushed = out.try_push.is_some_and(|push| push(out, &ev.header));
        assert!(pushed, "the host took the parameter value");
    }
    CLAP_PROCESS_CONTINUE
}

#[test]
fn the_first_process_that_reports_an_edit_allocates_nothing() {
    crate::set_scan_extra_dirs_only(true);
    let descriptors = crate::scan_paths(&[fixture::unregistered_fixture_dir().to_path_buf()]);
    let d = descriptors.iter().find(|d| !d.is_instrument).unwrap();
    let mut inst = Bundle::load(&d.path).unwrap().instantiate(&d.plugin_id).unwrap();
    let mut inputs = PortBuffers::new(&[2], 64);
    let mut outputs = PortBuffers::new(&[2], 64);
    let mut notes = transit_dsp::hosted_out::HostedOutBuffer::new();
    let original = inst.plugin;
    let mut vt = inst.vt();
    vt.process = Some(emit_param);
    // The copied vtable stays alive until the original pointer is restored below. The instance
    // counts as active and processing, so this is the first call the plug-in sees.
    inst.plugin = &vt;
    inst.active = true;
    inst.processing = true;
    inst.max_frames = 64;
    let (result, stats) = allocation_probe::measure(|| inst.process(64, 0, &mut inputs, &mut outputs, &[], 0, None, Some(&mut notes), None));
    // Restore the genuine lifecycle state before any assertion can unwind.
    inst.plugin = original;
    inst.active = false;
    inst.processing = false;
    assert!(result.is_ok(), "{result:?}");
    let queued = inst.state.edits.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    assert_eq!(queued, vec![(1, 0.5)], "the reported edit was queued for the UI");
    assert!(stats.is_zero(), "the first process call that reports an edit allocated or freed: {stats:?}");
}
