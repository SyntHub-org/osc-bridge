//! A linked detection recognises by dialogue with the service (`POST /v1/detect`): each request
//! carries what every port answered and was asked so far, a request the service asks for goes out
//! on its port alone and only with the person's consent, and a service that fails is answered by
//! the cards kept on the machine. The service is a local fake and the MIDI ports are fakes.

use crate::common::dialogue::*;
use crate::common::{device05, files, temp, texts, FakeHardware};
use osc_bridge::mcp::hex_bytes;
use serde_json::{json, Value};

const ALPHA: &str = "Alpha:Alpha MIDI 1 20:0";
const BRAVO: &str = "Bravo:Bravo MIDI 1 24:0";
const ALPHA_MAKER: u8 = 50;
const BRAVO_MAKER: u8 = 51;

const FIRST: [u8; 4] = [0xF0, 0x7D, 0x01, 0xF7];
const FIRST_REPLY: [u8; 4] = [0xF0, 0x7D, 0x11, 0xF7];
const SECOND: [u8; 4] = [0xF0, 0x7D, 0x02, 0xF7];
const SECOND_REPLY: [u8; 4] = [0xF0, 0x7D, 0x12, 0xF7];

fn alpha() -> FakeHardware {
    FakeHardware::device(ALPHA, &identity_reply(ALPHA_MAKER))
}

fn both() -> FakeHardware {
    alpha().with_device(BRAVO, &identity_reply(BRAVO_MAKER))
}

fn hexes(messages: &[&[u8]]) -> Vec<String> {
    messages.iter().map(|m| hex_bytes(m)).collect()
}

fn detect(service: &DialogueService, hardware: &FakeHardware, args: Value) -> Value {
    let cache = temp("dialogue-cache");
    linked_call(&service.base, cache.path(), &[], hardware, "detect_hardware", args)
}

fn consented(ports: &[&str]) -> Value {
    json!({ "consent_ports": ports })
}

fn said(reply: &Value) -> String {
    texts(reply).join("\n")
}

/// A service that asks `requests` of Alpha in turn, then recognises it; any other port is unknown.
fn asking(requests: &'static [&'static [u8]]) -> DialogueService {
    DialogueService::per_port(move |port| {
        if port["port"] != ALPHA { return no_device(); }
        match requests.get(asked_hex(port).len()) {
            Some(request) => next(request),
            None => recognised("example/synth", None),
        }
    })
}

// ---- what a request carries -------------------------------------------------------------------

#[test]
fn a_linked_detection_posts_each_port_with_its_identity_reply_and_no_asked_request() {
    let service = DialogueService::per_port(|_| no_device());
    let reply = detect(&service, &both(), json!({}));
    detected(&reply);
    let posts = service.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    for (name, maker) in [(ALPHA, ALPHA_MAKER), (BRAVO, BRAVO_MAKER)] {
        let port = service.asked_of(name).remove(0);
        assert_eq!(replies_hex(&port), hexes(&[&identity_reply(maker)]), "{port}");
        assert!(asked_hex(&port).is_empty(), "the universal request is not a maker request: {port}");
    }
}

#[test]
fn a_linked_detection_never_asks_the_service_for_a_table_of_requests() {
    let service = DialogueService::per_port(|_| no_device());
    detect(&service, &alpha(), json!({}));
    let received = service.received.lock().unwrap().clone();
    assert!(received.iter().all(|(m, u, _)| !(m == "GET" && u.starts_with("/v1/detect"))), "{received:?}");
    assert!(received.iter().any(|(m, u, _)| m == "POST" && u == "/v1/detect"), "{received:?}");
}

#[test]
fn the_usb_ids_read_for_a_port_are_sent_with_it_and_absent_for_a_port_without_them() {
    let cards = " 1 [Alpha          ]: USB-Audio - Alpha\n                      Acme Alpha at usb-0000:00:14.0-1, full speed\n";
    let hardware = both().with_asound(cards, &[(1, "1234:5678\n")], "");
    let service = DialogueService::per_port(|_| no_device());
    detect(&service, &hardware, json!({}));
    assert_eq!(service.asked_of(ALPHA)[0]["usb"], json!({ "vendor_id": 0x1234, "product_id": 0x5678 }));
    assert!(service.asked_of(BRAVO)[0].get("usb").is_none_or(Value::is_null));
}

