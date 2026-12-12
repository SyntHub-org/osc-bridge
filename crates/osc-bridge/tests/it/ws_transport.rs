//! WebSocket transport tests. Two layers:
//!
//! 1. Transport-level: `ws::serve` + `WsClients` in isolation — binary frames
//!    decode to OSC packets and reach the dispatch callback; broadcasts reach
//!    every connected client; text frames are ignored; a disconnected client
//!    is pruned from the registry.
//! 2. End-to-end: a full bridge (`Runtime::bind`, then `serve`) on an OSC-passthrough device with
//!    `ws_bind` set — a WS client's frames flow to the UDP target and the
//!    target's replies flow back to the WS client, proving "WS client ≡
//!    --osc-client".
//!
//! No hardware required.

use crate::common::device_of;
use osc_bridge::ws::{self, WsClients, WsDispatch};
use osc_bridge::{Runtime, RuntimeOptions};
use rosc::{OscMessage, OscPacket, OscType};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

fn encode(msg: OscMessage) -> Vec<u8> {
    rosc::encoder::encode(&OscPacket::Message(msg)).unwrap()
}

fn decode(bytes: &[u8]) -> OscMessage {
    match rosc::decoder::decode_udp(bytes).unwrap().1 {
        OscPacket::Message(m) => m,
        other => panic!("expected message, got {other:?}"),
    }
}

fn connect(port: u16) -> WebSocket<MaybeTlsStream<TcpStream>> {
    let (socket, _resp) = tungstenite::connect(format!("ws://127.0.0.1:{port}"))
        .expect("WS connect");
    if let MaybeTlsStream::Plain(s) = socket.get_ref() {
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    }
    socket
}

/// Read frames until a binary one arrives (skipping pings), with a deadline.
fn next_binary(socket: &mut WebSocket<MaybeTlsStream<TcpStream>>) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match socket.read() {
            Ok(Message::Binary(b)) => return b.to_vec(),
            Ok(_) => continue,
            Err(e) => panic!("WS client read: {e}"),
        }
    }
    panic!("no binary frame within deadline");
}

fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if cond() { return; }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timeout waiting for {what}");
}

#[test]
fn ws_binary_frames_reach_dispatch_and_broadcasts_reach_client() {
    let (tx, rx) = mpsc::channel::<OscMessage>();
    let dispatch: WsDispatch = Arc::new(move |pkt, _from| {
        if let OscPacket::Message(m) = pkt { let _ = tx.send(m); }
    });
    let clients = WsClients::new();
    let addr = ws::serve("127.0.0.1:0", clients.clone(), dispatch, vec![]).unwrap();

    let mut socket = connect(addr.port());
    wait_until("client registration", || clients.has_clients());

    // Inbound: binary WS frame → dispatch.
    let msg = OscMessage {
        addr: "/minilab3/pad/3/color".into(),
        args: vec![OscType::Int(127), OscType::Int(0), OscType::Int(64)],
    };
    socket.send(Message::Binary(encode(msg).into())).unwrap();
    let got = rx.recv_timeout(Duration::from_secs(2)).expect("dispatch");
    assert_eq!(got.addr, "/minilab3/pad/3/color");
    assert_eq!(got.args.len(), 3);

    // Text frames are ignored — nothing must reach dispatch.
    socket.send(Message::Text("not osc".into())).unwrap();
    assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());

    // Outbound: broadcast → binary frame on the client, byte-identical OSC.
    let out = OscMessage {
        addr: "/minilab3/knob/1".into(),
        args: vec![OscType::Float(0.5)],
    };
    clients.broadcast(&encode(out));
    let m = decode(&next_binary(&mut socket));
    assert_eq!(m.addr, "/minilab3/knob/1");
    assert!(matches!(m.args[0], OscType::Float(f) if (f - 0.5).abs() < 0.001));
}

