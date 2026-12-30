//! A read asked of the bridge (/<prefix>/param/get) is answered to the one who asked it, as a mature
//! OSC server answers the address a request came from: the device's reply to the read goes to
//! the sender, for 3 s, on top of the declared clients and the WebSocket, who still receive every
//! reply. A reply with no read in progress, or after the 3 s, goes to the declared clients alone.
//! The bridge is the real dispatch (dispatch_packet_to_device, handle_midi_in) over a UDP socket;
//! no MIDI port opens, the device is the test.

use crate::common::{device_of, files, temp};
use crossbeam_channel::{bounded, Receiver};
use osc_bridge::programs::Paced;
use osc_bridge::runtime::{dispatch_packet_to_device, handle_midi_in, DeviceDispatch, ReplyTo, SendOsc};
use rosc::{decoder, encoder, OscMessage, OscPacket, OscType};
use serde_json::{json, Value};
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const D06: &str = "https://w3id.org/osd/0.6/device.schema.json";

/// An acme synth whose pan is read by a SysEx request and reported by two reply patterns:
/// the pan itself (/acme/out/pan) and another setting (/acme/out/other).
fn acme() -> String {
    format!(r#"{{"$schema":"{D06}","role_vocabulary":"1",
        "device":{{"name":"Synth","vendor":"Acme","osc_prefix":"/acme"}},
        "cc_params":{{"channel":0,"entries":[{{"osc":"/filter/cutoff","cc":74,"priority":1,
            "role":{{"parts":[{{"part":"filter"}}],"setting":"cutoff"}},"range":[0,127],"default":100,"_":"x"}}]}},
        "sysex":{{"header":[240,67],"footer":[247]}},
        "params":{{"value_type":"u7","set_frame":[{{"arg":"p"}},{{"arg":"val"}}],"get_frame":[{{"arg":"p"}}],
        "entries":[{{"osc":"/out/pan","pr":0,"p":9,"c":0,"r":0,"range":[0,127],"priority":2,
            "role":{{"parts":[{{"part":"output"}}],"setting":"pan"}}}}]}},
        "replies":[
          {{"match_frame":[9,{{"capture":"v"}}],"emit_osc":"/acme/out/pan","emit_args":[{{"capture":"v"}}]}},
          {{"match_frame":[10,{{"capture":"v"}}],"emit_osc":"/acme/out/other","emit_args":[{{"capture":"v"}}]}}]}}"#)
}

fn pan_reply(v: u8) -> Vec<u8> { vec![0xF0, 0x43, 9, v, 0xF7] }
fn other_reply(v: u8) -> Vec<u8> { vec![0xF0, 0x43, 10, v, 0xF7] }

type Heard = Arc<Mutex<Vec<(SocketAddr, OscMessage)>>>;

/// A real bridge on a free port, with no declared client: its dispatch, its device reply path and
/// the declared clients' sink (what `send_osc` is given).
struct Bridge {
    addr: SocketAddr,
    state: Arc<DeviceDispatch>,
    declared: Arc<Mutex<Vec<OscMessage>>>,
    send_osc: SendOsc,
    stop: Arc<AtomicBool>,
}

