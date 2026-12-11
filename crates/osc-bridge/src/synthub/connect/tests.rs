use super::*;

#[test]
fn the_test_synth_identifies_itself_and_echoes_what_it_receives() {
    let mut synth = TestSynth::default();
    let id = crate::recognition::parse_identity_reply(&synth.answer(&crate::recognition::IDENTITY_REQUEST).unwrap()).unwrap();
    assert_eq!((id.manufacturer, id.family, id.model, id.version), (vec![0x7D], 1, 1, [1, 0, 0, 0]));
    assert_eq!(synth.answer(&[0xB0, 74, 64]), Some(vec![0xB0, 74, 64]));
    assert_eq!(synth.answer(&[0xF8]), None);
}

#[test]
fn the_test_synth_dumps_and_takes_its_sound_like_an_edit_buffer() {
    let mut synth = TestSynth::default();
    synth.answer(&[0xB0, 74, 90]);
    assert_eq!(synth.answer(&TestSynth::DUMP_REQUEST), Some(vec![0xF0, 0x7D, 0x01, 0x20, 90, 0, 0, 40, 0, 0xF7]));
    assert_eq!(synth.answer(&[0xF0, 0x7D, 0x01, 0x20, 10, 20, 30, 40, 2, 0xF7]), None);
    assert_eq!(synth.answer(&TestSynth::DUMP_REQUEST), Some(vec![0xF0, 0x7D, 0x01, 0x20, 10, 20, 30, 40, 2, 0xF7]));
}

#[test]
fn private_ports_are_matched_by_a_fragment_of_their_name() {
    let names = ["minilogue SOUND".to_string(), "MiniLab3 MIDI".into(), "minilogue SOUND".into()];
    assert_eq!(private_port_names(names.iter(), &["MINILOGUE".into()]), ["minilogue SOUND"]);
    assert!(private_port_names(names.iter(), &[]).is_empty());
}

use crate::midi_port::PortId;

fn ids(names: &[&str]) -> Vec<PortId> { PortId::list(&names.iter().map(|s| s.to_string()).collect::<Vec<_>>()) }

#[test]
fn two_ports_of_one_name_left_as_they_were_change_nothing() {
    let ports = ids(&["USB MIDI Interface", "USB MIDI Interface", "Synth"]);
    assert!(!ports_changed(&ports, &ports.clone()));
    assert!(!ports_changed(&[], &[]));
}

#[test]
fn the_order_the_system_lists_the_ports_in_changes_nothing() {
    let a = ids(&["Synth", "Pad"]);
    let b = ids(&["Pad", "Synth"]);
    assert!(!ports_changed(&a, &b));
}

#[test]
fn a_port_unplugged_from_a_name_two_devices_carry_changes_the_set() {
    let before = ids(&["USB MIDI Interface", "USB MIDI Interface"]);
    let after = ids(&["USB MIDI Interface"]);
    assert!(ports_changed(&before, &after));
    assert!(ports_changed(&after, &before), "a port plugged in changes it too");
}

#[test]
fn a_different_device_in_place_of_another_changes_the_set() {
    assert!(ports_changed(&ids(&["Synth"]), &ids(&["Pad"])));
    assert!(ports_changed(&ids(&["Synth"]), &[]));
}

// ---- the door: pure state of the relay's confirmations ----------------------------------

use serde_json::json;

fn confirm(id: i64, messages: Vec<Vec<u8>>, gap_ms: u64) -> ServerFrame {
    let bytes = messages.iter().map(|m| m.len() as u64).sum();
    ServerFrame::Confirm { id: json!(id), port: "Out A".into(), messages, bytes, gap_ms, why: None }
}

fn sysex(n: u8) -> Vec<u8> { vec![0xF0, 0x7D, n, 0xF7] }

fn send(n: u8) -> Effect { Effect::Send { port: "Out A".into(), data: sysex(n) } }

fn reply(id: i64, accepted: bool) -> Effect { Effect::Reply { id: json!(id), accepted } }

fn asks(effects: &[Effect], id: i64) -> bool {
    matches!(effects, [Effect::Ask { id: i, .. }] if *i == json!(id))
}

fn after(t: Instant, ms: u64) -> Instant { t + Duration::from_millis(ms) }

#[test]
fn a_refused_batch_sends_nothing_and_the_service_gets_the_refusal() {
    let (mut door, t0) = (Door::default(), Instant::now());
    assert!(asks(&door.on_frame(confirm(1, vec![sysex(1), sysex(2)], 50), t0), 1));
    assert_eq!(door.on_answer(false, t0), vec![reply(1, false)]);
    assert!(door.tick(after(t0, 5000)).is_empty());
}

#[test]
fn an_accepted_batch_sends_every_message_in_order_a_gap_apart_then_the_service_gets_the_acceptance() {
    let (mut door, t0) = (Door::default(), Instant::now());
    door.on_frame(confirm(1, vec![sysex(1), sysex(2), sysex(3)], 50), t0);
    assert_eq!(door.on_answer(true, t0), vec![send(1)]);
    assert!(door.tick(after(t0, 49)).is_empty(), "the gap is not over");
    assert_eq!(door.tick(after(t0, 50)), vec![send(2)]);
    assert!(door.tick(after(t0, 99)).is_empty());
    assert_eq!(door.tick(after(t0, 100)), vec![send(3), reply(1, true)], "the answer follows the last message");
    assert!(door.tick(after(t0, 5000)).is_empty());
}

