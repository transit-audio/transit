//! What an open input records, and whether monitoring plays it: an input that may carry the
//! computer's own playback returns what the session plays, so monitoring it can play the output
//! back into itself. Such an input is recorded and metered; it is heard only once the user says
//! so for the input that is open.
//!
//! **What is judged.** On Linux a sound server can stand behind an input and connect it to
//! anything, an output's monitor included, whatever the input is called. There an input is a
//! hardware input only on positive evidence ([`source`]):
//!
//! - ALSA: the device list names five PCMs a server or the ALSA configuration resolves
//!   ("default", "pipewire", "pulse", "jack", "oss"). Every other entry is a sound card, listed by
//!   its card name and opened as `plughw:<card>`, that card's own converters. An input with a card
//!   name of exactly one present device is that card's capture. The kernel's software cards
//!   ("Loopback", "Dummy") are cards too, and are not hardware.
//! - JACK: the port groups the server marks physical, as the device list has them. A virtual
//!   device is not one, nor a group with a monitor port; a group of nothing but an output's
//!   monitor ports is known as that.
//!
//! Every name this does not recognize is an input that may carry the playback. On the systems
//! whose inputs are the capture devices themselves (WASAPI, ASIO, Core Audio) nothing changes: the
//! input is monitored as the tracks ask, and System Audio has its own rule
//! ([`crate::system_audio::monitoring`]).
//!
//! **The answer** ([`judge`]) is made by the output the input is handed to, on the control thread.
//! What feeds the input outside transit (a patchbay, the server's own routing) is not seen.
//!
//! Control-thread code.

use crate::system_audio::{Monitoring, RenderEndpoint, monitor_label};

/// What an open input records, as far as its open knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputSource {
    /// An input of a system whose inputs are capture devices: never withheld.
    Device,
    /// A hardware input, positively identified.
    Hardware,
    /// The monitor ports of the output of this name.
    MonitorOf(String),
    /// Anything else: it may carry the computer's own playback.
    Managed,
}

impl InputSource {
    /// Whether an input of this source can be recorded without being heard once an output has
    /// judged it.
    pub fn may_be_withheld(&self) -> bool {
        matches!(self, InputSource::MonitorOf(_) | InputSource::Managed)
    }
}

/// An input as its open names it.
#[derive(Debug, Clone, Copy)]
pub struct OpenedInput<'a> {
    /// The audio system ("ALSA", "JACK", "WASAPI", ...).
    pub system: &'a str,
    pub name: &'a str,
    /// The input's identity in its system; empty when another present device has the same name.
    pub id: &'a str,
    pub channel_names: &'a [String],
    /// The ports of a JACK virtual device; empty for every other input.
    pub virtual_ports: &'a [String],
}

/// The ALSA PCMs the device list names that are not cards.
const NAMED_PCMS: [&str; 5] = ["default", "pipewire", "pulse", "jack", "oss"];
/// The names of the kernel's software cards.
const SOFTWARE_CARDS: [&str; 2] = ["loopback", "dummy"];

/// What `input` records (see the module).
pub fn source(input: &OpenedInput<'_>) -> InputSource {
    if input.system.eq_ignore_ascii_case("ALSA") {
        return if alsa_card(input.name, input.id) { InputSource::Hardware } else { InputSource::Managed };
    }
    if input.system.eq_ignore_ascii_case(crate::devices::JACK_SYSTEM) {
        return if monitor_label(input.name, input.channel_names).is_some() {
            InputSource::MonitorOf(input.name.to_owned())
        } else if input.virtual_ports.is_empty() && !input.channel_names.iter().any(|c| c.starts_with("monitor_")) {
            InputSource::Hardware
        } else {
            InputSource::Managed
        };
    }
    InputSource::Device
}

/// Whether the ALSA input `name` of identity `id` is one sound card's capture. The list opens a
/// card under its card name alone, so a name in ALSA's own PCM syntax (`type:arguments`) is not one.
fn alsa_card(name: &str, id: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    !lower.is_empty()
        && id == name
        && !lower.contains(':')
        && !name.chars().any(char::is_control)
        && !NAMED_PCMS.contains(&lower.as_str())
        && !lower.starts_with("sysdefault")
        && !SOFTWARE_CARDS.iter().any(|card| lower.starts_with(card))
        && monitor_label(name, &[]).is_none()
}

/// Whether an input of `source` is heard beside `output`, before the user has said anything:
/// [`Monitoring::OwnOutput`] for the monitor of the output the session plays to, which nothing the
/// user says changes, and [`Monitoring::Unknown`] for every other input that may carry playback.
pub fn judge(source: &InputSource, output: Option<&RenderEndpoint>) -> Monitoring {
    match source {
        InputSource::Device | InputSource::Hardware => Monitoring::Heard,
        InputSource::MonitorOf(group)
            if output.is_some_and(|o| o.system.eq_ignore_ascii_case(crate::devices::JACK_SYSTEM) && o.id.eq_ignore_ascii_case(group)) =>
        {
            Monitoring::OwnOutput
        }
        InputSource::MonitorOf(_) | InputSource::Managed => Monitoring::Unknown,
    }
}

