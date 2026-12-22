//! End-to-end test for the OSC transport. Spawns the bridge in a thread
//! against a fake AbletonOSC running on the loopback, and verifies:
//!   1. The startup `subscriptions[on=startup]` is fired once to the target.
//!   2. An incoming OSC command on the bridge's bind port forwards correctly
//!      to the target with placeholder substitution.
//!   3. A reply pushed from the target to the bridge's `reply_port` re-emits
//!      to the configured osc-client with the device prefix.
//!
//! No hardware required.

use crate::common::device_of;
use osc_bridge::{Runtime, RuntimeOptions};
use rosc::{OscMessage, OscPacket, OscType};
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

/// Deadline of every wait: it weighs only on a failure.
const DEADLINE: Duration = Duration::from_secs(10);
/// One short read of a wait.
const SHORT_READ: Duration = Duration::from_millis(100);

/// Waits on `sock` for a message at `addr`, by short repeated reads until
/// `deadline`; other addresses are ignored. Panics naming `addr` on expiry.
fn recv_osc(sock: &UdpSocket, addr: &str, deadline: Duration) -> OscMessage {
    sock.set_read_timeout(Some(SHORT_READ)).unwrap();
    let end = Instant::now() + deadline;
    let mut buf = [0u8; 65536];
    while Instant::now() < end {
        if let Ok((n, _)) = sock.recv_from(&mut buf) {
            if let Ok((_, OscPacket::Message(m))) = rosc::decoder::decode_udp(&buf[..n]) {
                if m.addr == addr {
                    return m;
                }
            }
        }
    }
    panic!("no OSC message at {addr} arrived within {deadline:?}");
}

/// Binds the bridge (its client-facing socket at `osc_bind`, port 0 allowed),
/// then serves it in a thread. Returns the bound address: the bridge is ready
/// when `Runtime::bind` returns, so no probe is needed.
fn start_bridge(opts: RuntimeOptions) -> SocketAddr {
    let bound = Runtime::bind(opts).unwrap_or_else(|e| panic!("bridge failed to bind: {e:#}"));
    let addr = bound.osc_addr();
    std::thread::spawn(move || {
        let _ = bound.serve();
    });
    addr
}

#[test]
#[should_panic(expected = "/never/sent")]
fn recv_osc_fails_naming_the_expected_address_on_an_unfed_socket_criteria_5_6() {
    let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
    recv_osc(&silent, "/never/sent", Duration::from_millis(300));
}

#[test]
fn recv_osc_ignores_other_addresses_criteria_5_8() {
    let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
    let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
    for a in ["/bridge/status/device", "/wanted"] {
        let p = OscPacket::Message(OscMessage {
            addr: a.into(),
            args: vec![],
        });
        tx.send_to(
            &rosc::encoder::encode(&p).unwrap(),
            rx.local_addr().unwrap(),
        )
        .unwrap();
    }
    assert_eq!(recv_osc(&rx, "/wanted", DEADLINE).addr, "/wanted");
}

fn pick_free_port() -> u16 {
    let s = UdpSocket::bind("127.0.0.1:0").unwrap();
    s.local_addr().unwrap().port()
}

fn ableton_like(target_port: u16, reply_port: u16) -> osd::Device {
    device_of(&format!(
        r#"{{
        "device": {{ "name": "Ableton Live (fake)", "vendor": "Ableton", "revision": "Live 12.1 + AbletonOSC 0.4",
            "osc_prefix": "/ableton", "kind": "software",
            "transport": {{ "kind": "osc", "host": "127.0.0.1", "port": {target_port}, "reply_port": {reply_port} }} }},
        "commands": [ {{ "osc": "/transport/tempo", "args": [ {{ "name": "bpm", "type": "float" }} ],
            "forward": {{ "path": "/live/song/set/tempo", "args": ["{{bpm}}"] }} }} ],
        "replies": [ {{ "match_osc": "/live/song/get/tempo", "match_args": [ {{ "name": "bpm", "type": "float" }} ],
            "emit_osc": "/transport/tempo {{bpm}}" }} ],
        "subscriptions": [ {{ "on": "startup", "forward": {{ "path": "/live/song/start_listen/tempo", "args": [] }} }} ]
    }}"#
    ))
}

