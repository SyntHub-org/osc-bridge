use super::*;
use rosc::OscType;

#[test]
fn interp_substitutes_captures() {
    let mut caps = HashMap::new();
    caps.insert("n".to_string(), "3".to_string());
    assert_eq!(
        interp_to_template("/ableton/track/{n}/volume", &caps),
        "/ableton/track/3/volume"
    );
}

#[test]
fn interp_unknown_placeholder_becomes_empty() {
    let caps = HashMap::new();
    assert_eq!(interp_to_template("/x/{missing}/y", &caps), "/x//y");
}

#[test]
fn interp_no_placeholder_passes_through() {
    let caps = HashMap::new();
    assert_eq!(interp_to_template("/static/path", &caps), "/static/path");
}

#[test]
fn apply_map_linear_endpoints_and_midpoint() {
    let m = MapRule {
        from: [0.0, 127.0],
        to: [0.0, 1.0],
    };
    match apply_map(Some(&OscType::Int(127)), &m).unwrap() {
        OscType::Float(f) => assert!((f - 1.0).abs() < 0.001),
        o => panic!("expected float, got {o:?}"),
    }
    match apply_map(Some(&OscType::Int(0)), &m).unwrap() {
        OscType::Float(f) => assert!(f.abs() < 0.001),
        o => panic!("expected float, got {o:?}"),
    }
    match apply_map(Some(&OscType::Int(64)), &m).unwrap() {
        OscType::Float(f) => assert!((f - 0.504).abs() < 0.01),
        o => panic!("expected float, got {o:?}"),
    }
}

#[test]
fn apply_map_clamps_out_of_range_input() {
    let m = MapRule {
        from: [0.0, 100.0],
        to: [0.0, 1.0],
    };
    match apply_map(Some(&OscType::Int(250)), &m).unwrap() {
        OscType::Float(f) => assert!((f - 1.0).abs() < 0.001),
        o => panic!("expected float, got {o:?}"),
    }
    match apply_map(Some(&OscType::Int(-50)), &m).unwrap() {
        OscType::Float(f) => assert!(f.abs() < 0.001),
        o => panic!("expected float, got {o:?}"),
    }
}

#[test]
fn apply_map_inverted_output_range() {
    // map.to can be descending — e.g. CC → an inverted parameter.
    let m = MapRule {
        from: [0.0, 127.0],
        to: [1.0, 0.0],
    };
    match apply_map(Some(&OscType::Int(0)), &m).unwrap() {
        OscType::Float(f) => assert!((f - 1.0).abs() < 0.001),
        o => panic!("expected float, got {o:?}"),
    }
    match apply_map(Some(&OscType::Int(127)), &m).unwrap() {
        OscType::Float(f) => assert!(f.abs() < 0.001),
        o => panic!("expected float, got {o:?}"),
    }
}

#[test]
fn apply_map_rejects_non_numeric_and_missing() {
    let m = MapRule {
        from: [0.0, 1.0],
        to: [0.0, 1.0],
    };
    assert!(apply_map(Some(&OscType::String("x".into())), &m).is_none());
    assert!(apply_map(None, &m).is_none());
}

#[test]
fn apply_map_zero_input_range_is_rejected() {
    let m = MapRule {
        from: [5.0, 5.0],
        to: [0.0, 1.0],
    };
    assert!(apply_map(Some(&OscType::Int(5)), &m).is_none());
}

// The orchestrator's table of links: held once, changed while it runs, read
// by a message through a shared snapshot.

fn rule(from: &str, to: &str) -> RouteRule {
    RouteRule {
        from: from.into(),
        to: to.into(),
        map: None,
    }
}

#[test]
fn a_snapshot_taken_before_a_change_keeps_the_whole_table_it_saw() {
    let table = LinkTable::new(&[rule("/a", "/b")]);
    let before = table.snapshot();
    table.insert(rule("/c", "/d"));
    assert_eq!(
        before.len(),
        1,
        "the snapshot in hand is not changed under the reader"
    );
    assert_eq!(
        table.snapshot().len(),
        2,
        "the next snapshot has the new link"
    );
    assert!(table.remove("/a", "/b"));
    assert_eq!(before.len(), 1);
    assert_eq!(table.snapshot().len(), 1);
}

#[test]
fn a_change_does_not_wait_for_a_reader_holding_a_snapshot() {
    let table = std::sync::Arc::new(LinkTable::new(&[rule("/a", "/b")]));
    let held = table.snapshot();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let t = table.clone();
    std::thread::spawn(move || {
        t.insert(rule("/c", "/d"));
        t.remove("/a", "/b");
        let _ = done_tx.send(());
    });
    // The guard is the generous deadline: a writer blocked by `held` never answers.
    done_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the writer finished while a snapshot was held");
    assert_eq!(held.len(), 1);
    assert_eq!(table.snapshot().len(), 1);
}

#[test]
fn removing_an_absent_link_says_so_and_changes_nothing() {
    let table = LinkTable::new(&[rule("/a", "/b")]);
    assert!(!table.remove("/x", "/y"));
    assert_eq!(table.snapshot().len(), 1);
}

// A held message (`/bridge/unconfirmed`) and an OSC device: a loopback socket stands for the
// program the person configured.

use crate::programs::Paced;
use rosc::{OscMessage, OscPacket};
use std::net::UdpSocket;
use std::sync::Mutex;

fn driver(text: &str) -> osd::Device {
    let text = osd::convert_to(text, osd::Kind::Device, osd::Version::V0_7).unwrap();
    match osd::read(&text, osd::Kind::Device).unwrap() {
        osd::Descriptor::Device(d) => *d,
        _ => unreachable!(),
    }
}