/// What the open input is heard as, where it may carry playback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct InputMonitoring {
    /// Heard, or why not. Heard here is always the user's own choice.
    pub state: Monitoring,
    /// The connection this describes. A choice is made for one connection
    /// ([`crate::record::Recorder::monitor_input`]); every open, close and hand-over is another.
    pub connection: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alsa(name: &str) -> InputSource {
        source(&OpenedInput { system: "ALSA", name, id: name, channel_names: &[], virtual_ports: &[] })
    }

    fn jack(name: &str, channels: &[&str], virtual_device: bool) -> InputSource {
        let names: Vec<String> = channels.iter().map(|c| (*c).to_owned()).collect();
        let ports = if virtual_device { names.clone() } else { Vec::new() };
        source(&OpenedInput { system: "JACK", name, id: name, channel_names: &names, virtual_ports: &ports })
    }

    #[test]
    fn an_alsa_card_is_a_hardware_input() {
        for card in ["HDA Intel PCH", "Scarlett 2i2 USB", "USB Audio", "HD-Audio Generic", "UMC404HD 192k", "Pulse Interface", "Default Audio Co"] {
            assert_eq!(alsa(card), InputSource::Hardware, "{card}");
        }
    }

    #[test]
    fn every_other_alsa_input_may_carry_playback() {
        for name in [
            // The PCMs the list names, in any case and with stray space.
            "default",
            "pipewire",
            "pulse",
            "jack",
            "oss",
            "Default",
            "PULSE",
            " default ",
            // ALSA's PCM syntax, which the list never gives a card: direct forms included.
            "sysdefault",
            "sysdefault:CARD=PCH",
            "front:CARD=PCH,DEV=0",
            "plug:default",
            "dsnoop:CARD=PCH",
            "hw:0",
            "hw:Loopback,1",
            "plughw:0",
            "plughw:",
            ":",
            // Software cards.
            "Loopback",
            "loopback",
            "Loopback 1",
            "Dummy",
            "DUMMY",
            // Monitors by name, and names that say nothing.
            "Monitor of Built-in Audio",
            "alsa_output.pci.monitor",
            "",
            "   ",
            "a\0b",
            "card\n",
        ] {
            assert_eq!(alsa(name), InputSource::Managed, "{name:?}");
        }
        // Two present devices of one name: the open does not know which one it has.
        let twin = OpenedInput { system: "ALSA", name: "USB Audio", id: "", channel_names: &[], virtual_ports: &[] };
        assert_eq!(source(&twin), InputSource::Managed);
        assert_eq!(source(&OpenedInput { id: "another", ..twin }), InputSource::Managed, "an identity that is not the card's name");
        assert_eq!(
            source(&OpenedInput { system: "alsa", name: "default", id: "default", ..twin }),
            InputSource::Managed,
            "the system in another case"
        );
    }

    #[test]
    fn a_jack_input_is_what_the_device_list_says_it_is() {
        assert_eq!(jack("system", &["capture_1", "capture_2"], false), InputSource::Hardware);
        assert_eq!(jack("Scarlett 2i2 USB Pro", &["capture_AUX0"], false), InputSource::Hardware);
        assert_eq!(jack("Firefox", &["output_FL", "output_FR"], true), InputSource::Managed);
        assert_eq!(jack("Built-in Audio", &["monitor_FL", "monitor_FR"], true), InputSource::MonitorOf("Built-in Audio".into()));
        assert_eq!(jack("Built-in Audio", &["monitor_FL", "output_FR"], true), InputSource::Managed, "not all of its ports are a monitor's");
        assert_eq!(jack("Mixed", &["capture_FL", "monitor_FL"], false), InputSource::Managed, "one of its ports is a monitor's");
        assert_eq!(jack("Odd", &["monitor_FL"], false), InputSource::MonitorOf("Odd".into()), "monitor ports are never a hardware input");
    }

    #[test]
    fn the_inputs_of_the_other_systems_are_not_judged() {
        for system in ["WASAPI", "ASIO", "CoreAudio"] {
            let input = OpenedInput { system, name: "default", id: "", channel_names: &[], virtual_ports: &[] };
            assert_eq!(source(&input), InputSource::Device, "{system}");
        }
    }

    /// Every system the general backend can open on this platform is one this module names: on
    /// Linux one it judges, elsewhere one whose inputs are devices.
    #[test]
    fn every_system_of_this_platform_is_named_here() {
        for host in cpal::ALL_HOSTS {
            let system = host.name();
            if cfg!(any(windows, target_os = "macos")) {
                assert!(["WASAPI", "ASIO", "CoreAudio"].contains(&system), "{system}");
            } else {
                assert!(["ALSA", "JACK"].contains(&system), "{system}");
            }
        }
    }

    #[test]
    fn only_hardware_is_heard_unasked_and_the_sessions_own_output_is_known_by_its_name() {
        let on = |system: &str, id: &str| RenderEndpoint::new(system, id);
        let monitor = InputSource::MonitorOf("Built-in Audio".into());
        for output in [None, Some(on("JACK", "Built-in Audio")), Some(on("ALSA", "default"))] {
            assert_eq!(judge(&InputSource::Hardware, output.as_ref()), Monitoring::Heard);
            assert_eq!(judge(&InputSource::Device, output.as_ref()), Monitoring::Heard);
            assert_eq!(judge(&InputSource::Managed, output.as_ref()), Monitoring::Unknown);
        }
        assert_eq!(judge(&monitor, Some(&on("JACK", "Built-in Audio"))), Monitoring::OwnOutput);
        assert_eq!(judge(&monitor, Some(&on("jack", "built-in audio"))), Monitoring::OwnOutput, "letter case is not a difference");
        assert_eq!(judge(&monitor, Some(&on("JACK", "Headset"))), Monitoring::Unknown, "another output's monitor");
        assert_eq!(judge(&monitor, Some(&on("ALSA", "Built-in Audio"))), Monitoring::Unknown, "equal text in two systems");
        assert_eq!(judge(&monitor, None), Monitoring::Unknown);
        assert!(monitor.may_be_withheld() && InputSource::Managed.may_be_withheld());
        assert!(!InputSource::Hardware.may_be_withheld() && !InputSource::Device.may_be_withheld());
    }
}
