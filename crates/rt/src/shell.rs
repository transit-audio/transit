//! Windows shell identity: the explicit `AppUserModelID` (AUMID).
//!
//! Windows groups taskbar buttons, and caches their icons, by the process AUMID. Without an
//! explicit one it derives an ID from the executable path or the launching shortcut, so the
//! taskbar can show a stale or default icon. Set it once, early in `main`, to the same string the
//! installer puts on the Start Menu shortcut (`System.AppUserModel.ID`).

/// Sets the process's explicit `AppUserModelID`. Windows only; returns `false` elsewhere, for an
/// ID with an interior NUL, or when the shell refuses it. Call before the first window exists.
#[must_use]
pub fn set_app_user_model_id(id: &str) -> bool {
    imp(id)
}

#[cfg(windows)]
fn imp(id: &str) -> bool {
    use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    if id.contains('\0') {
        return false;
    }
    let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call, and the function
    // only reads it; it has no other preconditions.
    let hr = unsafe { SetCurrentProcessExplicitAppUserModelID(wide.as_ptr()) };
    hr >= 0
}

#[cfg(not(windows))]
fn imp(_id: &str) -> bool {
    false
}

/// macOS only: whether Shift is held down right now, read from the window server, so it works
/// before the app has a window (the macOS convention: Shift held at launch skips restoring the
/// last session). `false` on every other platform.
#[must_use]
pub fn shift_held() -> bool {
    shift_imp()
}

#[cfg(target_os = "macos")]
fn shift_imp() -> bool {
    use objc2_app_kit::{NSEvent, NSEventModifierFlags};
    NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Shift)
}

#[cfg(not(target_os = "macos"))]
fn shift_imp() -> bool {
    false
}

/// Windows only: attaches this process to the console of the process that started it, so a
/// release build (a GUI-subsystem exe, which starts without a console) can print to the terminal it
/// was launched from (`transit --report`, `--version`). Returns `true` when attached; `false`
/// when there is no parent console (a double click, a shortcut), when the process already has
/// one, and on every other platform.
#[must_use]
pub fn attach_parent_console() -> bool {
    attach_imp()
}

#[cfg(windows)]
fn attach_imp() -> bool {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // SAFETY: `AttachConsole` takes a process id constant and no pointers; it only changes this
    // process's console association, and a failure is a zero return, reported as `false`.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) != 0 }
}

#[cfg(not(windows))]
fn attach_imp() -> bool {
    false
}

/// Windows only: whether the process has no usable standard output (a GUI-subsystem exe started
/// without redirection). Then `println!` goes nowhere, and output must be written to the console
/// (`CONOUT$`) after [`attach_parent_console`]. `false` on every other platform.
#[must_use]
pub fn stdout_is_missing() -> bool {
    missing_imp()
}

#[cfg(windows)]
fn missing_imp() -> bool {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_OUTPUT_HANDLE};
    // SAFETY: `GetStdHandle` has no preconditions; it returns this process's handle value or a
    // null or invalid marker, which is all that is inspected (the handle is not used or closed).
    let h = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    h.is_null() || h == INVALID_HANDLE_VALUE
}

#[cfg(not(windows))]
fn missing_imp() -> bool {
    false
}

/// Gives the window `hwnd` (and, through the shared window class, every other window of the
/// same class in the process, such as a second viewport) the icon embedded in the executable as
/// resource 1: both the big (taskbar, Alt-Tab) and the small (title bar) slot. winit only sets
/// the small slot from `with_icon` and registers its window class without an icon, so the big
/// slot is otherwise left to the shell's icon lookup, which sometimes comes up empty. Windows
/// only; returns `false` elsewhere, for a null handle, or when the exe carries no icon resource.
#[must_use]
pub fn set_window_icons_from_exe(hwnd: isize) -> bool {
    icons_imp(hwnd)
}

