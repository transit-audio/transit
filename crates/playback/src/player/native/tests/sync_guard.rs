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
    assert_eq!(statuses(&f.native.sync_status()), [Status::Off]);
    f.finish();
}
