//! The editor view: the plug frame, content scaling and the editor link.

use super::*;
use transit_dsp::editor_scale::{Applies, EditorScale, ScaleEntry, ScaleState};

// ---- editor (IPlugView) --------------------------------------------------------------------

/// The `IPlugFrame` handed to a plugin view: `resizeView` resizes our host window.
///
/// Issue #105: a `resizeView` is honored whenever it arrives once the view is attached (also
/// long after `attached`, e.g. when a plug-in applies a content scale late). One that arrives
/// before `attached` (from `setContentScaleFactor`, say) is kept and applied right after
/// `attached` returns ([`PlugFrame::attach`]). Every request is logged at info level.
pub(crate) struct PlugFrame {
    /// The host window (an `NSWindow*` on macOS), not owned; null when there is none.
    window: std::sync::atomic::AtomicPtr<c_void>,
    /// `resizeView` calls under way (see [`PlugFrame::MAX_NESTED`]).
    depth: AtomicU32,
    /// The plug-in's name, for the log.
    pub(super) name: String,
    /// The view is attached to the window (between `attached` and `removed`).
    attached: AtomicBool,
    /// The last size asked for before `attached`, applied once attached.
    pending: Mutex<Option<sb::ViewRect>>,
    /// Linux: the view's `IRunLoop` (issue #147), answered by this frame.
    #[cfg(target_os = "linux")]
    pub(super) run_loop: super::run_loop::RunLoop,
}

impl PlugFrame {
    /// `resizeView` calls that may be under way at once: a plug-in that corrects its size from
    /// inside `onSize` gets that one more round trip (the SDK's editor host clears its guard
    /// before `onSize` too), and a plug-in that keeps asking from every `onSize` is refused at the
    /// next level instead of recursing without end.
    const MAX_NESTED: u32 = 2;

    pub(super) fn new(window: *mut c_void, name: &str) -> PlugFrame {
        PlugFrame {
            window: std::sync::atomic::AtomicPtr::new(window),
            depth: AtomicU32::new(0),
            name: name.to_owned(),
            attached: AtomicBool::new(false),
            pending: Mutex::new(None),
            #[cfg(target_os = "linux")]
            run_loop: super::run_loop::RunLoop::new(),
        }
    }

    /// After the view was removed and its frame cleared: what it left registered with the run
    /// loop goes (Linux, issue #147; nothing elsewhere).
    pub(super) fn close_run_loop(&self) {
        #[cfg(target_os = "linux")]
        self.run_loop.close(&self.name);
    }

    /// The view is gone but this thread is not the editor's (Linux): its run-loop registrations
    /// stop calling the plug-in and remove themselves at their next call (nothing elsewhere).
    pub(super) fn abandon_run_loop(&self) {
        #[cfg(target_os = "linux")]
        self.run_loop.mark_closed();
    }

