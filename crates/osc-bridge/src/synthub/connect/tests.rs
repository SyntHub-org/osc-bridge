use super::*;

#[test]
fn the_test_synth_identifies_itself_and_echoes_what_it_receives() {
    let mut synth = TestSynth::default();
    let id = crate::recognition::parse_identity_reply(
        &synth.answer(&crate::recognition::IDENTITY_REQUEST).unwrap(),
    )
    .unwrap();
    assert_eq!(
        (id.manufacturer, id.family, id.model, id.version),
        (vec![0x7D], 1, 1, [1, 0, 0, 0])
    );
    assert_eq!(synth.answer(&[0xB0, 74, 64]), Some(vec![0xB0, 74, 64]));
    assert_eq!(synth.answer(&[0xF8]), None);
}

#[test]
fn the_test_synth_dumps_and_takes_its_sound_like_an_edit_buffer() {
    let mut synth = TestSynth::default();
    synth.answer(&[0xB0, 74, 90]);
    assert_eq!(
        synth.answer(&TestSynth::DUMP_REQUEST),
        Some(vec![0xF0, 0x7D, 0x01, 0x20, 90, 0, 0, 40, 0, 0xF7])
    );
    assert_eq!(
        synth.answer(&[0xF0, 0x7D, 0x01, 0x20, 10, 20, 30, 40, 2, 0xF7]),
        None
    );
    assert_eq!(
        synth.answer(&TestSynth::DUMP_REQUEST),
        Some(vec![0xF0, 0x7D, 0x01, 0x20, 10, 20, 30, 40, 2, 0xF7])
    );
}

#[test]
fn private_ports_are_matched_by_a_fragment_of_their_name() {
    let names = [
        "minilogue SOUND".to_string(),
        "MiniLab3 MIDI".into(),
        "minilogue SOUND".into(),
    ];
    assert_eq!(
        private_port_names(names.iter(), &["MINILOGUE".into()]),
        ["minilogue SOUND"]
    );
    assert!(private_port_names(names.iter(), &[]).is_empty());
}

use crate::midi_port::PortId;

fn ids(names: &[&str]) -> Vec<PortId> {
    PortId::list(&names.iter().map(|s| s.to_string()).collect::<Vec<_>>())
}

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
    assert!(
        ports_changed(&after, &before),
        "a port plugged in changes it too"
    );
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
    ServerFrame::Confirm {
        id: json!(id),
        port: "Out A".into(),
        messages,
        bytes,
        gap_ms,
        why: None,
    }
}

fn sysex(n: u8) -> Vec<u8> {
    vec![0xF0, 0x7D, n, 0xF7]
}

fn send(n: u8) -> Effect {
    Effect::Send {
        port: "Out A".into(),
        data: sysex(n),
    }
}

fn reply(id: i64, accepted: bool) -> Effect {
    Effect::Reply {
        id: json!(id),
        accepted,
    }
}

fn names(n: &[&str]) -> Vec<String> {
    n.iter().map(|s| s.to_string()).collect()
}

/// A door with no private port that has told the service of the outputs "Out A" and "Out B".
fn door() -> Door {
    let mut door = Door::new(true, &[]);
    door.announce(&names(&["Out A", "Out B"]), &names(&["In A"]));
    door
}

fn asks(effects: &[Effect], id: i64) -> bool {
    matches!(effects, [Effect::Ask { id: i, .. }] if *i == json!(id))
}

fn after(t: Instant, ms: u64) -> Instant {
    t + Duration::from_millis(ms)
}

#[test]
fn a_refused_batch_sends_nothing_and_the_service_gets_the_refusal() {
    let (mut door, t0) = (door(), Instant::now());
    assert!(asks(
        &door.on_frame(confirm(1, vec![sysex(1), sysex(2)], 50), t0),
        1
    ));
    assert_eq!(door.on_answer(false, t0), vec![reply(1, false)]);
    assert!(door.tick(after(t0, 5000)).is_empty());
}

