use super::*;

#[test]
fn splits_concatenated_messages_and_drops_garbage() {
    let stream = [0x00, 0xF0, 0x43, 0x10, 0xF7, 0x55, 0xF0, 0x41, 0x7F, 0xF7, 0xF0, 0x01];
    assert_eq!(split_sysex(&stream), vec![vec![0xF0, 0x43, 0x10, 0xF7], vec![0xF0, 0x41, 0x7F, 0xF7]]);
}

#[test]
fn status_byte_inside_a_message_discards_it() {
    assert!(split_sysex(&[0xF0, 0x43, 0x90, 0x10, 0xF7]).is_empty());
    assert!(split_sysex(&[0xF0, 0x43, 0xB0, 0x07, 0x64, 0xF7]).is_empty());
}

#[test]
fn ordinary_messages_between_sysex_are_not_returned() {
    let stream = [0xB0, 0x07, 0x64, 0xF0, 0x43, 0xF7, 0xC0, 0x05, 0xF0, 0x41, 0xF7];
    assert_eq!(split_sysex(&stream), vec![vec![0xF0, 0x43, 0xF7], vec![0xF0, 0x41, 0xF7]]);
}

#[test]
fn a_real_time_byte_inside_a_sysex_is_left_out_of_the_message() {
    assert_eq!(split_sysex(&[0xF0, 0x43, 0xF8, 0x10, 0xF7]), vec![vec![0xF0, 0x43, 0x10, 0xF7]]);
    assert_eq!(
        split_sysex(&[0xF0, 0x43, 0x10, 0xFF, 0xF7, 0xF0, 0x41, 0xF7]),
        vec![vec![0xF0, 0x43, 0x10, 0xF7], vec![0xF0, 0x41, 0xF7]]
    );
}

#[test]
fn a_real_time_byte_between_messages_is_ignored() {
    assert_eq!(split_sysex(&[0xF8, 0xF0, 0x43, 0xF7, 0xFE]), vec![vec![0xF0, 0x43, 0xF7]]);
}

#[test]
fn parses_hex_with_or_without_spaces() {
    assert_eq!(parse_hex("F0 43 20 00 F7").unwrap(), vec![0xF0, 0x43, 0x20, 0x00, 0xF7]);
    assert_eq!(parse_hex("0xF0 0x7E f7").unwrap(), vec![0xF0, 0x7E, 0xF7]);
    assert!(parse_hex("F0 4").is_err());
}

#[test]
fn resolves_ports_by_index_or_unique_name_fragment() {
    let names = vec!["Midi Through".to_string(), "Minilab3 MIDI".to_string(), "TR-8S".to_string()];
    let ports = vec![(); 3];
    assert_eq!(resolve_port(&ports, &names, "2").unwrap(), 2);
    assert_eq!(resolve_port(&ports, &names, "minilab").unwrap(), 1);
    assert!(resolve_port(&ports, &names, "midi").is_err(), "ambiguous");
    assert!(resolve_port(&ports, &names, "9").is_err());
}

#[test]
fn syx_file_round_trips() {
    let dir = tempfile::Builder::new().prefix("osc-bridge-syx-").tempdir().unwrap();
    let path = dir.path().join("bank.syx");
    let msgs = vec![vec![0xF0, 0x43, 0x00, 0xF7], vec![0xF0, 0x43, 0x01, 0x02, 0xF7]];
    write_syx(&path, &msgs).unwrap();
    assert_eq!(read_syx(&path).unwrap(), msgs);
}