fn passthrough_like(target_port: u16, reply_port: u16) -> osd::Device {
    // passthrough_prefix "" strips /sonicpi entirely
    device_of(&format!(
        r#"{{
        "device": {{ "name": "Passthrough (fake)", "vendor": "Test", "revision": "1", "osc_prefix": "/sonicpi", "kind": "software",
            "transport": {{ "kind": "osc", "host": "127.0.0.1", "port": {target_port}, "reply_port": {reply_port},
                "passthrough_prefix": "" }} }}
    }}"#
    ))
}

// ---- only the device's address is heard on its reply port ----

fn send_to_port(from: &UdpSocket, addr: &str, port: u16) {
    let p = OscPacket::Message(OscMessage {
        addr: addr.into(),
        args: vec![],
    });
    from.send_to(
        &rosc::encoder::encode(&p).unwrap(),
        format!("127.0.0.1:{port}"),
    )
    .unwrap();
}

/// The address of the next message `sock` receives.
fn next_addr(sock: &UdpSocket) -> String {
    sock.set_read_timeout(Some(DEADLINE)).unwrap();
    let mut buf = [0u8; 65536];
    let (n, _) = sock.recv_from(&mut buf).expect("a message");
    match rosc::decoder::decode_udp(&buf[..n]).unwrap().1 {
        OscPacket::Message(m) => m.addr,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_reply_from_another_address_than_the_device_is_not_relayed() {
    // The device at one address, a stranger at another; then the other way round.
    for (device, stranger) in [("127.0.0.1", "127.0.0.2"), ("127.0.0.2", "127.0.0.1")] {
        let target = UdpSocket::bind(format!("{device}:0")).unwrap();
        let reply_port = pick_free_port();
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        let json = format!(
            r#"{{
            "device": {{ "name": "Passthrough (fake)", "vendor": "Test", "revision": "1", "osc_prefix": "/sonicpi", "kind": "software",
                "transport": {{ "kind": "osc", "host": "{device}", "port": {}, "reply_port": {reply_port},
                    "passthrough_prefix": "" }} }}
        }}"#,
            target.local_addr().unwrap().port()
        );
        start_bridge(RuntimeOptions {
            device: device_of(&json),
            midi_out_port_idx: 0,
            midi_in_port_idx: None,
            osc_bind: "127.0.0.1:0".to_string(),
            osc_clients: vec![client.local_addr().unwrap()],
            ws_bind: None,
            ws_allow_origins: vec![],
            oscquery_bind: None,
        });

        send_to_port(
            &UdpSocket::bind(format!("{stranger}:0")).unwrap(),
            "/from-a-stranger",
            reply_port,
        );
        // The device answers from a port of its own choosing: only its address counts.
        send_to_port(
            &UdpSocket::bind(format!("{device}:0")).unwrap(),
            "/from-the-device",
            reply_port,
        );
        assert_eq!(
            next_addr(&client),
            "/sonicpi/from-the-device",
            "device {device}, stranger {stranger}"
        );
    }
}

#[test]
fn in_an_orchestrator_each_reply_port_hears_its_own_device_alone() {
    let client = UdpSocket::bind("127.0.0.1:0").unwrap();
    let client_addr = client.local_addr().unwrap();
    let (one, two) = (pick_free_port(), pick_free_port());
    let _started = crate::common::orchestrator_rig::start_orchestrator(
        "reply-senders",
        |_osc_port, dir| {
            let body: String = [("/one", "127.0.0.1", one), ("/two", "127.0.0.2", two)].iter().map(|(prefix, host, reply_port)| {
            let path = dir.join(format!("{}.json", &prefix[1..]));
            std::fs::write(&path, format!(r#"{{ "device": {{ "name": "Test {prefix}", "vendor": "Test", "osc_prefix": "{prefix}",
                "kind": "software", "transport": {{ "kind": "osc", "host": "{host}", "port": 9, "reply_port": {reply_port},
                "passthrough_prefix": "" }} }} }}"#)).unwrap();
            format!("[[devices]]\nspec = \"{}\"\n", path.display().to_string().replace('\\', "\\\\"))
        }).collect();
            (format!("clients = [\"{client_addr}\"]"), body)
        },
    );
    let first = UdpSocket::bind("127.0.0.1:0").unwrap();
    let second = UdpSocket::bind("127.0.0.2:0").unwrap();

    send_to_port(&second, "/stray", one);
    send_to_port(&first, "/own", one);
    assert_eq!(next_addr(&client), "/one/own");

    send_to_port(&first, "/stray", two);
    send_to_port(&second, "/own", two);
    assert_eq!(next_addr(&client), "/two/own");
}

