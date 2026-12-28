//! An address is under a prefix when the prefix is a whole segment of it: `/ab/x` is not under
//! `/a`, for a driver's relative addresses, the addresses a device's replies and incoming MIDI are
//! told at, the passthrough both ways and the orchestrator. Sockets on the loopback only, no MIDI
//! port.

use std::net::UdpSocket;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::common::{device_of, no_reply};
use crossbeam_channel::bounded;
use osc_bridge::device::full_osc_path;
use osc_bridge::midi_codec::midi_to_osc;
use osc_bridge::orchestrator::{BenchPath, RouteRule};
use osc_bridge::programs::Paced;
use osc_bridge::routing::DynamicRoutes;
use osc_bridge::runtime::{
    dispatch_osc_to_device, handle_midi_in, run_osc_reply_loop, OscDeviceHandle, ReplyTo,
    ScriptCell, SendOsc,
};
use osd::{MidiIn, MidiType};
use rosc::{OscMessage, OscPacket, OscType};

/// A software device at `/a` whose transport passes straight through to `passthrough`.
fn software(port: u16, passthrough: &str) -> osd::Device {
    device_of(&format!(
        r#"{{"device":{{"name":"Soft","vendor":"Acme","osc_prefix":"/a",
            "transport":{{"kind":"osc","host":"127.0.0.1","port":{port},"passthrough_prefix":"{passthrough}"}}}}}}"#
    ))
}

fn msg(addr: &str) -> OscMessage {
    OscMessage {
        addr: addr.into(),
        args: vec![OscType::Int(1)],
    }
}

/// What the bridge said: the address of each message it gave to `send_osc`.
fn recording() -> (SendOsc, Arc<Mutex<Vec<OscMessage>>>) {
    let seen: Arc<Mutex<Vec<OscMessage>>> = Default::default();
    let sink = seen.clone();
    (Arc::new(move |m| sink.lock().unwrap().push(m)), seen)
}

#[test]
fn a_relative_address_that_only_starts_with_the_letters_of_the_prefix_gets_the_prefix() {
    let d = device_of(r#"{"device":{"name":"A","osc_prefix":"/a"}}"#);
    assert_eq!(full_osc_path(&d, "/ab/x"), "/a/ab/x");
    assert_eq!(full_osc_path(&d, "/all"), "/a/all");
    assert_eq!(full_osc_path(&d, "ab"), "/a/ab");
    assert_eq!(full_osc_path(&d, "/a/x"), "/a/x");
    assert_eq!(full_osc_path(&d, "/a"), "/a");
}

/// Each address a driver at `/a` may write in what it emits, with the address the clients are told at.
const EMITTED: [(&str, &str); 4] = [
    ("/ab/x", "/a/ab/x"),
    ("ab/x", "/a/ab/x"),
    ("/a/x", "/a/x"),
    ("/x", "/a/x"),
];

#[test]
fn a_sysex_reply_is_told_under_the_prefix_as_a_whole_segment() {
    for (emit, expected) in EMITTED {
        let dev = Arc::new(device_of(&format!(
            r#"{{"device":{{"name":"A","vendor":"Acme","osc_prefix":"/a"}},"sysex":{{"header":[240,125],"footer":[247]}},
                "replies":[{{"match_frame":[9,"{{v}}"],"emit_osc":"{emit} {{v}}"}}]}}"#
        )));
        let (send, seen) = recording();
        handle_midi_in(
            &[0xF0, 125, 9, 5, 0xF7],
            &dev,
            &send,
            &DynamicRoutes::handle(),
            &ScriptCell::default(),
        );
        let said: Vec<(String, Vec<OscType>)> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|m| (m.addr.clone(), m.args.clone()))
            .collect();
        assert_eq!(
            said,
            [(expected.to_string(), vec![OscType::Int(5)])],
            "{emit}"
        );
    }
}

#[test]
fn an_osc_reply_is_told_under_the_prefix_as_a_whole_segment() {
    for (emit, expected) in EMITTED {
        let listen = UdpSocket::bind("127.0.0.1:0").unwrap();
        let to = listen.local_addr().unwrap();
        let (tx, rx) = bounded::<String>(8);
        let send: SendOsc = Arc::new(move |m| {
            let _ = tx.send(m.addr);
        });
        let dev = Arc::new(device_of(&format!(
            r#"{{"device":{{"name":"Soft","vendor":"Acme","osc_prefix":"/a",
                "transport":{{"kind":"osc","host":"127.0.0.1","port":9}}}},
                "replies":[{{"match_osc":"/in","emit_osc":"{emit}"}}]}}"#
        )));
        std::thread::spawn(move || run_osc_reply_loop(listen, dev, send));
        let bytes = rosc::encoder::encode(&OscPacket::Message(msg("/in"))).unwrap();
        UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .send_to(&bytes, to)
            .unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(20)).unwrap(),
            expected,
            "{emit}"
        );
    }
}

