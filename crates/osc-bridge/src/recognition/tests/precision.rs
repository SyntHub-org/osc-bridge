//! Between two devices an identity reply or a maker's reply recognises, the more precise rule wins:
//! a rule is more precise than another when it fixes every byte the other fixes, and at least one
//! more. In a Universal Identity Reply the four version bytes do not count.

use super::*;

const PORT: &str = "USB MIDI Interface";
const USB: (u16, u16) = (0x1209, 0x0001);

/// The reply of the report: maker `00 7F 7F`, family `02 00`, model `05 52`, version `01 00 00 00`.
const REPLY: [u8; 17] = [
    0xF0, 0x7E, 0x00, 0x06, 0x02, 0x00, 0x7F, 0x7F, 0x02, 0x00, 0x05, 0x52, 0x01, 0x00, 0x00, 0x00,
    0xF7,
];
/// The same with another second byte of model, which only the short rule recognises.
const OTHER_MODEL: [u8; 17] = [
    0xF0, 0x7E, 0x00, 0x06, 0x02, 0x00, 0x7F, 0x7F, 0x02, 0x00, 0x05, 0x33, 0x01, 0x00, 0x00, 0x00,
    0xF7,
];
/// A reply with a one-byte maker (`41`), family `02 00`, model `05 52`, version `01 00 00 00`.
const SHORT_MAKER: [u8; 15] = [
    0xF0, 0x7E, 0x00, 0x06, 0x02, 0x41, 0x02, 0x00, 0x05, 0x52, 0x01, 0x00, 0x00, 0x00, 0xF7,
];

const DEV: &str = r#"{"device_id":true}"#;
const ANY: &str = r#""any""#;

/// The start of the rules matching `REPLY`, through the first byte of the model.
const HEAD: &str = "240,126,DEV,6,2,0,127,127,2,0,5";

