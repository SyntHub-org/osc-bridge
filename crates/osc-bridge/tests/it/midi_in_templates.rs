//! The address of each incoming MIDI message: `osd` gives the default
//! template of a listed type.

use osc_bridge::midi_codec::{midi_to_osc, template};
use osd::{MidiIn, MidiType};

const ALL: [MidiType; 7] = [
    MidiType::NoteOn,
    MidiType::NoteOff,
    MidiType::Cc,
    MidiType::Pitchbend,
    MidiType::Aftertouch,
    MidiType::PolyAftertouch,
    MidiType::ProgramChange,
];

#[test]
fn listed_type_is_reported_at_the_template_osd_publishes() {
    let map = MidiIn::Types(ALL.to_vec());
    for t in ALL {
        assert_eq!(
            template(Some(&map), t),
            Some(t.template().to_string()),
            "{t:?}"
        );
    }
}

#[test]
fn type_absent_from_the_list_gets_no_address() {
    let map = MidiIn::Types(vec![MidiType::Cc]);
    assert_eq!(
        template(Some(&map), MidiType::Cc),
        Some(MidiType::Cc.template().to_string())
    );
    for t in ALL.into_iter().filter(|t| *t != MidiType::Cc) {
        assert_eq!(template(Some(&map), t), None, "{t:?}");
    }
    assert_eq!(
        template(Some(&MidiIn::Types(vec![])), MidiType::NoteOn),
        None
    );
    assert_eq!(template(None, MidiType::NoteOn), None);
}

#[test]
fn incoming_messages_get_the_default_address_under_the_prefix() {
    let map = MidiIn::Types(ALL.to_vec());
    let m = midi_to_osc(&[0x92, 60, 100], Some(&map), "/dev").unwrap();
    assert_eq!(m.addr, "/dev/note/on");
    let m = midi_to_osc(&[0xB1, 7, 99], Some(&map), "/dev").unwrap();
    assert_eq!(m.addr, "/dev/cc/7");
    let m = midi_to_osc(&[0xE0, 0, 64], Some(&map), "/dev").unwrap();
    assert_eq!(m.addr, "/dev/pitchbend");
    let m = midi_to_osc(&[0xC0, 5], Some(&map), "/dev").unwrap();
    assert_eq!(m.addr, "/dev/program_change");
    let only_cc = MidiIn::Types(vec![MidiType::Cc]);
    assert!(midi_to_osc(&[0x90, 60, 100], Some(&only_cc), "/dev").is_none());
}