#[test]
fn a_port_that_answered_more_than_eight_times_sends_eight_replies() {
    let mut hardware = FakeHardware::with_ports(&[ALPHA]);
    hardware.inputs.push(ALPHA.to_string());
    for n in 0..10u8 {
        hardware = hardware.with_answer(ALPHA, ALPHA, &osc_bridge::recognition::IDENTITY_REQUEST, &identity_reply(60 + n));
    }
    let service = DialogueService::per_port(|_| no_device());
    detect(&service, &hardware, json!({}));
    let replies = replies_hex(&service.asked_of(ALPHA)[0]);
    assert_eq!(replies.len(), 8, "{replies:?}");
}

// ---- a request the service asks for -----------------------------------------------------------

#[test]
fn a_consented_next_request_goes_out_alone_on_its_port_and_comes_back_in_the_following_request() {
    let service = asking(&[&FIRST]);
    let hardware = both().with_answer(ALPHA, ALPHA, &FIRST, &FIRST_REPLY);
    let reply = detect(&service, &hardware, consented(&["Alpha"]));
    detected(&reply);
    assert_eq!(maker_sends(&hardware), [(ALPHA.to_string(), FIRST.to_vec())]);
    let alpha = service.asked_of(ALPHA);
    assert_eq!(alpha.len(), 2, "{alpha:?}");
    assert_eq!(asked_hex(&alpha[1]), hexes(&[&FIRST]));
    assert_eq!(replies_hex(&alpha[1]), hexes(&[&identity_reply(ALPHA_MAKER), &FIRST_REPLY]));
}

#[test]
fn a_request_sent_and_left_unanswered_is_in_asked_hex_with_no_reply_added() {
    let service = asking(&[&FIRST]);
    let hardware = alpha();
    detected(&detect(&service, &hardware, consented(&["Alpha"])));
    let asked = service.asked_of(ALPHA);
    assert_eq!(asked_hex(&asked[1]), hexes(&[&FIRST]), "{asked:?}");
    assert_eq!(replies_hex(&asked[1]), hexes(&[&identity_reply(ALPHA_MAKER)]));
}

#[test]
fn every_step_carries_the_whole_history_of_the_port() {
    let service = asking(&[&FIRST, &SECOND]);
    let hardware = alpha().with_answer(ALPHA, ALPHA, &FIRST, &FIRST_REPLY).with_answer(ALPHA, ALPHA, &SECOND, &SECOND_REPLY);
    detected(&detect(&service, &hardware, consented(&["Alpha"])));
    assert_eq!(maker_sends(&hardware), [(ALPHA.to_string(), FIRST.to_vec()), (ALPHA.to_string(), SECOND.to_vec())]);
    let asked = service.asked_of(ALPHA);
    let last = asked.last().unwrap();
    assert_eq!(asked_hex(last), hexes(&[&FIRST, &SECOND]));
    assert_eq!(replies_hex(last), hexes(&[&identity_reply(ALPHA_MAKER), &FIRST_REPLY, &SECOND_REPLY]));
}

#[test]
fn the_report_shows_the_device_recognised_at_the_end_of_the_dialogue_without_its_sheet() {
    let sheet: Value = serde_json::from_str(&device05("Sheet Only Name", "/sheetmarker", &reply_identity(ALPHA_MAKER))).unwrap();
    let service = DialogueService::per_port(move |port| {
        if asked_hex(port).is_empty() { next(&FIRST) } else { recognised("example/synth", Some(sheet.clone())) }
    });
    let hardware = alpha().with_answer(ALPHA, ALPHA, &FIRST, &FIRST_REPLY);
    let reply = detect(&service, &hardware, consented(&["Alpha"]));
    let device = entry_of(&reply, ALPHA);
    assert!(recognises(device, "example/synth"), "{device}");
    let whole = reply.to_string();
    assert!(!whole.contains("sheetmarker") && !whole.contains("\"sheet\""), "{whole}");
}

// ---- consent ----------------------------------------------------------------------------------