#[test]
fn a_batch_of_one_message_is_answered_as_soon_as_it_is_sent() {
    let (mut door, t0) = (Door::default(), Instant::now());
    door.on_frame(confirm(1, vec![sysex(1)], 50), t0);
    assert_eq!(door.on_answer(true, t0), vec![send(1), reply(1, true)]);
}

#[test]
fn the_gap_of_a_batch_is_bounded_to_two_seconds() {
    let (mut door, t0) = (Door::default(), Instant::now());
    door.on_frame(confirm(1, vec![sysex(1), sysex(2)], 60_000), t0);
    door.on_answer(true, t0);
    assert!(door.tick(after(t0, 1999)).is_empty());
    assert_eq!(door.tick(after(t0, 2000)), vec![send(2), reply(1, true)]);
}

#[test]
fn a_batch_with_no_gap_sends_all_its_messages_at_once() {
    let (mut door, t0) = (Door::default(), Instant::now());
    door.on_frame(confirm(1, vec![sysex(1), sysex(2), sysex(3)], 0), t0);
    let mut out = door.on_answer(true, t0);
    out.extend(door.tick(t0));
    assert_eq!(out, vec![send(1), send(2), send(3), reply(1, true)]);
}

#[test]
fn a_confirm_received_during_a_batch_is_not_asked_before_the_batch_ends_then_it_is_asked_in_turn() {
    let (mut door, t0) = (Door::default(), Instant::now());
    door.on_frame(confirm(1, vec![sysex(1), sysex(2)], 50), t0);
    door.on_answer(true, t0);
    assert!(door.on_frame(confirm(2, vec![sysex(9)], 0), after(t0, 10)).is_empty(), "held, nothing asked or sent");
    assert!(door.tick(after(t0, 20)).is_empty());
    let end = door.tick(after(t0, 50));
    assert_eq!(end[..2], [send(2), reply(1, true)], "the batch ends first");
    assert!(asks(&end[2..], 2), "then the held request is asked: {end:?}");
    assert_eq!(door.on_answer(true, after(t0, 60)), vec![send(9), reply(2, true)]);
}

#[test]
fn a_confirm_received_while_another_is_asked_waits_its_turn() {
    let (mut door, t0) = (Door::default(), Instant::now());
    assert!(asks(&door.on_frame(confirm(1, vec![sysex(1)], 0), t0), 1));
    assert!(door.on_frame(confirm(2, vec![sysex(2)], 0), t0).is_empty());
    let out = door.on_answer(false, t0);
    assert_eq!(out[0], reply(1, false));
    assert!(asks(&out[1..], 2), "{out:?}");
}

#[test]
fn the_agent_withdrawing_an_asked_request_removes_it_and_the_next_is_asked() {
    let (mut door, t0) = (Door::default(), Instant::now());
    door.on_frame(confirm(1, vec![sysex(1)], 0), t0);
    door.on_frame(confirm(2, vec![sysex(2)], 0), t0);
    let out = door.on_frame(ServerFrame::ConfirmCancel { id: json!(1) }, t0);
    assert_eq!(out[0], Effect::Withdrawn);
    assert!(asks(&out[1..], 2), "{out:?}");
}

#[test]
fn withdrawing_a_request_still_held_removes_it_without_a_word() {
    let (mut door, t0) = (Door::default(), Instant::now());
    door.on_frame(confirm(1, vec![sysex(1), sysex(2)], 50), t0);
    door.on_answer(true, t0);
    door.on_frame(confirm(2, vec![sysex(9)], 0), t0);
    assert!(door.on_frame(ServerFrame::ConfirmCancel { id: json!(2) }, t0).is_empty());
    assert_eq!(door.tick(after(t0, 50)), vec![send(2), reply(1, true)], "nothing asked afterwards");
}

#[test]
fn withdrawing_a_batch_already_accepted_does_not_stop_its_sending() {
    let (mut door, t0) = (Door::default(), Instant::now());
    door.on_frame(confirm(1, vec![sysex(1), sysex(2)], 50), t0);
    door.on_answer(true, t0);
    assert!(door.on_frame(ServerFrame::ConfirmCancel { id: json!(1) }, after(t0, 10)).is_empty());
    assert_eq!(door.tick(after(t0, 50)), vec![send(2), reply(1, true)]);
}

#[test]
fn an_ordinary_midi_out_received_during_a_batch_is_sent_at_once() {
    let (mut door, t0) = (Door::default(), Instant::now());
    door.on_frame(confirm(1, vec![sysex(1), sysex(2)], 50), t0);
    door.on_answer(true, t0);
    let out = door.on_frame(ServerFrame::MidiOut { port: "Out B".into(), data: vec![0xB0, 7, 100] }, after(t0, 10));
    assert_eq!(out, vec![Effect::Send { port: "Out B".into(), data: vec![0xB0, 7, 100] }]);
}

#[test]
fn a_midi_out_that_needs_confirmation_is_not_sent_without_it() {
    let (mut door, t0) = (Door::default(), Instant::now());
    let out = door.on_frame(ServerFrame::MidiOut { port: "Out A".into(), data: sysex(1) }, t0);
    assert!(out.iter().all(|e| !matches!(e, Effect::Send { .. })), "{out:?}");
}