impl Bridge {
    fn start(room: usize) -> (Self, Receiver<Paced>) {
        let (tx, rx) = bounded::<Paced>(room);
        let state = Arc::new(DeviceDispatch::build(device_of(&acme()), tx));
        let declared: Arc<Mutex<Vec<OscMessage>>> = Arc::default();
        let sink = declared.clone();
        let send_osc: SendOsc = Arc::new(move |m| sink.lock().unwrap().push(m));
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
        let addr = sock.local_addr().unwrap();
        let out = sock.try_clone().unwrap();
        let udp_reply: ReplyTo = Arc::new(move |to, m| {
            let _ = out.send_to(&encoder::encode(&OscPacket::Message(m)).unwrap(), to);
        });
        let stop = Arc::new(AtomicBool::new(false));
        let (st, so, sp) = (state.clone(), send_osc.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut buf = [0u8; 65536];
            while !sp.load(Ordering::Relaxed) {
                let Ok((n, from)) = sock.recv_from(&mut buf) else { continue };
                if let Ok((_, pkt)) = decoder::decode_udp(&buf[..n]) {
                    dispatch_packet_to_device(&st, pkt, &so, &udp_reply, from);
                }
            }
        });
        (Bridge { addr, state, declared, send_osc, stop }, rx)
    }

    /// The device sends `bytes` on its MIDI input.
    fn device_says(&self, bytes: &[u8]) {
        handle_midi_in(bytes, &self.state.device, &self.send_osc, &self.state.routes, &self.state.scripts);
    }

    /// A device that answers each request it is sent: first with `first` if any, then with the pan.
    fn answering(&self, rx: Receiver<Paced>, first: Option<Vec<u8>>, pan: u8) {
        let (st, so, sp) = (self.state.clone(), self.send_osc.clone(), self.stop.clone());
        std::thread::spawn(move || {
            while !sp.load(Ordering::Relaxed) {
                if rx.recv_timeout(Duration::from_millis(50)).is_err() { continue; }
                std::thread::sleep(Duration::from_millis(30));
                for bytes in first.iter().cloned().chain([pan_reply(pan)]) {
                    handle_midi_in(&bytes, &st.device, &so, &st.routes, &st.scripts);
                }
            }
        });
    }

    fn declared(&self) -> Vec<OscMessage> { self.declared.lock().unwrap().clone() }

    /// `from` asks the read of the pan; what the bridge answers it lands in `heard`.
    fn ask(&self, from: SocketAddr, heard: &Heard) {
        let sink = heard.clone();
        let reply_to: ReplyTo = Arc::new(move |to, m| sink.lock().unwrap().push((to, m)));
        let get = OscMessage { addr: "/acme/param/get".into(), args: [0, 9, 0, 0].map(OscType::Int).to_vec() };
        dispatch_packet_to_device(&self.state, OscPacket::Message(get), &self.send_osc, &reply_to, from);
    }
}

impl Drop for Bridge {
    fn drop(&mut self) { self.stop.store(true, Ordering::Relaxed); }
}

fn peer(port: u16) -> SocketAddr { SocketAddr::from(([127, 0, 0, 1], port)) }

fn pan_of(heard: &Heard, who: SocketAddr) -> Vec<OscMessage> {
    heard.lock().unwrap().iter().filter(|(to, m)| *to == who && m.addr == "/acme/out/pan").map(|(_, m)| m.clone()).collect()
}

fn catalogue() -> tempfile::TempDir {
    let root = temp("read-reply");
    files(root.path(), &[("acme/synth.json", &acme())]);
    root
}

fn call(root: &tempfile::TempDir, target: SocketAddr, args: Value) -> Value {
    let opts = osc_bridge::mcp::McpOptions {
        devices_dir: Some(root.path().to_path_buf()),
        default_target: target,
        tier_order: osc_bridge::synthub::catalogue::tier_rank,
        detect_mode: None,
    };
    let input = format!("{}\n", crate::common::tool_call(1, "get_by_role", args));
    let mut out = Vec::new();
    osc_bridge::mcp::serve_with_midi(opts, input.as_bytes(), &mut out, &crate::common::refusing("read_reply")).unwrap();
    let reply: Value = serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
    reply["result"].clone()
}

fn pan_args() -> Value { json!({"device": "acme/synth", "role": "output/pan"}) }

fn text(r: &Value) -> String {
    r["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n")
}

/// A bridge that answers the first read it receives with `script`, in order, to its sender.
fn stand_in(script: Vec<OscMessage>) -> SocketAddr {
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let addr = sock.local_addr().unwrap();
    std::thread::spawn(move || {
        let mut buf = [0u8; 65536];
        let Ok((_, from)) = sock.recv_from(&mut buf) else { return };
        for m in script {
            std::thread::sleep(Duration::from_millis(30));
            let _ = sock.send_to(&encoder::encode(&OscPacket::Message(m)).unwrap(), from);
        }
    });
    addr
}