#[test]
fn a_next_request_for_a_port_without_consent_is_not_sent_and_is_named_as_held_back() {
    let service = asking(&[&FIRST]);
    let hardware = both().with_answer(ALPHA, ALPHA, &FIRST, &FIRST_REPLY);
    let reply = detect(&service, &hardware, json!({}));
    assert!(maker_sends(&hardware).is_empty());
    let held = &entry_of(&reply, ALPHA)["held_back"];
    assert!(held.as_array().is_some_and(|h| h.contains(&json!(hex_bytes(&FIRST)))), "{reply}");
    assert!(service.asked_of(ALPHA).iter().all(|p| asked_hex(p).is_empty()));
}

#[test]
fn the_identity_request_of_another_device_id_is_a_maker_request_held_back_without_consent() {
    const OTHER_DEVICE: [u8; 6] = [0xF0, 0x7E, 0x00, 0x06, 0x01, 0xF7];
    let service = asking(&[&OTHER_DEVICE]);
    let hardware = alpha();
    let reply = detect(&service, &hardware, json!({}));
    assert!(maker_sends(&hardware).is_empty());
    assert!(entry_of(&reply, ALPHA)["held_back"].as_array().is_some_and(|h| h.contains(&json!(hex_bytes(&OTHER_DEVICE)))), "{reply}");
}

#[test]
fn a_consent_for_another_port_does_not_release_the_request() {
    let service = asking(&[&FIRST]);
    let hardware = both().with_answer(ALPHA, ALPHA, &FIRST, &FIRST_REPLY);
    let reply = detect(&service, &hardware, consented(&["Bravo"]));
    assert!(maker_sends(&hardware).is_empty());
    assert!(entry_of(&reply, ALPHA)["held_back"].as_array().is_some_and(|h| h.contains(&json!(hex_bytes(&FIRST)))), "{reply}");
}

#[test]
fn a_port_whose_request_is_held_back_shows_what_the_kept_cards_say_of_it() {
    let service = asking(&[&FIRST]);
    let cache = temp("dialogue-held");
    files(cache.path(), &[("acme/alpha.json", &device05("Alpha", "/alpha", &reply_identity(ALPHA_MAKER)))]);
    let reply = linked_call(&service.base, cache.path(), &[], &alpha(), "detect_hardware", json!({}));
    assert!(recognises(entry_of(&reply, ALPHA), "acme/alpha"), "{reply}");
}

// ---- the bounds of a dialogue -----------------------------------------------------------------

#[test]
fn the_dialogue_of_a_port_stops_after_eight_maker_requests_and_the_other_ports_go_on() {
    let service = DialogueService::per_port(|port| {
        let asked = asked_hex(port).len();
        if port["port"] == ALPHA {
            next(&[0xF0, 0x7D, 0x20 + asked as u8, 0xF7])
        } else if asked == 0 {
            next(&SECOND)
        } else {
            recognised("example/bravo", None)
        }
    });
    let hardware = both();
    let reply = detect(&service, &hardware, consented(&["Alpha", "Bravo"]));
    let sent = maker_sends(&hardware);
    assert_eq!(sent.iter().filter(|(p, _)| p == ALPHA).count(), 8, "{sent:?}");
    assert_eq!(sent.iter().filter(|(p, _)| p == BRAVO).count(), 1, "{sent:?}");
    assert!(recognises(entry_of(&reply, BRAVO), "example/bravo"), "{reply}");
}

#[test]
fn a_request_the_service_asks_again_is_sent_once_and_the_other_ports_go_on() {
    let service = DialogueService::per_port(|port| {
        let asked = asked_hex(port);
        if port["port"] == ALPHA {
            next(&FIRST)
        } else if asked.len() < 2 {
            next(&[0xF0, 0x7D, 0x30 + asked.len() as u8, 0xF7])
        } else {
            recognised("example/bravo", None)
        }
    });
    let hardware = both();
    let reply = detect(&service, &hardware, consented(&["Alpha", "Bravo"]));
    let sent = maker_sends(&hardware);
    assert_eq!(sent.iter().filter(|(p, m)| p == ALPHA && m.as_slice() == FIRST).count(), 1, "{sent:?}");
    assert_eq!(sent.iter().filter(|(p, _)| p == BRAVO).count(), 2, "{sent:?}");
    assert!(recognises(entry_of(&reply, BRAVO), "example/bravo"), "{reply}");
}

