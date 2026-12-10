//! Main-thread servicing of a hosted instance that an offline render processes (ADR 0018,
//! amendment 2026-12-09, section E.3).
//!
//! A hosted plug-in asks its host for main-thread work (a CLAP restart, callback or parameter
//! rescan; a VST3 `restartComponent`). For a live instance the plug-in host's ticks service it,
//! and a CLAP restart parks the audio side first, which plays faded silence meanwhile. An offline
//! render has no audio thread to park and must not write that silence: it stops between two
//! slices, at a block boundary, and asks the plug-in main thread for one offline service of its
//! instances, during which the main thread acts as their audio thread too (CLAP `thread-check.h`
//! allows any thread to be the audio thread while only one is at a time).
//!
//! [`crate::Plugin::offline_service`] marks an instance offline: from then on the live servicing
//! (ticks, live-instance walks, editor idles) leaves it alone, and the returned [`OfflineService`]
//! is the only way its requests are answered. [`crate::Plugin::main_thread_requests_pending`]
//! tells the render, between slices, whether it should ask.

/// What one offline service of an instance came to. Never "waiting": the service runs every
/// request it finds to the end, or reports that it could not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfflineServiced {
    /// Every pending request was answered (or none was pending).
    Done,
    /// A request could not be answered: the plug-in refused to activate again after a restart,
    /// the service was called off the instance's main thread or inside a host call into plug-in
    /// code ([`crate::host_call`]), or the instance was busy (a render that processed while it
    /// was being serviced). The render treats the instance as "could not restart".
    Failed,
}

/// The main-thread side of an offline instance, kept on its main thread by the plug-in host and
/// dropped there. It does not keep the instance alive: the instance is destroyed when its owner drops
/// it, and a service after that returns [`OfflineServiced::Failed`].
pub trait OfflineService: Send {
    /// Answers every request the instance has pending, on its main thread and while its render
    /// processes nothing. Called outside any host call into plug-in code: each native call it makes
    /// enters one itself, so a plug-in that pumps the message loop inside one of them reaches no
    /// servicing. Called inside a host call, it services nothing and returns
    /// [`OfflineServiced::Failed`] (the requests stay pending).
    fn service(&mut self) -> OfflineServiced;
}