/// A bridge silent on the read it receives, while a third party answers it from another port.
fn intruded_stand_in(forged: OscMessage, script: Vec<OscMessage>) -> SocketAddr {
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let addr = sock.local_addr().unwrap();
    let intruder = UdpSocket::bind("127.0.0.1:0").unwrap();
    std::thread::spawn(move || {
        let mut buf = [0u8; 65536];
        let Ok((_, from)) = sock.recv_from(&mut buf) else { return };
        let _ = intruder.send_to(&encoder::encode(&OscPacket::Message(forged)).unwrap(), from);
        for m in script {
            std::thread::sleep(Duration::from_millis(30));
            let _ = sock.send_to(&encoder::encode(&OscPacket::Message(m)).unwrap(), from);
        }
    });
    addr
}

fn fault(addr: &str, reason: &str) -> OscMessage {
    OscMessage { addr: "/bridge/fault".into(), args: vec![OscType::String(addr.into()), OscType::String(reason.into())] }
}

fn int_reply(addr: &str, v: i32) -> OscMessage { OscMessage { addr: addr.into(), args: vec![OscType::Int(v)] } }

// ---- the reply goes to whoever asked ----------------------------------------------------

#[test]
fn a_read_sent_to_the_real_bridge_is_answered_to_its_sender_with_the_device_reply() {
    let (bridge, _rx) = Bridge::start(8);
    let heard = Heard::default();
    bridge.ask(peer(9101), &heard);
    bridge.device_says(&pan_reply(64));
    let got = pan_of(&heard, peer(9101));
    assert_eq!(got.len(), 1, "{:?}", heard.lock().unwrap());
    assert_eq!(got[0].args, vec![OscType::Int(64)]);
}

#[test]
fn a_sender_that_asked_nothing_does_not_receive_the_device_reply() {
    let (bridge, _rx) = Bridge::start(8);
    let heard = Heard::default();
    bridge.ask(peer(9101), &heard);
    bridge.device_says(&pan_reply(64));
    assert!(pan_of(&heard, peer(9102)).is_empty());
    assert!(heard.lock().unwrap().iter().all(|(to, _)| *to == peer(9101)));
}

#[test]
fn the_declared_clients_still_receive_the_device_reply_of_a_read() {
    let (bridge, _rx) = Bridge::start(8);
    let heard = Heard::default();
    bridge.ask(peer(9101), &heard);
    bridge.device_says(&pan_reply(64));
    let declared: Vec<_> = bridge.declared().into_iter().filter(|m| m.addr == "/acme/out/pan").collect();
    assert_eq!(declared.len(), 1, "the declared clients receive it once");
    assert_eq!(declared[0].args, vec![OscType::Int(64)]);
}

#[test]
fn a_device_reply_with_no_read_in_progress_goes_to_the_declared_clients_alone() {
    let (bridge, _rx) = Bridge::start(8);
    let heard = Heard::default();
    bridge.device_says(&pan_reply(70));
    assert_eq!(bridge.declared().iter().filter(|m| m.addr == "/acme/out/pan").count(), 1);
    // A read asked later does not receive a reply that came before it.
    bridge.ask(peer(9101), &heard);
    assert!(heard.lock().unwrap().is_empty());
}

#[test]
fn a_read_left_unanswered_expires_after_three_seconds_and_a_late_reply_goes_to_the_declared_clients_alone() {
    let (bridge, _rx) = Bridge::start(8);
    let heard = Heard::default();
    bridge.ask(peer(9101), &heard);
    std::thread::sleep(Duration::from_millis(3300));
    bridge.device_says(&pan_reply(64));
    assert!(heard.lock().unwrap().is_empty(), "nothing is sent to the author of an expired read");
    assert_eq!(bridge.declared().iter().filter(|m| m.addr == "/acme/out/pan").count(), 1);
}

#[test]
fn two_clients_reading_at_the_same_time_both_receive_the_device_reply() {
    let (bridge, _rx) = Bridge::start(8);
    let heard = Heard::default();
    bridge.ask(peer(9101), &heard);
    bridge.ask(peer(9102), &heard);
    bridge.device_says(&pan_reply(33));
    assert_eq!(pan_of(&heard, peer(9101)).len(), 1);
    assert_eq!(pan_of(&heard, peer(9102)).len(), 1);
}

