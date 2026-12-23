//! `BlockTransfer`: the exchange of blocks of `midi-block-request` on its own, several payloads
//! under one consent, fed with the requests of the device.

use synth_core::{BlockAnswer, BlockTransfer, ConsentId, Fault, FaultKind, MidiMessage, Payload};

use crate::common::*;

/// What a request got, when the transfer serves it, ignores it or ends a pass.
type Answered = Result<BlockAnswer, Fault>;

fn settings() -> osd::BlockRequest {
    let firmware = read(&sheet(b"x", block_install(usb_expect())));
    firmware.install.unwrap().block_request.unwrap()
}

fn payload(bytes: &[u8]) -> Payload {
    Payload {
        bytes: bytes.to_vec(),
        sha256: sha(bytes),
    }
}

/// Two payloads that differ in their bytes and their lengths.
fn two() -> (Vec<u8>, Vec<u8>) {
    (file(100), text_file(300))
}

fn start(payloads: &[&[u8]]) -> (BlockTransfer, ConsentId) {
    let payloads = payloads.iter().map(|b| payload(b)).collect();
    match BlockTransfer::start(payloads, settings()) {
        Ok(started) => started,
        Err(fault) => panic!("the transfer was refused: {fault:?}"),
    }
}

fn consented(payloads: &[&[u8]]) -> BlockTransfer {
    let (mut transfer, id) = start(payloads);
    transfer.consent(id, true);
    transfer
}

fn refused_start(payloads: Vec<Payload>) -> Fault {
    match BlockTransfer::start(payloads, settings()) {
        Ok(_) => panic!("the transfer was accepted"),
        Err(fault) => fault,
    }
}

fn ask(transfer: &mut BlockTransfer, address: u32, length: u32) -> Answered {
    transfer.receive(MidiMessage(request(address, length)))
}

/// The request is answered by the block of `payload` at its address.
fn serves(transfer: &mut BlockTransfer, payload: &[u8], address: u32, length: u32) {
    let from = address as usize;
    let wanted = response(address, &payload[from..from + length as usize]);
    match ask(transfer, address, length) {
        Ok(BlockAnswer::Block {
            message,
            address: at,
            ..
        }) => {
            assert_eq!(at, address);
            assert_eq!(message.0, wanted, "{length} bytes at address {address}");
        }
        other => panic!("no block for {length} bytes at address {address}: {other:?}"),
    }
}

/// The request that ends the pass `n` is answered; whether it was the last one.
fn end_pass(transfer: &mut BlockTransfer, n: usize) -> bool {
    match ask(transfer, PASSES[n], 8) {
        Ok(BlockAnswer::PassOver { message, last, .. }) => {
            assert_eq!(message.0, response(PASSES[n], b"success\0"));
            last
        }
        other => panic!("the pass {n} did not end: {other:?}"),
    }
}

fn assert_refused(answer: Answered) -> Fault {
    let fault = match answer {
        Err(fault) => fault,
        Ok(answer) => panic!("not refused: {answer:?}"),
    };
    assert_eq!(fault.kind, FaultKind::WriteRefused);
    fault
}

/// Nothing to send, whether the transfer ignores the request or refuses it.
fn assert_nothing_served(answer: Answered) {
    assert!(
        matches!(answer, Err(_) | Ok(BlockAnswer::Ignored)),
        "served: {answer:?}"
    );
}

#[test]
fn a_payload_whose_sum_differs_is_refused_at_the_start_whatever_its_rank() {
    let (first, second) = two();
    for wrong in 0..3 {
        let bytes = [&first, &second, &first];
        let mut payloads: Vec<Payload> = bytes.iter().map(|b| payload(b)).collect();
        let declared = sha(b"other bytes");
        payloads[wrong].sha256.clone_from(&declared);
        let fault = refused_start(payloads);
        assert_eq!(fault.kind, FaultKind::ChecksumMismatch, "payload {wrong}");
        assert!(fault.expected.unwrap().contains(&declared));
        assert!(fault.found.unwrap().contains(&sha(bytes[wrong])));
        assert!(!fault.written);
    }
}

#[test]
fn an_empty_list_of_payloads_is_refused() {
    let fault = refused_start(Vec::new());
    assert_eq!(fault.kind, FaultKind::WriteRefused);
    assert!(!fault.written);
}

#[test]
fn a_request_before_the_consent_is_refused_without_a_message() {
    let (mut transfer, _) = start(&[&file(100)]);
    for (address, length) in [(0, 4), (PASSES[0], 8)] {
        let fault = assert_refused(ask(&mut transfer, address, length));
        assert!(!fault.written);
    }
}

#[test]
fn a_refused_consent_serves_nothing_even_if_given_afterwards() {
    let (mut transfer, id) = start(&[&file(100)]);
    transfer.consent(id, false);
    assert_refused(ask(&mut transfer, 0, 4));
    transfer.consent(id, true);
    let fault = assert_refused(ask(&mut transfer, 0, 4));
    assert!(!fault.written);
}

#[test]
fn each_request_receives_its_block_and_address_and_each_pass_its_end() {
    let file = file(600);
    let mut transfer = consented(&[&file]);
    for pass in 0..2 {
        for (address, length) in [(300, 48), (0, 1), (300, 48), (599, 1), (7, 200)] {
            serves(&mut transfer, &file, address, length);
        }
        assert_eq!(end_pass(&mut transfer, pass), pass == 1, "pass {pass}");
    }
}