#[test]
fn ws_broadcast_fans_out_to_every_client_and_prunes_on_disconnect() {
    let dispatch: WsDispatch = Arc::new(|_pkt, _from| {});
    let clients = WsClients::new();
    let addr = ws::serve("127.0.0.1:0", clients.clone(), dispatch, vec![]).unwrap();

    let mut a = connect(addr.port());
    let mut b = connect(addr.port());
    wait_until("both clients registered", || clients.client_count() == 2);

    let out = OscMessage { addr: "/bridge/status/device".into(),
                           args: vec![OscType::String("x".into())] };
    clients.broadcast(&encode(out));
    assert_eq!(decode(&next_binary(&mut a)).addr, "/bridge/status/device");
    assert_eq!(decode(&next_binary(&mut b)).addr, "/bridge/status/device");

    // Close one client; the registry prunes it on subsequent broadcasts.
    b.close(None).unwrap();
    drop(b);
    let out = OscMessage { addr: "/x".into(), args: vec![] };
    wait_until("pruning down to one client", || {
        clients.broadcast(&encode(out.clone()));
        clients.client_count() == 1
    });
    // The surviving client still receives frames.
    assert_eq!(decode(&next_binary(&mut a)).addr, "/x");
}

// ---- End-to-end: WS client ≡ --osc-client on a passthrough OSC device ----

fn passthrough_like(target_port: u16, reply_port: u16) -> osd::Device {
    device_of(&format!(r#"{{
        "device": {{ "name": "Passthrough (fake)", "vendor": "Test", "revision": "1", "osc_prefix": "/sonicpi", "kind": "software",
            "transport": {{ "kind": "osc", "host": "127.0.0.1", "port": {target_port}, "reply_port": {reply_port},
                "passthrough_prefix": "" }} }}
    }}"#))
}

