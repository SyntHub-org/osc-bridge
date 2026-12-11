//! The output queue of a device holds the pauses between its messages, never the thread that
//! receives: a message is queued with the pause that precedes it, and two messages leave
//! separated by the longer of that pause and the interval of `rate_limit_hz`.

use crate::common::{device_of, no_reply};
use crossbeam_channel::bounded;
use osc_bridge::programs::{Clock, Paced};
use osc_bridge::runtime::{dispatch_to_device, DeviceDispatch, OutQueue, SendOsc};
use rosc::{OscMessage, OscType};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq)]
enum Event {
    Sent(Vec<u8>),
    Slept(Duration),
}
type Log = Arc<Mutex<Vec<Event>>>;

struct LogClock(Log);
impl Clock for LogClock {
    fn sleep(&mut self, d: Duration) { self.0.lock().unwrap().push(Event::Slept(d)); }
}

fn ms(n: u64) -> Option<Duration> { Some(Duration::from_millis(n)) }

fn paced(b: u8, pause: Option<Duration>) -> Paced { Paced { bytes: vec![b], pause } }

/// Queue `messages` on a queue of `rate_hz`, drain it, and give what left and what was waited, in order.
fn played(rate_hz: u32, messages: Vec<Paced>) -> Vec<Event> {
    let log: Log = Default::default();
    let sink = log.clone();
    let mut queue = OutQueue::new(rate_hz, move |b: &[u8]| sink.lock().unwrap().push(Event::Sent(b.to_vec())));
    for m in messages { queue.push(m); }
    queue.drain(&mut LogClock(log.clone()));
    let out = log.lock().unwrap().clone();
    out
}

fn sent(events: &[Event]) -> Vec<Vec<u8>> {
    events.iter().filter_map(|e| if let Event::Sent(b) = e { Some(b.clone()) } else { None }).collect()
}

/// What was waited between the `n`th message and the one before it.
fn waited_before(events: &[Event], n: usize) -> Duration {
    let mut seen = 0;
    let mut total = Duration::ZERO;
    for e in events {
        match e {
            Event::Sent(_) => seen += 1,
            Event::Slept(d) if seen + 1 == n => total += *d,
            _ => {}
        }
    }
    total
}

fn near(got: Duration, expected: Duration) {
    assert!(got <= expected && got + Duration::from_millis(5) >= expected, "waited {got:?}, expected {expected:?}");
}

#[test]
fn messages_leave_in_the_order_they_were_queued() {
    let out = played(0, vec![paced(1, None), paced(2, None), paced(3, None)]);
    assert_eq!(sent(&out), vec![vec![1], vec![2], vec![3]]);
}

#[test]
fn a_message_waits_the_pause_that_precedes_it_before_it_leaves() {
    let out = played(0, vec![paced(1, None), paced(2, ms(200)), paced(3, ms(50))]);
    assert_eq!(waited_before(&out, 1), Duration::ZERO, "nothing before the first");
    near(waited_before(&out, 2), Duration::from_millis(200));
    near(waited_before(&out, 3), Duration::from_millis(50));
    let first_sleep = out.iter().position(|e| matches!(e, Event::Slept(d) if !d.is_zero())).unwrap();
    assert_eq!(out[first_sleep - 1], Event::Sent(vec![1]), "the wait comes after the first message and before the second");
}

#[test]
fn a_queue_without_pause_or_rate_never_waits() {
    let out = played(0, vec![paced(1, None), paced(2, None), paced(3, None)]);
    assert_eq!(waited_before(&out, 2) + waited_before(&out, 3), Duration::ZERO);
}

#[test]
fn the_rate_limit_separates_messages_by_its_interval() {
    let out = played(100, vec![paced(1, None), paced(2, None), paced(3, None)]);
    assert_eq!(waited_before(&out, 1), Duration::ZERO);
    near(waited_before(&out, 2), Duration::from_millis(10));
    near(waited_before(&out, 3), Duration::from_millis(10));
}

#[test]
fn the_longer_of_the_pause_and_the_rate_interval_wins_they_do_not_add() {
    let out = played(100, vec![paced(1, None), paced(2, ms(200)), paced(3, ms(3))]);
    near(waited_before(&out, 2), Duration::from_millis(200));
    near(waited_before(&out, 3), Duration::from_millis(10));
}

const RECALL_DRIVER: &str = r#"{"$schema":"https://w3id.org/osd/0.6/device.schema.json",
    "device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},
    "midi_out":{"default_channel":2},
    "programs":{"delay_ms":6000,"banks":[{"name":"A","msb":1,"lsb":2,"size":8}]}}"#;

#[test]
fn a_program_recall_received_queues_its_messages_with_their_pauses_and_returns_without_waiting() {
    let (tx, rx) = bounded::<Paced>(64);
    let state = DeviceDispatch::build(device_of(RECALL_DRIVER), tx);
    let send: SendOsc = Arc::new(|_| {});
    let from = "127.0.0.1:9999".parse().unwrap();
    let recall = |n: i32| OscMessage { addr: "/box/program/recall".into(), args: vec![OscType::String("A".into()), OscType::Int(n)] };
    let started = Instant::now();
    dispatch_to_device(&state, recall(1), &send, &no_reply(), from);
    // another OSC message received during the pauses is taken at once
    dispatch_to_device(&state, recall(2), &send, &no_reply(), from);
    assert!(started.elapsed() < Duration::from_secs(3), "the receiving thread slept the pauses");
    let queued: Vec<Paced> = rx.try_iter().collect();
    let six = ms(6000);
    assert_eq!(queued.iter().map(|p| p.pause).collect::<Vec<_>>(), vec![None, six, six, None, six, six]);
    assert_eq!(queued[0].bytes, vec![0xB2, 0, 1], "bank select MSB first");
    assert_eq!(queued[2].bytes, vec![0xC2, 0], "program change last of its recall");
}
