//! The bridge's log names a frame it sent: the word SysEx belongs to a SysEx frame only.

fn label(bytes: &[u8]) -> String {
    osc_bridge::runtime::midi_label(bytes).to_string()
}

#[test]
fn a_sysex_frame_is_named_sysex() {
    assert!(label(&[0xF0, 0x7E, 0x7F, 0x06, 0x01, 0xF7]).contains("SysEx"));
    assert!(label(&[0xF0, 0x01]).contains("SysEx"));
}

#[test]
fn a_channel_message_is_not_called_sysex() {
    for frame in [&[0x90u8, 60, 100][..], &[0x80, 60, 0], &[0xB0, 7, 100], &[0xC0, 5], &[0xD0, 64], &[0xA0, 60, 1], &[0xE0, 0, 64]] {
        assert!(!label(frame).contains("SysEx"), "{frame:?}: {}", label(frame));
    }
}

#[test]
fn a_system_message_that_is_no_sysex_is_not_called_sysex() {
    for frame in [&[0xF8u8][..], &[0xFE], &[0xF2, 1, 2], &[0xF7], &[]] {
        assert!(!label(frame).contains("SysEx"), "{frame:?}: {}", label(frame));
    }
}