#[test]
fn osc_passthrough_roundtrip() {
    let fake_target = UdpSocket::bind("127.0.0.1:0").unwrap();
    let target_port = fake_target.local_addr().unwrap().port();

    let reply_port = pick_free_port();

    let client_listener = UdpSocket::bind("127.0.0.1:0").unwrap();
    let client_addr = client_listener.local_addr().unwrap();

    let opts = RuntimeOptions {
        device: passthrough_like(target_port, reply_port),
        midi_out_port_idx: 0,
        midi_in_port_idx: None,
        osc_bind: "127.0.0.1:0".to_string(),
        osc_clients: vec![client_addr],
        ws_bind: None,
        ws_allow_origins: vec![],
        oscquery_bind: None,
    };

    let bridge_addr = start_bridge(opts);

    // 1. /sonicpi/cue/foo "hello" 42 → /cue/foo "hello" 42 (verbatim args)
    let test_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let cmd = OscPacket::Message(OscMessage {
        addr: "/sonicpi/cue/foo".into(),
        args: vec![OscType::String("hello".into()), OscType::Int(42)],
    });
    test_sock
        .send_to(&rosc::encoder::encode(&cmd).unwrap(), bridge_addr)
        .unwrap();

    let m = recv_osc(&fake_target, "/cue/foo", DEADLINE);
    assert_eq!(m.args.len(), 2);
    assert!(matches!(&m.args[0], OscType::String(s) if s == "hello"));
    assert!(matches!(m.args[1], OscType::Int(42)));

    // 2. Target → bridge reply_port: /trigger/foo 1.5 → client sees /sonicpi/trigger/foo 1.5
    let reply_pkt = OscPacket::Message(OscMessage {
        addr: "/trigger/foo".into(),
        args: vec![OscType::Float(1.5)],
    });
    let reply_addr: SocketAddr = format!("127.0.0.1:{reply_port}").parse().unwrap();
    fake_target
        .send_to(&rosc::encoder::encode(&reply_pkt).unwrap(), reply_addr)
        .unwrap();

    let m = recv_osc(&client_listener, "/sonicpi/trigger/foo", DEADLINE);
    match m.args[0] {
        OscType::Float(f) => assert!((f - 1.5).abs() < 0.01),
        ref other => panic!("expected float, got {other:?}"),
    }
}

