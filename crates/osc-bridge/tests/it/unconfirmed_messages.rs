//! `/bridge/unconfirmed <address> [arguments…]`: the bridge handles the message as if it had received
//! it, but keeps everything it would emit aside. When a MIDI frame waits for the person's consent
//! (`needs_confirmation`, the judgement of the relay) nothing leaves and the sender gets
//! `/bridge/fault <address> <reason>`; otherwise everything leaves, in order, and the sender gets
//! `/bridge/unconfirmed/done`. A link added by this address is judged by the way of its target, on
//! the whole table. The OSC port without the address asks nothing. No socket, no MIDI port.

use crate::common::device_of;
use crossbeam_channel::{bounded, Receiver};
use osc_bridge::orchestrator::{BenchPath, MapRule, RouteRule};
use osc_bridge::programs::Paced;
use osc_bridge::runtime::{
    dispatch_packet_to_device, handle_midi_in, DeviceDispatch, ReplyTo, SendOsc,
};
use rosc::{OscMessage, OscPacket, OscType};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

pub(crate) const UNCONFIRMED: &str = "/bridge/unconfirmed";
const DONE: &str = "/bridge/unconfirmed/done";
const FAULT: &str = "/bridge/fault";

/// Acme: a CC control, a SysEx parameter and command, the performance routes, a script that emits
/// MIDI and OSC, and one that reads a parameter.
pub(crate) fn acme(prefix: &str) -> String {
    let cc =
        |osc: &str, n: u8| format!(r#"{{"osc":"{osc}","cc":{n},"range":[0,127],"default":100}}"#);
    format!(
        r#"{{"$schema":"https://w3id.org/osd/0.6/device.schema.json",
        "device":{{"name":"Synth","vendor":"Acme","osc_prefix":"{prefix}"}},
        "midi_out":{{"default_channel":0}},
        "capabilities":["lua"],
        "cc_params":{{"channel":0,"entries":[{},{},{},{}]}},
        "sysex":{{"header":[240,67],"footer":[247]}},
        "params":{{"value_type":"u7","set_frame":[{{"arg":"p"}},{{"arg":"val"}}],"get_frame":[{{"arg":"p"}}],
            "entries":[{{"osc":"/out/pan","pr":0,"p":9,"c":0,"r":0,"range":[0,127]}}]}},
        "replies":[{{"match_frame":[9,{{"capture":"v"}}],"emit_osc":"{prefix}/out/pan","emit_args":[{{"capture":"v"}}]}}],
        "commands":[
            {{"osc":"/patch/write","args":[],"frame":[1,2]}},
            {{"osc":"/level","_electra":{{"parameter":{{"type":"sysex","number":1}}}},
              "args":[{{"name":"v","type":"u7","range":[0,127],"default":100}}],"frame":[125]}},
            {{"osc":"/read","args":[],"frame":[],
              "script":"ctx = ...\nctx.payload = {{ parameterMap.get(1, PT_SYSEX, 1) }}\nreturn ctx"}}],
        "custom_commands":[
            {{"osc":"/mixed","script":"ob.emit_sysex({{176,74,1}}, false) ob.emit_osc('/fx/told', 1) ob.emit_sysex({{240,67,16,247}}, false)"}},
            {{"osc":"/harmless","script":"ob.emit_sysex({{176,74,1}}, false) ob.emit_osc('/fx/told', 1) ob.emit_sysex({{176,71,2}}, false)"}}]}}"#,
        cc("/filter/cutoff", 74),
        cc("/filter/resonance", 71),
        cc("/filter/drive", 70),
        cc("/amp/level", 7),
    )
}

fn s(t: &str) -> OscType {
    OscType::String(t.into())
}

fn msg(addr: &str, args: Vec<OscType>) -> OscMessage {
    OscMessage {
        addr: addr.into(),
        args,
    }
}

fn wrapped(addr: &str, args: &[OscType]) -> OscMessage {
    let mut all = vec![s(addr)];
    all.extend_from_slice(args);
    msg(UNCONFIRMED, all)
}

fn from() -> SocketAddr {
    "127.0.0.1:9999".parse().unwrap()
}

/// The single-device bridge, and what it says.
struct Run {
    state: DeviceDispatch,
    rx: Receiver<Paced>,
    send_osc: SendOsc,
    reply_to: ReplyTo,
    clients: Arc<Mutex<Vec<OscMessage>>>,
    sender: Arc<Mutex<Vec<OscMessage>>>,
}

