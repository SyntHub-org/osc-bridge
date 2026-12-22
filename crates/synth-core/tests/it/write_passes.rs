//! Between two passes the device restarts: `enter.send` goes only after the awaited identity,
//! by USB, by the Universal Identity Request or by the request of the maker.

use synth_core::{FaultKind, Identity};

use crate::common::*;

/// A write whose first pass is over.
fn between_passes(expect: serde_json::Value) -> Rig {
    let file = file(100);
    let mut rig = Rig::consented(job(&sheet(&file, block_install(expect))), &file);
    rig.ask(0, 4);
    rig.end_pass(0);
    rig.take();
    rig
}

fn loader_mismatch(rig: &Rig) {
    let fault = rig.failure();
    assert_eq!(fault.kind, FaultKind::LoaderMismatch);
    assert!(fault.written, "the first pass wrote the device");
    assert!(fault.expected.is_some() && fault.found.is_some());
}

#[test]
fn between_two_passes_the_write_asks_the_host_for_the_identity_and_sends_nothing() {
    let mut rig = between_passes(usb_expect());
    let file = file(100);
    let loader = read(&sheet(&file, block_install(usb_expect())))
        .install
        .unwrap()
        .enter
        .unwrap()
        .expect;
    assert_eq!(rig.expect, loader);
    rig.after(60_000);
    assert_eq!(rig.sent, Vec::<Vec<u8>>::new());
    rig.arrived(USB);
    assert_eq!(rig.take(), [ENTER]);
}

#[test]
fn another_usb_identity_stops_the_write_and_the_next_pass_does_not_start() {
    let mut rig = between_passes(usb_expect());
    rig.arrived(Identity::Usb {
        vendor_id: 4660,
        product_id: 1,
    });
    loader_mismatch(&rig);
    assert_eq!(rig.sent, Vec::<Vec<u8>>::new());
}

#[test]
fn a_midi_identity_is_asked_by_the_universal_request_once_the_port_is_back() {
    let mut rig = between_passes(midi_expect());
    rig.arrived(Identity::Midi);
    assert!(rig.take().contains(&IDENTITY_REQUEST.to_vec()));
    rig.receive(&[0x90, 60, 100]);
    assert!(!rig.sent.contains(&ENTER.to_vec()));
    rig.take();
    rig.receive(&identity_reply(125));
    assert_eq!(rig.take(), [ENTER]);
}

#[test]
fn a_universal_reply_of_another_maker_stops_the_write() {
    let mut rig = between_passes(midi_expect());
    rig.arrived(Identity::Midi);
    rig.take();
    rig.receive(&identity_reply(66));
    loader_mismatch(&rig);
    assert_eq!(rig.sent, Vec::<Vec<u8>>::new());
}

#[test]
fn the_request_of_the_maker_is_repeated_until_a_reply_matches_then_enter_goes() {
    const REQUEST: [u8; 4] = [0xF0, 0x7D, 32, 0xF7];
    let mut rig = between_passes(maker_expect());
    rig.arrived(Identity::Midi);
    let first = rig.take();
    assert!(first.contains(&REQUEST.to_vec()), "{first:?}");
    assert!(!first.contains(&IDENTITY_REQUEST.to_vec()));
    rig.after(10_000);
    assert!(rig.take().contains(&REQUEST.to_vec()), "no reply yet");
    // Each misses one condition: the start of the reply, then its text.
    for wrong in [b"\x02\x00\x03 BOOT".as_slice(), b"\x01\x00\x03 MAIN"] {
        rig.receive(&coded(wrong));
        rig.after(10_000);
        let again = rig.take();
        assert!(again.contains(&REQUEST.to_vec()), "{wrong:?}");
        assert!(!again.contains(&ENTER.to_vec()), "{wrong:?}");
        assert!(rig.end.is_none());
    }
    rig.receive(&coded(b"\x01\x55\x03 BOOT v1"));
    assert!(rig.take().contains(&ENTER.to_vec()));
}

#[test]
fn a_midi_steps_write_awaits_the_loader_before_its_first_step() {
    let file = text_file(10);
    let mut rig = Rig::consented(job(&sheet(&file, steps_install(steps()))), &file);
    assert_eq!(rig.sent, Vec::<Vec<u8>>::new());
    assert!(rig.expect.is_some());
    rig.arrived(USB);
    assert_eq!(rig.take(), [b"\xF0\x7D\x0110\xF7".to_vec()]);
}

#[test]
fn another_loader_before_the_first_step_is_refused_and_nothing_is_written() {
    let file = text_file(10);
    let mut rig = Rig::consented(job(&sheet(&file, steps_install(steps()))), &file);
    rig.arrived(Identity::Usb {
        vendor_id: 1,
        product_id: 2,
    });
    let fault = rig.failure();
    assert_eq!(fault.kind, FaultKind::LoaderMismatch);
    assert!(!fault.written);
    assert_eq!(rig.sent, Vec::<Vec<u8>>::new());
}