#[test]
fn osc_transport_full_roundtrip() {
    // The fake AbletonOSC: bind first so its port is locked in.
    let fake_target = UdpSocket::bind("127.0.0.1:0").unwrap();
    let target_port = fake_target.local_addr().unwrap().port();

    // The bridge's reply-listener port and client-facing bind port.
    let reply_port = pick_free_port();

    // The osc-client listener (what receives reply re-emissions from the bridge).
    let client_listener = UdpSocket::bind("127.0.0.1:0").unwrap();
    let client_addr = client_listener.local_addr().unwrap();

    let opts = RuntimeOptions {
        device: ableton_like(target_port, reply_port),
        midi_out_port_idx: 0,
        midi_in_port_idx: None,
        osc_bind: "127.0.0.1:0".to_string(),
        osc_clients: vec![client_addr],
        ws_bind: None,
        ws_allow_origins: vec![],
        oscquery_bind: None,
    };

    let bridge_addr = start_bridge(opts);

    // 1. Startup subscription reaches the target.
    recv_osc(&fake_target, "/live/song/start_listen/tempo", DEADLINE);

    // 2. /ableton/transport/tempo 124.5 → bridge → /live/song/set/tempo 124.5
    let test_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let cmd = OscPacket::Message(OscMessage {
        addr: "/ableton/transport/tempo".into(),
        args: vec![OscType::Float(124.5)],
    });
    test_sock
        .send_to(&rosc::encoder::encode(&cmd).unwrap(), bridge_addr)
        .unwrap();

    let m = recv_osc(&fake_target, "/live/song/set/tempo", DEADLINE);
    assert_eq!(m.args.len(), 1);
    match m.args[0] {
        OscType::Float(f) => assert!((f - 124.5).abs() < 0.01),
        ref other => panic!("expected float, got {other:?}"),
    }

    // 3. Target → bridge reply_port (push from AbletonOSC) →
    //    bridge re-emits to client_listener with /ableton/ prefix.
    let reply_pkt = OscPacket::Message(OscMessage {
        addr: "/live/song/get/tempo".into(),
        args: vec![OscType::Float(126.0)],
    });
    let reply_addr: SocketAddr = format!("127.0.0.1:{reply_port}").parse().unwrap();
    fake_target
        .send_to(&rosc::encoder::encode(&reply_pkt).unwrap(), reply_addr)
        .unwrap();

    let m = recv_osc(&client_listener, "/ableton/transport/tempo", DEADLINE);
    assert_eq!(m.args.len(), 1);
    match m.args[0] {
        OscType::Float(f) => assert!((f - 126.0).abs() < 0.01),
        ref other => panic!("expected float, got {other:?}"),
    }
}

#[test]
fn bridge_status_answers_a_caller_that_is_not_an_osc_client() {
    let fake_target = UdpSocket::bind("127.0.0.1:0").unwrap();
    let target_port = fake_target.local_addr().unwrap().port();
    let reply_port = pick_free_port();
    let opts = RuntimeOptions {
        device: passthrough_like(target_port, reply_port),
        midi_out_port_idx: 0,
        midi_in_port_idx: None,
        osc_bind: "127.0.0.1:0".to_string(),
        osc_clients: vec![],
        ws_bind: None,
        ws_allow_origins: vec![],
        oscquery_bind: None,
    };
    let bridge_addr = start_bridge(opts);

    // The MCP get_status tool asks from an ephemeral port like this one.
    let caller = UdpSocket::bind("127.0.0.1:0").unwrap();
    let q = OscPacket::Message(OscMessage {
        addr: "/bridge/status".into(),
        args: vec![],
    });
    caller
        .send_to(&rosc::encoder::encode(&q).unwrap(), bridge_addr)
        .unwrap();

    let m = recv_osc(&caller, "/bridge/status/device", DEADLINE);
    assert!(matches!(&m.args[0], OscType::String(s) if s == "sonicpi"));
}

#[test]
fn bind_returns_the_resolved_address_of_the_client_facing_socket_for_port_zero() {
    let fake_target = UdpSocket::bind("127.0.0.1:0").unwrap();
    let opts = RuntimeOptions {
        device: passthrough_like(fake_target.local_addr().unwrap().port(), pick_free_port()),
        midi_out_port_idx: 0,
        midi_in_port_idx: None,
        osc_bind: "127.0.0.1:0".to_string(),
        osc_clients: vec![],
        ws_bind: None,
        ws_allow_origins: vec![],
        oscquery_bind: None,
    };
    let bound = Runtime::bind(opts).expect("bind");
    let addr = bound.osc_addr();
    assert!(addr.ip().is_loopback());
    assert_ne!(addr.port(), 0);
}

