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

/// Review N3: an activation the host refuses (here a port table it cannot read, so it never calls
/// `activate`) leaves the outputs the last activation found, as the VST3 host does: the plug-in's
/// layout did not go away, the instance only failed to start (ADR 0068 decision 3: a failed
/// instrument's receivers stay connected and silent). The next successful activation publishes.
#[test]
fn a_refused_activation_keeps_the_outputs_the_last_one_found() {
    ports_fixture_dir();
    let mut p = transit_clap_host::create(ID).unwrap();
    let live = p.declared_outputs().expect("a CLAP instance hands out its live list");
    p.prepare(48_000.0, 256, 2);
    let found = p.outputs();
    assert!(!found.is_empty() && !p.refused_activation());
    assert!(p.load_state(b"fail:out:2"));
    p.prepare(48_000.0, 512, 2);
    assert!(p.refused_activation(), "a port it cannot read refuses the activation");
    assert_eq!(live.get(), found, "the live list keeps what the last activation found");
    assert_eq!(p.outputs(), found, "and so does the instance's own answer");
    assert!(p.load_state(b"readable"));
    p.prepare(48_000.0, 256, 2);
    assert!(!p.refused_activation());
    assert_eq!(live.get(), found);
}