fn pick_free_udp_port() -> u16 {
    UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn pick_free_tcp_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

#[test]
fn ws_client_end_to_end_on_osc_passthrough_runtime() {
    let fake_target = UdpSocket::bind("127.0.0.1:0").unwrap();
    fake_target.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let target_port = fake_target.local_addr().unwrap().port();

    let reply_port = pick_free_udp_port();
    let ws_port = pick_free_tcp_port();

    let opts = RuntimeOptions {
        device: passthrough_like(target_port, reply_port),
        midi_out_port_idx: 0,
        midi_in_port_idx: None,
        osc_bind: "127.0.0.1:0".to_string(),
        osc_clients: vec![],
        ws_bind: Some(format!("127.0.0.1:{ws_port}")),
        ws_allow_origins: vec![],
        oscquery_bind: None,
    };
    // Bound once `bind` returns: the WebSocket listener is up, no sleep needed.
    let bound = Runtime::bind(opts).unwrap_or_else(|e| panic!("bridge failed to bind: {e:#}"));
    std::thread::spawn(move || {
        let _ = bound.serve();
    });

    let mut socket = connect(ws_port);

    // WS → bridge → UDP target: /sonicpi/cue/foo strips to /cue/foo.
    let cmd = OscMessage {
        addr: "/sonicpi/cue/foo".into(),
        args: vec![OscType::String("hello".into()), OscType::Int(42)],
    };
    socket.send(Message::Binary(encode(cmd).into())).unwrap();

    let mut buf = [0u8; 65536];
    let (n, _) = fake_target.recv_from(&mut buf).expect("passthrough forward");
    let m = decode(&buf[..n]);
    assert_eq!(m.addr, "/cue/foo");
    assert!(matches!(&m.args[0], OscType::String(s) if s == "hello"));
    assert!(matches!(m.args[1], OscType::Int(42)));

    // UDP target → bridge reply port → WS client: prefixed re-emission.
    let reply = OscMessage { addr: "/trigger/foo".into(),
                             args: vec![OscType::Float(1.5)] };
    fake_target
        .send_to(&encode(reply), format!("127.0.0.1:{reply_port}"))
        .unwrap();
    let m = decode(&next_binary(&mut socket));
    assert_eq!(m.addr, "/sonicpi/trigger/foo");
    assert!(matches!(m.args[0], OscType::Float(f) if (f - 1.5).abs() < 0.01));
}

// ---- A fault and a `/bridge/done` reach the client that asked, alone ----

fn say(socket: &mut WebSocket<MaybeTlsStream<TcpStream>>, addr: &str, args: Vec<OscType>) {
    socket.send(Message::Binary(encode(OscMessage { addr: addr.into(), args }).into())).unwrap();
}

fn heard(socket: &mut WebSocket<MaybeTlsStream<TcpStream>>) -> OscMessage {
    decode(&next_binary(socket))
}

/// Connects and syncs: once its own `/bridge/done` is read, the client is registered.
fn connect_synced(port: u16, tag: &str) -> WebSocket<MaybeTlsStream<TcpStream>> {
    let mut socket = connect(port);
    say(&mut socket, "/bridge/sync", vec![OscType::String(tag.into())]);
    loop {
        let m = heard(&mut socket);
        if m.addr == "/bridge/done" && m.args == vec![OscType::String(tag.into())] {
            return socket;
        }
    }
}

/// `a` asks for something refused, then syncs; `b` hears none of it. The device then speaks
/// (`marker`, to every client): it is the next thing each of them hears.
fn assert_answers_reach_the_asker_alone(ws_port: u16, refused: &str, device: &UdpSocket, reply_port: u16, marker: &str) {
    let mut a = connect_synced(ws_port, "a");
    let mut b = connect_synced(ws_port, "b");

    say(&mut a, refused, vec![]);
    say(&mut a, "/bridge/sync", vec![OscType::Int(7)]);
    let fault = heard(&mut a);
    assert_eq!(fault.addr, "/bridge/fault", "{fault:?}");
    assert_eq!(fault.args[0], OscType::String(refused.into()));
    let done = heard(&mut a);
    assert_eq!((done.addr.as_str(), done.args), ("/bridge/done", vec![OscType::Int(7)]));

    device.send_to(&encode(OscMessage { addr: "/marker".into(), args: vec![] }), format!("127.0.0.1:{reply_port}")).unwrap();
    assert_eq!(heard(&mut b).addr, marker, "the other client hears the device, not the asker's answers");
    assert_eq!(heard(&mut a).addr, marker);
}

#[test]
fn a_fault_and_a_done_reach_the_websocket_client_that_asked_alone() {
    let device = UdpSocket::bind("127.0.0.1:0").unwrap();
    let reply_port = pick_free_udp_port();
    let ws_port = pick_free_tcp_port();
    let bound = Runtime::bind(RuntimeOptions {
        device: passthrough_like(device.local_addr().unwrap().port(), reply_port),
        midi_out_port_idx: 0,
        midi_in_port_idx: None,
        osc_bind: "127.0.0.1:0".to_string(),
        osc_clients: vec![],
        ws_bind: Some(format!("127.0.0.1:{ws_port}")),
        ws_allow_origins: vec![],
        oscquery_bind: None,
    })
    .unwrap_or_else(|e| panic!("bridge failed to bind: {e:#}"));
    std::thread::spawn(move || {
        let _ = bound.serve();
    });
    assert_answers_reach_the_asker_alone(ws_port, "/elsewhere/x", &device, reply_port, "/sonicpi/marker");
}

#[test]
fn an_orchestrator_answers_the_websocket_client_that_asked_alone() {
    let device = UdpSocket::bind("127.0.0.1:0").unwrap();
    let target_port = device.local_addr().unwrap().port();
    let reply_port = pick_free_udp_port();
    let ws_port = pick_free_tcp_port();
    let _started = crate::common::orchestrator_rig::start_orchestrator("ws-asker", |_osc_port, dir| {
        let path = dir.join("sonicpi.json");
        std::fs::write(&path, format!(r#"{{ "device": {{ "name": "Passthrough", "vendor": "Test", "osc_prefix": "/sonicpi",
            "kind": "software", "transport": {{ "kind": "osc", "host": "127.0.0.1", "port": {target_port},
            "reply_port": {reply_port}, "passthrough_prefix": "" }} }} }}"#)).unwrap();
        (
            format!("ws_bind = \"127.0.0.1:{ws_port}\""),
            format!("[[devices]]\nspec = \"{}\"\n", path.display().to_string().replace('\\', "\\\\")),
        )
    });
    assert_answers_reach_the_asker_alone(ws_port, "/nobody/x", &device, reply_port, "/sonicpi/marker");
}

// ---- At most 32 clients at once ----

const MAX_CLIENTS: usize = 32;

/// A client connection that may be refused: `None` when the handshake is.
fn try_connect(port: u16) -> Option<WebSocket<TcpStream>> {
    let stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    tungstenite::client(format!("ws://127.0.0.1:{port}"), stream).ok().map(|(s, _)| s)
}

