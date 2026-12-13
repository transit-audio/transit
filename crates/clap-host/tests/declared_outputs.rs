//! Issue #365 (ADR 0068): a CLAP instance hands out the live list of the extra outputs its last
//! activation found (`Plugin::declared_outputs`), the one the host side shows; each activation
//! publishes it, and the same layout again does not move its version.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::ports_fixture_dir;

const ID: &str = "clap:org.soundcraft.test.multi-out";

#[test]
fn the_live_list_is_what_each_activation_found() {
    ports_fixture_dir();
    let mut p = transit_clap_host::create(ID).unwrap();
    let live = p.declared_outputs().expect("a CLAP instance hands out its live list");
    p.prepare(48_000.0, 256, 2);
    assert!(!p.outputs().is_empty(), "the fixture declares extra outputs");
    assert_eq!(live.get(), p.outputs());
    let seen = live.version();
    assert!(seen > 0, "published by an activation");
    p.prepare(48_000.0, 512, 2);
    assert_eq!(live.get(), p.outputs());
    assert_eq!(live.version(), seen, "the same layout again is no change");
}