#[test]
fn an_accepted_batch_sends_every_message_in_order_a_gap_apart_then_the_service_gets_the_acceptance()
{
    let (mut door, t0) = (door(), Instant::now());
    door.on_frame(confirm(1, vec![sysex(1), sysex(2), sysex(3)], 50), t0);
    assert_eq!(door.on_answer(true, t0), vec![send(1)]);
    assert!(door.tick(after(t0, 49)).is_empty(), "the gap is not over");
    assert_eq!(door.tick(after(t0, 50)), vec![send(2)]);
    assert!(door.tick(after(t0, 99)).is_empty());
    assert_eq!(
        door.tick(after(t0, 100)),
        vec![send(3), reply(1, true)],
        "the answer follows the last message"
    );
    assert!(door.tick(after(t0, 5000)).is_empty());
}

#[test]
fn a_batch_of_one_message_is_answered_as_soon_as_it_is_sent() {
    let (mut door, t0) = (door(), Instant::now());
    door.on_frame(confirm(1, vec![sysex(1)], 50), t0);
    assert_eq!(door.on_answer(true, t0), vec![send(1), reply(1, true)]);
}

#[test]
fn the_gap_of_a_batch_is_bounded_to_two_seconds() {
    let (mut door, t0) = (door(), Instant::now());
    door.on_frame(confirm(1, vec![sysex(1), sysex(2)], 60_000), t0);
    door.on_answer(true, t0);
    assert!(door.tick(after(t0, 1999)).is_empty());
    assert_eq!(door.tick(after(t0, 2000)), vec![send(2), reply(1, true)]);
}

#[test]
fn a_batch_with_no_gap_sends_all_its_messages_at_once() {
    let (mut door, t0) = (door(), Instant::now());
    door.on_frame(confirm(1, vec![sysex(1), sysex(2), sysex(3)], 0), t0);
    let mut out = door.on_answer(true, t0);
    out.extend(door.tick(t0));
    assert_eq!(out, vec![send(1), send(2), send(3), reply(1, true)]);
}

#[test]
fn a_confirm_received_during_a_batch_is_not_asked_before_the_batch_ends_then_it_is_asked_in_turn() {
    let (mut door, t0) = (door(), Instant::now());
    door.on_frame(confirm(1, vec![sysex(1), sysex(2)], 50), t0);
    door.on_answer(true, t0);
    assert!(
        door.on_frame(confirm(2, vec![sysex(9)], 0), after(t0, 10))
            .is_empty(),
        "held, nothing asked or sent"
    );
    assert!(door.tick(after(t0, 20)).is_empty());
    let end = door.tick(after(t0, 50));
    assert_eq!(end[..2], [send(2), reply(1, true)], "the batch ends first");
    assert!(
        asks(&end[2..], 2),
        "then the held request is asked: {end:?}"
    );
    assert_eq!(
        door.on_answer(true, after(t0, 60)),
        vec![send(9), reply(2, true)]
    );
}

#[test]
fn a_confirm_received_while_another_is_asked_waits_its_turn() {
    let (mut door, t0) = (door(), Instant::now());
    assert!(asks(&door.on_frame(confirm(1, vec![sysex(1)], 0), t0), 1));
    assert!(door.on_frame(confirm(2, vec![sysex(2)], 0), t0).is_empty());
    let out = door.on_answer(false, t0);
    assert_eq!(out[0], reply(1, false));
    assert!(asks(&out[1..], 2), "{out:?}");
}

#[test]
fn the_agent_withdrawing_an_asked_request_removes_it_and_the_next_is_asked() {
    let (mut door, t0) = (door(), Instant::now());
    door.on_frame(confirm(1, vec![sysex(1)], 0), t0);
    door.on_frame(confirm(2, vec![sysex(2)], 0), t0);
    let out = door.on_frame(ServerFrame::ConfirmCancel { id: json!(1) }, t0);
    assert_eq!(out[0], Effect::Withdrawn);
    assert!(asks(&out[1..], 2), "{out:?}");
}

