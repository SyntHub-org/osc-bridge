//! Observing the ports of a MIDI system whose ports open once: every port is opened one time for
//! the whole session, whatever is done with it (an observation, a send, a listening, the learn
//! mode's wire), and the observation keeps what it always reported.

use crate::common::port_system::FakePorts;
use osc_bridge::capture::Asound;
use osc_bridge::detect::{replay, ClientKind};
use osc_bridge::midi_port::{Hardware, Heard, Midi, PortId, Unit};
use osc_bridge::recognition::{Identity, IDENTITY_REQUEST};
use std::time::Duration;

const WAIT: Duration = Duration::from_millis(400);
const DELAY: Duration = Duration::from_millis(60);

fn reply() -> Vec<u8> {
    Identity { manufacturer: vec![0x00, 0x20, 0x6B], family: 2, model: 4, version: [1, 2, 3, 4] }.reply()
}

/// A device on one output and one input of the same name, answering the identity request.
fn one_device() -> FakePorts {
    FakePorts::new(&["Minilab3 MIDI"], &["Minilab3 MIDI"]).answering("Minilab3 MIDI", &IDENTITY_REQUEST, "Minilab3 MIDI", vec![reply()], DELAY)
}

fn hardware(ports: &FakePorts) -> Hardware {
    Hardware::over(ports.system(), Asound::default()).unwrap()
}

fn unit() -> Unit {
    Unit {
        inputs: vec!["Minilab3 MIDI".into()],
        outputs: vec!["Minilab3 MIDI".into()],
        in_indexes: vec![0],
        out_indexes: vec![0],
        usb: None,
        client_kind: ClientKind::Unknown,
        system_port: false,
    }
}

fn assert_each_port_opened_once(ports: &FakePorts) {
    assert_eq!(ports.refused_second_openings(), Vec::<String>::new());
    for (port, n) in ports.opened() {
        assert_eq!(n, 1, "{port} opened {n} times");
    }
}

#[test]
fn an_observation_opens_each_port_once_and_hears_the_identity_reply() {
    let ports = one_device();
    let mut hw = hardware(&ports);
    let capture = hw.capture(true, WAIT, &[], &[]).unwrap();
    assert_each_port_opened_once(&ports);
    assert_eq!(ports.opened().len(), 2, "the output and the input: {:?}", ports.opened());
    assert_eq!(capture.requests.len(), 1);
    let found = replay(&capture);
    assert_eq!(found.len(), 1);
    assert!(found[0].identity.is_some(), "the identity reply was not heard");
}

#[test]
fn a_scan_through_exclusive_ports_recognises_the_device() {
    let ports = one_device();
    let open = || Ok(Box::new(Hardware::over(ports.system(), Asound::default())?) as Box<dyn Midi>);
    let found = osc_bridge::detect::scan(&open, true, WAIT, &[]).unwrap();
    assert!(found.iter().any(|d| d.identity.is_some()));
    assert_each_port_opened_once(&ports);
}

#[test]
fn an_observation_without_requests_opens_nothing_twice() {
    let ports = one_device();
    let mut hw = hardware(&ports);
    let capture = hw.capture(false, WAIT, &[], &[]).unwrap();
    assert!(capture.requests.is_empty());
    assert_each_port_opened_once(&ports);
}

#[test]
fn an_observation_after_a_send_and_a_listening_succeeds_and_a_send_after_it_too() {
    let ports = one_device();
    let mut hw = hardware(&ports);
    hw.send("Minilab3 MIDI", &[vec![0xF0, 0x7D, 0x01, 0xF7]], "test").unwrap();
    assert!(hw.received(Duration::from_millis(5)).len() <= 1);
    let capture = hw.capture(true, WAIT, &[], &[]).unwrap();
    assert!(replay(&capture)[0].identity.is_some());
    hw.send("Minilab3 MIDI", &[vec![0xF0, 0x7D, 0x02, 0xF7]], "test").unwrap();
    let again = hw.capture(true, WAIT, &[], &[]).unwrap();
    assert!(replay(&again)[0].identity.is_some());
    assert_each_port_opened_once(&ports);
    assert!(ports.sent().iter().any(|(_, m)| m == &vec![0xF0, 0x7D, 0x02, 0xF7]));
}

#[test]
fn a_port_held_by_another_program_is_left_out_and_the_others_still_answer() {
    let ports = FakePorts::new(&["Wavetable Synth", "Minilab3 MIDI"], &["Minilab3 MIDI"])
        .held_by_other("Wavetable Synth", "MMSYSERR_ALLOCATED")
        .answering("Minilab3 MIDI", &IDENTITY_REQUEST, "Minilab3 MIDI", vec![reply()], DELAY);
    let mut hw = hardware(&ports);
    assert_eq!(hw.outputs(), vec!["Minilab3 MIDI".to_string()]);
    let capture = hw.capture(true, WAIT, &[], &[]).unwrap();
    assert!(capture.requests.iter().all(|r| r.port == "Minilab3 MIDI"));
    let found = replay(&capture);
    assert!(found.iter().any(|d| d.identity.is_some()));
}

