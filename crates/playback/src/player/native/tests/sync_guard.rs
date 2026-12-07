//! ADR 0043 section 5 (installment 1d): the hosted transport sender's guard request is settled by
//! the MIDI side's service through the acknowledged guard-and-cutoff update, the one path that
//! writes the sending list. A sync output switched on stays pending until that update is
//! acknowledged and suppresses its device's buttons from then on; configuring buttons (every frame,
//! as the interface does) can no longer overwrite the acknowledged list; switching the output off
//! moves the request again and the guard follows. Fake backend only.
use super::*;
use crate::player::midi_out::sync::{PortConfig, Status};
use crate::player::{SyncOutput, SyncStatus};
use transit_model::MidiOutPort;

fn statuses(status: &SyncStatus) -> Vec<Status> {
    status.ports.iter().map(|p| p.status).collect()
}

#[test]
fn the_sync_guard_is_settled_by_the_acknowledged_update_and_button_configuration_cannot_undo_it() {
    let fake = Fake::default();
    let _keys = fake.add_input("Keys");
    let out = fake.add_output("Keys");
    let port = MidiOutPort { backend: out.backend.as_str().into(), name: out.name.clone(), ordinal: out.ordinal, id: out.id.clone() };
    let mut f = Fixture::new(Session::default(), fake.io());
    f.native.configure_buttons(Default::default());
    f.ready(1, 0);
    assert!(f.native.guard_sending().is_empty());
    f.native.configure_sync(vec![SyncOutput { port: port.clone(), config: PortConfig { transport: true, ..PortConfig::default() } }]);
    until(|| {
        f.tick();
        statuses(&f.native.sync_status()) == [Status::Stopped]
    });
    assert_eq!(f.native.guard_sending(), std::slice::from_ref(&port), "acknowledged before the port activated");
    // The interface configures buttons every frame, with changed profiles here: the list stays.
    let mut profiles = transit_model::TransportProfiles::default();
    profiles.entry("Keys".into()).or_default().mmc_device_id = 5;
    f.native.configure_buttons(profiles);
    f.tick();
    assert_eq!(f.native.guard_sending(), std::slice::from_ref(&port), "button configuration cannot overwrite the acknowledged list");
    // Off with no receiver running: relinquished at once, and the guard follows the new request.
    f.native.configure_sync(Vec::new());
    until(|| {
        f.tick();
        f.native.guard_sending().is_empty()
    });
    assert_eq!(statuses(&f.native.sync_status()), [], "its slot freed (ADR 0043 amendment 2026-12-07 (2), item 2, rule 6)");
    f.finish();
}

/// The part 1 review's finding 6, the #760 half: a guard acknowledgment is scoped to the output
/// worker that numbered the request. After an audio reopen the adopted MIDI side has a fresh worker
/// numbering its revisions from zero again; its request with the very revision the old worker's
/// acknowledged one had is still settled, and the port activates.
#[test]
fn a_fresh_output_worker_after_an_audio_reopen_has_its_equal_revision_acknowledged() {
    let fake = Fake::default();
    let out = fake.add_output("Keys");
    let port = MidiOutPort { backend: out.backend.as_str().into(), name: out.name.clone(), ordinal: out.ordinal, id: out.id.clone() };
    let sync = || vec![SyncOutput { port: port.clone(), config: PortConfig { transport: true, ..PortConfig::default() } }];
    let mut old = Fixture::new(Session::default(), fake.io());
    old.native.configure_buttons(Default::default());
    old.native.configure_sync(sync());
    until(|| {
        old.tick();
        statuses(&old.native.sync_status()) == [Status::Stopped]
    });
    let (old_instance, old_revision) = old.native.sync_guard.unwrap();
    let carried = old.hand_over();
    let mut new = Fixture::on(Session::default(), fake.io(), ingress::IDLE, EngineEpoch(EPOCH.0 + 1), |fresh| Native::adopt(fresh, carried));
    new.native.configure_sync(sync());
    // The fresh worker publishes the request before the MIDI side's first service sees any.
    until(|| new.native.out.sync_status().guard.is_some_and(|(revision, sending)| revision == old_revision && sending.len() == 1));
    assert_eq!(new.native.sync_guard, Some((old_instance, old_revision)), "the carried acknowledgment names the old worker");
    until(|| {
        new.tick();
        statuses(&new.native.sync_status()) == [Status::Stopped]
    });
    let (instance, revision) = new.native.sync_guard.unwrap();
    assert!(instance != old_instance && revision == old_revision, "the same revision, acknowledged for the new worker");
    new.finish();
}