/// An Acme synth on a MIDI queue and a `/fx` program on OSC, linked by `links`.
struct Mixed {
    hosted: Arc<Hosted>,
    program: UdpSocket,
    frames: crossbeam_channel::Receiver<Paced>,
    said: Arc<Mutex<Vec<OscMessage>>>,
}

impl Mixed {
    fn start(links: &[RouteRule]) -> Mixed {
        let program = UdpSocket::bind("127.0.0.1:0").unwrap();
        program
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let port = program.local_addr().unwrap().port();
        let fx = driver(&format!(
            r#"{{"$schema":"https://w3id.org/osd/0.5/device.schema.json",
            "device":{{"name":"Fx","vendor":"v","osc_prefix":"/fx","kind":"software",
                "transport":{{"kind":"osc","host":"127.0.0.1","port":{port}}}}},
            "commands":[{{"osc":"/cutoff","args":[{{"name":"v","type":"int"}}],
                "forward":{{"path":"/program/cutoff","args":[{{"arg":"v"}}]}}}}]}}"#
        ));
        let synth = driver(
            r#"{"$schema":"https://w3id.org/osd/0.6/device.schema.json",
            "device":{"name":"Synth","vendor":"Acme","osc_prefix":"/acme"},
            "midi_out":{"default_channel":0},
            "cc_params":{"channel":0,"entries":[
                {"osc":"/filter/cutoff","cc":74,"range":[0,127],"default":100},
                {"osc":"/filter/resonance","cc":71,"range":[0,127],"default":100}]},
            "sysex":{"header":[240,67],"footer":[247]},
            "commands":[{"osc":"/patch/write","args":[],"frame":[1,2]}]}"#,
        );
        let (tx, frames) = crossbeam_channel::bounded::<Paced>(64);
        let devices = vec![
            LoadedDevice::Midi(MidiLoaded {
                dispatch: DeviceDispatch::build(synth, tx),
                _midi_out_name: String::new(),
            }),
            LoadedDevice::Osc(OscDeviceHandle::build(fx).unwrap()),
        ];
        let prefix_map = devices
            .iter()
            .enumerate()
            .map(|(i, d)| (d.osc_prefix().to_string(), i))
            .collect();
        let links = Links::new(links, &devices);
        Mixed {
            hosted: Arc::new(Hosted {
                devices,
                prefix_map,
                links,
            }),
            program,
            frames,
            said: Default::default(),
        }
    }

    /// Give `addr` by `/bridge/unconfirmed`; what the bridge said back.
    fn give_unconfirmed(&self, addr: &str, args: Vec<OscType>) -> Vec<String> {
        let mut all = vec![OscType::String(addr.into())];
        all.extend(args);
        let said = self.said.clone();
        let send_osc: SendOsc = Arc::new(move |m| said.lock().unwrap().push(m));
        let reply_to: ReplyTo = Arc::new(|_, _| {});
        orch_handle(
            OscMessage {
                addr: unconfirmed::UNCONFIRMED.into(),
                args: all,
            },
            &self.hosted,
            &send_osc,
            &send_osc,
            &reply_to,
            internal_from(),
        );
        std::mem::take(&mut *self.said.lock().unwrap())
            .into_iter()
            .map(|m| m.addr)
            .collect()
    }

    /// The next message the program receives.
    fn heard(&self) -> (String, Vec<OscType>) {
        let mut buf = [0u8; 65536];
        let (n, _) = self.program.recv_from(&mut buf).expect("a packet");
        match rosc::decoder::decode_udp(&buf[..n]).unwrap().1 {
            OscPacket::Message(m) => (m.addr, m.args),
            other => panic!("expected a message, got {other:?}"),
        }
    }
}

#[test]
fn a_refused_message_sends_no_packet_to_an_osc_device() {
    // The link to the program is followed before the link to the SysEx.
    let bridge = Mixed::start(&[
        rule("/acme/filter/cutoff", "/fx/cutoff"),
        rule("/acme/filter/cutoff", "/acme/patch/write"),
        rule("/acme/filter/resonance", "/fx/cutoff"),
    ]);

    let said = bridge.give_unconfirmed("/acme/filter/cutoff", vec![OscType::Int(1)]);
    assert!(said.iter().any(|a| a == "/bridge/fault"), "{said:?}");
    assert!(bridge.frames.try_recv().is_err(), "no frame either");

    let said = bridge.give_unconfirmed("/acme/filter/resonance", vec![OscType::Int(2)]);
    assert!(said.iter().any(|a| a == unconfirmed::DONE), "{said:?}");
    assert_eq!(bridge.frames.try_iter().count(), 1);
    // The first packet the program ever receives is the accepted one.
    assert_eq!(
        bridge.heard(),
        ("/program/cutoff".into(), vec![OscType::Int(2)])
    );
}

#[test]
fn a_link_to_an_osc_device_is_made_without_asking() {
    let bridge = Mixed::start(&[]);
    let said = bridge.give_unconfirmed(
        "/bridge/link/add",
        vec![
            OscType::String("/acme/filter/cutoff".into()),
            OscType::String("/fx/cutoff".into()),
        ],
    );
    assert!(said.iter().any(|a| a == unconfirmed::DONE), "{said:?}");
    assert!(!said.iter().any(|a| a == "/bridge/fault"), "{said:?}");
    assert_eq!(bridge.hosted.links.table.snapshot().len(), 1);
}