#[test]
fn a_foreign_or_damaged_message_is_ignored_and_the_transfer_goes_on() {
    let file = file(100);
    let mut transfer = consented(&[&file]);
    for message in [
        foreign_request(0, 4),
        damaged_request(0, 4),
        vec![0xF0, 0xF7],
        vec![0x90, 60, 100],
    ] {
        let answer = transfer.receive(MidiMessage(message));
        assert!(matches!(answer, Ok(BlockAnswer::Ignored)), "{answer:?}");
    }
    serves(&mut transfer, &file, 0, 4);
}

#[test]
fn a_request_after_the_last_pass_is_ignored_until_the_next_payload() {
    let (first, second) = two();
    let mut transfer = consented(&[&first, &second]);
    end_pass(&mut transfer, 0);
    assert!(end_pass(&mut transfer, 1));
    for (address, length) in [(0, 4), (PASSES[1], 8), (4_000_000, 4)] {
        let answer = ask(&mut transfer, address, length);
        assert!(matches!(answer, Ok(BlockAnswer::Ignored)), "{answer:?}");
    }
    transfer.next().unwrap();
    serves(&mut transfer, &second, 0, 4);
}

#[test]
fn next_serves_the_following_payload_under_the_same_consent() {
    let (first, second) = two();
    let third = file(40);
    let mut transfer = consented(&[&first, &second, &third]);
    for (n, bytes) in [&first, &second, &third].into_iter().enumerate() {
        if n > 0 {
            transfer.next().unwrap();
        }
        serves(&mut transfer, bytes, 4, 8);
        assert!(!end_pass(&mut transfer, 0), "payload {n}");
        assert!(end_pass(&mut transfer, 1), "payload {n}");
    }
}

#[test]
fn next_without_a_following_payload_is_refused() {
    let (first, second) = two();
    for payloads in [vec![&first[..]], vec![&first[..], &second[..]]] {
        let mut transfer = consented(&payloads);
        for _ in 1..payloads.len() {
            transfer.next().unwrap();
        }
        let fault = transfer.next().unwrap_err();
        assert_eq!(fault.kind, FaultKind::WriteRefused);
    }
}

#[test]
fn next_before_the_last_pass_starts_the_following_payload_at_its_first_pass() {
    let (first, second) = two();
    // Before any request, after a block, and between the two passes.
    for moment in 0..3 {
        let mut transfer = consented(&[&first, &second]);
        if moment > 0 {
            serves(&mut transfer, &first, 0, 4);
        }
        if moment > 1 {
            end_pass(&mut transfer, 0);
        }
        transfer.next().unwrap();
        // Within the second payload, outside the first.
        serves(&mut transfer, &second, 200, 48);
        assert!(!end_pass(&mut transfer, 0), "moment {moment}");
        assert!(end_pass(&mut transfer, 1), "moment {moment}");
    }
}

#[test]
fn next_before_the_consent_is_refused_and_the_first_payload_stays() {
    let (first, second) = two();
    let (mut transfer, id) = start(&[&first, &second]);
    assert_eq!(transfer.next().unwrap_err().kind, FaultKind::WriteRefused);
    transfer.consent(id, true);
    serves(&mut transfer, &first, 0, 4);
}

#[test]
fn next_after_a_refused_consent_is_refused() {
    let (first, second) = two();
    let (mut transfer, id) = start(&[&first, &second]);
    transfer.consent(id, false);
    assert_eq!(transfer.next().unwrap_err().kind, FaultKind::WriteRefused);
    assert_refused(ask(&mut transfer, 0, 4));
}

#[test]
fn transfers_of_different_payloads_have_distinct_consents() {
    let (first, second) = two();
    let (_, one) = start(&[&first]);
    let (_, other) = start(&[&second]);
    let (_, both) = start(&[&first, &second]);
    assert_ne!(one, other);
    assert_ne!(one, both);
    assert_ne!(other, both);
}

#[test]
fn the_consent_of_another_transfer_changes_nothing() {
    let (first, second) = two();
    let (_, foreign) = start(&[&second]);
    let (mut transfer, id) = start(&[&first]);
    transfer.consent(foreign, true);
    assert_refused(ask(&mut transfer, 0, 4));
    transfer.consent(foreign, false);
    transfer.consent(id, true);
    serves(&mut transfer, &first, 0, 4);
    transfer.consent(foreign, false);
    serves(&mut transfer, &first, 4, 4);
}

#[test]
fn a_request_outside_the_payload_is_refused_and_nothing_more_is_served() {
    let (first, second) = two();
    for (address, length) in [(100, 1), (99, 2), (4_000_000, 4)] {
        let mut transfer = consented(&[&first, &second]);
        let fault = assert_refused(ask(&mut transfer, address, length));
        assert!(!fault.written, "{length} bytes at address {address}");
        assert_nothing_served(ask(&mut transfer, 0, 4));
        assert_nothing_served(ask(&mut transfer, PASSES[0], 8));
        // The following payload is not served either.
        let _ = transfer.next();
        assert_nothing_served(ask(&mut transfer, 0, 4));
    }
}

#[test]
fn the_fault_of_a_request_outside_the_payload_says_something_was_written() {
    let (first, second) = two();
    // After a block.
    let mut transfer = consented(&[&first]);
    serves(&mut transfer, &first, 0, 4);
    assert!(assert_refused(ask(&mut transfer, 100, 1)).written);
    // After the end of a pass alone.
    let mut transfer = consented(&[&first]);
    end_pass(&mut transfer, 0);
    assert!(assert_refused(ask(&mut transfer, 100, 1)).written);
    // In a following payload, after a block of the previous one.
    let mut transfer = consented(&[&first, &second]);
    serves(&mut transfer, &first, 0, 4);
    transfer.next().unwrap();
    assert!(assert_refused(ask(&mut transfer, 300, 1)).written);
}