// ---- what is never sent -----------------------------------------------------------------------

fn sysex_of_length(n: usize) -> Vec<u8> {
    let mut m = vec![0x01; n];
    m[0] = 0xF0;
    m[n - 1] = 0xF7;
    m
}

#[test]
fn a_next_that_is_not_one_sysex_message_of_32_bytes_at_most_is_never_sent_and_the_detection_says_so() {
    let too_long = hex_bytes(&sysex_of_length(33));
    for hex in ["F0 7D 01 F7 F0 7D 02 F7", too_long.as_str(), "90 40 7F", "F0 7D 01", "not hex", "F0 7D 80 F7", ""] {
        let asked = hex.to_string();
        let service = DialogueService::per_port(move |_| json!({ "next": { "request_hex": asked.clone() } }));
        let hardware = alpha();
        let reply = detect(&service, &hardware, consented(&["Alpha"]));
        assert!(maker_sends(&hardware).is_empty(), "{hex}: {:?}", hardware.sent_messages());
        assert!(reply.to_string().to_lowercase().contains("not sent"), "{hex}: {reply}");
    }
}

#[test]
fn a_next_of_exactly_32_bytes_is_sent() {
    let request: &'static [u8] = Box::leak(sysex_of_length(32).into_boxed_slice());
    let service = DialogueService::per_port(move |port| {
        if asked_hex(port).is_empty() { next(request) } else { no_device() }
    });
    let hardware = alpha();
    detected(&detect(&service, &hardware, consented(&["Alpha"])));
    assert_eq!(maker_sends(&hardware), [(ALPHA.to_string(), request.to_vec())]);
}

// ---- a service that fails ---------------------------------------------------------------------

fn alpha_card() -> tempfile::TempDir {
    let cache = temp("dialogue-failing");
    files(cache.path(), &[("acme/alpha.json", &device05("Alpha", "/alpha", &reply_identity(ALPHA_MAKER)))]);
    cache
}

#[test]
fn a_service_that_cannot_be_reached_leaves_the_recognition_of_the_kept_cards_and_says_so() {
    // The discard port of loopback: nothing serves it, so the connection is refused.
    let closed = "http://127.0.0.1:9";
    let cache = alpha_card();
    let reply = linked_call(closed, cache.path(), &[], &alpha(), "detect_hardware", json!({}));
    assert!(recognises(entry_of(&reply, ALPHA), "acme/alpha"), "{reply}");
    let text = said(&reply).to_lowercase();
    assert!(text.contains("synthub") && (text.contains("cached") || text.contains("kept")), "{text}");
}

#[test]
fn a_429_leaves_the_recognition_of_the_kept_cards_and_gives_the_sentence_of_the_service() {
    for phrase in ["at most 30 distinct devices recognised an hour: come back later", "too many requests from this address"] {
        let service = DialogueService::start(None, move |_, _| Some((429, json!({ "error": phrase }))));
        let cache = alpha_card();
        let reply = linked_call(&service.base, cache.path(), &[], &alpha(), "detect_hardware", json!({}));
        assert!(recognises(entry_of(&reply, ALPHA), "acme/alpha"), "{reply}");
        assert!(said(&reply).contains(phrase), "{reply}");
    }
}

#[test]
fn a_400_stays_an_error_that_carries_the_sentence_of_the_service() {
    for phrase in ["each port needs its name", "at most 8 steps of the dialogue per port: asked_hex holds 9"] {
        let service = DialogueService::start(None, move |_, _| Some((400, json!({ "error": phrase }))));
        let cache = alpha_card();
        let reply = linked_call(&service.base, cache.path(), &[], &alpha(), "detect_hardware", json!({}));
        assert!(refused(&reply).contains(phrase), "{reply}");
    }
}

#[test]
fn a_426_stays_an_error_that_gives_the_text_of_the_service_with_a_full_install_link() {
    let sentence = "This version of osc-bridge no longer works with this server: install the current version of osc-bridge (/downloads/osc-bridge/latest).";
    let service = DialogueService::start(None, move |_, _| Some((426, json!({ "error": sentence, "code": "upgrade_required",
        "message": sentence, "install": "/downloads/osc-bridge/latest" }))));
    let cache = alpha_card();
    let reply = linked_call(&service.base, cache.path(), &[], &alpha(), "detect_hardware", json!({}));
    let text = refused(&reply);
    assert!(text.contains("no longer works with this server"), "{text}");
    assert!(text.contains(&format!("{}/downloads/osc-bridge/latest", service.base)), "{text}");
}

