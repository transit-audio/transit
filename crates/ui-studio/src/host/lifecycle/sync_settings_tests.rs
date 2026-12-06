//! ADR 0043 slice 1 (installment 1b): a sync-settings transaction is admitted only with the host's
//! `exclusive_ok` (ADR 0062 section 8), and a refused one leaves the entire transaction unchanged
//! with the record's text, for each way the host can be not exclusive while its transport reads
//! stopped or not playing: busy but stopped, finalizing, faulted and rendering.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::{Beside, Ledger, RenderJob, TransportPhase, capabilities};
use std::time::Duration;
use transit_model::midi_sync::{SyncChange, SyncMode, SyncPort, SyncPrefs, SyncRefusal, SyncSwitch};

fn port(name: &str) -> SyncPort {
    SyncPort { backend: "fake".into(), name: name.into(), ..SyncPort::default() }
}

fn configured() -> SyncPrefs {
    let mut p = SyncPrefs::default();
    p.transact(
        &[
            SyncChange::InputMode { port: port("A"), mode: SyncMode::Transport },
            SyncChange::OutputSwitch { port: port("Out"), switch: SyncSwitch::Transport, on: true },
        ],
        true,
    )
    .unwrap();
    p
}

#[test]
fn a_sync_transaction_without_exclusive_ok_is_refused_whole_for_every_busy_host() {
    let stopped = TransportPhase::Stopped;
    let mut tracked = Ledger::<u64>::default();
    tracked.locate(1, 48_000);
    let mut owed = Ledger::<u64>::default();
    owed.owe_stop(Duration::ZERO);
    let idle = Ledger::<u64>::default();
    let cases = [
        ("busy but stopped: a tracked Locate", stopped, &tracked, Beside::default()),
        ("busy but stopped: an owed Stop", stopped, &owed, Beside::default()),
        ("busy but stopped: a held start", stopped, &idle, Beside { held: true, ..Beside::default() }),
        ("busy but stopped: deferred commands", stopped, &idle, Beside { deferred: 1, ..Beside::default() }),
        ("finalizing", stopped, &idle, Beside { take_resources: true, ..Beside::default() }),
        ("faulted", stopped, &idle, Beside { faulted: true, ..Beside::default() }),
        ("rendering", TransportPhase::Rendering { job: RenderJob::Live }, &idle, Beside::default()),
    ];
    let changes = [
        SyncChange::InputMode { port: port("B"), mode: SyncMode::Transport },
        SyncChange::InputDelay { port: port("A"), ms: 5.0 },
        SyncChange::OutputSwitch { port: port("Out"), switch: SyncSwitch::Clock, on: true },
        SyncChange::OutputDelay { port: port("Out"), ms: 5.0 },
    ];
    for (case, phase, requests, beside) in cases {
        let exclusive_ok = capabilities(&phase, requests, beside).exclusive_ok;
        let mut prefs = configured();
        let refused = prefs.transact(&changes, exclusive_ok);
        assert_eq!(refused, Err(SyncRefusal::NotExclusive), "{case}");
        assert_eq!(refused.unwrap_err().text(), "Stop the transport and finish pending work before changing sync settings.");
        assert_eq!(prefs, configured(), "{case}: the entire transaction is unchanged");
    }
    // Stopped with nothing outstanding admits the same transaction.
    let mut prefs = configured();
    prefs.transact(&changes, capabilities(&stopped, &idle, Beside::default()).exclusive_ok).unwrap();
    assert_eq!(prefs.requested_source().map(|i| i.port.name.as_str()), Some("B"));
}