/// An identity block whose `reply` is `tokens` (`DEV` and `ANY` are one byte each, whatever it
/// is), with the other members `more`.
fn block(tokens: &str, more: &str) -> String {
    let tokens = tokens.replace("DEV", DEV).replace("ANY", ANY);
    format!(r#"{{"reply":[{tokens}]{more}}}"#)
}

/// The card `acme/<slug>` of a device, with the reply rule `tokens`.
fn rule(slug: &str, tokens: &str) -> Candidate {
    with_id(slug, None, &block(tokens, ""))
}

fn with(slug: &str, tokens: &str, more: &str) -> Candidate {
    with_id(slug, None, &block(tokens, more))
}

/// The firmware card `acme/<slug>` of `acme/<of>`.
fn firmware(of: &str, card: Candidate) -> Candidate {
    Candidate {
        midi_of: Some(format!("acme/{of}")),
        ..card
    }
}

fn a() -> Candidate {
    rule("a", HEAD)
}
fn b() -> Candidate {
    rule("b", &format!("{HEAD},82"))
}

fn ranked(usb: Option<(u16, u16)>, replies: &[Vec<u8>], cat: &[Candidate]) -> Vec<Ranked> {
    super::super::rank(PORT, usb, replies, cat, usize::MAX, neutral)
}

fn answered(cat: &[Candidate]) -> Vec<Ranked> {
    ranked(None, &[REPLY.to_vec()], cat)
}

/// The slugs, sorted, of the candidates the identity reply proof recognises.
fn by_reply(best: &[Ranked], cat: &[Candidate]) -> Vec<String> {
    let mut out: Vec<String> = best
        .iter()
        .filter(|r| r.proofs.iter().any(|p| p.kind == "identity reply"))
        .map(|r| cat[r.index].slug.clone())
        .collect();
    out.sort();
    out
}

/// What recognises the reply is the same whatever the order of the catalogue.
fn assert_recognised(cat: &[Candidate], replies: &[Vec<u8>], expected: &[&str]) {
    let mut cat = cat.to_vec();
    for turn in 0..2 {
        assert_eq!(
            by_reply(&ranked(None, replies, &cat), &cat),
            expected,
            "turn {turn}"
        );
        cat.reverse();
    }
}

fn assert_tied(cat: &[Candidate], replies: &[Vec<u8>], expected: &[&str]) {
    assert_recognised(cat, replies, expected);
    for r in ranked(None, replies, cat) {
        assert!(
            r.tied && r.equally.len() == expected.len() - 1,
            "{}: {r:?}",
            cat[r.index].slug
        );
    }
}

#[test]
fn the_device_whose_rule_fixes_one_more_byte_is_recognised_alone() {
    let cat = [a(), b()];
    assert_recognised(&cat, &[REPLY.to_vec()], &["b"]);
    let best = answered(&cat);
    assert_eq!(
        slugs(&best, &cat),
        ["b"],
        "nothing else speaks for the other"
    );
    assert!(!best[0].tied && best[0].equally.is_empty(), "{best:?}");
}

#[test]
fn the_more_precise_rule_wins_wherever_its_extra_byte_is() {
    let loose = rule("a", "240,126,DEV,6,2,0,127,127,ANY,0,5,82");
    let cat = [loose, b()];
    assert_recognised(&cat, &[REPLY.to_vec()], &["b"]);
}

#[test]
fn the_shorter_rule_keeps_a_reply_it_alone_recognises() {
    let cat = [a(), b()];
    assert_recognised(&cat, &[OTHER_MODEL.to_vec()], &["a"]);
}

#[test]
fn devices_fixing_the_same_bytes_stay_tied_firmware_cards_included() {
    let cat = [a(), rule("b", HEAD)];
    assert_tied(&cat, &[REPLY.to_vec()], &["a", "b"]);
    let cat = [
        a(),
        firmware("a", rule("a.fw", &format!("{HEAD},82"))),
        rule("b", HEAD),
        firmware("b", rule("b.fw", &format!("{HEAD},82"))),
    ];
    assert_recognised(&cat, &[REPLY.to_vec()], &["a", "a.fw", "b", "b.fw"]);
}

#[test]
fn a_byte_left_free_does_not_make_a_rule_more_precise() {
    for free in ["ANY", "DEV"] {
        let cat = [a(), rule("b", &format!("{HEAD},{free}"))];
        assert_tied(&cat, &[REPLY.to_vec()], &["a", "b"]);
    }
}

#[test]
fn rules_of_which_neither_holds_the_other_stay_tied() {
    let one = rule("a", "240,126,0,6,2,0,127,127,2,0,5");
    let cat = [one, b()];
    assert_tied(&cat, &[REPLY.to_vec()], &["a", "b"]);
}

#[test]
fn precision_weighs_nothing_between_a_device_and_its_firmware_cards() {
    let cat = [a(), firmware("a", rule("a.fw", &format!("{HEAD},82")))];
    let best = answered(&cat);
    assert_eq!(slugs(&best, &cat), ["a", "a.fw"]);
    assert_recognised(&cat, &[REPLY.to_vec()], &["a", "a.fw"]);
    let cat = [
        a(),
        firmware("a", rule("a.one", HEAD)),
        firmware("a", rule("a.two", &format!("{HEAD},82"))),
    ];
    assert_recognised(&cat, &[REPLY.to_vec()], &["a", "a.one", "a.two"]);
}

#[test]
fn a_more_precise_firmware_card_speaks_for_its_device_which_keeps_its_proof() {
    let cat = [
        a(),
        rule("b", HEAD),
        firmware("b", rule("b.fw", &format!("{HEAD},82"))),
    ];
    assert_recognised(&cat, &[REPLY.to_vec()], &["b", "b.fw"]);
}

#[test]
fn a_device_loses_the_proof_with_all_its_cards_only_when_all_its_rules_are_less_precise() {
    let longer = format!("{HEAD},82");
    let cat = [a(), firmware("a", rule("a.fw", HEAD)), b()];
    assert_recognised(&cat, &[REPLY.to_vec()], &["b"]);
    let cat = [a(), firmware("a", rule("a.fw", &longer)), b()];
    assert_recognised(&cat, &[REPLY.to_vec()], &["a", "a.fw", "b"]);
}

#[test]
fn a_device_recognised_by_what_its_more_precise_firmwares_share_is_recognised_alone() {
    let longer = format!("{HEAD},82");
    let other = with_id("b", None, r#"{"usb":[{"vendor_id":1,"product_id":2}]}"#);
    let cat = [
        a(),
        other,
        firmware("b", rule("b.one", &longer)),
        firmware("b", rule("b.two", &longer)),
    ];
    let best = answered(&cat);
    assert_eq!(by_reply(&best, &cat), ["b", "b.one", "b.two"]);
    assert_eq!(cat[best[0].index].slug, "b", "{best:?}");
}

#[test]
fn a_card_that_also_verifies_a_text_or_a_script_keeps_its_proof() {
    for more in [r#","reply_text":"R""#, r#","script":"return true""#] {
        let cat = [with("a", HEAD, more), b()];
        assert_recognised(&cat, &[REPLY.to_vec()], &["a", "b"]);
    }
}

#[test]
fn a_more_precise_card_that_also_verifies_a_text_or_a_script_sets_the_shorter_one_aside() {
    for more in [r#","reply_text":"R""#, r#","script":"return true""#] {
        let cat = [a(), with("b", &format!("{HEAD},82"), more)];
        assert_recognised(&cat, &[REPLY.to_vec()], &["b"]);
    }
}

#[test]
fn a_firmware_card_that_verifies_a_text_keeps_the_proof_of_its_whole_device() {
    let cat = [
        a(),
        firmware("a", with("a.fw", HEAD, r#","reply_text":"R""#)),
        b(),
    ];
    assert_recognised(&cat, &[REPLY.to_vec()], &["a", "a.fw", "b"]);
}

#[test]
fn cards_that_read_the_reply_differently_are_not_compared() {
    // The 8-bit data `F0 11 22`, packed: the raw message starts with F0 too.
    let (mut reply, mut acc, mut bits) = (vec![0xF0u8], 0u32, 0u32);
    for byte in [0xF0u8, 0x11, 0x22] {
        acc |= u32::from(byte) << bits;
        bits += 8;
        while bits >= 7 {
            reply.push((acc & 0x7F) as u8);
            acc >>= 7;
            bits -= 7;
        }
    }
    reply.extend([(acc & 0x7F) as u8, 0xF7]);
    assert_eq!(
        unpack_lsb_8to7(&reply),
        [0xF0, 0x11, 0x22],
        "packed as a device packs it"
    );
    let cat = [
        rule("a", "240"),
        with("b", "240,17,34", r#","unpack":"lsb_8to7""#),
    ];
    assert_recognised(&cat, &[reply], &["a", "b"]);
}

#[test]
fn a_card_set_aside_on_the_reply_keeps_its_other_proofs() {
    let usb = with("a", HEAD, r#","usb":[{"vendor_id":4617,"product_id":1}]"#);
    let cat = [usb, b()];
    let best = ranked(Some(USB), &[REPLY.to_vec()], &cat);
    assert_eq!(by_reply(&best, &cat), ["b"]);
    let kept = best
        .iter()
        .find(|r| r.index == 0)
        .unwrap_or_else(|| panic!("{best:?}"));
    assert!(
        kept.proofs.iter().any(|p| p.kind == "usb id") && kept.is_strong(),
        "{kept:?}"
    );
    let named = with("a", HEAD, r#","ports":["USB MIDI Interface"]"#);
    let cat = [named, b()];
    let best = answered(&cat);
    assert_eq!(by_reply(&best, &cat), ["b"]);
    let kept = best
        .iter()
        .find(|r| r.index == 0)
        .unwrap_or_else(|| panic!("{best:?}"));
    assert!(kept.proofs.iter().any(|p| p.kind == "name"), "{kept:?}");
}

#[test]
fn a_device_keeps_the_proof_of_another_reply_no_rule_is_more_precise_on() {
    let maker = vec![0xF0, 0x7D, 0x02, 0xF7];
    let cat = [rule("a", "240"), b()];
    for replies in [
        vec![REPLY.to_vec(), maker.clone()],
        vec![maker.clone(), REPLY.to_vec()],
    ] {
        assert_recognised(&cat, &replies, &["a", "b"]);
    }
    assert_recognised(&cat, &[REPLY.to_vec()], &["b"]);
}

const REQUEST: &str = r#","request":[240,125,1,247]"#;

#[test]
fn the_reply_to_the_makers_request_is_judged_alike_and_takes_its_benefit_with_it() {
    let reply = vec![0xF0, 0x7D, 0x02, 0x05, 0x52, 0xF7];
    let cat = [
        with("a", "240,125,2,5", REQUEST),
        with("b", "240,125,2,5,82", REQUEST),
    ];
    assert_recognised(&cat, std::slice::from_ref(&reply), &["b"]);
    let best = ranked(None, &[reply], &cat);
    assert_eq!(slugs(&best, &cat), ["b"]);
    assert!(best[0].evidence.own_request, "{best:?}");
}

#[test]
fn every_fixed_byte_counts_in_the_reply_to_a_makers_request() {
    let reply = vec![
        0xF0, 0x7D, 0x02, 0x05, 9, 9, 9, 9, 9, 9, 9, 0x52, 0x01, 0xF7,
    ];
    let cat = [
        with("a", "240,125,2,5", REQUEST),
        with(
            "b",
            "240,125,2,5,ANY,ANY,ANY,ANY,ANY,ANY,ANY,ANY,1",
            REQUEST,
        ),
    ];
    assert_recognised(&cat, std::slice::from_ref(&reply), &["b"]);
}

#[test]
fn version_bytes_of_an_identity_reply_do_not_tell_two_devices_apart() {
    let cases = [
        (REPLY.to_vec(), HEAD, format!("{HEAD},ANY,1,0,0,0")),
        (
            SHORT_MAKER.to_vec(),
            "240,126,DEV,6,2,65,2,0,5",
            "240,126,DEV,6,2,65,2,0,5,ANY,1,0,0,0".to_string(),
        ),
    ];
    for (reply, head, versioned) in cases {
        let cat = [
            rule("a", head),
            rule("b", head),
            firmware("b", rule("b.fw", &versioned)),
        ];
        assert_recognised(&cat, &[reply], &["a", "b", "b.fw"]);
    }
}

#[test]
fn the_last_model_byte_of_a_one_byte_maker_reply_tells_two_devices_apart() {
    let cat = [
        rule("a", "240,126,DEV,6,2,65,2,0,5"),
        rule("b", "240,126,DEV,6,2,65,2,0,5,82"),
    ];
    assert_recognised(&cat, &[SHORT_MAKER.to_vec()], &["b"]);
}

#[test]
fn a_rule_that_fixes_the_version_still_checks_it() {
    let cat = [rule("a", HEAD), rule("b", &format!("{HEAD},82,2"))];
    assert_recognised(&cat, &[REPLY.to_vec()], &["a"]);
}
