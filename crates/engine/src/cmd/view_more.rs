//! Waveform display controls and the saved view-state query.

use super::more_util::{exclusive_flag, toggle_flag};
use super::*;
use crate::cmd;
use serde_json::json;

/// A view toggle: `{value?: bool}` sets it, otherwise it flips.
macro_rules! flag {
    ($id:literal, $label:literal, [$($m:literal),*], $flag:literal) => {
        cmd!(noundo $id, $label, [$($m),*], None, "{value?: bool} (toggles when omitted)", always, |e, p| toggle_flag(e, p, $flag))
    };
}

/// A radio item: turns its flag on and the rest of its group off.
macro_rules! radio {
    ($id:literal, $label:literal, [$($m:literal),*], $flag:literal, $group:expr) => {
        cmd!(noundo $id, $label, [$($m),*], None, "{}", always, |e, _| exclusive_flag(e, $flag, $group))
    };
}

const WAVEFORM_STYLE: &[&str] = &["waveform.peak", "waveform.power"];

pub fn specs() -> Vec<CommandSpec> {
    vec![
        // Waveforms.
        radio!("view.waveform_peak", "Peak", ["View", "Waveforms"], "waveform.peak", WAVEFORM_STYLE),
        radio!("view.waveform_power", "Power", ["View", "Waveforms"], "waveform.power", WAVEFORM_STYLE),
        flag!("view.waveform_rectified", "Rectified", ["View", "Waveforms"], "waveform.rectified"),
        flag!("view.waveform_outlines", "Outlines", ["View", "Waveforms"], "waveform.outlines"),
        cmd!(query "view.flags", "View Flags", [], None, "{prefix?} — lists the view/option flags that are on", always, |e, p| {
            let pre = str_param(p, "prefix").unwrap_or("");
            let f: Vec<&String> = e.session().edit.flags.iter().filter(|f| f.starts_with(pre)).collect();
            Ok(json!({"flags": f, "rulers": e.session().edit.rulers}))
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waveform_radio_group_remains_exclusive() {
        let mut e = Engine::default();
        e.execute("view.waveform_power", &json!({})).unwrap();
        assert!(e.session().edit.flag("waveform.power"));
        assert!(!e.session().edit.flag("waveform.peak"));
        e.execute("view.waveform_peak", &json!({})).unwrap();
        assert!(e.session().edit.flag("waveform.peak"));
        assert!(!e.session().edit.flag("waveform.power"));
    }
}