impl Run {
    fn of(prefix: &str) -> Run {
        let (tx, rx) = bounded::<Paced>(256);
        let clients: Arc<Mutex<Vec<OscMessage>>> = Default::default();
        let sender: Arc<Mutex<Vec<OscMessage>>> = Default::default();
        let (c, a) = (clients.clone(), sender.clone());
        Run {
            state: DeviceDispatch::build(device_of(&acme(prefix)), tx),
            rx,
            send_osc: Arc::new(move |m| c.lock().unwrap().push(m)),
            reply_to: Arc::new(move |_, m| a.lock().unwrap().push(m)),
            clients,
            sender,
        }
    }

    fn give(&self, m: OscMessage) {
        dispatch_packet_to_device(
            &self.state,
            OscPacket::Message(m),
            &self.send_osc,
            &self.reply_to,
            from(),
        );
    }

    fn frames(&self) -> Vec<Vec<u8>> {
        self.rx.try_iter().map(|p| p.bytes).collect()
    }

    fn said(&self) -> Vec<OscMessage> {
        std::mem::take(&mut self.sender.lock().unwrap())
    }
}

fn addresses(messages: &[OscMessage]) -> Vec<&str> {
    messages.iter().map(|m| m.addr.as_str()).collect()
}

#[track_caller]
fn refused(run: &Run, address: &str) {
    assert!(run.frames().is_empty(), "{address}: no frame leaves");
    let said = run.said();
    assert!(!addresses(&said).contains(&DONE), "{address}: {said:?}");
    let fault = said
        .iter()
        .find(|m| m.addr == FAULT)
        .unwrap_or_else(|| panic!("{address}: no fault in {said:?}"));
    assert_eq!(
        fault.args.first(),
        Some(&s(address)),
        "the fault names the address of the message: {fault:?}"
    );
}

/// The frames the same message makes when the person's own door receives it.
fn direct(prefix: &str, address: &str, args: &[OscType]) -> Vec<Vec<u8>> {
    let run = Run::of(prefix);
    run.give(msg(address, args.to_vec()));
    run.frames()
}

#[test]
fn a_message_that_makes_a_sysex_is_refused_whatever_its_address() {
    let cases: [(&str, Vec<OscType>); 3] = [
        ("/acme/raw/syx", vec![s("F0 43 10 F7")]),
        ("/acme/out/pan", vec![OscType::Int(64)]),
        ("/acme/patch/write", vec![]),
    ];
    for (address, args) in cases {
        let run = Run::of("/acme");
        run.give(wrapped(address, &args));
        refused(&run, address);
        assert!(
            !direct("/acme", address, &args).is_empty(),
            "{address}: the person's door sends it"
        );
    }
}

#[test]
fn a_sysex_is_refused_in_every_way_the_driver_reads_its_bytes() {
    for hex in [
        "F0 43 10 F7",
        "f0 43 10 f7",
        "0xF0 0x43 0x10 0xF7",
        "0XF0 0X43 0X10 0XF7",
        "F04310F7",
        "0xF04310F7",
        "F043 10F7",
        "F0\t43\n10  F7",
    ] {
        assert_eq!(
            direct("/acme", "/acme/raw/syx", &[s(hex)]),
            [vec![0xF0, 0x43, 0x10, 0xF7]],
            "{hex}: a form the driver reads"
        );
        let run = Run::of("/acme");
        run.give(wrapped("/acme/raw/syx", &[s(hex)]));
        refused(&run, "/acme/raw/syx");
    }
}

#[test]
fn a_sysex_under_a_prefix_the_configuration_changed_is_refused() {
    let run = Run::of("/renamed");
    run.give(wrapped("/renamed/raw/syx", &[s("F0 43 10 F7")]));
    refused(&run, "/renamed/raw/syx");
}

#[test]
fn a_script_that_emits_a_sysex_among_other_things_emits_nothing_of_it() {
    let run = Run::of("/acme");
    run.give(wrapped("/acme/mixed", &[]));
    let clients = run.clients.lock().unwrap().clone();
    assert!(
        !addresses(&clients).contains(&"/fx/told"),
        "no OSC packet leaves: {clients:?}"
    );
    refused(&run, "/acme/mixed");
}

#[test]
fn a_script_that_emits_no_sysex_emits_everything_in_order_and_is_answered_done() {
    let run = Run::of("/acme");
    run.give(wrapped("/acme/harmless", &[]));
    assert_eq!(run.frames(), [vec![0xB0, 74, 1], vec![0xB0, 71, 2]]);
    assert!(addresses(&run.clients.lock().unwrap()).contains(&"/fx/told"));
    let said = run.said();
    assert!(
        addresses(&said).contains(&DONE) && !addresses(&said).contains(&FAULT),
        "{said:?}"
    );
}

