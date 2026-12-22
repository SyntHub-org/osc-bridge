//! The way back to the firmware of the maker: the file is judged by the sum of `install.revert`
//! of the installed firmware, and the sheet of the maker is played.

use serde_json::json;
use synth_core::{FaultKind, Identity, Job};

use crate::common::*;

/// The `install.revert` of an installed firmware that designates `stock`.
fn revert_to(stock: &[u8]) -> osd::StockFirmware {
    let installed = read(&sheet(
        b"installed",
        json!({"revert": {"descriptor": "example/demo-1.stock", "sha256": sha(stock)}}),
    ));
    match installed.install.unwrap().revert {
        Some(osd::Revert::Stock(stock)) => stock,
        other => panic!("no stock revert: {other:?}"),
    }
}

/// The sheet of the maker: its release is another file, and it names a start.
fn official() -> serde_json::Value {
    let mut install = block_install(usb_expect());
    install["starts_from"] = json!([{"name": "Nothing Installed"}]);
    sheet(b"another file", install)
}

fn revert(stock: &[u8], device: osd::ForDevice) -> Job {
    Job::Revert {
        official: read(&official()),
        revert: revert_to(stock),
        device,
    }
}

#[test]
fn a_revert_plays_the_sheet_of_the_maker_after_consent_without_judging_its_starts() {
    let stock = file(100);
    let mut rig = Rig::start(revert(&stock, demo_device()), &stock, HOST);
    assert_eq!(rig.sent, Vec::<Vec<u8>>::new());
    rig.answer_consent(true);
    assert_eq!(rig.take(), [ENTER]);
    assert_eq!(rig.ask(0, 4), [response(0, &stock[0..4])]);
}

#[test]
fn a_file_of_another_sum_than_the_revert_is_refused_even_when_the_sheet_publishes_it() {
    let stock = file(100);
    for other in [file(99), b"another file".to_vec()] {
        let fault = refusal(revert(&stock, demo_device()), &other, HOST);
        assert_eq!(fault.kind, FaultKind::RevertMismatch);
        assert!(!fault.written);
        assert!(fault.expected.unwrap().contains(&sha(&stock)));
    }
}

#[test]
fn a_revert_still_checks_the_device() {
    let stock = file(100);
    let fault = refusal(revert(&stock, other_device()), &stock, HOST);
    assert_eq!(fault.kind, FaultKind::DeviceNotTargeted);
}

#[test]
fn a_revert_still_checks_the_identity_of_the_loader() {
    let stock = file(100);
    let mut rig = Rig::consented(revert(&stock, demo_device()), &stock);
    rig.end_pass(0);
    rig.arrived(Identity::Usb {
        vendor_id: 1,
        product_id: 2,
    });
    assert_eq!(rig.failure().kind, FaultKind::LoaderMismatch);
}