#[cfg(windows)]
fn icons_imp(hwnd: isize) -> bool {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GCLP_HICON, GCLP_HICONSM, GetSystemMetrics, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, SM_CXICON, SM_CXSMICON, SM_CYICON,
        SM_CYSMICON, SendMessageW, SetClassLongPtrW, WM_SETICON,
    };
    if hwnd == 0 {
        return false;
    }
    // SAFETY: a null module name asks for this process's own module; no preconditions.
    let module = unsafe { GetModuleHandleW(std::ptr::null()) };
    let load = |w: i32, h: i32| {
        // SAFETY: the resource id 1 is passed as the MAKEINTRESOURCE pseudo-pointer the API
        // documents; `module` is this exe. No LR_SHARED, so the two HICONs are owned and are
        // intentionally never destroyed: the window and its class use them for the life of the
        // process (two handles per process; the creation closure runs once on desktop). A failure
        // is a null handle, checked by the caller.
        unsafe { LoadImageW(module, std::ptr::without_provenance::<u16>(1), IMAGE_ICON, w, h, LR_DEFAULTCOLOR) }
    };
    // SAFETY: `GetSystemMetrics` has no preconditions.
    let (bw, bh, sw, sh) =
        unsafe { (GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON), GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON)) };
    let big = load(bw, bh);
    let small = load(sw, sh);
    if big.is_null() || small.is_null() {
        return false;
    }
    // SAFETY: `hwnd` is a window handle from the caller; WM_SETICON and the class setters only
    // read the icon handles, which stay loaded for the life of the process (never destroyed).
    unsafe {
        SendMessageW(hwnd as _, WM_SETICON, ICON_BIG as usize, big as isize);
        SendMessageW(hwnd as _, WM_SETICON, ICON_SMALL as usize, small as isize);
        SetClassLongPtrW(hwnd as _, GCLP_HICON, big as isize);
        SetClassLongPtrW(hwnd as _, GCLP_HICONSM, small as isize);
    }
    true
}

#[cfg(not(windows))]
fn icons_imp(_hwnd: isize) -> bool {
    false
}

/// Windows only: where the mouse cursor is now, in client pixels of the window `hwnd` (origin at
/// the client area's top left; negative or past the client size when the cursor is outside it).
/// A file dropped from the file manager carries no position through winit 0.30, so the app asks at
/// the drop's frame (#368). Returns `None` for a null handle, when either call fails (a desktop
/// that is not the input desktop, a destroyed window), and on every other platform.
#[must_use]
pub fn cursor_in_client(hwnd: isize) -> Option<(i32, i32)> {
    cursor_imp(hwnd)
}

#[cfg(windows)]
fn cursor_imp(hwnd: isize) -> Option<(i32, i32)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    if hwnd == 0 {
        return None;
    }
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: `pt` is a POINT on this stack frame, valid and writable for the whole of both calls,
    // and neither call keeps the pointer. `GetCursorPos` only writes it; `ScreenToClient` reads and
    // writes it and reads the window handle `hwnd` from the caller (the app's own top-level window,
    // non-null, checked above; a stale handle makes the call fail, it is not undefined behavior).
    // Both return a BOOL; zero is a failure and the wrapper returns `None` then.
    let ok = unsafe { GetCursorPos(&raw mut pt) != 0 && ScreenToClient(hwnd as _, &raw mut pt) != 0 };
    ok.then_some((pt.x, pt.y))
}

#[cfg(not(windows))]
fn cursor_imp(_hwnd: isize) -> Option<(i32, i32)> {
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn interior_nul_is_refused() {
        assert!(!super::set_app_user_model_id("a\0b"));
    }

    #[test]
    fn a_null_window_gets_no_icons() {
        assert!(!super::set_window_icons_from_exe(0));
    }

    /// A real cursor query needs a window; only the null-handle refusal is testable here.
    #[test]
    fn a_null_window_has_no_cursor_position() {
        assert_eq!(super::cursor_in_client(0), None);
    }
}
