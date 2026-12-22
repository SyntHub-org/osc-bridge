//! What refuses a write before any message: the sum of the file, the device, the identity the
//! host cannot read, the firmware it starts from.

use serde_json::{json, Value};
use synth_core::{Fault, FaultKind, Job, StartingFirmware};

use crate::common::*;

fn starting(doc: &Value, installed: StartingFirmware) -> Job {
    Job::Firmware {
        firmware: read(doc),
        device: demo_device(),
        installed,
    }
}

fn from(file: &[u8], points: Value) -> Value {
    let mut install = block_install(usb_expect());
    install["starts_from"] = points;
    sheet(file, install)
}

fn refused_starting(doc: &Value, file: &[u8], installed: StartingFirmware) -> Fault {
    let fault = refusal(starting(doc, installed), file, HOST);
    assert_eq!(fault.kind, FaultKind::StartingFirmwareMismatch);
    assert!(!fault.written);
    fault
}

#[test]
fn a_file_of_another_sum_than_the_published_one_is_refused_giving_both() {
    let (published, other) = (file(100), file(101));
    let doc = sheet(&published, block_install(usb_expect()));
    let fault = refusal(job(&doc), &other, HOST);
    assert_eq!(fault.kind, FaultKind::ChecksumMismatch);
    assert!(!fault.written);
    assert!(fault.expected.unwrap().contains(&sha(&published)));
    assert!(fault.found.unwrap().contains(&sha(&other)));
}

#[test]
fn a_file_of_a_package_of_the_sheet_is_written() {
    let (published, packaged) = (file(100), file(101));
    let mut doc = sheet(&published, block_install(usb_expect()));
    doc["packages"] = json!([{"url": "https://example.org/p.bin", "sha256": sha(&packaged)}]);
    Rig::consented(job(&doc), &packaged);
}

#[test]
fn a_device_that_no_target_names_is_refused() {
    let file = file(100);
    let doc = sheet(&file, block_install(usb_expect()));
    let job = Job::Firmware {
        firmware: read(&doc),
        device: other_device(),
        installed: running("Stock", "1.0"),
    };
    let fault = refusal(job, &file, HOST);
    assert_eq!(fault.kind, FaultKind::DeviceNotTargeted);
    assert!(!fault.written);
    assert!(fault.found.unwrap().contains("Other-9"));
}

#[test]
fn a_sheet_that_awaits_a_usb_identity_is_refused_on_a_host_that_cannot_read_one() {
    let file = file(100);
    let doc = sheet(&file, block_install(usb_expect()));
    let fault = refusal(job(&doc), &file, BLIND_HOST);
    assert_eq!(fault.kind, FaultKind::UsbIdentityUnreadable);
    assert!(!fault.written);
}

#[test]
fn a_sheet_that_awaits_a_midi_identity_is_written_by_a_host_that_cannot_read_usb() {
    let file = file(100);
    let doc = sheet(&file, block_install(midi_expect()));
    let mut rig = Rig::start(job(&doc), &file, BLIND_HOST);
    rig.answer_consent(true);
    assert_eq!(rig.take(), [ENTER]);
}

#[test]
fn a_starting_firmware_the_sheet_does_not_admit_is_refused_giving_the_expected_and_the_found() {
    let file = file(100);
    let doc = from(
        &file,
        json!([{"name": "Stock", "versions": ["1.0"]}, {"name": "Felucca"}]),
    );
    for (name, version) in [("Other", "1.0"), ("Stock", "1.1")] {
        let fault = refused_starting(&doc, &file, running(name, version));
        let expected = fault.expected.unwrap();
        assert!(
            expected.contains("Stock") && expected.contains("Felucca"),
            "{expected}"
        );
        let found = fault.found.unwrap();
        assert!(found.contains(name) && found.contains(version), "{found}");
    }
}

#[test]
fn an_unreadable_starting_firmware_is_refused_when_the_sheet_names_its_starts() {
    let file = file(100);
    let doc = from(&file, json!([{"name": "Stock"}]));
    let fault = refused_starting(&doc, &file, StartingFirmware::Unreadable);
    assert!(fault.expected.unwrap().contains("Stock"));
}

#[test]
fn an_admitted_starting_firmware_is_written_whichever_point_admits_it() {
    let file = file(100);
    let doc = from(
        &file,
        json!([{"name": "Stock", "versions": {"min": "1.2", "max": "1.4"}}, {"name": "Felucca"}]),
    );
    for (name, version) in [("Stock", "1.3"), ("Stock", "1.4"), ("Felucca", "9.0")] {
        let mut rig = Rig::consented(starting(&doc, running(name, version)), &file);
        assert_eq!(rig.take(), [ENTER], "{name} {version}");
    }
    refused_starting(&doc, &file, running("Stock", "1.5"));
}

#[test]
fn the_starts_of_a_package_replace_those_of_the_install_for_its_file() {
    let (published, packaged) = (file(100), file(101));
    let mut doc = from(&published, json!([{"name": "Stock"}]));
    doc["packages"] = json!([{"url": "https://example.org/p.bin", "sha256": sha(&packaged),
                              "starts_from": [{"name": "Felucca"}]}]);
    Rig::consented(starting(&doc, running("Felucca", "1.0")), &packaged);
    refused_starting(&doc, &packaged, running("Stock", "1.0"));
    refused_starting(&doc, &published, running("Felucca", "1.0"));
}

#[test]
fn a_sheet_without_starts_judges_no_starting_firmware() {
    let file = file(100);
    let doc = sheet(&file, block_install(usb_expect()));
    for installed in [running("Anything", "0.1"), StartingFirmware::Unreadable] {
        let mut rig = Rig::consented(starting(&doc, installed), &file);
        assert_eq!(rig.take(), [ENTER]);
    }
}