#[test]
fn incoming_midi_of_a_listed_type_is_told_under_the_prefix_as_a_whole_segment() {
    // The default template of a control change is `/cc/{num}`: `/c` is only the start of its letters.
    let map = MidiIn::Types(vec![MidiType::Cc]);
    for (prefix, expected) in [("/a", "/a/cc/7"), ("/c", "/c/cc/7"), ("/cc", "/cc/7")] {
        let m = midi_to_osc(&[0xB0, 7, 99], Some(&map), prefix).unwrap();
        assert_eq!(m.addr, expected, "{prefix}");
    }
}

/// What the software target receives and what the sender is told, for one message to `/a`'s device.
fn passed(address: &str) -> (Option<String>, Vec<OscMessage>) {
    let target = UdpSocket::bind("127.0.0.1:0").unwrap();
    // Loopback delivery is done when `send_to` returns: nothing to wait for.
    target.set_nonblocking(true).unwrap();
    let handle =
        OscDeviceHandle::build(software(target.local_addr().unwrap().port(), "/live")).unwrap();
    let told: Arc<Mutex<Vec<OscMessage>>> = Default::default();
    let sink = told.clone();
    let reply: ReplyTo = Arc::new(move |_, m| sink.lock().unwrap().push(m));
    let (send, _) = recording();
    dispatch_osc_to_device(
        &handle,
        msg(address),
        &send,
        &reply,
        "127.0.0.1:9999".parse().unwrap(),
    );
    let mut buf = [0u8; 1024];
    let received = target.recv_from(&mut buf).ok().map(|(n, _)| {
        match rosc::decoder::decode_udp(&buf[..n]).unwrap().1 {
            OscPacket::Message(m) => m.addr,
            other => panic!("{other:?}"),
        }
    });
    let told = told.lock().unwrap().clone();
    (received, told)
}

#[test]
fn the_passthrough_strips_the_prefix_only_as_a_whole_segment_on_the_way_out() {
    assert_eq!(passed("/a/x"), (Some("/live/x".to_string()), vec![]));
    let (received, told) = passed("/ab/x");
    assert_eq!(received, None, "/ab/x is not under /a");
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].addr, "/bridge/fault");
}

#[test]
fn the_passthrough_strips_its_prefix_only_as_a_whole_segment_on_the_way_back() {
    let listen = UdpSocket::bind("127.0.0.1:0").unwrap();
    let to = listen.local_addr().unwrap();
    let (tx, rx) = bounded::<String>(8);
    let send: SendOsc = Arc::new(move |m| {
        let _ = tx.send(m.addr);
    });
    let dev = Arc::new(software(9, "/live"));
    std::thread::spawn(move || run_osc_reply_loop(listen, dev, send));
    let from = UdpSocket::bind("127.0.0.1:0").unwrap();
    for (incoming, expected) in [("/live/x", "/a/x"), ("/liveness/x", "/a/liveness/x")] {
        let bytes = rosc::encoder::encode(&OscPacket::Message(msg(incoming))).unwrap();
        from.send_to(&bytes, to).unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(20)).unwrap(),
            expected,
            "{incoming}"
        );
    }
}

fn orchestrated() -> (BenchPath, crossbeam_channel::Receiver<Paced>) {
    let (tx, rx) = bounded::<Paced>(8);
    (
        BenchPath::new(vec![(software(9, "/live"), tx)], &[] as &[RouteRule]),
        rx,
    )
}

#[test]
fn the_orchestrator_does_not_give_a_device_an_address_that_only_starts_with_its_letters() {
    let (path, rx) = orchestrated();
    let (send, seen) = recording();
    path.dispatch(msg("/ab/x"), &send, &no_reply());
    let said: Vec<(String, Vec<OscType>)> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|m| (m.addr.clone(), m.args.clone()))
        .collect();
    let unknown = vec![
        OscType::String("/ab/x".into()),
        OscType::String("unknown address".into()),
    ];
    assert_eq!(said, [("/bridge/fault".to_string(), unknown)]);
    assert!(rx.try_recv().is_err(), "no device receives a byte");
}

#[test]
fn the_orchestrator_refuses_a_link_end_that_only_starts_with_the_letters_of_a_prefix() {
    for (from, to) in [("/a/x", "/ab/x"), ("/ab/x", "/a/x")] {
        let (path, _rx) = orchestrated();
        let (send, seen) = recording();
        let link = OscMessage {
            addr: "/bridge/link/add".into(),
            args: vec![OscType::String(from.into()), OscType::String(to.into())],
        };
        path.dispatch(link, &send, &no_reply());
        let said: Vec<String> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|m| m.addr.clone())
            .collect();
        assert_eq!(said, ["/bridge/link/error"], "{from} -> {to}");
    }
}