#[test]
fn withdrawing_a_request_still_held_removes_it_without_a_word() {
    let (mut door, t0) = (door(), Instant::now());
    door.on_frame(confirm(1, vec![sysex(1), sysex(2)], 50), t0);
    door.on_answer(true, t0);
    door.on_frame(confirm(2, vec![sysex(9)], 0), t0);
    assert!(door
        .on_frame(ServerFrame::ConfirmCancel { id: json!(2) }, t0)
        .is_empty());
    assert_eq!(
        door.tick(after(t0, 50)),
        vec![send(2), reply(1, true)],
        "nothing asked afterwards"
    );
}

#[test]
fn withdrawing_a_batch_already_accepted_does_not_stop_its_sending() {
    let (mut door, t0) = (door(), Instant::now());
    door.on_frame(confirm(1, vec![sysex(1), sysex(2)], 50), t0);
    door.on_answer(true, t0);
    assert!(door
        .on_frame(ServerFrame::ConfirmCancel { id: json!(1) }, after(t0, 10))
        .is_empty());
    assert_eq!(door.tick(after(t0, 50)), vec![send(2), reply(1, true)]);
}

#[test]
fn an_ordinary_midi_out_received_during_a_batch_is_sent_at_once() {
    let (mut door, t0) = (door(), Instant::now());
    door.on_frame(confirm(1, vec![sysex(1), sysex(2)], 50), t0);
    door.on_answer(true, t0);
    let out = door.on_frame(
        ServerFrame::MidiOut {
            port: "Out B".into(),
            data: vec![0xB0, 7, 100],
        },
        after(t0, 10),
    );
    assert_eq!(
        out,
        vec![Effect::Send {
            port: "Out B".into(),
            data: vec![0xB0, 7, 100]
        }]
    );
}

#[test]
fn a_midi_out_that_needs_confirmation_is_not_sent_without_it() {
    let (mut door, t0) = (door(), Instant::now());
    let out = door.on_frame(
        ServerFrame::MidiOut {
            port: "Out A".into(),
            data: sysex(1),
        },
        t0,
    );
    assert!(
        out.iter().all(|e| !matches!(e, Effect::Send { .. })),
        "{out:?}"
    );
}

// ---- a port kept private, or not announced, never reaches the service nor is reached ------

/// The names of the two ports of a device kept private by the fragment "secret".
const SECRET: &str = "My Secret Synth MIDI 1";
const OTHER_SECRET: &str = "secret pad";

fn private_door(outputs: &[&str], inputs: &[&str]) -> (Door, Vec<serde_json::Value>) {
    let mut door = Door::new(true, &names(&["SECRET"]));
    let frames = door.announce(&names(outputs), &names(inputs));
    (door, frames)
}

fn assert_names_no_private_port(frames: &[serde_json::Value]) {
    for frame in frames {
        assert!(
            !frame.to_string().to_lowercase().contains("secret"),
            "a private port reaches the service: {frame}"
        );
    }
}

fn midi_out(port: &str) -> ServerFrame {
    ServerFrame::MidiOut {
        port: port.into(),
        data: vec![0xB0, 7, 100],
    }
}

fn confirm_on(port: &str, id: i64) -> ServerFrame {
    ServerFrame::Confirm {
        id: json!(id),
        port: port.into(),
        messages: vec![sysex(1)],
        bytes: 4,
        gap_ms: 0,
        why: None,
    }
}

/// Nothing sent to a device, nothing asked of the person.
fn assert_neither_sent_nor_asked(effects: &[Effect]) {
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::Send { .. } | Effect::Ask { .. })),
        "{effects:?}"
    );
}

fn assert_refused(effects: &[Effect], id: i64) {
    assert_neither_sent_nor_asked(effects);
    let replies: Vec<&Effect> = effects
        .iter()
        .filter(|e| matches!(e, Effect::Reply { .. }))
        .collect();
    assert_eq!(replies, [&reply(id, false)], "{effects:?}");
}