#[test]
fn a_note_a_control_a_program_and_an_identity_request_leave_unchanged_and_are_answered_done() {
    let cases: [(&str, Vec<OscType>); 6] = [
        ("/acme/note/on", vec![OscType::Int(60), OscType::Int(100)]),
        ("/acme/cc/74", vec![OscType::Int(80)]),
        ("/acme/program_change", vec![OscType::Int(5)]),
        ("/acme/pitchbend", vec![OscType::Int(8192)]),
        ("/acme/filter/cutoff", vec![OscType::Int(64)]),
        ("/acme/raw/syx", vec![s("F0 7E 7F 06 01 F7")]),
    ];
    for (address, args) in cases {
        let run = Run::of("/acme");
        run.give(wrapped(address, &args));
        let frames = run.frames();
        assert!(!frames.is_empty(), "{address}: something leaves");
        assert_eq!(
            frames,
            direct("/acme", address, &args),
            "{address}: the same bytes"
        );
        let said = run.said();
        assert!(
            addresses(&said).contains(&DONE) && !addresses(&said).contains(&FAULT),
            "{address}: {said:?}"
        );
    }
}

#[test]
fn the_person_s_own_door_sends_a_sysex_without_asking() {
    assert_eq!(
        direct("/acme", "/acme/raw/syx", &[s("F0 43 10 F7")]),
        [vec![0xF0, 0x43, 0x10, 0xF7]]
    );
    assert!(!direct("/acme", "/acme/mixed", &[]).is_empty());
}

#[test]
fn a_refused_read_opens_no_window_on_the_device_s_replies_to_its_sender() {
    let get = [
        OscType::Int(0),
        OscType::Int(9),
        OscType::Int(0),
        OscType::Int(0),
    ];
    let answered = |message: OscMessage| {
        let run = Run::of("/acme");
        run.give(message);
        run.said();
        handle_midi_in(
            &[0xF0, 0x43, 9, 64, 0xF7],
            &run.state.device,
            &run.send_osc,
            &run.state.routes,
            &run.state.scripts,
        );
        addresses(&run.said()).contains(&"/acme/out/pan")
    };
    assert!(
        answered(msg("/acme/param/get", get.to_vec())),
        "a read that leaves is answered to who asked"
    );
    assert!(
        !answered(wrapped("/acme/param/get", &get)),
        "a refused read is not"
    );
    let run = Run::of("/acme");
    run.give(wrapped("/acme/param/get", &get));
    refused(&run, "/acme/param/get");
}

/// The value the script of `/acme/read` reads for `/acme/level`.
fn read(run: &Run) -> Vec<u8> {
    run.frames();
    run.give(msg("/acme/read", vec![]));
    run.frames().pop().expect("the read queued its value")
}

#[test]
fn a_refused_message_leaves_no_value_noted_as_sent() {
    let run = Run::of("/acme");
    assert_eq!(read(&run), [100]);
    // The command's frame is wrapped in the SysEx header, so it waits for the person.
    run.give(wrapped("/acme/level", &[OscType::Int(12)]));
    refused(&run, "/acme/level");
    assert_eq!(read(&run), [100], "the value of before");
    run.give(msg("/acme/level", vec![OscType::Int(12)]));
    assert_eq!(read(&run), [12], "a message that leaves is noted");
}

// ---- links -------------------------------------------------------------------------

fn link(from: &str, to: &str) -> RouteRule {
    RouteRule {
        from: from.into(),
        to: to.into(),
        map: None::<MapRule>,
    }
}

/// An orchestrator with the Acme device and a file table of links.
struct Orch {
    path: BenchPath,
    rx: Receiver<Paced>,
    said: Arc<Mutex<Vec<OscMessage>>>,
    send_osc: SendOsc,
    reply_to: ReplyTo,
}

impl Orch {
    fn start(links: &[RouteRule]) -> Orch {
        let (tx, rx) = bounded::<Paced>(256);
        let path = BenchPath::new(vec![(device_of(&acme("/acme")), tx)], links);
        let said: Arc<Mutex<Vec<OscMessage>>> = Default::default();
        let (a, b) = (said.clone(), said.clone());
        Orch {
            path,
            rx,
            said,
            send_osc: Arc::new(move |m| a.lock().unwrap().push(m)),
            reply_to: Arc::new(move |_, m| b.lock().unwrap().push(m)),
        }
    }

    fn give(&self, m: OscMessage) -> Vec<OscMessage> {
        self.path.dispatch(m, &self.send_osc, &self.reply_to);
        std::mem::take(&mut self.said.lock().unwrap())
    }

    fn listed(&self, from: &str, to: &str) -> bool {
        self.give(msg("/bridge/link/list", vec![])).iter().any(|m| {
            m.addr == "/bridge/link/list/item"
                && m.args.first() == Some(&s(from))
                && m.args.get(1) == Some(&s(to))
        })
    }

