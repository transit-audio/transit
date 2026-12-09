//! Which inputs a button configuration the ingress worker takes cuts off (#733): only the openings
//! whose own entry (buttons switch, learned transport sources) changed from the configuration the
//! worker held before. Another input attaching, detaching or reattaching, or a refused configuration
//! accepted later, cancels nothing an unchanged input offered; an input whose entry changed loses
//! what its old entry judged. Fake backend only.
use super::*;
use transit_model::{Mapping, MidiSource, SourceKind, TransportControl, TransportProfiles};

/// The learned Play button of "Keys": CC 20 on any channel.
const LEARNED_PLAY: [u8; 3] = [0xb0, 20, 127];

fn learned_play() -> TransportProfiles {
    let mut profiles = TransportProfiles::default();
    let source = MidiSource { port: "Keys".into(), channel: None, kind: SourceKind::Cc, number: 20 };
    profiles.entry("Keys".into()).or_default().set(Mapping::new(source, TransportControl::Play.target())).unwrap();
    profiles
}

fn attached(f: &Fixture) -> usize {
    f.native.inputs.iter().filter(|i| !i.closed && i.attached.is_some()).count()
}

/// Delivers `marker` from each of `keys` and waits until control took every one of them; returns
/// every button event control took meanwhile. An opening's events are taken in its offered order,
/// so whatever a port offered before its marker has been admitted or refused by then.
fn through(f: &mut Fixture, fake: &Fake, keys: &[&PortKey], marker: &[u8]) -> Vec<ButtonEvent> {
    for key in keys {
        assert!(fake.input_port(key).unwrap().deliver(0, marker));
    }
    let mut got = Vec::new();
    until(|| {
        f.tick();
        got.extend(f.native.take_buttons().1);
        keys.iter().all(|key| got.iter().any(|e| e.device == key.name && e.raw.message() == marker))
    });
    got
}

fn from(got: &[ButtonEvent], key: &PortKey) -> Vec<Vec<u8>> {
    got.iter().filter(|e| e.device == key.name).map(|e| e.raw.message().to_vec()).collect()
}

/// A refused button configuration accepted later cuts only the input whose entry it changes. Keys
/// has a learned Play (CC 20), Pads plain buttons. The learned Play is removed while the worker's
/// queue refuses every configuration, so Keys' boundary still publishes CC 20 as a transport copy:
/// a CC 20 Keys sends then was judged by the removed assignment, and Pads sends a Start meanwhile.
/// Once the configuration is accepted, Keys' entry changed and its CC 20 is refused; Pads' entry did
/// not and its Start is admitted.
#[test]
fn a_refused_configuration_accepted_later_cuts_only_the_input_whose_entry_changed() {
    let fake = Fake::default();
    let keys = fake.add_input("Keys");
    let pads = fake.add_input("Pads");
    let mut f = Fixture::new(Session::default(), fake.io());
    f.native.configure_buttons(learned_play());
    until(|| {
        f.native.sync_buttons();
        f.tick();
        attached(&f) == 2
    });
    f.native.sync_buttons();
    let got = through(&mut f, &fake, &[&keys], &LEARNED_PLAY);
    assert_eq!(from(&got, &keys), [LEARNED_PLAY.to_vec()], "the learned Play is in force");

    f.native.worker.refuse_buttons(true);
    let held = f.native.buttons.sent.clone();
    f.native.configure_buttons(TransportProfiles::default());
    assert_eq!(f.native.buttons.sent, held, "refused: the worker holds the learned Play still");
    assert!(fake.input_port(&keys).unwrap().deliver(0, &LEARNED_PLAY));
    assert!(fake.input_port(&pads).unwrap().deliver(0, &[0xfa]));
    f.tick();

    f.native.worker.refuse_buttons(false);
    f.native.sync_buttons();
    assert_ne!(f.native.buttons.sent, held, "accepted later");
    let got = through(&mut f, &fake, &[&keys, &pads], &[0xfc]);
    assert_eq!(from(&got, &pads), [vec![0xfa], vec![0xfc]], "Pads' entry is unchanged: its Start is not canceled");
    assert_eq!(from(&got, &keys), [vec![0xfc]], "Keys' entry changed: what its old entry judged is cut off");
    f.finish();
}

/// Another input attaching, detaching and reattaching under one name cancels nothing an attached,
/// unchanged input offered before the worker took the new configuration: each time Keys offers a
/// button first, then the configuration with the other input's change is taken, and the button is
/// admitted.
#[test]
fn another_input_attaching_detaching_and_reattaching_keeps_an_unchanged_inputs_buttons() {
    let fake = Fake::default();
    let keys = fake.add_input("Keys");
    let mut f = Fixture::new(Session::default(), fake.io());
    f.native.configure_buttons(TransportProfiles::default());
    until(|| {
        f.native.sync_buttons();
        f.tick();
        attached(&f) == 1
    });
    f.native.sync_buttons();
    through(&mut f, &fake, &[&keys], &[0xfc]);

    let step = |f: &mut Fixture, button: u8, change: &dyn Fn(), inputs: usize, what: &str| {
        assert!(fake.input_port(&keys).unwrap().deliver(0, &[button]));
        change();
        until(|| {
            f.tick();
            attached(f) == inputs
        });
        let before = f.native.buttons.sent.clone();
        f.native.sync_buttons();
        assert_ne!(f.native.buttons.sent, before, "{what}: the worker took a new configuration");
        let got = through(f, &fake, &[&keys], &[0xfc]);
        assert_eq!(from(&got, &keys), [vec![button], vec![0xfc]], "{what}: Keys' button offered before it is admitted");
    };
    let pads = std::cell::RefCell::new(None);
    step(&mut f, 0xfa, &|| *pads.borrow_mut() = Some(fake.add_input("Pads")), 2, "attach");
    step(&mut f, 0xfb, &|| fake.remove_input(pads.borrow().as_ref().unwrap()), 1, "detach");
    step(&mut f, 0xfa, &|| *pads.borrow_mut() = Some(fake.add_input("Pads")), 2, "reattach under the same name");
    f.finish();
}