#[test]
fn the_frames_announcing_the_ports_name_the_shared_ones_only() {
    let (_, frames) = private_door(&["Out A", SECRET, OTHER_SECRET, "Out B"], &[SECRET, "In A"]);
    assert_eq!(
        frames,
        [
            json!({ "type": "ports", "outputs": ["Out A", "Out B"], "inputs": ["In A"] }),
            json!({ "type": "share", "enabled": true }),
        ]
    );
}

#[test]
fn a_door_whose_ports_are_all_private_announces_empty_lists() {
    let mut door = Door::new(false, &names(&["secret"]));
    assert_eq!(
        door.announce(&names(&[SECRET]), &names(&[OTHER_SECRET])),
        [
            json!({ "type": "ports", "outputs": [], "inputs": [] }),
            json!({ "type": "share", "enabled": false }),
        ]
    );
}

#[test]
fn a_message_from_a_private_port_is_not_sent_to_the_service_and_one_from_a_shared_port_is() {
    let (door, _) = private_door(&["Out A"], &["In A", SECRET]);
    assert_eq!(door.midi_in(SECRET, &[0x90, 60, 100]), None);
    assert_eq!(door.midi_in(SECRET, &sysex(1)), None);
    assert_eq!(
        door.midi_in("In A", &[0x90, 60, 100]),
        Some(json!({ "type": "midi_in", "port": "In A", "data": [144, 60, 100] }))
    );
}

#[test]
fn a_private_port_plugged_in_after_the_start_is_private_from_its_first_message() {
    let (mut door, _) = private_door(&["Out A"], &["In A"]);
    assert_eq!(
        door.midi_in(SECRET, &[0x90, 60, 100]),
        None,
        "heard before the ports are announced again"
    );
    let frames = door.announce(&names(&["Out A", SECRET]), &names(&["In A", SECRET]));
    assert_names_no_private_port(&frames);
    assert_eq!(
        frames[0],
        json!({ "type": "ports", "outputs": ["Out A"], "inputs": ["In A"] })
    );
    assert_eq!(door.midi_in(SECRET, &[0x90, 60, 100]), None);
    assert_neither_sent_nor_asked(&door.on_frame(midi_out(SECRET), Instant::now()));
}

#[test]
fn a_midi_out_naming_a_private_or_unplugged_port_sends_nothing_and_asks_nothing() {
    for port in [SECRET, "Never Plugged", "In A", ""] {
        let (mut door, _) = private_door(&["Out A", SECRET], &["In A"]);
        let effects = door.on_frame(midi_out(port), Instant::now());
        assert_neither_sent_nor_asked(&effects);
    }
}

#[test]
fn a_confirm_naming_a_private_or_unplugged_port_is_refused_without_asking() {
    for port in [SECRET, "Never Plugged", "In A", ""] {
        let (mut door, t0) = (
            private_door(&["Out A", SECRET], &["In A"]).0,
            Instant::now(),
        );
        assert_refused(&door.on_frame(confirm_on(port, 7), t0), 7);
        assert!(
            door.on_answer(true, t0).is_empty(),
            "{port:?}: a late yes plays nothing"
        );
        assert!(door.tick(after(t0, 5000)).is_empty(), "{port:?}");
    }
}

#[test]
fn the_service_cannot_tell_a_private_port_from_an_unplugged_one() {
    let (mut private, _) = private_door(&["Out A", SECRET], &[]);
    let (mut absent, _) = private_door(&["Out A"], &[]);
    let t0 = Instant::now();
    assert_eq!(
        private.on_frame(confirm_on(SECRET, 7), t0),
        absent.on_frame(confirm_on(SECRET, 7), t0)
    );
}

#[test]
fn a_port_unplugged_since_the_last_announcement_is_refused() {
    let mut door = door();
    door.announce(&names(&["Out A"]), &[]);
    let t0 = Instant::now();
    assert_neither_sent_nor_asked(&door.on_frame(midi_out("Out B"), t0));
    assert_refused(&door.on_frame(confirm_on("Out B", 3), t0), 3);
}

