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