    /// Called right after the view's `attached` returned: from now on `resizeView` resizes the
    /// window, and a size the view asked for before is applied now (issue #105).
    pub(super) fn attach(&self, view: &ComPtr<sb::IPlugView>) {
        self.attached.store(true, Ordering::Relaxed);
        let pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(mut r) = pending {
            self.depth.fetch_add(1, Ordering::Relaxed);
            self.apply(Some(view.as_com_ref()), &mut r, " (asked before attached)");
            self.depth.fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// The window was made again (stretched, issue #153) before the view was attached: requests
    /// go to `window` from now on, and a size asked for meanwhile (in the other window's pixels)
    /// is dropped.
    pub(super) fn retarget(&self, window: *mut c_void) {
        self.window.store(window, Ordering::Relaxed);
        *self.pending.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Called before the view's `removed`: requests from now on are only kept.
    pub(super) fn detach(&self) {
        self.attached.store(false, Ordering::Relaxed);
        *self.pending.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Resizes the window's content to `r` and, when that worked, tells `view` through `onSize`
    /// (the SDK: "Afterwards the host has to call IPlugView::onSize()"). Returns whether the
    /// window was resized. The size is the one the plug-in asked for: `canResize` and
    /// `checkSizeConstraint` are the SDK's checks for sizes the host or the user propose (a
    /// window edge dragged), not for the plug-in's own `resizeView`, and this window has no
    /// user resizing.
    fn apply(&self, view: Option<vst3::ComRef<'_, sb::IPlugView>>, r: &mut sb::ViewRect, when: &str) -> bool {
        let (w, h) = rect_size(r);
        let honored = window::resize(self.window.load(Ordering::Relaxed), w, h);
        if honored && let Some(v) = view {
            // SAFETY: a live view of the plug-in (it passed it, or the editor link holds it) on
            // its UI thread; `r` is a writable rect that outlives the call. The SDK has the host
            // call `onSize` after it resized for `resizeView`.
            unsafe { v.onSize(r) };
        }
        let outcome = if honored { "honored, window resized" } else { "not honored (no live window on this thread)" };
        log::info!("vst3 editor \"{}\": resizeView {w}×{h}{when}: {outcome}", self.name);
        honored
    }
}

impl Class for PlugFrame {
    /// Linux views ask their frame for the host's run loop (issue #147).
    #[cfg(target_os = "linux")]
    type Interfaces = (sb::IPlugFrame, sb::Linux::IRunLoop);
    #[cfg(not(target_os = "linux"))]
    type Interfaces = (sb::IPlugFrame,);
}

impl IPlugFrameTrait for PlugFrame {
    // Steinberg, `IPlugFrame::resizeView`: "Called to inform the host about the resize of a given
    // view. Afterwards the host has to call IPlugView::onSize()." It is also how a plug-in answers
    // `setContentScaleFactor` (issue #101, see `set_content_scale`).
    unsafe fn resizeView(&self, view: *mut sb::IPlugView, new_size: *mut sb::ViewRect) -> sb::tresult {
        // SAFETY: in-pointer from the plugin (or null, handled).
        let Some(r) = (unsafe { new_size.as_mut() }) else {
            log::info!("vst3 editor \"{}\": resizeView without a size: refused", self.name);
            return sb::kInvalidArgument;
        };
        let (w, h) = rect_size(r);
        if !self.attached.load(Ordering::Relaxed) {
            // Issue #105: not attached yet (a view answering `setContentScaleFactor` before
            // `attached`): kept and applied once attached (`attach`), not dropped.
            *self.pending.lock().unwrap_or_else(PoisonError::into_inner) = Some(*r);
            log::info!("vst3 editor \"{}\": resizeView {w}×{h} before attached: kept, applied once attached", self.name);
            return sb::kResultTrue;
        }
        if self.depth.fetch_add(1, Ordering::Relaxed) >= PlugFrame::MAX_NESTED {
            self.depth.fetch_sub(1, Ordering::Relaxed);
            log::info!("vst3 editor \"{}\": resizeView {w}×{h}: refused (nested in another resize)", self.name);
            return sb::kResultFalse;
        }
        // SAFETY: the plugin passes its own live view (or null, handled), valid for this call.
        let v = unsafe { vst3::ComRef::from_raw(view) };
        let honored = self.apply(v, r, "");
        self.depth.fetch_sub(1, Ordering::Relaxed);
        if honored { sb::kResultTrue } else { sb::kResultFalse }
    }
}

/// Issue #101: passes the host window's content scale to a view that scales on request. Returns
/// whether the view took it. A view without the interface gets no call and keeps the size it
/// reports: plug-ins that scale themselves (they read the monitor's DPI) are never scaled twice,
/// and the host applies no transform of its own either way.
///
/// Steinberg, `IPlugViewContentScaleSupport`: "This interface communicates the content scale
/// factor from the host to the plug-in view on systems where plug-ins cannot get this information
/// directly like Microsoft Windows. The host calls setContentScaleFactor directly before or after
/// the plug-in view is attached and when the scale factor changes while the view is attached
/// (system change or window moved to another screen with different scaling settings). [...] When a
/// plug-in handles this (by returning kResultTrue), it needs to scale the width and height of its
/// view by the scale factor and inform the host via a IPlugFrame::resizeView(). The host will then
/// call IPlugView::onSize()." The host picks no size here, so `checkSizeConstraint` (for sizes the
/// host proposes) does not apply: the window takes the size the view reports.
///
/// Issue #105: one info line per call for the plug-in `name`, at `when` ("before attached", "after
/// attached", "on a DPI change"): whether the interface was obtained, the factor, the `tresult`,
/// and `getSize` before and after the call.
fn set_content_scale(view: &ComPtr<sb::IPlugView>, scale: f64, name: &str, when: &str) -> bool {
    content_scale_call(view, scale, name, when).0
}

/// A size `getSize` reported (`None`: it reported none).
type Size = Option<(f64, f64)>;

/// [`set_content_scale`] with the sizes it reads anyway for its log line: whether the view took
/// the factor, then `getSize` before and after the call (the same size twice when the view has no
/// `IPlugViewContentScaleSupport`: no second `getSize` then). The plug-in sees exactly the calls
/// it saw before #153: `getSize`, `queryInterface`, `setContentScaleFactor`, `getSize`.
fn content_scale_call(view: &ComPtr<sb::IPlugView>, scale: f64, name: &str, when: &str) -> (bool, Size, Size) {
    if !scale.is_finite() || scale <= 0.0 {
        return (false, None, None);
    }
    let before = view_size(view);
    // `cast` is `queryInterface`: `None` when the view does not implement the interface.
    let Some(support) = view.cast::<sb::IPlugViewContentScaleSupport>() else {
        log::info!(
            "vst3 editor \"{name}\": content scale {when}: no IPlugViewContentScaleSupport, factor {scale} not sent; getSize {}",
            size_text(before)
        );
        return (false, before, before);
    };
    #[allow(clippy::cast_possible_truncation)]
    let factor = scale as f32;
    // SAFETY: a valid interface of the live view, held (counted) for the call; main thread (the
    // callers run on the editor's thread). `ScaleFactor` is an `f32` in the SDK.
    let r = unsafe { support.setContentScaleFactor(factor) };
    let after = view_size(view);
    log::info!(
        "vst3 editor \"{name}\": content scale {when}: IPlugViewContentScaleSupport obtained, setContentScaleFactor({factor}) -> {} ({r}); getSize {} before, {} after",
        tresult_name(r),
        size_text(before),
        size_text(after)
    );
    (r == sb::kResultTrue, before, after)
}

/// A view size for the log.
fn size_text(size: Option<(f64, f64)>) -> String {
    size.map_or_else(|| "failed".to_owned(), |(w, h)| format!("{w}×{h}"))
}

/// The SDK's name of a `tresult`, for the log.
fn tresult_name(r: sb::tresult) -> &'static str {
    match r {
        x if x == sb::kResultOk => "kResultTrue",
        x if x == sb::kResultFalse => "kResultFalse",
        x if x == sb::kNotImplemented => "kNotImplemented",
        x if x == sb::kInvalidArgument => "kInvalidArgument",
        x if x == sb::kNoInterface => "kNoInterface",
        x if x == sb::kInternalError => "kInternalError",
        x if x == sb::kNotInitialized => "kNotInitialized",
        x if x == sb::kOutOfMemory => "kOutOfMemory",
        _ => "unknown",
    }
}

/// The window takes the size `view` reports, when it differs from the content's (after the view
/// took a content scale without asking through `resizeView`).
fn follow_view_size(view: &ComPtr<sb::IPlugView>, win: &window::HostWindow, name: &str, when: &str) {
    if let Some((w, h)) = view_size(view)
        && window::content_size(win) != (w, h)
    {
        let honored = window::resize(win.raw(), w, h);
        log::info!("vst3 editor \"{name}\": window follows getSize {w}×{h} {when}: {}", if honored { "resized" } else { "not resized" });
    }
}

/// The size `view` reports (`None` when it reports none).
pub(super) fn view_size(view: &ComPtr<sb::IPlugView>) -> Option<(f64, f64)> {
    let mut r = sb::ViewRect { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: valid view; `r` is writable.
    (ok(unsafe { view.getSize(&mut r) }) && r.right > r.left && r.bottom > r.top).then(|| rect_size(&r))
}

/// Makes the host window for `view` (`prepare` sees it first; tests change its DPI there), sets
/// our frame, settles the editor's scale (issue #153: the factor sent, if any, and whether Windows
/// stretches it; issue #101 for the factor) and attaches the view. On success the caller keeps the
/// frame and window and detaches the view before dropping them.
///
/// Under Auto (the default setting) the open is [`attach_auto`]: the one before #153, call for
/// call, never stretched. Otherwise (a setting the user picked, issue #153) the factor `scale`'s
/// plan asks for is sent before `attached`; the answer settles the plan. A plan that stretches
/// (only ever the user's pick) makes the window again with a DPI-unaware content container
/// (the plug-in has no window yet), takes our frame off the view and releases it (it was made
/// outside that context, so it may have read the monitor's DPI and sized itself by it), then has
/// `recreate` make another inside the window's plug-in scope and attaches that one there; it sends
/// no factor, so none is ever applied twice. Every call into a stretched view is made in that
/// scope. Only a plan that sends a factor sends it again after `attached` (issue #105). Returns the
/// frame, the window and the view that was attached.
///
/// The VST3 calls, in order, for a stretch, as implemented: `createView` (outside the scope, by
/// the caller), `isPlatformTypeSupported`, `canResize`, `getSize` (the caller's probe), `getSize`,
/// `setFrame(frame)`, `setContentScaleFactor` (when the plan asks; the answer settles the plan),
/// `getSize`, then `setFrame(null)` and our last reference released (the view was never attached:
/// the SDK's lifecycle allows releasing a view at any point before `attached`), then inside the
/// stretched window's scope `createView`, `isPlatformTypeSupported`, `setFrame(frame)`, `getSize`,
/// `attached`, and the `onSize` of a size the new view asked for before it was attached. The edit
/// controller that makes both views is held by the editor link for the instance's life, so it
/// outlives either view.
///
/// Review round 3: the first view is released before the second `createView`, and its pointer
/// value is kept only to compare (never used). What can be told once it is released: a second
/// view at another address is another object, made in the DPI-unaware context. A second view at
/// the same address is either the first one (the controller kept a reference and handed it back)
/// or a new object the allocator put where the first was (seen with the test fixture); a third
/// `createView` while the second is held tells them apart for a controller that makes a new view
/// each time (another address: the second is new). Otherwise it is taken as the first: that view
/// read the DPI in the per-monitor-aware context, so the editor is not stretched and is attached
/// to a window of the normal kind (never scaled twice), as is a view the second `createView` does
/// not give or that does not support this platform (then made once more outside the scope). Not
/// detectable: a controller whose new view is another object reusing what it cached from the
/// first (the monitor's DPI); that is the remaining assumption (K74).
pub(super) fn attach_view(
    mut view: ComPtr<sb::IPlugView>,
    platform: sb::FIDString,
    title: &str,
    header: Option<Arc<transit_rt::editor_window::HeaderCell>>,
    scale: &mut ScaleState,
    recreate: &mut dyn FnMut() -> Option<ComPtr<sb::IPlugView>>,
    mut prepare: impl FnMut(&window::HostWindow),
) -> Result<(ComWrapper<PlugFrame>, window::HostWindow, ComPtr<sb::IPlugView>), String> {
    if scale.auto() {
        return attach_auto(&view, platform, title, header, scale, prepare).map(|(frame, win)| (frame, win, view));
    }
    let (w, h) = view_size(&view).unwrap_or_else(|| {
        log::info!("vst3 editor \"{title}\": size unknown before attached: default window 400×300, following the view's size after attached");
        (400.0, 300.0)
    });
    let mut win = window::HostWindow::new(title, w, h, header.clone()).map_err(|e| format!("host window failed: {e}"))?;
    prepare(&win);
    let frame = ComWrapper::new(PlugFrame::new(win.raw(), title));
    if let Some(f) = frame.as_com_ref::<sb::IPlugFrame>() {
        // SAFETY: valid view; the frame outlives the view's attachment (the caller keeps it, in
        // `g.frame`, and detaches it in `teardown`).
        unsafe { view.setFrame(f.as_ptr()) };
    }
    // Issue #101 and #153: the plan's factor before `attached`, then the size the view reports at
    // that scale (a `resizeView` it sends now is kept until it is attached, issue #105).
    let display = window::content_scale(&win);
    let unscaled = view_size(&view);
    let has_call = view.cast::<sb::IPlugViewContentScaleSupport>().is_some();
    let first = scale.before_open(display.unwrap_or(1.0), has_call);
    let mut answer = None;
    if let (Some(factor), Some(_)) = (first.factor, display) {
        let before = view_size(&view);
        let accepted = set_content_scale(&view, factor, title, "before attached");
        let after = view_size(&view);
        answer = Some((accepted, before == after && (factor - 1.0).abs() > 0.005));
        if accepted && let Some((w, h)) = after {
            window::resize(win.raw(), w, h);
        }
    }
    let plan = scale.opened(answer);
    debug_assert!(
        plan.stretch.is_none() || scale.setting.mode == Some(transit_dsp::ScaleMode::WindowsStretch),
        "only the explicit Stretched by Windows stretches"
    );
    if plan.stretch.is_some() {
        let (w, h) = view_size(&view).unwrap_or((w, h));
        match window::new_stretched(title, w, h, header.clone()) {
            Ok(stretched) => {
                let supported = |v: ComPtr<sb::IPlugView>| {
                    // SAFETY: a live view just made; `platform` is a static NUL-terminated string.
                    (unsafe { v.isPlatformTypeSupported(platform) } == sb::kResultTrue).then_some(v)
                };
                // Review round 3: the first view goes before the second is asked for. Its address
                // is kept to compare only.
                let first = view.as_ptr() as usize;
                // SAFETY: valid view, never attached; our frame is taken off it before our last
                // reference to it is released on the next line.
                unsafe { view.setFrame(std::ptr::null_mut()) };
                drop(view);
                // What the first view asked for goes; what the new view asks for from now on is
                // kept until it is attached (review round 3, note 4).
                frame.retarget(stretched.raw());
                let fresh = window::in_plugin_scope(&stretched, || recreate().and_then(supported));
                // `Ok`: a new view. `Err(Some)`: perhaps the first view handed back. `Err(None)`:
                // none. A view at the released one's address is either the first (the controller
                // kept it) or a new one the allocator put there; asked once more while that one is
                // held, a controller that makes a new view each time gives another object, which
                // shows the one held is new. Otherwise it is taken as the first.
                let fresh = match fresh {
                    Some(v) if v.as_ptr() as usize == first => {
                        let third = window::in_plugin_scope(&stretched, || recreate().and_then(supported));
                        let distinct = third.as_ref().is_some_and(|t| t.as_ptr() != v.as_ptr());
                        window::in_plugin_scope(&stretched, || drop(third));
                        if distinct { Ok(v) } else { Err(Some(v)) }
                    }
                    Some(v) => Ok(v),
                    None => Err(None),
                };
                match fresh {
                    Ok(v) => {
                        view = v;
                        if let Some(f) = frame.as_com_ref::<sb::IPlugFrame>() {
                            // SAFETY: valid view; the frame outlives its attachment, as above. In
                            // the stretched window's scope, as every call into this view.
                            window::in_plugin_scope(&stretched, || unsafe { view.setFrame(f.as_ptr()) });
                        }
                        win.close();
                        win = stretched;
                        prepare(&win);
                        if let Some((w, h)) = window::in_plugin_scope(&win, || view_size(&view)) {
                            window::resize(win.raw(), w, h);
                        }
                        log::info!("vst3 editor \"{title}\": the view was made again in the DPI-unaware context for the stretch");
                    }
                    Err(other) => {
                        stretched.close();
                        frame.retarget(win.raw());
                        let why = if other.is_some() { "the controller gave back the same view" } else { "no new view" };
                        let again = match other {
                            Some(same) => Some(same),
                            None => recreate().and_then(supported),
                        };
                        let Some(v) = again else {
                            win.close();
                            frame.close_run_loop();
                            scale.closed();
                            return Err("the view could not be made again".into());
                        };
                        view = v;
                        if let Some(f) = frame.as_com_ref::<sb::IPlugFrame>() {
                            // SAFETY: valid view; the frame outlives its attachment, as above.
                            unsafe { view.setFrame(f.as_ptr()) };
                        }
                        if let Some((w, h)) = view_size(&view) {
                            window::resize(win.raw(), w, h);
                        }
                        log::warn!("vst3 editor \"{title}\": not stretched ({why}); it keeps its own drawing");
                        scale.stretch_failed();
                    }
                }
            }
            Err(e) => {
                log::warn!("vst3 editor \"{title}\": cannot stretch the editor ({e}); it keeps its own drawing");
                scale.stretch_failed();
            }
        }
    }
    let parent = win.parent();
    // SAFETY: valid view; the parent is the live content view of `win`, of the type named. A
    // stretched window's view makes its window in the DPI-unaware context (issue #153).
    if !ok(window::in_plugin_scope(&win, || unsafe { view.attached(parent, platform) })) {
        // SAFETY: valid view; detach our frame again.
        window::in_plugin_scope(&win, || unsafe { view.setFrame(std::ptr::null_mut()) });
        win.close();
        frame.close_run_loop();
        return Err("set_parent failed".into());
    }
    // A size the view asked for before it was attached, with its `onSize`: in the scope too.
    window::in_plugin_scope(&win, || frame.attach(&view));
    // Issue #105: the same factor again once attached (the SDK allows "before or after"; some
    // plug-ins apply it only to an attached view). A view that scales asks through `resizeView`
    // (honored now); one that only reports its new size gets the window at that size. Only a plan
    // that sends a factor sends it (issue #153).
    if let (Some(factor), Some(_)) = (scale.in_use.as_ref().and_then(|p| p.factor), display) {
        let accepted = set_content_scale(&view, factor, title, "after attached");
        // The answer is kept (#153 review): a refusal stops later factors; the kept-size hint
        // compares with the size the view had before any factor.
        scale.after_attach(accepted, view_size(&view) == unscaled);
    }
    window::in_plugin_scope(&win, || follow_view_size(&view, &win, title, "after attached"));
    log::info!("vst3 editor \"{title}\": scale: {}", scale.log_line());
    Ok((frame, win, view))
}

/// [`attach_view`] under Auto, the default setting: Auto never stretches (the maintainer's
/// decision after a GPU-drawn editor came up black stretched on a 150% display), so the open is
/// the one transit made before the Scale menu, call for call: `getSize`, `setFrame(frame)`, the
/// window's factor before `attached` (`getSize`, `queryInterface`, `setContentScaleFactor`,
/// `getSize`, and one more `getSize` when it was taken), `attached`, the frame's pending size,
/// the same factor again after `attached` (issue #105, sent whatever the first answer was), then
/// the size follow. No DPI-unaware scope, no second `createView`, no stretched window. The answers
/// only tell `scale` what is in use (an editor that takes the factor is drawn at it; one that does
/// not keeps its own drawing).
fn attach_auto(
    view: &ComPtr<sb::IPlugView>,
    platform: sb::FIDString,
    title: &str,
    header: Option<Arc<transit_rt::editor_window::HeaderCell>>,
    scale: &mut ScaleState,
    mut prepare: impl FnMut(&window::HostWindow),
) -> Result<(ComWrapper<PlugFrame>, window::HostWindow), String> {
    let (w, h) = view_size(view).unwrap_or_else(|| {
        log::info!("vst3 editor \"{title}\": size unknown before attached: default window 400×300, following the view's size after attached");
        (400.0, 300.0)
    });
    let win = window::HostWindow::new(title, w, h, header).map_err(|e| format!("host window failed: {e}"))?;
    prepare(&win);
    let frame = ComWrapper::new(PlugFrame::new(win.raw(), title));
    if let Some(f) = frame.as_com_ref::<sb::IPlugFrame>() {
        // SAFETY: valid view; the frame outlives the view's attachment (the caller keeps it, in
        // `g.frame`, and detaches it in `teardown`).
        unsafe { view.setFrame(f.as_ptr()) };
    }
    // Issue #101: the window's scale before `attached`, then the size the view reports at that
    // scale (a `resizeView` it sends now is kept until it is attached, issue #105).
    let display = window::content_scale(&win);
    scale.before_open(display.unwrap_or(1.0), true);
    let (mut answer, mut unscaled) = (None, None);
    if let Some(factor) = display {
        let (accepted, before, after) = content_scale_call(view, factor, title, "before attached");
        unscaled = before;
        answer = Some((accepted, before == after && (factor - 1.0).abs() > 0.005));
        if accepted && let Some((w, h)) = view_size(view) {
            window::resize(win.raw(), w, h);
        }
    }
    let plan = scale.opened(answer);
    debug_assert!(plan.stretch.is_none(), "Automatic never stretches");
    // SAFETY: valid view; the parent is the live content view of `win`, of the type named.
    if !ok(unsafe { view.attached(win.parent(), platform) }) {
        // SAFETY: valid view; detach our frame again.
        unsafe { view.setFrame(std::ptr::null_mut()) };
        win.close();
        frame.close_run_loop();
        return Err("set_parent failed".into());
    }
    frame.attach(view);
    // Issue #105: the same factor again once attached (the SDK allows "before or after"; some
    // plug-ins apply it only to an attached view). A view that scales asks through `resizeView`
    // (honored now); one that only reports its new size gets the window at that size.
    if let Some(factor) = display {
        let (accepted, _, after) = content_scale_call(view, factor, title, "after attached");
        scale.after_attach(accepted, after == unscaled);
    }
    follow_view_size(view, &win, title, "after attached");
    log::info!("vst3 editor \"{title}\": scale: {}", scale.log_line());
    Ok((frame, win))
}

/// A new view of the edit controller `c` (`createView("editor")`); `None` when it gives none.
pub(super) fn view_of(c: &ComPtr<sv::IEditController>) -> Option<ComPtr<sb::IPlugView>> {
    // SAFETY: valid controller (held by the editor link while it is used); the name is a static
    // NUL-terminated string.
    let raw = unsafe { c.createView(c"editor".as_ptr()) };
    // SAFETY: a non-null view comes with one reference owned by the caller.
    unsafe { ComPtr::from_raw(raw) }
}

/// The Scale submenu's rows as the editor window shows them (issue #153).
pub(super) fn scale_rows(entries: &[ScaleEntry]) -> Vec<transit_rt::editor_window::MenuItem> {
    use transit_rt::editor_window::{MenuItem, scale_item};
    entries
        .iter()
        .enumerate()
        .map(|(i, e)| match e {
            ScaleEntry::Info(t) => MenuItem::Heading(t.clone()),
            ScaleEntry::Separator => MenuItem::Separator,
            ScaleEntry::Choice { label, checked, enabled, .. } => scale_item(i, label, *checked, *enabled),
        })
        .collect()
}

/// Width and height of a view rect, clamped to a sane window size.
fn rect_size(r: &sb::ViewRect) -> (f64, f64) {
    let w = r.right.saturating_sub(r.left).clamp(1, 16_384);
    let h = r.bottom.saturating_sub(r.top).clamp(1, 16_384);
    (f64::from(w), f64::from(h))
}

#[derive(Default)]
pub(super) struct EditorInner {
    /// Probed on the plug-in host thread at load, never on the audio thread.
    pub(super) has_view: Option<bool>,
    /// `None` once the instance is gone.
    pub(super) component: Option<ComPtr<sv::IComponent>>,
    /// `None` once the instance is gone, or without an edit controller.
    pub(super) controller: Option<ComPtr<sv::IEditController>>,
    pub(super) view: Option<ComPtr<sb::IPlugView>>,
    pub(super) frame: Option<ComWrapper<PlugFrame>>,
    pub(super) window: Option<window::HostWindow>,
    /// The editor's Scale setting, its last answer and the plan in use (issue #153).
    pub(super) scale: ScaleState,
}

/// The link between an instance and its editor and state handles. The instance may process on
/// the audio thread while the editor (the edit controller's `IPlugView`) is driven and the state
/// read from the main thread, which is VST3's own threading model (controller, views and
/// `getState` on the UI thread). All such calls happen under this lock, and the instance closes
/// the view and drops the component and controller references under the same lock before it
/// terminates, so a handle never calls into a dead plugin.
pub(crate) struct EditorLink {
    /// GUI/controller calls belong to the instance's creating thread, regardless of its name.
    pub(super) main: std::thread::ThreadId,
    pub(super) inner: Mutex<EditorInner>,
    /// The editor window's header strip (issue #68): kept across opens, read by the window.
    pub(super) header: Arc<transit_rt::editor_window::HeaderCell>,
    /// The instance's number in the host call trace (#651); 0 before it is wired up.
    pub(super) trace_id: u32,
}

impl Default for EditorLink {
    fn default() -> Self {
        Self {
            main: std::thread::current().id(),
            inner: Mutex::new(EditorInner::default()),
            header: transit_rt::editor_window::HeaderCell::new(),
            trace_id: 0,
        }
    }
}

impl EditorLink {
    pub(super) fn on_main_thread(&self) -> bool {
        self.main == std::thread::current().id() && window::on_main_thread()
    }

    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, EditorInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn has_view(&self) -> bool {
        let g = self.lock();
        g.has_view.unwrap_or(g.controller.is_some())
    }

    pub(super) fn has_controller(&self) -> bool {
        self.lock().controller.is_some()
    }

    pub(super) fn detect_editor(&self) {
        // Offline rendering can construct instances off the process main thread. In
        // particular, never construct or release an AppKit view from that worker.
        if !self.on_main_thread() {
            return;
        }
        let mut g = self.lock();
        g.has_view = Some(Self::create_view(&g).is_ok());
    }

    /// The header strip's model (any thread).
    pub fn header(&self) -> &transit_rt::editor_window::HeaderCell {
        &self.header
    }

    fn create_view(g: &EditorInner) -> Result<ComPtr<sb::IPlugView>, String> {
        let c = g.controller.as_ref().ok_or_else(|| "no gui extension".to_string())?;
        view_of(c).ok_or_else(|| "no gui extension".to_string())
    }

    /// Creates the view, checks it supports this platform's window type and reads its size,
    /// without attaching it anywhere. For diagnostics and tests.
    pub fn probe(&self) -> Result<(u32, u32), String> {
        if !self.on_main_thread() {
            return Err("plugin editor belongs to another thread".into());
        }
        let g = self.lock();
        let view = EditorLink::create_view(&g)?;
        let platform = window::PLATFORM_TYPE.ok_or_else(|| "plugin editors are not supported on this platform".to_string())?;
        // SAFETY: valid view; `platform` is a static NUL-terminated string.
        if unsafe { view.isPlatformTypeSupported(platform) } != sb::kResultTrue {
            return Err("the editor does not support this platform's windows".into());
        }
        let mut r = sb::ViewRect { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: valid view; `r` is writable.
        if !ok(unsafe { view.getSize(&mut r) }) {
            return Err("the editor reports no size".into());
        }
        let (w, h) = rect_size(&r);
        Ok((w as u32, h as u32))
    }

    /// Opens (or raises) the editor in a host window. Main thread only.
    pub fn open(&self, title: &str) -> Result<(), String> {
        self.open_with(title, |_| {})?;
        if let Some(w) = &self.lock().window {
            w.raise();
        }
        Ok(())
    }

    /// [`EditorLink::open`] without showing a new window; `prepare` sees the window before the
    /// view is scaled and attached (tests change its DPI there).
    pub(super) fn open_with(&self, title: &str, prepare: impl FnOnce(&window::HostWindow)) -> Result<(), String> {
        let mut facts = String::from(
            "embedded=unknown floating=n/a preferred_api=n/a size=unknown resizable=unknown timer-support=n/a posix-fd-support=n/a scale=unknown",
        );
        let result = self.try_open(title, prepare, &mut facts);
        log::info!("plug-in editor probe: {title}: format=VST3 api={} {facts}", if cfg!(target_os = "linux") { "x11" } else { "native" });
        if let Err(reason) = &result {
            log::warn!("plug-in editor not opened: {title}: {reason}");
        } else {
            log::info!("plug-in editor opened: {title}");
            #[cfg(target_os = "linux")]
            {
                let g = self.lock();
                if let (Some(w), Some(f)) = (&g.window, &g.frame) {
                    w.start_surface_probe(title, f.run_loop.timer_callbacks());
                }
            }
        }
        result
    }

    fn try_open(&self, title: &str, prepare: impl FnOnce(&window::HostWindow), facts: &mut String) -> Result<(), String> {
        if !self.on_main_thread() {
            return Err("plugin editors must be opened on the main thread".into());
        }
        let platform = window::PLATFORM_TYPE.ok_or_else(|| "VST3 editors are not hosted on this platform yet".to_string())?;
        let mut g = self.lock();
        if let Some(w) = &g.window {
            if w.is_visible() {
                w.raise();
                return Ok(());
            }
            // The user closed the window: start over.
            EditorLink::teardown(&mut g);
        }
        let view = EditorLink::create_view(&g)?;
        // SAFETY: valid view; `platform` is a static NUL-terminated string.
        let embedded = unsafe { view.isPlatformTypeSupported(platform) } == sb::kResultTrue;
        // SAFETY: a counted reference to the live view, on its creating thread.
        let resizable = unsafe { view.canResize() } == sb::kResultTrue;
        let probed_size = size_text(view_size(&view));
        *facts = format!(
            "embedded={embedded} floating=n/a preferred_api=n/a size={probed_size} resizable={resizable} timer-support=n/a posix-fd-support=n/a scale=unknown"
        );
        if !embedded {
            return Err(format!("{} embedding not supported (neither)", if cfg!(target_os = "linux") { "x11" } else { "native" }));
        }
        let shown = self.header.view().title;
        let title = if shown.is_empty() { title } else { shown.as_str() };
        let mut scale = None;
        let mut prepare = Some(prepare);
        g.scale.stretch_available = transit_rt::editor_window::stretch_available();
        // A view made again inside the stretched window's DPI-unaware scope (issue #153 review).
        let controller = g.controller.clone();
        let mut recreate = || controller.as_ref().and_then(view_of);
        let attached = attach_view(view, platform, title, Some(Arc::clone(&self.header)), &mut g.scale, &mut recreate, |win| {
            // The test hook sees the first window only (a stretched one is made again after it).
            if let Some(p) = prepare.take() {
                p(win);
            }
            if scale.is_none() {
                scale = window::content_scale(win);
            }
        });
        *facts = format!(
            "embedded={embedded} floating=n/a preferred_api=n/a size={probed_size} resizable={resizable} timer-support=n/a posix-fd-support=n/a host_run_loop={} scale={}",
            cfg!(target_os = "linux"),
            scale.map_or_else(|| "unknown".into(), |s| s.to_string())
        );
        let (frame, win, view) = match attached {
            Ok(x) => x,
            Err(e) => {
                g.scale.closed();
                return Err(e);
            }
        };
        g.view = Some(view);
        g.frame = Some(frame);
        g.window = Some(win);
        self.show_scale_menu(&mut g);
        Ok(())
    }

    /// Puts the Scale submenu for the current state into the header strip's view (issue #153).
    fn show_scale_menu(&self, g: &mut EditorInner) {
        let mut view = self.header.view();
        view.scale = scale_rows(g.scale.menu());
        self.header.set(&view);
    }

    /// The header the app sent (issue #68) with this plug-in's Scale setting (issue #153): a new
    /// setting reaches an open editor at once where the plug-in allows (a new factor for an editor
    /// that takes one) and otherwise by opening the editor again ([`EditorLink::take_reopen`]), and
    /// the log says which.
    pub fn set_header(&self, mut view: transit_rt::editor_window::HeaderView, setting: EditorScale) {
        let mut g = self.lock();
        let (applies, wanted) = g.scale.set_setting(setting);
        let name = g.frame.as_ref().map_or_else(|| view.title.clone(), |f| f.name.clone());
        let open = g.window.is_some() && g.view.is_some();
        match applies {
            Applies::Now if open && self.on_main_thread() => {
                if let (Some(factor), Some(v), Some(w)) = (wanted.factor, &g.view, &g.window) {
                    let before = view_size(v);
                    let accepted = set_content_scale(v, factor, &name, "on a Scale change");
                    let after = view_size(v);
                    if accepted {
                        follow_view_size(v, w, &name, "on a Scale change");
                    }
                    g.scale.applied(accepted, before == after && (factor - 1.0).abs() > 0.005);
                }
                log::info!("vst3 editor \"{name}\": Scale {setting:?} applied at once; scale: {}", g.scale.log_line());
            }
            Applies::NextOpen if open => {
                log::info!("vst3 editor \"{name}\": Scale {setting:?} reaches the open editor only by opening it again: a reopen is asked for");
            }
            Applies::Now if open => {
                log::info!(
                    "vst3 editor \"{name}\": Scale {setting:?} not sent now (not on the editor's thread); it applies the next time the editor opens"
                );
            }
            _ => {}
        }
        view.scale = scale_rows(g.scale.menu());
        self.header.set(&view);
    }

    /// The Scale setting the menu entry at `index` stores (issue #153).
    pub fn scale_pick(&self, index: usize) -> Option<EditorScale> {
        self.lock().scale.pick(index)
    }

    /// Issue #153: whether the open editor is to be closed and opened again for its Scale setting,
    /// once per setting ([`ScaleState::take_reopen`]); the plug-in host thread then runs its close
    /// and its open. It answers true only for an editor considered open, including one parked with the main window.
    /// Not for a window the user just closed (it is not visible; the next idle tears it down) nor
    /// while the header strip is disabled (a preset operation runs, or the host thread is not
    /// responding): the reopen then waits for a header that is not disabled.
    pub fn take_reopen(&self) -> bool {
        if self.header.view().disabled.is_some() {
            return false;
        }
        let mut g = self.lock();
        let shown = g.view.is_some() && g.window.as_ref().is_some_and(|w| w.is_visible());
        shown && g.scale.take_reopen()
    }

    pub(super) fn teardown(g: &mut EditorInner) {
        g.scale.closed();
        if let Some(f) = &g.frame {
            f.detach();
        }
        if let Some(view) = g.view.take() {
            // SAFETY: valid, attached view; main thread (callers check). `removed` before the
            // window goes, and the frame is detached before it is released.
            let remove = || unsafe {
                view.removed();
                view.setFrame(std::ptr::null_mut());
            };
            // A stretched view is called in its window's DPI-unaware scope (review round 3).
            match &g.window {
                Some(w) => window::in_plugin_scope(w, remove),
                None => remove(),
            }
        }
        if let Some(f) = g.frame.take() {
            // After `removed`: the view had its chance to unregister its timers and handlers.
            f.close_run_loop();
        }
        if let Some(w) = g.window.take() {
            w.close();
        }
    }

    /// Hands a host-set value to the controller before a state save (`setParamNormalized`,
    /// under the lock like [`EditorLink::save_state`]). No-op once the instance is gone.
    pub fn sync_param(&self, id: u32, n: f64) {
        if !n.is_finite() {
            return;
        }
        let g = self.lock();
        if let Some(c) = &g.controller {
            trace::record(self.trace_id, trace::Call::SetParamNormalized, id, n.clamp(0.0, 1.0), 0);
            // SAFETY: valid controller (the instance clears it under this lock before it terminates).
            unsafe { c.setParamNormalized(id, n.clamp(0.0, 1.0)) };
        }
    }

    /// The component state plus the controller state, in SoundCraft's container (see
    /// `STATE_MAGIC`). `None` when the component refuses `getState` or the instance is gone.
    pub fn save_state(&self) -> Option<Vec<u8>> {
        let g = self.lock();
        let component = g.component.as_ref()?;
        // SAFETY: valid component (the instance clears it under this lock before it terminates);
        // the stream lives in `read_state` for the whole call.
        let comp = Instance::read_state(|s| unsafe { component.getState(s) });
        trace::record(self.trace_id, trace::Call::ComponentGetState, u32::from(comp.is_some()), 0.0, comp.as_ref().map_or(0, |c| c.len() as u64));
        let comp = comp?;
        let ctrl = match &g.controller {
            Some(c) => {
                // SAFETY: valid controller; as above.
                let got = Instance::read_state(|s| unsafe { c.getState(s) });
                trace::record(
                    self.trace_id,
                    trace::Call::ControllerGetState,
                    u32::from(got.is_some()),
                    0.0,
                    got.as_ref().map_or(0, |c| c.len() as u64),
                );
                got.unwrap_or_default()
            }
            None => Vec::new(),
        };
        crate::preset::join_state(&comp, &ctrl)
    }

    /// Closes the editor. Main thread only (no-op elsewhere).
    pub fn close(&self) {
        if self.on_main_thread() {
            EditorLink::teardown(&mut self.lock());
        }
    }

    pub fn is_open(&self) -> bool {
        let g = self.lock();
        match &g.window {
            Some(w) if self.on_main_thread() => w.is_visible(),
            Some(_) => true,
            None => false,
        }
    }

    /// Main-thread housekeeping: tears the view down when the user closed its window.
    pub fn idle(&self) {
        if !self.on_main_thread() {
            return;
        }
        let mut g = self.lock();
        match &g.window {
            Some(w) if !w.is_visible() => EditorLink::teardown(&mut g),
            Some(_) => {
                if EditorLink::follow_scale(&mut g) {
                    self.show_scale_menu(&mut g);
                }
                let Some(w) = &g.window else { return };
                // The strip's changes and the size follow (issue #68).
                w.sync();
                #[cfg(target_os = "linux")]
                if let Some(f) = &g.frame {
                    w.sample_surface(f.run_loop.timer_callbacks(), || f.run_loop.surface_registrations());
                }
            }
            None => {}
        }
    }

    /// Issue #101: the window moved to a monitor with other scaling (or the scaling changed):
    /// the view gets the new factor, and the window the size it then reports (normally the view
    /// already asked for it through `resizeView`). Issue #153: only an editor drawn at the host's
    /// factor under Auto gets one (a chosen percentage stays; Windows re-stretches a stretched
    /// editor itself). Returns whether the DPI changed.
    pub(super) fn follow_scale(g: &mut EditorInner) -> bool {
        let Some(scale) = g.window.as_ref().and_then(window::scale_change) else { return false };
        let send = g.scale.dpi_changed(scale);
        let (Some(w), Some(view)) = (&g.window, &g.view) else { return true };
        let name = g.frame.as_ref().map_or("", |f| f.name.as_str());
        log::info!("vst3 editor \"{name}\": the window's display scale is now {scale}");
        let Some(factor) = send else { return true };
        let before = view_size(view);
        let accepted = set_content_scale(view, factor, name, "on a DPI change");
        if accepted {
            follow_view_size(view, w, name, "on a DPI change");
        }
        let kept = before == view_size(view) && (factor - 1.0).abs() > 0.005;
        // Issue #153 review: the answer is recorded; a refusal keeps the factor the view had.
        g.scale.dpi_answer(accepted, kept);
        true
    }

    /// Normalized → plain through the controller (main thread).
    pub fn to_plain(&self, id: u32, n: f64) -> Option<f64> {
        let g = self.lock();
        let c = g.controller.as_ref()?;
        // SAFETY: valid controller.
        let v = unsafe { c.normalizedParamToPlain(id, n.clamp(0.0, 1.0)) };
        v.is_finite().then_some(v)
    }

    /// Plain → normalized through the controller (main thread).
    pub fn to_normalized(&self, id: u32, plain: f64) -> Option<f64> {
        let g = self.lock();
        let c = g.controller.as_ref()?;
        if !plain.is_finite() {
            return None;
        }
        // SAFETY: valid controller.
        let v = unsafe { c.plainParamToNormalized(id, plain) };
        v.is_finite().then(|| v.clamp(0.0, 1.0))
    }

    /// Shows a value change in the editor (`setParamNormalized`, main thread).
    pub fn set_normalized(&self, id: u32, n: f64) {
        if !self.on_main_thread() || !n.is_finite() {
            return;
        }
        let g = self.lock();
        if let Some(c) = &g.controller {
            trace::record(self.trace_id, trace::Call::SetParamNormalized, id, n.clamp(0.0, 1.0), 1);
            // SAFETY: valid controller, main thread.
            unsafe { c.setParamNormalized(id, n.clamp(0.0, 1.0)) };
        }
    }

    /// Called by the instance before it terminates: closes the editor and cuts the handles off.
    /// Returns whether plugin objects had to be leaked.
    pub(super) fn kill(&self) -> bool {
        let mut g = self.lock();
        let mut leaked = false;
        if g.view.is_some() || g.window.is_some() {
            if self.on_main_thread() {
                EditorLink::teardown(&mut g);
            } else {
                // Window calls are main-thread only; leak the view and window rather than crash.
                log::warn!("vst3: editor still open while its plugin is destroyed off the main thread");
                if let Some(v) = g.view.take() {
                    std::mem::forget(v);
                    leaked = true;
                }
                // `HostWindow` has no destructor: dropping it leaks its retain on purpose.
                g.window = None;
                if let Some(f) = g.frame.take() {
                    // Its timers and handlers live in the editor thread's run loop, out of reach
                    // here: they stop calling into the leaked view.
                    f.abandon_run_loop();
                    std::mem::forget(f);
                }
            }
        }
        g.component = None;
        g.controller = None;
        leaked
    }
}