#[test]
fn the_reply_of_an_input_paired_with_no_output_is_heard() {
    let ports = FakePorts::new(&["Alpha Box"], &["Alpha Box", "Zeta Pad"])
        .answering("Alpha Box", &IDENTITY_REQUEST, "Zeta Pad", vec![reply()], DELAY);
    let mut hw = hardware(&ports);
    let capture = hw.capture(true, WAIT, &[], &[]).unwrap();
    assert!(capture.received.iter().any(|r| r.port == PortId { name: "Zeta Pad".into(), rank: 0 } && r.bytes == reply()));
    assert_each_port_opened_once(&ports);
}

#[test]
fn an_input_keeps_at_most_thirty_two_sysex_replies() {
    let many: Vec<Vec<u8>> = (0..40u8).map(|i| vec![0xF0, 0x7D, i, 0xF7]).collect();
    let ports = FakePorts::new(&["Synth"], &["Synth"]).answering("Synth", &IDENTITY_REQUEST, "Synth", many, Duration::from_millis(5));
    let mut hw = hardware(&ports);
    let capture = hw.capture(true, WAIT, &[], &[]).unwrap();
    assert_eq!(capture.received.len(), 32);
}

#[test]
fn each_reply_carries_its_date_since_the_request_and_a_message_from_before_is_left_out() {
    let ports = one_device();
    let mut hw = hardware(&ports);
    ports.say("Minilab3 MIDI", &[0xF0, 0x7D, 0x55, 0xF7]);
    std::thread::sleep(Duration::from_millis(30));
    let capture = hw.capture(true, WAIT, &[], &[]).unwrap();
    assert!(capture.received.iter().all(|r| r.bytes != vec![0xF0, 0x7D, 0x55, 0xF7]), "a message from before the observation is kept");
    let heard = capture.received.iter().find(|r| r.bytes == reply()).expect("the identity reply");
    assert!(heard.ms >= 50 && heard.ms < 5000, "date {} ms", heard.ms);
}

#[test]
fn a_wire_opened_after_an_observation_opens_no_port_again() {
    let ports = one_device();
    let mut hw = hardware(&ports);
    hw.capture(true, WAIT, &[], &[]).unwrap();
    let mut wire = hw.open_wire(&unit()).unwrap();
    wire.send("Minilab3 MIDI", &IDENTITY_REQUEST);
    let heard: Vec<Heard> = wire.heard(Duration::from_millis(300));
    assert!(heard.iter().any(|h| h.msg == reply() && h.port == "Minilab3 MIDI" && h.at >= Duration::from_millis(50)));
    assert_each_port_opened_once(&ports);
}

#[test]
fn an_observation_after_a_wire_opens_no_port_again() {
    let ports = one_device();
    let mut hw = hardware(&ports);
    let mut wire = hw.open_wire(&unit()).unwrap();
    wire.send("Minilab3 MIDI", &IDENTITY_REQUEST);
    assert!(wire.heard(Duration::from_millis(300)).iter().any(|h| h.msg == reply()));
    let capture = hw.capture(true, WAIT, &[], &[]).unwrap();
    assert!(replay(&capture)[0].identity.is_some());
    assert_each_port_opened_once(&ports);
}

#[test]
fn a_wire_over_a_device_whose_port_is_held_by_another_program_names_the_port_and_its_cause() {
    for held in [("Minilab3 MIDI", "output"), ("Minilab3 MIDI", "input")] {
        let (outs, ins): (&[&str], &[&str]) = if held.1 == "output" { (&["Minilab3 MIDI"], &[]) } else { (&[], &["Minilab3 MIDI"]) };
        let ports = FakePorts::new(outs, ins).held_by_other(held.0, "MMSYSERR_ALLOCATED");
        let mut hw = hardware(&ports);
        let mut device = unit();
        if held.1 == "output" {
            device.inputs.clear();
            device.in_indexes.clear();
        } else {
            device.outputs.clear();
            device.out_indexes.clear();
        }
        let error = hw.open_wire(&device).err().expect("a held port refuses the wire").to_string();
        assert!(error.contains("Minilab3 MIDI"), "{held:?}: {error}");
        assert!(error.contains("MMSYSERR_ALLOCATED"), "{held:?}: {error}");
    }
}
