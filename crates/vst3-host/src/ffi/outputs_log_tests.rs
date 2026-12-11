//! The log lines about a plug-in's output buses (ADR 0068 decision 4.1): the layout line written
//! at every configuration, so a session with an instrument that cannot be reproduced here can be
//! diagnosed from the log alone, and the warning for a routed bus the plug-in refused.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::instance::Layout;

fn layout() -> Layout {
    Layout {
        outputs: vec![2, 1, 2, 2],
        declared_outputs: 4,
        output_names: vec!["Main".into(), "Kick".into(), "Pad".into(), "Wash".into()],
        output_aux: 0b1110,
        default_active: 0b0101,
        active_outputs: 0b0010,
        refused_outputs: 0b1000,
        ..Layout::default()
    }
}

#[test]
fn the_layout_line_names_every_output_bus_and_the_active_set() {
    assert_eq!(
        layout().outputs_line("Invented Synth"),
        "Invented Synth: 4 declared output buses [0 \"Main\" 2ch main default-active; 1 \"Kick\" 1ch aux default-inactive; 2 \"Pad\" 2ch aux default-active; 3 \"Wash\" 2ch aux default-inactive]; active extra outputs 0x2"
    );
}

#[test]
fn a_refused_bus_is_warned_about_by_plug_in_and_bus_name() {
    assert_eq!(
        layout().refusal_warnings("Invented Synth"),
        vec!["Invented Synth: the plug-in refused to activate its output bus 3 \"Wash\"; that output plays silence".to_string()]
    );
    assert!(Layout { refused_outputs: 0, ..layout() }.refusal_warnings("Invented Synth").is_empty());
}