#[test]
fn a_confirm_for_a_private_port_is_refused_at_once_while_another_request_is_asked() {
    let (mut door, _) = private_door(&["Out A", SECRET], &[]);
    let t0 = Instant::now();
    assert!(asks(&door.on_frame(confirm(1, vec![sysex(1)], 0), t0), 1));
    assert_refused(&door.on_frame(confirm_on(SECRET, 2), t0), 2);
    assert_eq!(
        door.on_answer(true, t0),
        vec![send(1), reply(1, true)],
        "nothing asked for the refused one"
    );
}

#[test]
fn a_shared_port_is_played_and_asked_as_before_beside_a_private_one() {
    let (mut door, _) = private_door(&["Out A", SECRET], &[]);
    let t0 = Instant::now();
    assert_eq!(
        door.on_frame(midi_out("Out A"), t0),
        vec![Effect::Send {
            port: "Out A".into(),
            data: vec![0xB0, 7, 100]
        }]
    );
    assert!(asks(&door.on_frame(confirm(1, vec![sysex(1)], 0), t0), 1));
}

// ---- ports kept private by the private list or by doubt ---------------------------------

fn frames_text(frames: &[serde_json::Value]) -> String {
    frames.iter().map(|f| f.to_string()).collect()
}

#[test]
fn a_port_kept_private_is_named_in_no_frame_and_none_of_its_messages_leaves() {
    let mut door = Door::new(true, &[]);
    door.keep_private(&names(&["Secret Out", "Secret In"]));
    let frames = frames_text(&door.announce(
        &names(&["Secret Out", "Out A"]),
        &names(&["Secret In", "In A"]),
    ));
    assert!(
        frames.contains("Out A") && frames.contains("In A"),
        "{frames}"
    );
    assert!(!frames.contains("Secret"), "{frames}");
    assert_eq!(door.midi_in("Secret In", &[0x90, 60, 1]), None);
    assert!(door.midi_in("In A", &[0x90, 60, 1]).is_some());
}

#[test]
fn a_request_naming_a_port_kept_private_sends_nothing_asks_nothing_and_a_confirm_is_refused() {
    let mut door = Door::new(true, &[]);
    door.keep_private(&names(&["Out A"]));
    door.announce(&names(&["Out A", "Out B"]), &[]);
    let t0 = Instant::now();
    let note = vec![0x90, 60, 1];
    assert_eq!(
        door.on_frame(
            ServerFrame::MidiOut {
                port: "Out A".into(),
                data: note.clone()
            },
            t0
        ),
        vec![Effect::NoOutput {
            port: "Out A".into(),
            data: note
        }]
    );
    assert_eq!(
        door.on_frame(confirm(1, vec![sysex(1)], 0), t0),
        vec![reply(1, false)]
    );
    assert!(!door.asked());
}

#[test]
fn a_port_is_kept_private_by_its_whole_name_and_not_by_a_part_of_it() {
    let mut door = Door::new(true, &[]);
    door.keep_private(&names(&["Synth"]));
    let frames = frames_text(&door.announce(&names(&["Synth", "Synth 2"]), &[]));
    assert!(frames.contains("Synth 2"), "{frames}");
    assert!(door.midi_in("Synth 2", &[0x90, 60, 1]).is_some());
}

#[test]
fn two_ports_of_one_name_are_both_kept_private() {
    let mut door = Door::new(true, &[]);
    door.keep_private(&names(&["Same"]));
    let frames = frames_text(&door.announce(&names(&["Same", "Same"]), &names(&["Same", "Same"])));
    assert!(!frames.contains("Same"), "{frames}");
}

