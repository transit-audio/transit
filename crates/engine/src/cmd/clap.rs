//! Third-party CLAP plugins: discovery (`engine.clap_plugins`) and id lookup shared by the mixer
//! commands. Hosting itself lives in `transit-clap-host`.

use super::*;
use crate::cmd;
use transit_dsp::PluginInfo;

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        query "engine.clap_plugins",
        "List CLAP Plugins",
        [],
        None,
        "{rescan?: bool} → [{id: \"clap:…\", plugin_id, name, vendor, version, description, features, category, is_instrument, path}]",
        always,
        super::plugin_scan::clap
    )]
}

/// A built-in plugin's description, else a hosted CLAP (`clap:<id>`), VST3 (`vst3:<class id>`) or
/// Audio Units (`au:<type>:<subtype>:<manufacturer>`) plugin's.
///
/// A hosted type no instance has been made of yet is instantiated to read its parameter table,
/// on the plug-in host thread (ADR 0018), and waited for at most [`INFO_WAIT`]: a type that takes
/// longer is "loading" ([`loading`]), its read carries on there, and a later call finds it.
pub fn plugin_info(id: &str) -> Option<&'static PluginInfo> {
    // Tests never reach the real hosts (see `transit_mix::create_plugin`): a lookup scans the
    // machine's plug-in folders, and some plug-ins never unload.
    #[cfg(test)]
    if transit_mix::is_third_party(id) {
        return None;
    }
    transit_dsp::plugin_info(id).or_else(|| hosted_info(id, INFO_WAIT).ok().flatten())
}

/// How long a command waits for a hosted type's description from the plug-in host thread.
pub const INFO_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// A hosted type's description is being read on the plug-in host thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loading;

type InfoRead = transit_plugin_host::Pending<Option<&'static PluginInfo>>;

/// Reads still running on the host thread after their command stopped waiting, by id.
fn info_reads() -> std::sync::MutexGuard<'static, Vec<(String, InfoRead)>> {
    static READS: std::sync::Mutex<Vec<(String, InfoRead)>> = std::sync::Mutex::new(Vec::new());
    READS.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Whether `id`'s description is still being read on the plug-in host thread (a command that
/// needed it was refused with "loading" and can be tried again).
pub fn loading(id: &str) -> bool {
    info_reads().iter().any(|(read, _)| read == id)
}

/// A hosted type's description: from the hosts' caches, else read on the plug-in host thread
/// (which makes and destroys one instance there), waiting at most `wait`.
fn hosted_info(id: &str, wait: std::time::Duration) -> std::result::Result<Option<&'static PluginInfo>, Loading> {
    if let Some(info) = transit_clap_host::cached_info(id).or_else(|| transit_vst3_host::cached_info(id)) {
        return Ok(Some(info));
    }
    hosted_info_on(transit_plugin_host::shared(), id, wait, read_hosts)
}

/// Reads `id`'s description from whichever host knows it (on the plug-in main thread).
fn read_hosts(id: &str) -> Option<&'static PluginInfo> {
    transit_clap_host::plugin_info(id).or_else(|| transit_vst3_host::plugin_info(id)).or_else(|| transit_au_host::plugin_info(id))
}

/// [`hosted_info`] past the caches, on `host` with `read`:
/// - a read already pending for `id` is polled and kept, never submitted again (ADR 0018 F.1: a
///   second read would only queue behind the first, one per command while a plug-in hangs);
/// - with none pending, while the plug-in main thread does not answer (stuck in a call past its
///   budget), "loading" at once: nothing is queued behind the hang and the caller does not wait;
/// - otherwise a read is submitted and waited for at most `wait`.
fn hosted_info_on(
    host: &transit_plugin_host::Host,
    id: &str,
    wait: std::time::Duration,
    read: fn(&str) -> Option<&'static PluginInfo>,
) -> std::result::Result<Option<&'static PluginInfo>, Loading> {
    let running = {
        let mut reads = info_reads();
        reads.iter().position(|(r, _)| r == id).map(|i| reads.swap_remove(i).1)
    };
    let read = match running {
        Some(read) => read,
        None if !host.creation_thread_answers() => return Err(Loading),
        None => {
            let owned = id.to_owned();
            host.submit(move |_| read(&owned))
        }
    };
    let deadline = std::time::Instant::now() + wait;
    loop {
        match read.poll() {
            transit_plugin_host::Status::Ready(info) => return Ok(info),
            transit_plugin_host::Status::Failed => return Ok(None),
            // The plug-in main thread is not responding, or is busy (another plug-in's dialog):
            // say so; the next call polls the same read again.
            transit_plugin_host::Status::Stuck => {
                info_reads().push((id.to_owned(), read));
                return Err(Loading);
            }
            // Queued behind a call that has since run past its budget: no wait for it either.
            transit_plugin_host::Status::Waiting { running: false } if !host.creation_thread_answers() => {
                info_reads().push((id.to_owned(), read));
                return Err(Loading);
            }
            transit_plugin_host::Status::Waiting { .. } if std::time::Instant::now() >= deadline => {
                info_reads().push((id.to_owned(), read));
                return Err(Loading);
            }
            transit_plugin_host::Status::Waiting { .. } => std::thread::sleep(std::time::Duration::from_millis(2)),
        }
    }
}