#[test]
fn the_bridge_keeps_sixty_four_reads_in_progress_and_the_oldest_gives_way() {
    let (bridge, _rx) = Bridge::start(8);
    let heard = Heard::default();
    for i in 0..65u16 { bridge.ask(peer(20000 + i), &heard); }
    bridge.device_says(&pan_reply(12));
    assert!(pan_of(&heard, peer(20000)).is_empty(), "the oldest read gave its place");
    for i in 1..65u16 {
        assert_eq!(pan_of(&heard, peer(20000 + i)).len(), 1, "read {i}");
    }
}

// ---- get_by_role over the real bridge ---------------------------------------------------

#[test]
fn get_by_role_on_the_real_bridge_with_no_declared_client_gives_the_value_from_zero_to_one_and_the_raw_value() {
    let root = catalogue();
    let (bridge, rx) = Bridge::start(8);
    bridge.answering(rx, None, 64);
    let r = call(&root, bridge.addr, pan_args());
    assert_ne!(r["isError"], json!(true), "{r}");
    let v = r["structuredContent"]["value"].as_f64().unwrap();
    assert!((v - 64.0 / 127.0).abs() < 1e-6, "{v}");
    assert_eq!(r["structuredContent"]["raw"].as_f64(), Some(64.0));
}

#[test]
fn get_by_role_on_the_real_bridge_ignores_a_reply_of_another_address_than_its_setting() {
    let root = catalogue();
    let (bridge, rx) = Bridge::start(8);
    bridge.answering(rx, Some(other_reply(5)), 100);
    let r = call(&root, bridge.addr, pan_args());
    assert_ne!(r["isError"], json!(true), "{r}");
    assert_eq!(r["structuredContent"]["raw"].as_f64(), Some(100.0), "{r}");
}

#[test]
fn get_by_role_gives_the_bridges_fault_of_its_read_with_the_reason_and_does_not_wait_for_the_delay() {
    let root = catalogue();
    // The emission queue is full: the bridge answers the read with a fault, the device never replies.
    let (bridge, _rx) = Bridge::start(1);
    bridge.state.tx.send(Paced::now(vec![0])).unwrap();
    let r = call(&root, bridge.addr, pan_args());
    assert_eq!(r["isError"], json!(true), "{r}");
    let t = text(&r);
    assert!(t.contains("/acme/param/get"), "{t}");
    assert!(!t.contains("did not report"), "the tool read the fault, it did not wait for silence: {t}");
}

#[test]
fn get_by_role_gives_the_reason_of_a_fault_of_its_read_address() {
    let root = catalogue();
    let target = stand_in(vec![fault("/acme/param/get", "build_frame: refused for the test")]);
    let r = call(&root, target, pan_args());
    assert_eq!(r["isError"], json!(true), "{r}");
    let t = text(&r);
    assert!(t.contains("build_frame: refused for the test"), "{t}");
    assert!(!t.contains("did not report"), "{t}");
}

#[test]
fn get_by_role_keeps_waiting_through_a_fault_of_another_address() {
    let root = catalogue();
    let target = stand_in(vec![fault("/acme/other/thing", "not for this read"), int_reply("/acme/out/pan", 127)]);
    let r = call(&root, target, pan_args());
    assert_ne!(r["isError"], json!(true), "{r}");
    assert_eq!(r["structuredContent"]["value"].as_f64(), Some(1.0), "{r}");
}

#[test]
fn get_by_role_gives_the_reason_of_a_midi_send_fault_that_came_during_its_read() {
    let root = catalogue();
    let target = stand_in(vec![fault("midi out", "MIDI send refused: port gone")]);
    let r = call(&root, target, pan_args());
    assert_eq!(r["isError"], json!(true), "{r}");
    let t = text(&r);
    assert!(t.contains("MIDI send refused: port gone"), "{t}");
    assert!(!t.contains("did not report"), "{t}");
}

#[test]
fn get_by_role_ignores_a_value_that_does_not_come_from_the_bridge_it_asked() {
    let addr = intruded_stand_in(int_reply("/acme/out/pan", 1), vec![int_reply("/acme/out/pan", 64)]);
    let result = call(&catalogue(), addr, pan_args());
    assert_eq!(result["structuredContent"]["raw"], json!(64.0), "{result}");
}
