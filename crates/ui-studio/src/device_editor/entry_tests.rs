//! The text a knob's value field opens with (#778): a numeric parameter opens on its exact value,
//! which reads back bit for bit, and every special form (choices, note names, sync divisions,
//! toggles, the silent end of a decibel range) opens on the text the knob prints and reads back
//! where the parser takes it.

use super::{entry_text, parse};
use transit_dsp::{ParamInfo, Unit};
use transit_midi::MiddleC;

/// The devices whose editors draw the shared knob.
const KNOB_DEVICES: [&str; 6] = ["macro_oscillator", "resonator", "texture_synth", "modal_voice", "compressor", "sampler"];

/// Every parameter a shared knob edits: the devices' tables and the Sampler's zone fields.
fn knob_params() -> Vec<&'static ParamInfo> {
    let mut all: Vec<&'static ParamInfo> = KNOB_DEVICES.iter().flat_map(|d| transit_dsp::plugin_info(d).unwrap().params.iter()).collect();
    all.extend(crate::sampler_panel::zone::knob_fields());
    all
}

/// Whether `p` opens on its exact value (not the printed text) at `v`.
fn numeric(p: &ParamInfo, v: f32) -> bool {
    !matches!(p.unit, Unit::Choice | Unit::Toggle) && !(p.unit == Unit::Db && p.format(v).starts_with("-inf"))
}

/// Values over the travel that a drag, automation or a session can store: the raw taper (not the
/// knob's whole-step rounding), the ends, the default, and odd fractions of the range.
fn samples(p: &ParamInfo) -> Vec<f32> {
    let mut v: Vec<f32> = (0..=1000).map(|i| p.from_normalized(i as f32 / 1000.0)).collect();
    v.extend([p.min, p.max, p.default]);
    v.extend((1..7).map(|k| p.clamp(p.min + (p.max - p.min) * k as f32 / 7.0)));
    v
}

#[test]
fn every_numeric_knob_opens_on_text_that_reads_back_bit_for_bit() {
    let mut checked = 0;
    for p in knob_params() {
        for v in samples(p) {
            if !numeric(p, v) {
                continue;
            }
            for mc in [MiddleC::C3, MiddleC::C4] {
                let text = entry_text(p, v, mc);
                let back = parse(p, &text, mc).unwrap_or_else(|| panic!("{}: `{text}` does not read", p.id));
                assert_eq!(back.to_bits(), p.clamp(v).to_bits(), "{}: {v} opens as `{text}`, reads back as {back}", p.id);
                checked += 1;
            }
        }
    }
    assert!(checked > 100_000, "{checked}");
}

#[test]
fn a_percentage_at_46_875_opens_as_46_875_and_reads_back_exactly() {
    let flow = transit_dsp::plugin_info("modal_voice").unwrap().param("flow").unwrap();
    assert_eq!(flow.unit, Unit::Percent);
    let text = entry_text(flow, 46.875, MiddleC::C3);
    assert_eq!(text, "46.875%");
    assert_eq!(parse(flow, &text, MiddleC::C3).map(f32::to_bits), Some(46.875f32.to_bits()));
    // Negative control: the printed text is rounded and reads back as another value.
    let printed = crate::middle_c::param_text(flow, 46.875, MiddleC::C3);
    assert_eq!(printed, "47%");
    assert_eq!(parse(flow, &printed, MiddleC::C3), Some(47.0));
}

#[test]
fn each_unit_opens_in_its_base_unit_with_its_suffix() {
    let param = |d: &str, id: &str| transit_dsp::plugin_info(d).unwrap().param(id).unwrap();
    let mc = MiddleC::C3;
    let cases: [(&ParamInfo, f32, &str); 6] = [
        (param("macro_oscillator", "level"), -12.25, "-12.25 dB"),
        (param("macro_oscillator", "cutoff"), 1234.5, "1234.5 Hz"),
        (param("compressor", "release"), 1500.0, "1500 ms"),
        (param("compressor", "ratio"), 4.5, "4.5:1"),
        (&crate::sampler_panel::zone::TRANSPOSE, -7.0, "-7 st"),
        (&crate::sampler_panel::zone::CENTS, 12.5, "12.5 ct"),
    ];
    for (p, v, want) in cases {
        assert_eq!(entry_text(p, v, mc), want, "{}", p.id);
        assert_eq!(parse(p, want, mc), Some(v), "{}", p.id);
    }
    // A kilohertz value opens in hertz (the printed `1.23 kHz` rounds), a long time in milliseconds.
    let cutoff = param("macro_oscillator", "cutoff");
    assert_eq!(cutoff.format(1234.5), "1.23 kHz");
    let release = param("compressor", "release");
    assert_eq!(release.format(1500.0), "1.50 s");
}

#[test]
fn special_forms_open_on_the_printed_text_and_read_back() {
    let mut forms = std::collections::BTreeSet::new();
    for p in knob_params() {
        for mc in [MiddleC::C3, MiddleC::C4] {
            for v in samples(p) {
                if numeric(p, v) {
                    continue;
                }
                let v = p.clamp(v);
                let text = entry_text(p, v, mc);
                assert_eq!(text, crate::middle_c::param_text(p, v, mc), "{}: a special form opens on the printed text", p.id);
                match p.unit {
                    Unit::Choice => {
                        let form = if p.note_labels.is_some() { "note" } else { "choice" };
                        forms.insert(form);
                        assert_eq!(parse(p, &text, mc).map(f32::to_bits), Some(v.to_bits()), "{}: `{text}` ({mc:?})", p.id);
                    }
                    Unit::Toggle => {
                        // A toggle's On and Off do not read as a value: only an unchanged commit
                        // keeps them, and the knob writes nothing for it.
                        forms.insert("toggle");
                        assert_eq!(parse(p, &text, mc), None, "{}", p.id);
                    }
                    _ => {
                        forms.insert("silent dB");
                        assert!(text.starts_with("-inf"), "{}: {text}", p.id);
                    }
                }
            }
        }
    }
    assert!(forms.contains("choice") && forms.contains("note"), "{forms:?}");
}

#[test]
fn a_sync_division_opens_on_its_name_and_reads_back() {
    use transit_dsp::plugins::lfo::DIVISIONS;
    let mut seen = 0;
    for d in KNOB_DEVICES {
        for id in ["lfo1_division", "lfo2_division"] {
            let Some(p) = transit_dsp::plugin_info(d).unwrap().param(id) else { continue };
            for i in 0..DIVISIONS.len() {
                let text = entry_text(p, i as f32, MiddleC::C3);
                assert_eq!(text, p.choices[i], "{d} {id}");
                assert_eq!(parse(p, &text, MiddleC::C3), Some(i as f32), "{d} {id}: `{text}`");
                seen += 1;
            }
        }
    }
    assert!(seen > 0, "a sync division was checked");
}