#[test]
fn bridge_answers_status_the_moment_bind_returns_without_any_probe() {
    let fake_target = UdpSocket::bind("127.0.0.1:0").unwrap();
    let opts = RuntimeOptions {
        device: passthrough_like(fake_target.local_addr().unwrap().port(), pick_free_port()),
        midi_out_port_idx: 0,
        midi_in_port_idx: None,
        osc_bind: "127.0.0.1:0".to_string(),
        osc_clients: vec![],
        ws_bind: None,
        ws_allow_origins: vec![],
        oscquery_bind: None,
    };
    let bound = Runtime::bind(opts).expect("bind");
    let addr = bound.osc_addr();
    // The query is sent before `serve` starts: the bound socket queues it.
    let caller = UdpSocket::bind("127.0.0.1:0").unwrap();
    let q = OscPacket::Message(OscMessage {
        addr: "/bridge/status".into(),
        args: vec![],
    });
    caller
        .send_to(&rosc::encoder::encode(&q).unwrap(), addr)
        .unwrap();
    std::thread::spawn(move || {
        let _ = bound.serve();
    });
    let m = recv_osc(&caller, "/bridge/status/device", DEADLINE);
    assert!(matches!(&m.args[0], OscType::String(s) if s == "sonicpi"));
}

#[test]
fn bind_fails_with_the_address_in_its_error_when_the_client_facing_port_is_taken() {
    let taken = UdpSocket::bind("127.0.0.1:0").unwrap();
    let taken_addr = taken.local_addr().unwrap();
    let fake_target = UdpSocket::bind("127.0.0.1:0").unwrap();
    let opts = RuntimeOptions {
        device: passthrough_like(fake_target.local_addr().unwrap().port(), pick_free_port()),
        midi_out_port_idx: 0,
        midi_in_port_idx: None,
        osc_bind: taken_addr.to_string(),
        osc_clients: vec![],
        ws_bind: None,
        ws_allow_origins: vec![],
        oscquery_bind: None,
    };
    let err = Runtime::bind(opts)
        .err()
        .expect("bind must fail on a taken port");
    assert!(
        format!("{err:#}").contains(&taken_addr.to_string()),
        "error was: {err:#}"
    );
}

#[test]
fn bind_fails_when_the_reply_port_is_taken() {
    let taken = UdpSocket::bind("0.0.0.0:0").unwrap();
    let reply_port = taken.local_addr().unwrap().port();
    let fake_target = UdpSocket::bind("127.0.0.1:0").unwrap();
    let opts = RuntimeOptions {
        device: passthrough_like(fake_target.local_addr().unwrap().port(), reply_port),
        midi_out_port_idx: 0,
        midi_in_port_idx: None,
        osc_bind: "127.0.0.1:0".to_string(),
        osc_clients: vec![],
        ws_bind: None,
        ws_allow_origins: vec![],
        oscquery_bind: None,
    };
    let err = Runtime::bind(opts)
        .err()
        .expect("bind must fail on a taken reply port");
    assert!(
        format!("{err:#}").contains(&reply_port.to_string()),
        "error was: {err:#}"
    );
}

// ---- a 0.7 sheet converted to 0.8 ----

/// The next `count` messages `sock` receives.
fn next_messages(sock: &UdpSocket, count: usize) -> Vec<OscMessage> {
    sock.set_read_timeout(Some(DEADLINE)).unwrap();
    let mut buf = [0u8; 65536];
    (0..count)
        .map(|n| {
            let (len, _) = sock
                .recv_from(&mut buf)
                .unwrap_or_else(|e| panic!("message {n} of {count}: {e}"));
            match rosc::decoder::decode_udp(&buf[..len]).unwrap().1 {
                OscPacket::Message(m) => m,
                other => panic!("{other:?}"),
            }
        })
        .collect()
}

fn send_message(from: &UdpSocket, to: SocketAddr, addr: &str, args: Vec<OscType>) {
    let p = OscPacket::Message(OscMessage {
        addr: addr.into(),
        args,
    });
    from.send_to(&rosc::encoder::encode(&p).unwrap(), to)
        .unwrap();
}

