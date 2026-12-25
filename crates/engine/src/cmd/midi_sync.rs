//! MIDI sync (ADR 0043 amendment 2026-12-07 (2), item 4): the `midi.sync`
//! command family, machine preferences the app runs (the catalog alone refuses them, as for
//! `options.monitor_armed`). Never a session edit, never an undo step.
//! `midi.sync` only reads, so it is a query; the others change a preference or act on a port.

use super::*;
use crate::cmd;

const ADAPTER: &str = "unavailable: requires the app machine-preference adapter";

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "midi.sync", "MIDI Sync State", [], None, "{} read-only: the sync settings, each output's and input's state", always, |_, _| Err(bad("midi.sync", ADAPTER))),
        cmd!(view "midi.sync_output", "MIDI Sync Output", [], None, "{port: {backend,name,ordinal?,id?}, transport?: bool, song_position?: bool, clock?: bool, idle_clock?: bool, delay_ms?: number, wire?: din|usb} one transaction; per machine, not a session edit; needs the transport stopped", always, |_, _| Err(bad("midi.sync_output", ADAPTER))),
        cmd!(view "midi.sync_input", "MIDI Sync Input", [], None, "{port: {backend,name,ordinal?,id?}, mode?: off|transport|transport_and_clock, delay_ms?: number} one transaction; per machine; transport chooses the one sync source; transport_and_clock and delay_ms are not available in this build", always, |_, _| Err(bad("midi.sync_input", ADAPTER))),
        cmd!(view "midi.sync_follow", "MIDI Sync Follow", [], None, "{value?: bool} follows the chosen sync source or not (toggles when omitted); per machine; needs the transport stopped", always, |_, _| Err(bad("midi.sync_follow", ADAPTER))),
        cmd!(view "midi.sync_resync", "MIDI Sync Resync", [], None, "{port: {backend,name,ordinal?,id?}} requests a Resync of the port's sync fault; answers the state and resync: requested", always, |_, _| Err(bad("midi.sync_resync", ADAPTER))),
    ]
}
