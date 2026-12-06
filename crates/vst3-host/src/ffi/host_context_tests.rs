//! Issue #153: which `performEdit` calls an automatic reopen's open drops.

use super::*;

/// `performEdit` as a controller calls it, on the calling thread.
fn edit(ctx: &HostContext, id: u32, value: f64) {
    // SAFETY: a plain call into the host's handler object, which takes any id and value.
    assert_eq!(unsafe { ctx.performEdit(id, value) }, sb::kResultOk);
}

#[test]
fn a_reopens_open_drops_only_its_threads_reports_for_its_instance_and_keeps_the_queue() {
    let ctx = HostContext::default();
    let other = HostContext::default();
    // Queued before the reopen's open: a genuine edit.
    edit(&ctx, 7, 0.25);
    let opened = ctx.while_reopening(|| {
        // The new view reports another value for the same parameter, and one for a parameter
        // with no queued edit: initialization reports, dropped.
        edit(&ctx, 7, 0.8);
        edit(&ctx, 12, 0.7);
        // Another instance's controller on this thread is not reopening: its edit is queued.
        edit(&other, 3, 0.5);
        // Another thread (an audio thread calling `performEdit`) meanwhile: queued.
        std::thread::scope(|s| {
            s.spawn(|| edit(&ctx, 5, 0.125));
        });
        Err::<(), &str>("the view could not be attached")
    });
    assert!(opened.is_err());
    // After the open (failed here), the marking is over: queued as always.
    edit(&ctx, 9, 0.375);
    assert_eq!(ctx.take_edits(), [(7, 0.25), (5, 0.125), (9, 0.375)]);
    assert_eq!(other.take_edits(), [(3, 0.5)]);
}

#[test]
fn a_reopens_open_ended_by_a_panic_marks_nothing_after_it() {
    let ctx = HostContext::default();
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ctx.while_reopening(|| panic!("the plug-in's open"))));
    assert!(ended.is_err());
    edit(&ctx, 7, 0.5);
    assert_eq!(ctx.take_edits(), [(7, 0.5)]);
}