/// What the target and the client hear from a bridge on `sheet`: the startup subscription, two
/// commands, then two replies of the target.
fn dialogue_of(sheet: &str) -> (Vec<OscMessage>, Vec<OscMessage>) {
    let target = UdpSocket::bind("127.0.0.1:0").unwrap();
    let client = UdpSocket::bind("127.0.0.1:0").unwrap();
    let reply_port = pick_free_port();
    let mut doc: serde_json::Value = serde_json::from_str(sheet).unwrap();
    doc["device"]["transport"]["port"] = target.local_addr().unwrap().port().into();
    doc["device"]["transport"]["reply_port"] = reply_port.into();
    let root = crate::common::temp("osc-converted");
    crate::common::files(root.path(), &[("acme/live.json", &doc.to_string())]);
    let device = osc_bridge::device::load(root.path().join("acme/live.json"))
        .unwrap_or_else(|e| panic!("{e:#}\n{doc}"));
    let bridge = start_bridge(RuntimeOptions {
        device,
        midi_out_port_idx: 0,
        midi_in_port_idx: None,
        osc_bind: "127.0.0.1:0".parse().unwrap(),
        osc_clients: vec![client.local_addr().unwrap()],
        ws_bind: None,
        ws_allow_origins: Vec::new(),
        oscquery_bind: None,
    });
    send_message(
        &client,
        bridge,
        "/ableton/transport/tempo",
        vec![OscType::Float(124.5)],
    );
    send_message(
        &client,
        bridge,
        "/ableton/track/3/mute",
        vec![OscType::Bool(true)],
    );
    let sent = next_messages(&target, 3);
    let back: SocketAddr = format!("127.0.0.1:{reply_port}").parse().unwrap();
    send_message(
        &target,
        back,
        "/live/song/get/tempo",
        vec![OscType::Float(98.0)],
    );
    send_message(
        &target,
        back,
        "/live/track/2/name",
        vec![OscType::String("Bass".into())],
    );
    (sent, next_messages(&client, 2))
}

#[test]
fn a_0_7_osc_sheet_converted_to_0_8_sends_and_reports_the_same_messages() {
    let original = serde_json::json!({"$schema":"https://w3id.org/osd/0.7/device.schema.json","device":{"name":"Live","vendor":"Ableton","osc_prefix":"/ableton","kind":"software","transport":{"kind":"osc","host":"127.0.0.1","port":9000,"reply_port":9001}},"commands":[{"osc":"/transport/tempo","args":[{"name":"bpm","type":"float"}],"forward":{"path":"/live/song/set/tempo","args":[{"arg":"bpm"}]}},{"osc":["/track/",{"capture":"n"},"/mute"],"args":[{"name":"n","type":"u7"},{"name":"on","type":"bool"}],"forward":{"path":["/live/track/",{"capture":"n"}],"args":["mute",2,0.5,{"arg":"on"},{"arg":"n"}]}}],"replies":[{"match_osc":"/live/song/get/tempo","match_args":[{"name":"bpm","type":"float"}],"emit_osc":"/transport/tempo","emit_args":[{"capture":"bpm"}]},{"match_osc":["/live/track/",{"capture":"n"},"/name"],"match_args":[{"name":"label","type":"string"}],"emit_osc":["/track/",{"capture":"n"},"/name"],"emit_args":[{"capture":"label"},{"capture":"n"},true]}],"subscriptions":[{"on":"startup","forward":{"path":"/live/song/start_listen/tempo","args":[1,"all"]}}]}).to_string();
    let converted = osd::convert_to(&original, osd::Kind::Device, osd::Version::V0_8).unwrap();
    let (sent, reported) = dialogue_of(&original);
    let addresses =
        |messages: &[OscMessage]| messages.iter().map(|m| m.addr.clone()).collect::<Vec<_>>();
    assert_eq!(
        addresses(&sent),
        [
            "/live/song/start_listen/tempo",
            "/live/song/set/tempo",
            "/live/track/3"
        ]
    );
    assert_eq!(
        addresses(&reported),
        ["/ableton/transport/tempo", "/ableton/track/2/name"]
    );
    assert_eq!(dialogue_of(&converted), (sent, reported));
}
