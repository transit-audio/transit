//! Whether the calling thread runs inside a nested run loop someone else started (macOS).
//!
//! On macOS a hosted plug-in's editor lives on the process main thread, which also runs the
//! app's frames (ADR 0018 F.2). A popup menu, a modal panel or a mouse-tracking loop that the
//! plug-in starts from its own event handler runs the main run loop again, in a mode of its own
//! (`NSEventTrackingRunLoopMode`, `NSModalPanelRunLoopMode`), and winit's run loop observers are
//! registered for every common mode: the app's frame runs inside the plug-in's loop, with the
//! plug-in's event handler still on the stack. The app's own loop runs in
//! `kCFRunLoopDefaultMode`, and the app's frames start from there or from no running loop at all
//! (an event `-[NSApplication run]` sends after its wait returned).
//!
//! [`in_nested_run_loop`] answers whether a loop is running on this thread in any mode but the
//! default one, which is when host work that calls back into plug-ins (deactivating and
//! reactivating an instance, destroying one, opening an editor) must wait. Elsewhere it is false.

/// True when this thread's run loop is running in a mode other than the default one: a nested
/// loop (a popup menu, a modal panel, a tracking loop) is on the stack. False when no loop runs,
/// in the default mode, and on every platform but macOS.
#[must_use]
pub fn in_nested_run_loop() -> bool {
    imp::in_nested_run_loop()
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::c_void;

    type CFTypeRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFRunLoopRef = *mut c_void;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRunLoopGetCurrent() -> CFRunLoopRef;
        fn CFRunLoopCopyCurrentMode(rl: CFRunLoopRef) -> CFStringRef;
        fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> u8;
        fn CFRelease(cf: CFTypeRef);
        static kCFRunLoopDefaultMode: CFStringRef;
    }

    pub fn in_nested_run_loop() -> bool {
        // SAFETY: `CFRunLoopGetCurrent` takes nothing and returns the calling thread's run loop
        // (creating it if needed), owned by the system: not released here.
        let rl = unsafe { CFRunLoopGetCurrent() };
        if rl.is_null() {
            return false;
        }
        // SAFETY: `rl` is this thread's run loop; the call returns the mode it is running in, a
        // CFString this function owns (the Copy rule), or null when it is not running.
        let mode = unsafe { CFRunLoopCopyCurrentMode(rl) };
        if mode.is_null() {
            return false;
        }
        // SAFETY: `kCFRunLoopDefaultMode` is an immutable CFString constant CoreFoundation
        // exports; reading the static has no side effect.
        let default = unsafe { kCFRunLoopDefaultMode };
        // SAFETY: both are valid CF objects (`mode` owned here, `default` a constant).
        let is_default = !default.is_null() && unsafe { CFEqual(mode, default) } != 0;
        // SAFETY: `mode` came from a Copy function and is released once, here.
        unsafe { CFRelease(mode) };
        !is_default
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used)]
        use super::*;
        use std::cell::Cell;

        type CFAllocatorRef = *const c_void;
        type CFRunLoopTimerRef = *mut c_void;
        type TimerCallback = extern "C" fn(CFRunLoopTimerRef, *mut c_void);

        #[link(name = "CoreFoundation", kind = "framework")]
        unsafe extern "C" {
            fn CFAbsoluteTimeGetCurrent() -> f64;
            fn CFRunLoopTimerCreate(
                allocator: CFAllocatorRef,
                fire_date: f64,
                interval: f64,
                flags: u64,
                order: isize,
                callout: TimerCallback,
                context: *mut c_void,
            ) -> CFRunLoopTimerRef;
            fn CFRunLoopAddTimer(rl: CFRunLoopRef, timer: CFRunLoopTimerRef, mode: CFStringRef);
            fn CFRunLoopRunInMode(mode: CFStringRef, seconds: f64, return_after_source_handled: u8) -> i32;
            fn CFRunLoopStop(rl: CFRunLoopRef);
            fn CFStringCreateWithCString(alloc: CFAllocatorRef, cstr: *const std::ffi::c_char, encoding: u32) -> CFStringRef;
        }

        const UTF8: u32 = 0x0800_0100;

        std::thread_local! {
            static SEEN: Cell<Option<bool>> = const { Cell::new(None) };
        }

        extern "C" fn record(_timer: CFRunLoopTimerRef, _info: *mut c_void) {
            SEEN.set(Some(in_nested_run_loop()));
            // SAFETY: stops the loop this callback runs in, on this thread.
            unsafe { CFRunLoopStop(CFRunLoopGetCurrent()) };
        }

        /// What `in_nested_run_loop` answers inside a timer that `mode`'s loop fires, on a thread of
        /// its own (so the test runner's main thread is not involved).
        fn seen_inside(mode: &'static std::ffi::CStr) -> Option<bool> {
            std::thread::spawn(move || {
                // SAFETY: a NUL-terminated UTF-8 string; the CFString is owned by this thread and
                // kept for the run (leaked with the thread, a few bytes per test).
                let mode = unsafe { CFStringCreateWithCString(std::ptr::null(), mode.as_ptr(), UTF8) };
                assert!(!mode.is_null());
                // SAFETY: a one-shot timer firing now that calls `record` with no context; added
                // to this thread's run loop for `mode`, which then runs until `record` stops it
                // (or one second passes).
                unsafe {
                    let timer = CFRunLoopTimerCreate(std::ptr::null(), CFAbsoluteTimeGetCurrent(), 0.0, 0, 0, record, std::ptr::null_mut());
                    assert!(!timer.is_null());
                    CFRunLoopAddTimer(CFRunLoopGetCurrent(), timer, mode);
                    CFRunLoopRunInMode(mode, 1.0, 0);
                }
                SEEN.get()
            })
            .join()
            .unwrap()
        }

        #[test]
        fn no_loop_and_the_default_mode_are_not_nested_another_mode_is() {
            assert!(!in_nested_run_loop(), "no loop runs on the test thread");
            assert_eq!(seen_inside(c"kCFRunLoopDefaultMode"), Some(false), "the app's own loop");
            assert_eq!(seen_inside(c"NSEventTrackingRunLoopMode"), Some(true), "a popup menu's tracking loop");
            assert_eq!(seen_inside(c"transit.test.modal"), Some(true), "any other mode");
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    pub fn in_nested_run_loop() -> bool {
        false
    }
}