#[test]
fn what_a_new_recognition_keeps_replaces_what_the_one_before_kept() {
    let mut door = Door::new(true, &[]);
    door.keep_private(&names(&["Out A"]));
    door.announce(&names(&["Out A", "Out B"]), &[]);
    door.keep_private(&names(&["Out B"]));
    let frames = frames_text(&door.announce(&names(&["Out A", "Out B"]), &[]));
    assert!(
        frames.contains("Out A") && !frames.contains("Out B"),
        "{frames}"
    );
}

#[test]
fn the_private_port_fragments_still_apply_beside_the_ports_kept_private() {
    let mut door = Door::new(true, &names(&["test"]));
    door.keep_private(&names(&["Out A"]));
    let frames = frames_text(&door.announce(&names(&["Out A", "Test Synth", "Out B"]), &[]));
    assert!(
        frames.contains("Out B") && !frames.contains("Out A") && !frames.contains("Test Synth"),
        "{frames}"
    );
    door.keep_private(&[]);
    let frames = frames_text(&door.announce(&names(&["Out A", "Test Synth"]), &[]));
    assert!(
        frames.contains("Out A") && !frames.contains("Test Synth"),
        "{frames}"
    );
}

#[test]
fn a_waiting_confirm_for_a_port_the_new_announcement_keeps_private_is_refused_and_not_asked() {
    let (mut door, t0) = (door(), Instant::now());
    assert!(asks(&door.on_frame(confirm(1, vec![sysex(1)], 0), t0), 1));
    let waiting = ServerFrame::Confirm {
        id: json!(2),
        port: "Out B".into(),
        messages: vec![sysex(2)],
        bytes: 4,
        gap_ms: 0,
        why: None,
    };
    assert!(door.on_frame(waiting, t0).is_empty());
    door.keep_private(&names(&["Out B"]));
    door.announce(&names(&["Out A", "Out B"]), &[]);
    assert_eq!(
        door.on_answer(false, t0),
        vec![reply(1, false), reply(2, false)]
    );
}

#[test]
fn a_yes_to_a_question_whose_port_became_private_while_it_waited_sends_nothing() {
    let (mut door, t0) = (door(), Instant::now());
    let asked = ServerFrame::Confirm {
        id: json!(1),
        port: "Out B".into(),
        messages: vec![sysex(1)],
        bytes: 4,
        gap_ms: 0,
        why: None,
    };
    assert!(asks(&door.on_frame(asked, t0), 1));
    door.keep_private(&names(&["Out B"]));
    door.announce(&names(&["Out A", "Out B"]), &[]);
    assert_eq!(door.on_answer(true, t0), vec![reply(1, false)]);
    assert_eq!(door.tick(after(t0, 5000)), Vec::<Effect>::new());
}

// ---- the service asks whether the door is ready -------------------------------------------

fn listen(id: u64) -> ServerFrame {
    ServerFrame::Listen { opened: Some(id) }
}

fn ready(outputs: &[&str], inputs: &[&str], id: u64) -> Effect {
    Effect::Ready {
        frame: json!({ "type": "ports", "outputs": outputs, "inputs": inputs, "ready": id }),
    }
}

#[test]
fn an_opening_listen_is_answered_with_the_ports_last_announced_and_its_number() {
    let (mut door, t0) = (door(), Instant::now());
    assert_eq!(
        door.on_frame(listen(1), t0),
        vec![ready(&["Out A", "Out B"], &["In A"], 1)]
    );
    assert_eq!(
        door.on_frame(listen(2), t0),
        vec![ready(&["Out A", "Out B"], &["In A"], 2)],
        "each opening is answered"
    );
}

#[test]
fn the_answer_to_a_listen_names_no_private_port() {
    let mut door = Door::new(true, &names(&["SECRET"]));
    door.keep_private(&names(&["Kept Out", "Kept In"]));
    door.announce(
        &names(&["Out A", SECRET, "Kept Out"]),
        &names(&[OTHER_SECRET, "In A", "Kept In"]),
    );
    assert_eq!(
        door.on_frame(listen(3), Instant::now()),
        vec![ready(&["Out A"], &["In A"], 3)]
    );
}

