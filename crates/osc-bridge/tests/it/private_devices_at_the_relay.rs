//! A device of the person's `private` list stays private at the relay: before `connect` says
//! anything of a port, it recognises the port's device on the machine, from the cached drivers
//! alone, and keeps the port private when the list covers it or when it cannot tell.
//!
//! `synthub::connect::kept_private(private, drivers, test_synth, open)` gives the port names kept
//! from the service and the lines the person reads in the terminal.

use crate::common::{device05, files, temp, ConfigHome, FakeHardware, FakeRelay};
use osc_bridge::recognition::IDENTITY_REQUEST;
use osc_bridge::synthub::connect::{kept_private, Kept, TEST_SYNTH_PORT};
use std::collections::BTreeSet;

/// The identity reply of the Box, which its driver declares.
const BOX_REPLY: [u8; 17] = [0xF0, 0x7E, 0x00, 0x06, 0x02, 0x00, 0x21, 0x09, 0x01, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0xF7];
const BOX_IDENTITY: &str = r#","identity":{"reply":[240,126,0,6,2,0,33,9,1,0,1,0]}"#;
const PAD_IDENTITY: &str = r#","identity":{"usb":[{"vendor_id":4660,"product_id":22136}]}"#;

const BOX: &str = "Box:Box MIDI 1 24:0";
const OTHER: &str = "Mystery:Mystery MIDI 1 32:0";

/// A cache of drivers, each at its id: (id, name, OSC prefix, what follows `device`).
fn cache(drivers: &[(&str, &str, &str, &str)]) -> tempfile::TempDir {
    let root = temp("relay-private");
    for (id, name, prefix, body) in drivers {
        files(root.path(), &[(&format!("{id}.json"), &device05(name, prefix, body))]);
    }
    root
}

/// `acme/box` (OSC prefix `bx`, recognised by its identity reply) and `other/pad` (by USB ids).
fn box_and_pad() -> tempfile::TempDir {
    cache(&[("acme/box", "Box", "/bx", BOX_IDENTITY), ("other/pad", "Pad", "/pad", PAD_IDENTITY)])
}

fn kept(private: &[&str], drivers: &tempfile::TempDir, hardware: &FakeHardware) -> Kept {
    let private: Vec<String> = private.iter().map(|p| p.to_string()).collect();
    kept_private(&private, Some(drivers.path()), false, &hardware.opener()).unwrap()
}

fn set(ports: &[String]) -> BTreeSet<&str> {
    ports.iter().map(String::as_str).collect()
}

fn says(kept: &Kept, parts: &[&str]) -> bool {
    kept.notices.iter().any(|line| parts.iter().all(|p| line.contains(p)))
}

#[test]
fn a_port_whose_device_the_private_list_covers_is_kept_private_under_every_designation() {
    let drivers = cache(&[
        ("acme/box", "Box", "/bx", BOX_IDENTITY),
        ("acme/box.vendor.fw-2", "Box", "/bx", BOX_IDENTITY),
    ]);
    for entry in ["acme/box", "bx", "/bx", "box", "acme/box.vendor.fw-2", "acme/*"] {
        let found = kept(&[entry], &drivers, &FakeHardware::device(BOX, &BOX_REPLY));
        assert_eq!(set(&found.ports), BTreeSet::from([BOX]), "listed as {entry}: {:?}", found.notices);
    }
}

#[test]
fn a_port_whose_recognised_device_the_list_does_not_cover_is_shared_and_nothing_is_said_of_it() {
    let found = kept(&["other/pad"], &box_and_pad(), &FakeHardware::device(BOX, &BOX_REPLY));
    assert!(found.ports.is_empty(), "{:?} {:?}", found.ports, found.notices);
    assert!(!says(&found, &[BOX]), "{:?}", found.notices);
}

#[test]
fn usb_ids_are_a_strong_proof_that_shares_a_port_or_keeps_it_private() {
    let port = "Pad:Pad MIDI 1 28:0";
    let cards = " 1 [Pad            ]: USB-Audio - Pad\n                      Acme Pad at usb-0000:00:14.0-1, full speed\n";
    let mut hardware = FakeHardware::with_ports(&[port]).with_asound(cards, &[(1, "1234:5678\n")], "");
    hardware.inputs.push(port.to_string());
    assert!(kept(&["acme/box"], &box_and_pad(), &hardware).ports.is_empty(), "recognised by its USB ids, not listed");
    assert_eq!(set(&kept(&["other/pad"], &box_and_pad(), &hardware).ports), BTreeSet::from([port]));
}

#[test]
fn a_device_known_by_its_name_alone_stays_private() {
    let drivers = cache(&[("acme/mystery", "Mystery", "/mystery", ""), ("other/pad", "Pad", "/pad", PAD_IDENTITY)]);
    let mut hardware = FakeHardware::with_ports(&[OTHER]);
    hardware.inputs.push(OTHER.to_string());
    let found = kept(&["other/pad"], &drivers, &hardware);
    assert_eq!(set(&found.ports), BTreeSet::from([OTHER]), "{:?}", found.notices);
}

#[test]
fn with_no_cached_driver_every_port_stays_private() {
    let hardware = FakeHardware::device(BOX, &BOX_REPLY);
    let private = vec!["other/pad".to_string()];
    let empty = temp("relay-private-empty");
    for drivers in [Some(empty.path()), None] {
        let found = kept_private(&private, drivers, false, &hardware.opener()).unwrap();
        assert_eq!(set(&found.ports), BTreeSet::from([BOX]), "drivers {drivers:?}");
    }
}

