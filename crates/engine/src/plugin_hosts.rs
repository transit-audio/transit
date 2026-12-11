//! Ending the third-party plug-in hosts at quit (issue #104), started then polled (issue #789).

/// Shuts the third-party plugin hosts down, running the module exit of every plugin binary they
/// loaded. Call it at the end of `main`, once every plugin instance (mixer, player) is gone: a
/// plugin that has been used can crash when its module exit only runs from an exit handler.
/// The plug-in host thread (ADR 0018) shuts down first, running its own module exits there; it
/// is waited for at most 5 s, so a plug-in stuck in a call does not hold the exit.
///
/// Returns true when the shutdown was clean: the host thread ended in time and every VST3 binary
/// had its module exit. Otherwise ending the process normally would run plug-in static
/// destructors against plug-in threads the exit has already killed (issue #104); end it with
/// [`crate::emergency::end_process`] instead.
pub fn shutdown_plugin_hosts() -> bool {
    let mut hosts = begin_shutdown_plugin_hosts();
    let host_thread = hosts.wait(PLUGIN_HOST_SHUTDOWN_BOUND);
    hosts.finish(host_thread)
}

/// How long the quit waits for the plug-in host threads to end ([`shutdown_plugin_hosts`]; the
/// staged quit polls up to the same bound, issue #789).
// timing: stall-bound a ceiling for a plug-in that does not return, far above a normal shutdown
pub const PLUGIN_HOST_SHUTDOWN_BOUND: std::time::Duration = std::time::Duration::from_secs(5);

/// [`shutdown_plugin_hosts`] started and then polled (issue #789): the UI keeps painting while a host
/// thread finishes what it is inside. Poll it once per frame; on the verdict (or at the bound, a
/// give-up) call [`PluginHostsShutdown::finish`], which runs the main thread's module exits.
pub struct PluginHostsShutdown {
    wait: Option<transit_plugin_host::ShutdownWait>,
    /// Run the VST3 host's main-thread shutdown and its module check in `finish` (false for a test
    /// host, which must not touch the process's plug-in modules).
    formats: bool,
}

/// Starts the shutdown of the process's plug-in host threads ([`shutdown_plugin_hosts`]); returns at once.
pub fn begin_shutdown_plugin_hosts() -> PluginHostsShutdown {
    PluginHostsShutdown { wait: transit_plugin_host::begin_shutdown_shared(), formats: true }
}

impl PluginHostsShutdown {
    /// A test seam: the shutdown of `host` (a test's own host), whose `finish` leaves the process's
    /// plug-in modules alone.
    #[must_use]
    pub fn of_host(host: &transit_plugin_host::Host) -> PluginHostsShutdown {
        PluginHostsShutdown { wait: Some(host.begin_shutdown()), formats: false }
    }

    /// Non-blocking: `Some(clean)` once every host thread finished, `None` while one is still working.
    pub fn poll(&mut self) -> Option<bool> {
        self.wait.as_mut().map_or(Some(true), transit_plugin_host::ShutdownWait::poll)
    }

    /// Blocks until every host thread finished, at most `timeout`; true when all ended cleanly.
    pub fn wait(&mut self, timeout: std::time::Duration) -> bool {
        self.wait.as_mut().is_none_or(|w| w.wait(timeout))
    }

    /// What the first unfinished host thread is inside (the closing dialog names it).
    #[must_use]
    pub fn waiting_on(&self) -> Option<transit_plugin_host::Waiting> {
        self.wait.as_ref().and_then(transit_plugin_host::ShutdownWait::waiting_on)
    }

    /// Ends the shutdown: `host_threads` is the poll's verdict, false at a give-up (the unfinished
    /// threads are logged with what they are inside and left behind). Then the VST3 host's own
    /// shutdown on this thread and its module check. True when the shutdown was clean.
    pub fn finish(self, host_threads: bool) -> bool {
        if !host_threads {
            log::warn!("plug-in host: a host thread did not shut down in time; its plug-ins are left as they are");
            for line in self.wait.iter().flat_map(transit_plugin_host::ShutdownWait::unfinished_lines) {
                log::warn!("{line}");
            }
        }
        drop(self.wait);
        if !self.formats {
            return host_threads;
        }
        transit_vst3_host::shutdown();
        let left = transit_vst3_host::modules_not_exited();
        if left > 0 {
            log::warn!("plug-in host: {left} VST3 binaries were not exited (an instance is still alive or the exit did not finish)");
        }
        host_threads && left == 0
    }
}
