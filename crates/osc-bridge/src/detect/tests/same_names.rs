use crate::capture::{Asound, Capture, Received};
use crate::detect::replay;
use crate::midi_port::PortId;

const REPLY_A: [u8; 17] = [0xF0, 0x7E, 0x7F, 0x06, 0x02, 0x00, 0x20, 0x6B, 0x02, 0x00, 0x04, 0x00, 0x01, 0x00, 0x04, 0x00, 0xF7];
const REPLY_B: [u8; 17] = [0xF0, 0x7E, 0x7F, 0x06, 0x02, 0x00, 0x20, 0x6B, 0x09, 0x00, 0x05, 0x00, 0x01, 0x00, 0x04, 0x00, 0xF7];
const NAME: &str = "USB MIDI Interface";

fn capture(received: &[(usize, &[u8])]) -> Capture {
    let both = vec![NAME.to_string(), NAME.to_string()];
    let mut c = Capture::new(both.clone(), both, Asound::default());
    for (rank, bytes) in received {
        c.received.push(Received { port: PortId { name: NAME.into(), rank: *rank }, bytes: bytes.to_vec(), ms: 5 });
    }
    c
}

#[test]
fn a_reply_heard_on_the_second_of_two_same_named_inputs_goes_to_that_device_only() {
    let found = replay(&capture(&[(1, &REPLY_A)]));
    let by_in = |i: usize| found.iter().find(|d| d.in_index == Some(i)).unwrap();
    assert!(by_in(0).replies.is_empty());
    assert_eq!(by_in(1).replies, vec![REPLY_A.to_vec()]);
    assert!(by_in(1).identity.is_some());
    assert!(by_in(0).identity.is_none());
}

#[test]
fn two_same_named_devices_each_receive_their_own_reply() {
    let found = replay(&capture(&[(0, &REPLY_A), (1, &REPLY_B)]));
    let by_in = |i: usize| found.iter().find(|d| d.in_index == Some(i)).unwrap();
    assert_eq!(by_in(0).replies, vec![REPLY_A.to_vec()]);
    assert_eq!(by_in(1).replies, vec![REPLY_B.to_vec()]);
    assert_ne!(by_in(0).identity, by_in(1).identity);
}

#[test]
fn a_reply_from_a_rank_no_input_has_is_left_out() {
    let found = replay(&capture(&[(2, &REPLY_A)]));
    assert!(found.iter().all(|d| d.replies.is_empty()));
}