// ---- a service that fails in the middle of a dialogue -----------------------------------------

/// Alpha is recognised at once; Bravo is asked for SECOND, and the request that carries its
/// answer is met by `failure`.
fn failing_midway(failure: Option<(u16, Value)>) -> (DialogueService, Value) {
    let service = DialogueService::start(None, move |asked, call| match call {
        0 => Some((200, per_port(asked, &|port: &Value| {
            if port["port"] == ALPHA { recognised("example/synth", None) } else { next(&SECOND) }
        }))),
        _ => failure.clone(),
    });
    let cache = temp("dialogue-midway");
    let identity = r#","identity":{"request":[240,125,2,247],"reply":[240,125,18]}"#;
    files(cache.path(), &[("acme/bravo.json", &device05("Bravo Card", "/bravo", identity))]);
    let hardware = both().with_answer(BRAVO, BRAVO, &SECOND, &SECOND_REPLY);
    let reply = linked_call(&service.base, cache.path(), &[], &hardware, "detect_hardware", consented(&["Bravo"]));
    (service, reply)
}

#[test]
fn a_429_in_the_middle_keeps_the_answered_ports_and_recognises_the_others_on_all_their_replies() {
    let (_, reply) = failing_midway(Some((429, json!({ "error": "come back later" }))));
    assert!(recognises(entry_of(&reply, ALPHA), "example/synth"), "{reply}");
    assert!(recognises(entry_of(&reply, BRAVO), "acme/bravo"), "{reply}");
    assert!(said(&reply).contains("come back later"), "{reply}");
}

#[test]
fn a_service_that_stops_answering_in_the_middle_keeps_the_answered_ports_and_recognises_the_others() {
    let (service, reply) = failing_midway(None);
    assert!(service.posts().len() >= 2, "{:?}", service.posts());
    assert!(recognises(entry_of(&reply, ALPHA), "example/synth"), "{reply}");
    assert!(recognises(entry_of(&reply, BRAVO), "acme/bravo"), "{reply}");
}

// ---- the learn mode ---------------------------------------------------------------------------

fn learn(service: &DialogueService, hardware: &FakeHardware) -> Value {
    let cache = temp("dialogue-learn");
    linked_call(&service.base, cache.path(), &[], hardware, "detect_hardware",
        json!({ "learn": true, "listen_ms": 1000, "consent_ports": ["Alpha"] }))
}

#[test]
fn the_learn_mode_sends_no_maker_request_when_the_service_asks_for_one() {
    let service = DialogueService::per_port(|_| next(&FIRST));
    let hardware = alpha().with_answer(ALPHA, ALPHA, &FIRST, &FIRST_REPLY);
    detected(&learn(&service, &hardware));
    assert!(maker_sends(&hardware).is_empty(), "{:?}", hardware.sent_messages());
    assert!(!service.posts().is_empty());
}

#[test]
fn the_learn_mode_does_not_say_synthub_does_not_know_a_device_the_service_asks_more_of() {
    let service = DialogueService::per_port(|_| next(&FIRST));
    let reply = learn(&service, &alpha());
    detected(&reply);
    assert!(!reply.to_string().to_lowercase().contains("synthub knows"), "{reply}");
}

#[test]
fn the_learn_mode_keeps_the_sheet_it_receives() {
    let sheet: Value = serde_json::from_str(&device05("Learned Synth", "/learned", &reply_identity(ALPHA_MAKER))).unwrap();
    let service = DialogueService::per_port(move |_| recognised("example/learned", Some(sheet.clone())));
    let cache = temp("dialogue-learn-kept");
    detected(&linked_call(&service.base, cache.path(), &[], &alpha(), "detect_hardware", json!({ "learn": true, "listen_ms": 1000 })));
    let reply = offline_call(cache.path(), &alpha(), "detect_hardware", json!({}));
    assert!(recognises(entry_of(&reply, ALPHA), "example/learned"), "{reply}");
}
