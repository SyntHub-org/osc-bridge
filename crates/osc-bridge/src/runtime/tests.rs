use super::*;

const SCHEMA: &str = "https://w3id.org/osd/0.5/device.schema.json";

/// A 0.5 driver from the keys after `device` (leading comma included), in its 0.7 form.
fn device(body: &str) -> osd::Device {
    let text = format!(
        r#"{{"$schema":"{SCHEMA}","device":{{"name":"n","vendor":"v","osc_prefix":"/n"}}{body}}}"#
    );
    let text = osd::convert_to(&text, osd::Kind::Device, osd::Version::V0_7)
        .unwrap_or_else(|e| panic!("{e}\n{text}"));
    match osd::read(&text, osd::Kind::Device).unwrap_or_else(|e| panic!("{e}\n{text}")) {
        osd::Descriptor::Device(d) => *d,
        _ => unreachable!(),
    }
}

/// The `forward` of the one command `/c` of a driver.
fn forward(forward: &str) -> osd::Forward {
    device(&format!(
        r#","commands":[{{"osc":"/c","forward":{forward}}}]"#
    ))
    .commands
    .unwrap()
    .remove(0)
    .forward
    .unwrap()
}

// ---- expressions and paths ----

#[test]
fn eval_simple_add() {
    let mut b = Bindings::new();
    b.set_u7("pad", 10);
    assert_eq!(eval_expr("pad + 4", &b).unwrap(), 14);
}
#[test]
fn eval_ternary() {
    let mut b = Bindings::new();
    b.set_u7("pad", 10);
    assert_eq!(eval_expr("pad > 7 ? 12 : 0", &b).unwrap(), 12);
    b.set_u7("pad", 3);
    assert_eq!(eval_expr("pad > 7 ? 12 : 0", &b).unwrap(), 0);
}
#[test]
fn path_match_with_capture() {
    let parts = parse_osc_tpl("/minilab3/pad/{pad}/color");
    let caps = match_osc_path(&parts, "/minilab3/pad/3/color").unwrap();
    assert_eq!(caps.get("pad").unwrap(), "3");
}