/// [`plugin_info`] for a command: "unknown plugin", or that its description is still loading.
pub fn require_info(cmd: &str, id: &str) -> Result<&'static PluginInfo> {
    plugin_info(id).ok_or_else(|| unknown(cmd, id))
}

/// The error for a plug-in whose description a command could not get: unknown, or not read yet
/// because the plug-in host is busy (a slow load, another plug-in's dialog) or not responding.
pub fn unknown(cmd: &str, id: &str) -> EngineError {
    // A read pending, or none submitted because the plug-in main thread is stuck in a call.
    let held = transit_mix::is_third_party(id) && transit_plugin_host::shared_if_started().is_some_and(|h| !h.creation_thread_answers());
    if loading(id) || held {
        bad(cmd, format!("`{id}` has not finished loading its parameter table (the plug-in host is busy or not responding); try again in a moment"))
    } else {
        bad(cmd, format!("unknown plugin `{id}`"))
    }
}

/// What adding a plug-in needs to know of it: its id and whether it is an instrument, and its full
/// description when `params` is set (a command that names parameters). A hosted plug-in's
/// summary is its scan result; the full description ([`plugin_info`]) creates an instance, which
/// blocks the thread running the command for as long as the plug-in takes to load, and adding the
/// plug-in to a session has no use for it: the playback runtime creates the instance itself, one
/// frame later, with the UI saying so.
pub fn plugin_head(id: &str, params: bool) -> Option<(String, bool, Option<&'static PluginInfo>)> {
    if let Some(info) = transit_dsp::plugin_info(id) {
        return Some((info.id.to_string(), info.is_instrument, Some(info)));
    }
    #[cfg(test)]
    if transit_mix::is_third_party(id) {
        return None;
    }
    if !params {
        let scanned = if id.starts_with(transit_clap_host::ID_PREFIX) {
            transit_clap_host::cached().and_then(|all| all.into_iter().find(|d| d.id == id).map(|d| (d.id, d.is_instrument)))
        } else if id.starts_with(transit_vst3_host::ID_PREFIX) {
            transit_vst3_host::cached().and_then(|all| all.into_iter().find(|d| d.id == id).map(|d| (d.id, d.is_instrument)))
        } else {
            None
        };
        if let Some((id, is_instrument)) = scanned {
            return Some((id, is_instrument, None));
        }
    }
    // Adding a plug-in (with parameter values, or one the scan does not list) needs its
    // description: read on the plug-in host thread like `plugin_info`, but waited for up to the
    // host's request timeout, as the command did when it instantiated the plug-in itself.
    transit_dsp::plugin_info(id)
        .or_else(|| hosted_info(id, transit_plugin_host::shared().timeout()).ok().flatten())
        .map(|info| (info.id.to_string(), info.is_instrument, Some(info)))
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use serde_json::json;

    #[test]
    fn a_plugins_head_names_it_without_the_hosts() {
        let (id, instrument, info) = super::plugin_head("eq_7band", false).unwrap();
        assert_eq!((id.as_str(), instrument), ("eq_7band", false));
        assert!(info.is_some(), "a built-in always has its description");
        assert!(super::plugin_head("clap:no.such.plugin", false).is_none());
        assert!(super::plugin_head("vst3:00000000000000000000000000000000", true).is_none());
    }

    /// Issue #56 (i): a hosted type's description is read on the plug-in host thread, and a
    /// command waits for it at most `INFO_WAIT`. With the host thread busy (a plug-in's long call),
    /// the lookup says "loading" in time and keeps the read; once the thread is free the next
    /// lookup gets its answer (here: an id no host knows).
    #[test]
    fn a_hosted_description_is_read_on_the_host_thread_with_a_bounded_wait() {
        if transit_plugin_host::INLINE_BY_DEFAULT {
            return;
        }
        let id = "vst3:not-a-class-id-issue-56";
        let host = transit_plugin_host::shared();
        // timing: sleep-ok occupies the host thread for the stall; the bound below is a stall bound
        let stall = host.submit(|_| std::thread::sleep(std::time::Duration::from_millis(1200)));
        while !matches!(stall.poll(), transit_plugin_host::Status::Waiting { running: true }) {
            // timing: sleep-ok polls until the stall is running; nothing is measured here
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let t = std::time::Instant::now();
        assert_eq!(super::hosted_info(id, super::INFO_WAIT), Err(super::Loading));
        // Stall bound (#87, E49): the 300 ms margin over the wait is far above jitter; left as is.
        assert!(t.elapsed() < super::INFO_WAIT + std::time::Duration::from_millis(300), "waited {:?}", t.elapsed());
        assert!(super::loading(id), "the read carries on on the host thread");
        while matches!(stall.poll(), transit_plugin_host::Status::Waiting { .. }) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(super::hosted_info(id, super::INFO_WAIT), Ok(None), "the read finished: no host knows the id");
        assert!(!super::loading(id));
    }

    /// Stall guard for the host-thread handshakes below: never a measurement.
    const STALL: std::time::Duration = std::time::Duration::from_secs(30);

    fn held_host() -> transit_plugin_host::Host {
        let budget = std::time::Duration::from_millis(100);
        transit_plugin_host::Host::new(transit_plugin_host::Config {
            timeout: budget,
            creation_timeout: budget,
            inline: false,
            hooks: transit_plugin_host::Hooks::default(),
            ..transit_plugin_host::Config::default()
        })
    }

    static KEPT_READS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    static KEPT_GATE: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>> = std::sync::Mutex::new(None);

    /// A description read that hangs on its first call until the test releases it.
    fn kept_read(_: &str) -> Option<&'static transit_dsp::PluginInfo> {
        KEPT_READS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(gate) = KEPT_GATE.lock().unwrap().take() {
            let _ = gate.recv_timeout(STALL);
        }
        None
    }

    /// ADR 0018 F.1 (review N10): a read that itself runs past its budget is kept and polled by
    /// the next call, never submitted again: with one thread a second read could only queue
    /// behind the first.
    /// Negative control: submit a new read when the kept one reads `Stuck` (the pre-G.3 branch):
    /// the read runs twice.
    #[test]
    fn a_stuck_description_read_is_kept_not_submitted_again() {
        let host = held_host();
        let (release, gate) = std::sync::mpsc::channel::<()>();
        *KEPT_GATE.lock().unwrap() = Some(gate);
        let id = "clap:test.kept-read";
        assert_eq!(super::hosted_info_on(&host, id, STALL, kept_read), Err(super::Loading), "past its budget: loading");
        assert!(super::loading(id), "the read is kept");
        assert_eq!(super::hosted_info_on(&host, id, STALL, kept_read), Err(super::Loading), "still stuck: loading again");
        drop(release);
        let mut answer = super::hosted_info_on(&host, id, STALL, kept_read);
        let deadline = std::time::Instant::now() + STALL;
        // timing: stall-bound the released read returns on the host thread; STALL guard
        while answer.is_err() && std::time::Instant::now() < deadline {
            answer = super::hosted_info_on(&host, id, STALL, kept_read);
        }
        assert_eq!(answer, Ok(None), "the kept read answered");
        assert_eq!(KEPT_READS.load(std::sync::atomic::Ordering::SeqCst), 1, "read once: never submitted again");
        assert!(host.shutdown(STALL));
    }

    static BEHIND_READS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn behind_read(_: &str) -> Option<&'static transit_dsp::PluginInfo> {
        BEHIND_READS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        None
    }

    /// Review N2: with the plug-in main thread stuck in another plug-in's call, a lookup with no
    /// read pending says "loading" at once and queues nothing behind the hang. "At once" is shown
    /// by handshake: the lookup returns while the stuck call is still held, though it may wait
    /// twice as long as the hold lasts.
    /// Negative control: drop the `None if !host.creation_thread_answers()` arm: a read is queued
    /// behind the hang and runs once the call returns (`BEHIND_READS == 1`).
    #[test]
    fn a_lookup_while_the_main_thread_is_stuck_answers_loading_at_once_and_queues_nothing() {
        let host = held_host();
        let (release, hold) = std::sync::mpsc::channel::<()>();
        let inside = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let i = std::sync::Arc::clone(&inside);
        let _stuck = host.submit(move |ctx| {
            ctx.name_job("Tape Hiss Pro");
            i.store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = hold.recv_timeout(STALL);
            i.store(false, std::sync::atomic::Ordering::SeqCst);
        });
        let deadline = std::time::Instant::now() + STALL;
        // timing: stall-bound the watchdog marks the held call past its 100 ms budget; STALL guard
        while host.stuck().is_empty() {
            assert!(std::time::Instant::now() < deadline, "the held call never read stuck");
            host.check();
            std::thread::yield_now();
        }
        let id = "clap:test.behind-a-hang";
        assert_eq!(super::hosted_info_on(&host, id, STALL * 2, behind_read), Err(super::Loading));
        assert!(inside.load(std::sync::atomic::Ordering::SeqCst), "answered while the stuck call is still held: no wait");
        assert!(!super::loading(id), "no read was queued");
        drop(release);
        assert_eq!(host.submit(|_| ()).wait(STALL), Some(()), "the thread answers again");
        assert_eq!(BEHIND_READS.load(std::sync::atomic::Ordering::SeqCst), 0, "nothing ran behind the hang");
        assert!(host.shutdown(STALL));
    }

    #[test]
    fn clap_plugins_query_returns_a_list() {
        let mut e = Engine::default();
        let v = e.execute("engine.clap_plugins", &json!({})).unwrap();
        assert!(v.is_array());
    }

    #[test]
    fn unknown_clap_insert_is_an_error() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({})).unwrap();
        let t = e.session().tracks[0].id.0;
        let r = e.execute("mix.insert", &json!({"track": t, "plugin": "clap:no.such.plugin"}));
        assert!(r.is_err());
        assert!(super::plugin_info("eq_7band").is_some());
        assert!(super::plugin_info("clap:no.such.plugin").is_none());
    }
}