#[test]
fn a_port_that_two_drivers_recognise_stays_private_when_the_list_covers_either() {
    let drivers = cache(&[("acme/box", "Box", "/bx", BOX_IDENTITY), ("other/clone", "Clone", "/clone", BOX_IDENTITY)]);
    for entry in ["acme/box", "other/clone"] {
        let found = kept(&[entry], &drivers, &FakeHardware::device(BOX, &BOX_REPLY));
        assert_eq!(set(&found.ports), BTreeSet::from([BOX]), "listed {entry}");
    }
}

#[test]
fn a_port_kept_private_by_doubt_is_named_with_what_to_do_to_share_it() {
    let hardware = FakeHardware::device(BOX, &BOX_REPLY).with_device(OTHER, &[0xF0, 0x7E, 0x00, 0x06, 0x02, 0x41, 0x05, 0x00, 0x05, 0x00, 0x01, 0x00, 0x00, 0x00, 0xF7]);
    let found = kept(&["other/pad"], &box_and_pad(), &hardware);
    assert_eq!(set(&found.ports), BTreeSet::from([OTHER]), "the recognised Box is shared");
    assert!(says(&found, &[OTHER, "osc-bridge privacy --public", "connect"]), "{:?}", found.notices);
    assert!(!says(&found, &["inspect"]), "a driver read by `inspect` carries no signs: {:?}", found.notices);
}

#[test]
fn an_entry_that_covers_no_cached_driver_keeps_every_port_private_and_is_named() {
    let found = kept(&["other/pad", "zeta/unknown"], &box_and_pad(), &FakeHardware::device(BOX, &BOX_REPLY));
    assert_eq!(set(&found.ports), BTreeSet::from([BOX]), "{:?}", found.notices);
    assert!(says(&found, &["zeta/unknown", "osc-bridge privacy --public"]), "{:?}", found.notices);
    assert!(!says(&found, &["inspect"]), "a driver read by `inspect` carries no signs: {:?}", found.notices);
}

#[test]
fn all_the_inputs_and_outputs_of_one_device_share_its_fate() {
    let second = "Box:Box MIDI 2 24:1";
    let mut hardware = FakeHardware::device(BOX, &BOX_REPLY);
    hardware.inputs.push(second.to_string());
    hardware.ports.push(second.to_string());
    let private = kept(&["acme/box"], &box_and_pad(), &hardware);
    assert_eq!(set(&private.ports), BTreeSet::from([BOX, second]), "the second port answers nothing");
    let shared = kept(&["other/pad"], &box_and_pad(), &hardware);
    assert!(shared.ports.is_empty(), "one strong proof recognises the device of both: {:?}", shared.ports);
}

#[test]
fn an_input_alone_of_a_private_device_is_private_too() {
    let extra = "Box:Box DIN In 24:1";
    let mut hardware = FakeHardware::device(BOX, &BOX_REPLY);
    hardware.inputs.push(extra.to_string());
    let found = kept(&["acme/box"], &box_and_pad(), &hardware);
    assert_eq!(set(&found.ports), BTreeSet::from([BOX, extra]), "{:?}", found.notices);
}

#[test]
fn recognising_sends_each_output_the_universal_identity_request_and_nothing_else() {
    let maker = r#","identity":{"request":[240,125,70,76,1,247],"reply":[240,125,70,76,2]}"#;
    let drivers = cache(&[("acme/box", "Box", "/bx", BOX_IDENTITY), ("acme/asks", "Asks", "/asks", maker)]);
    let hardware = FakeHardware::device(BOX, &BOX_REPLY).with_device(OTHER, &BOX_REPLY);
    kept(&["acme/box"], &drivers, &hardware);
    let request = IDENTITY_REQUEST.to_vec();
    assert_eq!(hardware.sent_messages(), vec![(BOX.to_string(), request.clone()), (OTHER.to_string(), request)]);
}

#[test]
fn with_no_private_list_no_port_is_kept_and_nothing_is_sent_to_a_device() {
    let hardware = FakeHardware::device(BOX, &BOX_REPLY).with_device(OTHER, &BOX_REPLY);
    let found = kept(&[], &box_and_pad(), &hardware);
    assert!(found.ports.is_empty() && found.notices.is_empty(), "{:?} {:?}", found.ports, found.notices);
    assert!(hardware.sent_messages().is_empty());
}

#[test]
fn the_test_synth_is_the_known_device_examples_test_synth() {
    let drivers = box_and_pad();
    let hardware = FakeHardware::none();
    let ask = |entry: &str, test_synth: bool| {
        kept_private(&[entry.to_string()], Some(drivers.path()), test_synth, &hardware.opener()).unwrap().ports
    };
    assert!(ask("acme/box", true).is_empty(), "announced: the list does not cover it");
    for entry in ["examples/test_synth", "test_synth", "examples/*"] {
        assert_eq!(ask(entry, true), vec![TEST_SYNTH_PORT.to_string()], "listed {entry}");
        assert!(ask(entry, false).is_empty(), "no virtual synth, no port: {entry}");
    }
    assert!(!ask("zeta/unknown", true).contains(&TEST_SYNTH_PORT.to_string()), "an uncached entry does not concern the virtual synth");
}

#[test]
fn connect_with_an_unreadable_settings_file_is_refused_naming_it_before_the_relay_is_reached() {
    let home = ConfigHome::new();
    std::fs::create_dir_all(home.settings().parent().unwrap()).unwrap();
    std::fs::write(home.settings(), "private = [ not toml").unwrap();
    let relay = FakeRelay::start();
    let refused = osc_bridge::synthub::connect::run(&relay.url, true, false, &[]);
    let reached = relay.stop();
    let error = format!("{:#}", refused.expect_err("connect refuses"));
    assert_eq!(reached, 0, "the relay was reached: {error}");
    assert!(error.contains("settings.toml"), "{error}");
}
