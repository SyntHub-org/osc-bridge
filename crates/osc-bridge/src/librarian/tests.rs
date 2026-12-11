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
fn a_hex_token_is_read_as_whole_bytes_of_even_digits() {
    assert_eq!(parse_hex("F043 10  0X4c").unwrap(), vec![0xF0, 0x43, 0x10, 0x4C]);
    assert_eq!(parse_hex("").unwrap(), Vec::<u8>::new());
}

#[test]
fn a_token_that_is_not_hex_or_has_odd_digits_is_an_error_naming_it_as_written() {
    for bad in ["0G", "4", "F", "0x4", "0xZZ", "123"] {
        let e = parse_hex(&format!("F0 43 {bad} 7F F7")).unwrap_err().to_string();
        assert!(e.contains(bad), "{bad}: {e}");
    }
    assert!(parse_hex("F0 4 3 F7").is_err(), "digits do not join across blanks");
    assert!(parse_hex("F 0").is_err());
}

#[test]
fn a_non_ascii_character_is_an_error_not_a_panic() {
    for bad in ["F0 é3 F7", "F0 4é F7", "F0 43 日本 F7", "é"] {
        assert!(parse_hex(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_data_byte_above_7f_inside_a_sysex_is_refused_with_its_cause() {
    assert!(parse_hex("F0 43 80 F7").is_err());
    assert!(parse_hex("F0 43 FF 00 F7").is_err());
    assert!(parse_hex("F0 01 F7 F0 02 90 F7").is_err(), "every message of the string is checked");
    assert!(parse_hex("F0 01 F7 F0 02 03 F7").is_ok());
    assert_eq!(parse_hex("F0 43 7F 00 F7").unwrap(), vec![0xF0, 0x43, 0x7F, 0x00, 0xF7]);
}

#[test]
fn a_string_without_f0_is_read_as_before() {
    assert_eq!(parse_hex("90 3C 7F 80 FF").unwrap(), vec![0x90, 0x3C, 0x7F, 0x80, 0xFF]);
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