    /// Add a link through the unconfirmed address: whether it was made, and what was said.
    fn add(&self, from: &str, to: &str) -> (bool, Vec<OscMessage>) {
        let said = self.give(wrapped("/bridge/link/add", &[s(from), s(to)]));
        (self.listed(from, to), said)
    }
}

fn reason(said: &[OscMessage]) -> String {
    said.iter()
        .find(|m| m.addr == FAULT)
        .unwrap_or_else(|| panic!("no fault in {said:?}"))
        .args
        .iter()
        .filter_map(|a| match a {
            OscType::String(x) => Some(x.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

const KNOB: &str = "/acme/amp/level";

#[test]
fn a_link_to_a_target_that_only_plays_channel_messages_is_made_without_asking() {
    for to in [
        "/acme/filter/cutoff",
        "/acme/note/on",
        "/acme/cc/74",
        "/acme/program_change",
        "/acme/pitchbend",
    ] {
        let orch = Orch::start(&[]);
        let (made, said) = orch.add(KNOB, to);
        assert!(made, "{to}: {said:?}");
        assert!(!addresses(&said).contains(&FAULT), "{to}: {said:?}");
    }
}

#[test]
fn a_link_to_a_target_that_can_overwrite_memory_is_refused_and_not_listed() {
    for to in [
        "/acme/raw/syx",
        "/acme/out/pan",
        "/acme/patch/write",
        "/acme/read",
        "/acme/mixed",
    ] {
        let orch = Orch::start(&[]);
        let (made, said) = orch.add(KNOB, to);
        assert!(
            !made,
            "{to}: the refused link is not in the table: {said:?}"
        );
        assert!(addresses(&said).contains(&FAULT), "{to}: {said:?}");
    }
}

#[test]
fn a_link_whose_target_is_a_pattern_is_refused() {
    let orch = Orch::start(&[]);
    let (made, said) = orch.add("/acme/filter/{x}", "/acme/amp/{x}");
    assert!(!made, "{said:?}");
    assert!(addresses(&said).contains(&FAULT), "{said:?}");
}

#[test]
fn a_link_to_an_ordinary_control_that_the_table_leads_on_to_memory_is_refused() {
    for file in [
        vec![link("/acme/filter/cutoff", "/acme/patch/write")],
        vec![
            link("/acme/filter/cutoff", "/acme/filter/resonance"),
            link("/acme/filter/resonance", "/acme/raw/syx"),
        ],
    ] {
        let orch = Orch::start(&file);
        let (made, said) = orch.add(KNOB, "/acme/filter/cutoff");
        assert!(!made, "{said:?}");
        assert!(addresses(&said).contains(&FAULT), "{said:?}");
    }
}

#[test]
fn a_link_added_by_the_person_counts_in_the_table_an_agent_s_link_is_judged_on() {
    let orch = Orch::start(&[]);
    orch.give(msg(
        "/bridge/link/add",
        vec![s("/acme/filter/cutoff"), s("/acme/patch/write")],
    ));
    assert!(
        orch.listed("/acme/filter/cutoff", "/acme/patch/write"),
        "the person's door asks nothing"
    );
    let (made, said) = orch.add(KNOB, "/acme/filter/cutoff");
    assert!(!made, "{said:?}");
    assert!(addresses(&said).contains(&FAULT), "{said:?}");
}

#[test]
fn the_refusal_of_a_link_names_every_source_that_already_leads_to_its_source() {
    let orch = Orch::start(&[
        link("/acme/filter/drive", "/acme/filter/resonance"),
        link("/acme/filter/resonance", "/acme/filter/cutoff"),
    ]);
    let (made, said) = orch.add("/acme/filter/cutoff", "/acme/raw/syx");
    assert!(!made, "{said:?}");
    let reason = reason(&said);
    for source in ["/acme/filter/drive", "/acme/filter/resonance"] {
        assert!(reason.contains(source), "{source} missing from: {reason}");
    }
}

#[test]
fn a_message_that_follows_a_link_to_a_sysex_sends_nothing_at_all() {
    let orch = Orch::start(&[link("/acme/filter/cutoff", "/acme/patch/write")]);
    let said = orch.give(wrapped("/acme/filter/cutoff", &[OscType::Int(64)]));
    assert!(
        orch.rx.try_recv().is_err(),
        "neither the control's frame nor the linked one: {said:?}"
    );
    assert!(addresses(&said).contains(&FAULT), "{said:?}");
    orch.give(msg("/acme/filter/cutoff", vec![OscType::Int(64)]));
    assert_eq!(
        orch.rx.try_iter().count(),
        2,
        "the person's door sends both"
    );
}
