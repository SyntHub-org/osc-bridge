use super::*;

#[test]
fn splits_concatenated_messages_and_drops_garbage() {
    let stream = [
        0x00, 0xF0, 0x43, 0x10, 0xF7, 0x55, 0xF0, 0x41, 0x7F, 0xF7, 0xF0, 0x01,
    ];
    assert_eq!(
        split_sysex(&stream),
        vec![vec![0xF0, 0x43, 0x10, 0xF7], vec![0xF0, 0x41, 0x7F, 0xF7]]
    );
}

#[test]
fn status_byte_inside_a_message_discards_it() {
    assert!(split_sysex(&[0xF0, 0x43, 0x90, 0x10, 0xF7]).is_empty());
    assert!(split_sysex(&[0xF0, 0x43, 0xB0, 0x07, 0x64, 0xF7]).is_empty());
}

#[test]
fn ordinary_messages_between_sysex_are_not_returned() {
    let stream = [
        0xB0, 0x07, 0x64, 0xF0, 0x43, 0xF7, 0xC0, 0x05, 0xF0, 0x41, 0xF7,
    ];
    assert_eq!(
        split_sysex(&stream),
        vec![vec![0xF0, 0x43, 0xF7], vec![0xF0, 0x41, 0xF7]]
    );
}

#[test]
fn a_real_time_byte_inside_a_sysex_is_left_out_of_the_message() {
    assert_eq!(
        split_sysex(&[0xF0, 0x43, 0xF8, 0x10, 0xF7]),
        vec![vec![0xF0, 0x43, 0x10, 0xF7]]
    );
    assert_eq!(
        split_sysex(&[0xF0, 0x43, 0x10, 0xFF, 0xF7, 0xF0, 0x41, 0xF7]),
        vec![vec![0xF0, 0x43, 0x10, 0xF7], vec![0xF0, 0x41, 0xF7]]
    );
}

#[test]
fn a_real_time_byte_between_messages_is_ignored() {
    assert_eq!(
        split_sysex(&[0xF8, 0xF0, 0x43, 0xF7, 0xFE]),
        vec![vec![0xF0, 0x43, 0xF7]]
    );
}

#[test]
fn parses_hex_with_or_without_spaces() {
    assert_eq!(
        parse_hex("F0 43 20 00 F7").unwrap(),
        vec![0xF0, 0x43, 0x20, 0x00, 0xF7]
    );
    assert_eq!(parse_hex("0xF0 0x7E f7").unwrap(), vec![0xF0, 0x7E, 0xF7]);
    assert!(parse_hex("F0 4").is_err());
}

#[test]
fn a_hex_token_is_read_as_whole_bytes_of_even_digits() {
    assert_eq!(
        parse_hex("F043 10  0X4c").unwrap(),
        vec![0xF0, 0x43, 0x10, 0x4C]
    );
    assert_eq!(parse_hex("").unwrap(), Vec::<u8>::new());
}

#[test]
fn a_token_that_is_not_hex_or_has_odd_digits_is_an_error_naming_it_as_written() {
    for bad in ["0G", "4", "F", "0x4", "0xZZ", "123"] {
        let e = parse_hex(&format!("F0 43 {bad} 7F F7"))
            .unwrap_err()
            .to_string();
        assert!(e.contains(bad), "{bad}: {e}");
    }
    assert!(
        parse_hex("F0 4 3 F7").is_err(),
        "digits do not join across blanks"
    );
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
    assert!(
        parse_hex("F0 01 F7 F0 02 90 F7").is_err(),
        "every message of the string is checked"
    );
    assert!(parse_hex("F0 01 F7 F0 02 03 F7").is_ok());
    assert_eq!(
        parse_hex("F0 43 7F 00 F7").unwrap(),
        vec![0xF0, 0x43, 0x7F, 0x00, 0xF7]
    );
}

#[test]
fn a_string_without_f0_is_read_as_before() {
    assert_eq!(
        parse_hex("90 3C 7F 80 FF").unwrap(),
        vec![0x90, 0x3C, 0x7F, 0x80, 0xFF]
    );
}

#[test]
fn resolves_ports_by_index_or_unique_name_fragment() {
    let names = vec![
        "Midi Through".to_string(),
        "Minilab3 MIDI".to_string(),
        "TR-8S".to_string(),
    ];
    let ports = vec![(); 3];
    assert_eq!(resolve_port(&ports, &names, "2").unwrap(), 2);
    assert_eq!(resolve_port(&ports, &names, "minilab").unwrap(), 1);
    assert!(resolve_port(&ports, &names, "midi").is_err(), "ambiguous");
    assert!(resolve_port(&ports, &names, "9").is_err());
}

#[test]
fn syx_file_round_trips() {
    let dir = tempfile::Builder::new()
        .prefix("osc-bridge-syx-")
        .tempdir()
        .unwrap();
    let path = dir.path().join("bank.syx");
    let msgs = vec![
        vec![0xF0, 0x43, 0x00, 0xF7],
        vec![0xF0, 0x43, 0x01, 0x02, 0xF7],
    ];
    write_syx(&path, &msgs).unwrap();
    assert_eq!(read_syx(&path).unwrap(), msgs);
}

// ---- the wait of a capture: `collect` over a source with a virtual clock -------------

/// A source that replays messages at given instants of a virtual clock; a wait that
/// passes with nothing due advances the clock by the wait.
struct Scripted {
    now: Duration,
    due: std::collections::VecDeque<(Duration, Vec<u8>)>,
    /// Endless stream: one message every this long, when set.
    every: Option<Duration>,
}