#[test]
fn an_exact_address_is_matched_before_a_capture() {
    let dev =
        device(r#","commands":[{"osc":["/param/",{"capture":"id"}]},{"osc":"/param/cutoff"}]"#);
    let cmds = build_command_map(&dev);
    let first = cmds
        .iter()
        .find(|h| match_osc_path(&h.pattern_parts, "/n/param/cutoff").is_some())
        .unwrap();
    assert_eq!(first.cmd.osc, osd::Address::Text("/param/cutoff".into()));
    assert!(cmds
        .iter()
        .any(|h| match_osc_path(&h.pattern_parts, "/n/param/level").is_some()));
}

// ---- OSC transport (software drivers) ----

#[test]
fn forward_msg_literal_int_arg() {
    let f = forward(r#"{"path":"/live/song/start_playing","args":[120]}"#);
    let m = build_forward_msg(&f, &HashMap::new()).unwrap();
    assert_eq!(m.addr, "/live/song/start_playing");
    assert!(matches!(m.args[0], OscType::Int(120)));
}

#[test]
fn forward_msg_placeholder_args_resolved_from_bindings() {
    let f = forward(r#"{"path":"/live/track/set/volume","args":[{"arg":"n"},{"arg":"v"}]}"#);
    let mut b = HashMap::new();
    b.insert("n".into(), OscType::Int(3));
    b.insert("v".into(), OscType::Float(0.75));
    let m = build_forward_msg(&f, &b).unwrap();
    assert!(matches!(m.args[0], OscType::Int(3)));
    assert!(matches!(m.args[1], OscType::Float(_)));
}

#[test]
fn forward_msg_path_with_placeholder() {
    let f = forward(r#"{"path":["/track/",{"capture":"n"},"/state"],"args":[]}"#);
    let mut b = HashMap::new();
    b.insert("n".into(), OscType::Int(5));
    let m = build_forward_msg(&f, &b).unwrap();
    assert_eq!(m.addr, "/track/5/state");
}

#[test]
fn forward_msg_literal_string_pass_through() {
    let f = forward(r#"{"path":"/x","args":["literal"]}"#);
    let m = build_forward_msg(&f, &HashMap::new()).unwrap();
    assert!(matches!(&m.args[0], OscType::String(s) if s == "literal"));
}

#[test]
fn coerce_str_to_int_and_bool() {
    assert!(matches!(
        coerce_str_to_osc("42", osd::ArgType::Int),
        Some(OscType::Int(42))
    ));
    assert!(matches!(
        coerce_str_to_osc("true", osd::ArgType::Bool),
        Some(OscType::Bool(true))
    ));
    assert!(matches!(
        coerce_str_to_osc("0", osd::ArgType::Bool),
        Some(OscType::Bool(false))
    ));
}

#[test]
fn osc_type_match_accepts_long_for_int_and_double_for_float() {
    assert!(osc_type_matches(&OscType::Int(1), osd::ArgType::Int));
    assert!(osc_type_matches(&OscType::Long(1), osd::ArgType::Int));
    assert!(osc_type_matches(&OscType::Float(0.5), osd::ArgType::Float));
    assert!(osc_type_matches(&OscType::Double(0.5), osd::ArgType::Float));
    assert!(!osc_type_matches(&OscType::Int(1), osd::ArgType::String));
}

#[test]
fn full_osc_driver_json_reads_through_osd() {
    let dev = device(
        r#","commands":[
            { "osc": "/transport/play", "forward": { "path": "/live/song/start_playing", "args": [] } },
            { "osc": "/transport/tempo", "args": [{"name":"bpm","type":"float"}],
              "forward": { "path": "/live/song/set/tempo", "args": [{"arg":"bpm"}] } } ],
        "subscriptions": [ { "on": "startup", "forward": { "path": "/live/song/start_listen/tempo", "args": [] } } ],
        "replies": [ { "match_osc": "/live/song/get/tempo", "match_args": [{"name":"bpm","type":"float"}],
            "emit_osc": "/transport/tempo", "emit_args": [{"capture":"bpm"}] } ]"#,
    );
    let commands = dev.commands.as_ref().unwrap();
    assert_eq!(commands.len(), 2);
    assert!(commands[0].forward.is_some());
    assert!(commands[0].frame.is_none());
    assert_eq!(dev.subscriptions.as_ref().map(Vec::len), Some(1));
    assert_eq!(
        dev.replies.as_ref().unwrap()[0]
            .match_args
            .as_ref()
            .map(Vec::len),
        Some(1)
    );
}

#[test]
fn emit_osc_reply_substitutes_bindings_and_prefixes() {
    let mut b = HashMap::new();
    b.insert("bpm".into(), OscType::Float(124.5));
    let reply = device(r#","replies":[{"match_osc":"/live/song/get/tempo","match_args":[{"name":"bpm","type":"float"}],
        "emit_osc":"/transport/tempo","emit_args":[{"capture":"bpm"}]}]"#).replies.unwrap().remove(0);
    let emitted = reply.emit_osc.clone().unwrap();
    let m = emit_osc_reply_typed(&emitted, reply.emit_args.as_deref(), "/ableton", &b);
    assert_eq!(m.addr, "/ableton/transport/tempo");
    assert_eq!(m.args.len(), 1);
    match &m.args[0] {
        OscType::Float(f) => assert!((*f - 124.5).abs() < 0.01),
        other => panic!("wrong arg type: {other:?}"),
    }
}

#[test]
fn passthrough_strips_prefix_when_empty_target() {
    // device.osc_prefix = "/sonicpi", passthrough_prefix = ""
    // /sonicpi/cue/foo → /cue/foo
    let addr = "/sonicpi/cue/foo";
    let osc_prefix = "/sonicpi";
    let pt = "";
    let rest = addr.strip_prefix(osc_prefix).unwrap();
    let new_addr = if pt.is_empty() {
        rest.to_string()
    } else {
        format!("{pt}{rest}")
    };
    assert_eq!(new_addr, "/cue/foo");
}

#[test]
fn passthrough_replaces_prefix_when_set() {
    // device.osc_prefix = "/sc", passthrough_prefix = "/notify"
    // /sc/sync → /notify/sync
    let addr = "/sc/sync";
    let osc_prefix = "/sc";
    let pt = "/notify";
    let rest = addr.strip_prefix(osc_prefix).unwrap();
    let new_addr = if pt.is_empty() {
        rest.to_string()
    } else {
        format!("{pt}{rest}")
    };
    assert_eq!(new_addr, "/notify/sync");
}

#[test]
fn build_bindings_combines_path_caps_and_positional_args() {
    let cmd = device(
        r#","commands":[{"osc":["/track/",{"capture":"n"},"/volume"],
        "args":[{"name":"n","type":"int"},{"name":"v","type":"float"}]}]"#,
    )
    .commands
    .unwrap()
    .remove(0);
    let mut caps = HashMap::new();
    caps.insert("n".into(), "7".to_string());
    let b = build_forward_bindings(&cmd, &caps, &[OscType::Float(0.5)]);
    assert!(matches!(b.get("n").unwrap(), OscType::Int(7)));
    assert!(matches!(b.get("v").unwrap(), OscType::Float(_)));
}

// ---- a MIDI send fault reaches the author of a read in progress ----

#[test]
fn a_midi_send_fault_reaches_the_author_of_a_read_in_progress_and_the_declared_clients() {
    let dev = device(
        r#","sysex":{"header":[240,67],"footer":[247]},
        "params":{"value_type":"u7","set_frame":[{"arg":"p"},{"arg":"val"}],"get_frame":[{"arg":"p"}],
        "entries":[{"osc":"/out/pan","pr":0,"p":9,"c":0,"r":0,"range":[0,127]}]}"#,
    );
    let (tx, _rx) = bounded::<crate::programs::Paced>(8);
    let st = DeviceDispatch::build(dev, tx);
    let declared: Arc<Mutex<Vec<OscMessage>>> = Arc::default();
    let sink = declared.clone();
    let send_osc: SendOsc = Arc::new(move |m| sink.lock().unwrap().push(m));
    let heard: Arc<Mutex<Vec<(SocketAddr, OscMessage)>>> = Arc::default();
    let sink = heard.clone();
    let reply_to: ReplyTo = Arc::new(move |to, m| sink.lock().unwrap().push((to, m)));
    let asker: SocketAddr = "127.0.0.1:9201".parse().unwrap();
    let get = OscMessage {
        addr: "/n/param/get".into(),
        args: [0, 9, 0, 0].map(OscType::Int).to_vec(),
    };
    dispatch_packet_to_device(&st, OscPacket::Message(get), &send_osc, &reply_to, asker);
    assert!(heard.lock().unwrap().is_empty(), "the read itself is fine");

    midi_send_fault(&send_osc, "port gone");

    let faults = |ms: Vec<OscMessage>| {
        ms.into_iter()
            .filter(|m| m.addr == "/bridge/fault")
            .collect::<Vec<_>>()
    };
    let declared = faults(declared.lock().unwrap().clone());
    let to_asker = faults(
        heard
            .lock()
            .unwrap()
            .iter()
            .filter(|(to, _)| *to == asker)
            .map(|(_, m)| m.clone())
            .collect(),
    );
    assert_eq!(declared.len(), 1);
    assert_eq!(to_asker.len(), 1);
    assert_eq!(
        to_asker[0].args,
        vec![
            OscType::String("midi out".into()),
            OscType::String("MIDI send refused: port gone".into())
        ]
    );
}

#[test]
fn a_midi_send_fault_with_no_read_in_progress_goes_to_the_declared_clients_alone() {
    let (tx, _rx) = bounded::<crate::programs::Paced>(8);
    let _st = DeviceDispatch::build(device(""), tx);
    let declared: Arc<Mutex<Vec<OscMessage>>> = Arc::default();
    let sink = declared.clone();
    let send_osc: SendOsc = Arc::new(move |m| sink.lock().unwrap().push(m));
    midi_send_fault(&send_osc, "port gone");
    assert_eq!(declared.lock().unwrap().len(), 1);
}

// ---- a WebSocket client that reads a parameter hears the answer once ----

type Ws = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;

fn ws_next(ws: &mut Ws) -> OscMessage {
    loop {
        if let tungstenite::Message::Binary(b) = ws.read().expect("a frame") {
            match rosc::decoder::decode_udp(&b).unwrap().1 {
                OscPacket::Message(m) => return m,
                other => panic!("{other:?}"),
            }
        }
    }
}

/// Two WebSocket clients on the bridge's own wiring (what it broadcasts reaches every client,
/// what it answers goes by `ws_reply_to`). The first `readers` of them read the pan, then
/// `device` speaks; gives, per client, how many messages at `addr` it heard.
fn heard_by_each_client(
    readers: usize,
    addr: &str,
    device_speaks: impl Fn(&DeviceDispatch, &SendOsc),
) -> [usize; 2] {
    let dev = device(
        r#","sysex":{"header":[240,67],"footer":[247]},
        "params":{"value_type":"u7","set_frame":[{"arg":"p"},{"arg":"val"}],"get_frame":[{"arg":"p"}],
        "entries":[{"osc":"/out/pan","pr":0,"p":9,"c":0,"r":0,"range":[0,127]}]},
        "replies":[{"match_frame":[9,{"capture":"v"}],"emit_osc":"/n/out/pan","emit_args":[{"capture":"v"}]}]"#,
    );
    let (tx, rx) = bounded::<crate::programs::Paced>(8);
    let st = Arc::new(DeviceDispatch::build(dev, tx));
    let clients = crate::ws::WsClients::new();
    let all = clients.clone();
    let send_osc: SendOsc =
        Arc::new(move |m| all.broadcast(&rosc::encoder::encode(&OscPacket::Message(m)).unwrap()));
    let reply_to = ws_reply_to(Some(clients.clone()));
    let (state, send) = (st.clone(), send_osc.clone());
    let dispatch: crate::ws::WsDispatch =
        Arc::new(move |pkt, from| dispatch_packet_to_device(&state, pkt, &send, &reply_to, from));
    let bound = crate::ws::serve("127.0.0.1:0", clients.clone(), dispatch, vec![]).unwrap();

    let mut sockets: [Ws; 2] = std::array::from_fn(|_| {
        let (ws, _) = tungstenite::connect(format!("ws://{bound}")).unwrap();
        if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws.get_ref() {
            s.set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
        }
        ws
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while clients.client_count() < 2 {
        assert!(
            std::time::Instant::now() < deadline,
            "both clients register"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let get = OscMessage {
        addr: "/n/param/get".into(),
        args: [0, 9, 0, 0].map(OscType::Int).to_vec(),
    };
    for ws in sockets.iter_mut().take(readers) {
        let bytes = rosc::encoder::encode(&OscPacket::Message(get.clone())).unwrap();
        ws.send(tungstenite::Message::Binary(bytes.into())).unwrap();
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("the read is sent to the device");
    }

    device_speaks(&st, &send_osc);
    send_osc(OscMessage {
        addr: "/marker".into(),
        args: vec![],
    });

    sockets.map(|mut ws| {
        let mut count = 0;
        loop {
            match ws_next(&mut ws).addr {
                a if a == "/marker" => return count,
                a if a == addr => count += 1,
                _ => {}
            }
        }
    })
}

#[test]
fn each_websocket_client_hears_the_answer_to_a_read_once() {
    for readers in [1, 2] {
        let heard = heard_by_each_client(readers, "/n/out/pan", |st, send_osc| {
            handle_midi_in(
                &[0xF0, 0x43, 9, 64, 0xF7],
                &st.device,
                send_osc,
                &st.routes,
                &st.scripts,
            )
        });
        assert_eq!(heard, [1, 1], "{readers} reader(s)");
    }
}

#[test]
fn each_websocket_client_hears_the_midi_out_fault_of_a_read_once() {
    for readers in [1, 2] {
        let heard = heard_by_each_client(readers, "/bridge/fault", |_, send_osc| {
            midi_send_fault(send_osc, "port gone")
        });
        assert_eq!(heard, [1, 1], "{readers} reader(s)");
    }
}

// ---- a UDP client that reads a parameter hears the answer once ----

fn udp_socket() -> UdpSocket {
    let s = UdpSocket::bind("127.0.0.1:0").unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_millis(150)))
        .unwrap();
    s
}

fn udp_heard(socket: &UdpSocket, addr: &str) -> usize {
    let mut buf = [0u8; 65536];
    let mut count = 0;
    while let Ok((n, _)) = socket.recv_from(&mut buf) {
        if let Ok((_, OscPacket::Message(m))) = rosc::decoder::decode_udp(&buf[..n]) {
            if m.addr == addr {
                count += 1;
            }
        }
    }
    count
}

/// Two declared UDP clients (`--osc-client`) and an undeclared socket, on the bridge's own wiring
/// (what it broadcasts goes to the declared clients, what it answers goes by `udp_reply_to`).
/// `reader` reads the pan from the address `asker_of(declared, undeclared)`, then `device` speaks;
/// gives how many messages at `addr` each of the two declared clients and the undeclared socket heard.
fn udp_heard_by_each(
    asker_of: impl Fn(&[UdpSocket; 2], &UdpSocket) -> SocketAddr,
    addr: &str,
    device_speaks: impl Fn(&DeviceDispatch, &SendOsc),
) -> [usize; 3] {
    let dev = device(
        r#","sysex":{"header":[240,67],"footer":[247]},
        "params":{"value_type":"u7","set_frame":[{"arg":"p"},{"arg":"val"}],"get_frame":[{"arg":"p"}],
        "entries":[{"osc":"/out/pan","pr":0,"p":9,"c":0,"r":0,"range":[0,127]}]},
        "replies":[{"match_frame":[9,{"capture":"v"}],"emit_osc":"/n/out/pan","emit_args":[{"capture":"v"}]}]"#,
    );
    let (tx, rx) = bounded::<crate::programs::Paced>(8);
    let st = DeviceDispatch::build(dev, tx);
    let declared = [udp_socket(), udp_socket()];
    let undeclared = udp_socket();
    let declared_addrs: Vec<SocketAddr> =
        declared.iter().map(|s| s.local_addr().unwrap()).collect();
    let out = udp_socket();
    let targets = declared_addrs.clone();
    let send_osc: SendOsc = Arc::new(move |m| {
        let bytes = rosc::encoder::encode(&OscPacket::Message(m)).unwrap();
        for t in &targets {
            let _ = out.send_to(&bytes, t);
        }
    });
    let reply_to = udp_reply_to(udp_socket(), declared_addrs);

    let asker = asker_of(&declared, &undeclared);
    let get = OscMessage {
        addr: "/n/param/get".into(),
        args: [0, 9, 0, 0].map(OscType::Int).to_vec(),
    };
    dispatch_packet_to_device(&st, OscPacket::Message(get), &send_osc, &reply_to, asker);
    rx.recv_timeout(std::time::Duration::from_secs(5))
        .expect("the read is sent to the device");

    device_speaks(&st, &send_osc);

    [
        udp_heard(&declared[0], addr),
        udp_heard(&declared[1], addr),
        udp_heard(&undeclared, addr),
    ]
}

fn pan_spoken(st: &DeviceDispatch, send_osc: &SendOsc) {
    handle_midi_in(
        &[0xF0, 0x43, 9, 64, 0xF7],
        &st.device,
        send_osc,
        &st.routes,
        &st.scripts,
    )
}

fn port_refuses(_: &DeviceDispatch, send_osc: &SendOsc) {
    midi_send_fault(send_osc, "port gone")
}

#[test]
fn a_declared_udp_client_that_reads_from_its_declared_address_hears_the_answer_once() {
    let heard = udp_heard_by_each(|d, _| d[0].local_addr().unwrap(), "/n/out/pan", pan_spoken);
    assert_eq!(heard, [1, 1, 0]);
}

#[test]
fn an_undeclared_udp_reader_and_the_declared_clients_each_hear_the_answer_once() {
    let heard = udp_heard_by_each(|_, u| u.local_addr().unwrap(), "/n/out/pan", pan_spoken);
    assert_eq!(heard, [1, 1, 1]);
}

#[test]
fn a_declared_udp_client_that_reads_from_another_port_is_an_undeclared_reader() {
    let other = udp_socket();
    let heard = udp_heard_by_each(|_, _| other.local_addr().unwrap(), "/n/out/pan", pan_spoken);
    assert_eq!(heard, [1, 1, 0]);
    assert_eq!(
        udp_heard(&other, "/n/out/pan"),
        1,
        "the address it read from hears the answer once"
    );
}

#[test]
fn a_declared_udp_client_that_reads_from_its_declared_address_hears_the_midi_out_fault_once() {
    let heard = udp_heard_by_each(
        |d, _| d[0].local_addr().unwrap(),
        "/bridge/fault",
        port_refuses,
    );
    assert_eq!(heard, [1, 1, 0]);
}

#[test]
fn an_undeclared_udp_reader_hears_the_midi_out_fault_once() {
    let heard = udp_heard_by_each(
        |_, u| u.local_addr().unwrap(),
        "/bridge/fault",
        port_refuses,
    );
    assert_eq!(heard, [1, 1, 1]);
}

// ---- a bridge for one OSC device, and a message sent without the person's agreement ----

#[test]
fn an_osc_driver_bridge_handles_an_unconfirmed_message_and_answers_done() {
    let program = udp_socket();
    program
        .set_read_timeout(Some(std::time::Duration::from_secs(30)))
        .unwrap();
    let target = program.local_addr().unwrap();
    let dev = Arc::new(device(
        r#","commands":[{"osc":"/cutoff","args":[{"name":"v","type":"int"}],
            "forward":{"path":"/program/cutoff","args":[{"arg":"v"}]}}]"#,
    ));
    let cmds = build_command_map(&dev);
    let target_sock = Arc::new(udp_socket());
    let said: Arc<std::sync::Mutex<Vec<String>>> = Default::default();
    let (to_clients, to_sender) = (said.clone(), said.clone());
    let send_osc: SendOsc = Arc::new(move |m| to_clients.lock().unwrap().push(m.addr));
    let reply_to: ReplyTo = Arc::new(move |_, m| to_sender.lock().unwrap().push(m.addr));

    dispatch_osc(
        OscPacket::Message(OscMessage {
            addr: unconfirmed::UNCONFIRMED.into(),
            args: vec![OscType::String("/n/cutoff".into()), OscType::Int(64)],
        }),
        &dev,
        &cmds,
        (&target_sock, target),
        &send_osc,
        &reply_to,
        "127.0.0.1:9999".parse().unwrap(),
    );

    let mut buf = [0u8; 65536];
    let (n, _) = program
        .recv_from(&mut buf)
        .expect("the program hears the command");
    let OscPacket::Message(m) = rosc::decoder::decode_udp(&buf[..n]).unwrap().1 else {
        panic!("expected a message");
    };
    assert_eq!(
        (m.addr, m.args),
        ("/program/cutoff".into(), vec![OscType::Int(64)])
    );
    assert_eq!(*said.lock().unwrap(), [unconfirmed::DONE]);
}