/// A refused connection ends; it does not stay open, silent or served.
fn assert_refused(socket: Option<WebSocket<TcpStream>>) {
    let Some(mut socket) = socket else { return };
    match socket.read() {
        Ok(Message::Close(_)) => {}
        Ok(other) => panic!("the connection over the limit is served: {other:?}"),
        Err(tungstenite::Error::Io(e))
            if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) =>
        {
            panic!("the connection over the limit stays open")
        }
        Err(_) => {}
    }
}

#[test]
fn a_websocket_connection_over_32_is_refused_and_a_departure_frees_the_place() {
    let dispatch: WsDispatch = Arc::new(|_pkt, _from| {});
    let clients = WsClients::new();
    let addr = ws::serve("127.0.0.1:0", clients.clone(), dispatch, vec![]).unwrap();
    let mut held: Vec<_> = (0..MAX_CLIENTS).map(|_| connect(addr.port())).collect();
    wait_until("32 clients registered", || clients.client_count() == MAX_CLIENTS);

    for _ in 0..2 {
        assert_refused(try_connect(addr.port()));
    }
    clients.broadcast(&encode(OscMessage { addr: "/still".into(), args: vec![] }));
    for socket in &mut held {
        assert_eq!(heard(socket).addr, "/still", "the clients already there are served");
    }

    let mut leaving = held.pop().unwrap();
    leaving.close(None).unwrap();
    while leaving.read().is_ok() {}
    drop(leaving);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(mut socket) = try_connect(addr.port()) {
            std::thread::sleep(Duration::from_millis(20));
            clients.broadcast(&encode(OscMessage { addr: "/welcome".into(), args: vec![] }));
            if matches!(socket.read(), Ok(Message::Binary(_))) {
                return;
            }
        }
        assert!(Instant::now() < deadline, "the place of the client that left is not given back");
    }
}

#[test]
fn connections_still_in_their_handshake_count_in_the_32() {
    let dispatch: WsDispatch = Arc::new(|_pkt, _from| {});
    let addr = ws::serve("127.0.0.1:0", WsClients::new(), dispatch, vec![]).unwrap();
    let _silent: Vec<_> = (0..MAX_CLIENTS).map(|_| TcpStream::connect(addr).unwrap()).collect();
    assert_refused(try_connect(addr.port()));
}

// ---- Origin check: a site open in the browser must not reach the bridge ----

#[test]
fn origin_rule_accepts_local_pages_and_listed_sites_only() {
    use osc_bridge::ws::origin_allowed;
    assert!(origin_allowed(None, &[]), "scripts and native apps send no origin");
    for local in ["http://localhost:5173", "https://127.0.0.1", "http://[::1]:8080"] {
        assert!(origin_allowed(Some(local), &[]), "{local}");
    }
    assert!(!origin_allowed(Some("https://evil.example"), &[]));
    assert!(!origin_allowed(Some("http://localhost.evil.example"), &[]));
    assert!(!origin_allowed(Some("null"), &[]), "sandboxed or file:// pages need an explicit allow");
    assert!(origin_allowed(Some("https://app.example"), &["https://app.example".into()]));
    assert!(origin_allowed(Some("null"), &["null".into()]));
    assert!(origin_allowed(Some("https://evil.example"), &["*".into()]));
}

fn connect_with_origin(port: u16, origin: &str) -> Result<(), tungstenite::Error> {
    use tungstenite::client::IntoClientRequest;
    let mut req = format!("ws://127.0.0.1:{port}").into_client_request().unwrap();
    req.headers_mut().insert("Origin", origin.parse().unwrap());
    tungstenite::connect(req).map(|_| ())
}

#[test]
fn foreign_origin_handshake_is_refused_with_403() {
    let dispatch: WsDispatch = Arc::new(|_pkt, _from| {});
    let addr = ws::serve("127.0.0.1:0", WsClients::new(), dispatch, vec![]).unwrap();
    match connect_with_origin(addr.port(), "https://evil.example") {
        Err(tungstenite::Error::Http(resp)) => assert_eq!(resp.status(), 403),
        other => panic!("expected a 403, got {other:?}"),
    }
    assert!(connect_with_origin(addr.port(), "http://localhost:5173").is_ok());
}