impl Scripted {
    fn at(ms: &[u64]) -> Self {
        let due = ms
            .iter()
            .enumerate()
            .map(|(i, t)| (Duration::from_millis(*t), vec![0xF0, i as u8, 0xF7]))
            .collect();
        Scripted {
            now: Duration::ZERO,
            due,
            every: None,
        }
    }
    fn endless(every_ms: u64) -> Self {
        Scripted {
            now: Duration::ZERO,
            due: Default::default(),
            every: Some(Duration::from_millis(every_ms)),
        }
    }
}

impl Source for Scripted {
    fn next(&mut self, within: Duration) -> Option<Vec<u8>> {
        let upcoming = match self.every {
            Some(e) => {
                let k = self.now.as_nanos() / e.as_nanos() + 1;
                Some((e * k as u32, vec![0xF0, 1, 0xF7]))
            }
            None => self.due.front().cloned(),
        };
        match upcoming {
            Some((t, m)) if t <= self.now + within => {
                self.now = t.max(self.now);
                if self.every.is_none() {
                    self.due.pop_front();
                }
                Some(m)
            }
            _ => {
                self.now += within;
                None
            }
        }
    }
    fn elapsed(&self) -> Duration {
        self.now
    }
}

fn window(first_reply: u64, idle: u64, max: u64) -> Window {
    Window {
        first_reply: Duration::from_millis(first_reply),
        idle: Duration::from_millis(idle),
        max: Duration::from_millis(max),
    }
}

#[test]
fn a_dump_lasting_longer_than_the_reply_timeout_is_captured_whole() {
    let times: Vec<u64> = (0..50).map(|i| 40 + i * 20).collect();
    let mut s = Scripted::at(&times);
    let got = collect(&mut s, window(50, 100, 5000)).unwrap();
    assert_eq!(got.len(), 50, "the capture lasted {:?}", s.elapsed());
}

#[test]
fn a_dump_whose_first_message_comes_in_time_and_whose_rest_goes_past_the_reply_timeout_is_captured_whole(
) {
    let mut s = Scripted::at(&[10, 90, 170, 350, 410]);
    let got = collect(&mut s, window(50, 200, 5000)).unwrap();
    assert_eq!(got.len(), 5);
}

#[test]
fn a_capture_stops_after_the_idle_silence_following_the_last_message() {
    let mut s = Scripted::at(&[10, 20, 30]);
    let got = collect(&mut s, window(50, 100, 5000)).unwrap();
    assert_eq!(got.len(), 3);
    assert!(
        s.elapsed() >= Duration::from_millis(130) && s.elapsed() < Duration::from_millis(1000),
        "{:?}",
        s.elapsed()
    );
}

#[test]
fn a_dump_that_never_falls_silent_is_cut_at_the_maximum_duration_and_kept() {
    let mut s = Scripted::endless(10);
    let got = collect(&mut s, window(50, 100, 300)).unwrap();
    assert!(
        s.elapsed() <= Duration::from_millis(300),
        "{:?}",
        s.elapsed()
    );
    assert!((25..=30).contains(&got.len()), "{}", got.len());
}

#[test]
fn a_device_that_does_not_answer_within_the_reply_timeout_gives_an_error_naming_that_delay() {
    let mut s = Scripted::at(&[]);
    let e = collect(&mut s, window(70, 200, 9000)).unwrap_err();
    assert!(e.contains("70"), "{e}");
    assert!(
        s.elapsed() >= Duration::from_millis(70) && s.elapsed() < Duration::from_millis(200),
        "{:?}",
        s.elapsed()
    );
}

#[test]
fn a_first_message_arriving_after_the_reply_timeout_gives_the_same_error() {
    let mut s = Scripted::at(&[80]);
    let e = collect(&mut s, window(70, 200, 9000)).unwrap_err();
    assert!(e.contains("70"), "{e}");
}

/// The file `write_received` made beside the place asked for, removed when the test ends.
struct Removed(std::path::PathBuf);

impl Drop for Removed {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn received() -> Vec<Vec<u8>> {
    vec![vec![0xF0, 0x43, 0x01, 0xF7], vec![0xF0, 0x43, 0x02, 0xF7]]
}

#[test]
fn what_is_received_goes_to_a_free_path_whether_or_not_replacing_is_asked() {
    for replace in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new folder").join("bank.syx");
        assert_eq!(write_received(&path, &received(), replace).unwrap(), path);
        assert_eq!(std::fs::read(&path).unwrap(), received().concat());
    }
}

#[test]
fn what_is_received_replaces_the_file_there_when_replacing_is_asked() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bank.syx");
    std::fs::write(&path, b"the person's own file").unwrap();
    assert_eq!(write_received(&path, &received(), true).unwrap(), path);
    assert_eq!(std::fs::read(&path).unwrap(), received().concat());
}

#[test]
fn what_is_received_leaves_the_file_there_and_goes_to_a_new_temporary_one_each_time() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bank.syx");
    std::fs::write(&path, b"the person's own file").unwrap();
    let first = Removed(write_received(&path, &received(), false).unwrap());
    let second = Removed(write_received(&path, &received(), false).unwrap());
    assert_eq!(std::fs::read(&path).unwrap(), b"the person's own file");
    assert_ne!(first.0, second.0);
    for copy in [&first.0, &second.0] {
        assert_ne!(copy, &path);
        assert_ne!(copy.parent(), Some(dir.path()));
        assert!(copy.starts_with(std::env::temp_dir()), "{}", copy.display());
        assert_eq!(copy.extension().and_then(|e| e.to_str()), Some("syx"));
        assert_eq!(std::fs::read(copy).unwrap(), received().concat());
    }
}