#[test]
fn a_listen_is_answered_during_a_batch_which_goes_on_unchanged() {
    let (mut door, t0) = (door(), Instant::now());
    door.on_frame(confirm(1, vec![sysex(1), sysex(2)], 50), t0);
    door.on_answer(true, t0);
    assert_eq!(
        door.on_frame(listen(4), after(t0, 10)),
        vec![ready(&["Out A", "Out B"], &["In A"], 4)]
    );
    assert!(
        door.tick(after(t0, 49)).is_empty(),
        "the gap is not shortened"
    );
    assert_eq!(door.tick(after(t0, 50)), vec![send(2), reply(1, true)]);
}

#[test]
fn a_listen_is_answered_while_the_person_is_asked_and_the_question_stays() {
    let (mut door, t0) = (door(), Instant::now());
    door.on_frame(confirm(1, vec![sysex(1)], 0), t0);
    door.on_frame(confirm(2, vec![sysex(2)], 0), t0);
    assert_eq!(
        door.on_frame(listen(5), t0),
        vec![ready(&["Out A", "Out B"], &["In A"], 5)]
    );
    assert!(door.asked());
    let out = door.on_answer(true, t0);
    assert_eq!(out[..2], [send(1), reply(1, true)]);
    assert!(asks(&out[2..], 2), "{out:?}");
}

#[test]
fn a_closing_listen_is_answered_by_nothing_and_sends_nothing_to_a_device() {
    let (mut door, t0) = (door(), Instant::now());
    assert!(door
        .on_frame(ServerFrame::Listen { opened: None }, t0)
        .is_empty());
    door.on_frame(confirm(1, vec![sysex(1), sysex(2)], 50), t0);
    door.on_answer(true, t0);
    assert!(door
        .on_frame(ServerFrame::Listen { opened: None }, after(t0, 10))
        .is_empty());
    assert_eq!(door.tick(after(t0, 50)), vec![send(2), reply(1, true)]);
}

#[test]
fn a_listen_read_after_a_change_of_ports_gets_the_new_ones_and_the_announcement_carries_no_ready() {
    let (mut door, t0) = (door(), Instant::now());
    door.on_frame(listen(1), t0);
    let frames = door.announce(&names(&["Out C"]), &names(&["In C"]));
    assert_eq!(
        frames[0],
        json!({ "type": "ports", "outputs": ["Out C"], "inputs": ["In C"] })
    );
    assert_eq!(
        door.on_frame(listen(2), t0),
        vec![ready(&["Out C"], &["In C"], 2)]
    );
}

// ---- the person's terminal ---------------------------------------------------------------

/// Every answer `answers_from` reads of `typed`, up to the closed terminal.
fn read_answers(typed: &'static [u8]) -> Vec<String> {
    let answers = answers_from(typed);
    let mut read = Vec::new();
    while let Some(line) = answers
        .recv_timeout(Duration::from_secs(20))
        .expect("an answer, or the terminal closed")
    {
        read.push(line);
    }
    read
}

#[test]
fn an_answer_typed_after_a_line_that_is_not_utf_8_is_still_read() {
    for typed in [&b"\xff\xfe\ny\n"[..], b"caf\xe9\ny\n", b"\xff\n\xff\ny\n"] {
        let read = read_answers(typed);
        assert_eq!(
            read.last().map(String::as_str),
            Some("y"),
            "{typed:?}: {read:?}"
        );
    }
}

#[test]
fn a_line_that_is_not_utf_8_accepts_nothing() {
    for typed in [&b"y\xff\nn\n"[..], b"\xffa\nn\n", b"always\xfe\nn\n"] {
        let read = read_answers(typed);
        assert_eq!(
            read.last().map(String::as_str),
            Some("n"),
            "{typed:?}: {read:?}"
        );
        let accepting = read
            .iter()
            .map(|l| l.trim().to_lowercase())
            .any(|l| matches!(l.as_str(), "y" | "yes" | "a" | "always"));
        assert!(!accepting, "{typed:?}: {read:?}");
    }
}
