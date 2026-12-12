//! A device and the firmware cards that reuse its MIDI. A firmware card is named after its
//! device (`acme/box.<…>`) and reaches it through `midi_of`, directly or through another firmware.

use super::*;

const PORT: &str = "USB MIDI Interface";
const USB: (u16, u16) = (0x1209, 0x0001);
const USB_ONLY: &str = r#"{"usb":[{"vendor_id":4617,"product_id":1}]}"#;
const SAME_REPLY: &str = r#"{"reply":[240,126,{"device_id":true},6,2,65,89,1,0,0]}"#;
const VERSIONED: &str = r#"{"reply":[240,126,{"device_id":true},6,2,65,89,1,0,0],"firmware":{"decode":"raw_bytes","at":[10,11,12,13]}}"#;

/// The card of the device itself, in the tier the caller's order puts last.
fn device(slug: &str, firmware: Option<&str>, id: &str) -> Candidate {
    Candidate { tier: "b".into(), ..with_id(slug, firmware, id) }
}

/// A firmware card of `acme/box` reusing the MIDI of `of`, in the tier the caller's order puts first.
fn fw(name: &str, of: &str, firmware: Option<&str>, id: &str) -> Candidate {
    Candidate { tier: "a".into(), midi_of: Some(format!("acme/{of}")), ..with_id(&format!("box.{name}"), firmware, id) }
}

/// `count` firmwares, each built on the one before it, the first on the device; the device last
/// in the catalogue.
fn chain(count: usize, id: &str) -> Vec<Candidate> {
    let mut cat: Vec<Candidate> = (0..count).map(|n| {
        let of = if n == 0 { "box".to_string() } else { format!("box.fw{:02}", n - 1) };
        fw(&format!("fw{n:02}"), &of, None, id)
    }).collect();
    cat.push(device("box", None, id));
    cat
}

fn ranked(usb: Option<(u16, u16)>, replies: &[Vec<u8>], cat: &[Candidate]) -> Vec<Ranked> {
    super::super::rank(PORT, usb, replies, cat, 3, a_before_b)
}

#[test]
fn a_device_comes_first_with_the_strong_proof_it_shares_with_its_firmware() {
    let cat = vec![fw("community", "box", None, USB_ONLY), device("box", None, USB_ONLY)];
    let best = ranked(Some(USB), &[], &cat);
    assert_eq!(slugs(&best, &cat), ["box", "box.community"]);
    assert!(best[0].is_strong(), "{best:?}");
}

#[test]
fn a_device_comes_first_however_many_firmwares_share_its_usb_id() {
    for count in [2, 3, 20] {
        let cat = chain(count, USB_ONLY);
        let best = ranked(Some(USB), &[], &cat);
        assert_eq!(cat[best[0].index].id, "acme/box", "{count} firmwares: {:?}", slugs(&best, &cat));
        assert!(best[0].is_strong(), "{count} firmwares");
    }
}

#[test]
fn a_device_comes_first_whatever_the_identifiers_of_its_firmwares() {
    for (low, high) in [("aaa", "zzz"), ("zzz", "aaa")] {
        let cat = vec![
            fw(high, &format!("box.{low}"), None, USB_ONLY),
            fw(low, "box", None, USB_ONLY),
            device("box", None, USB_ONLY),
        ];
        let best = ranked(Some(USB), &[], &cat);
        assert_eq!(cat[best[0].index].id, "acme/box", "{:?}", slugs(&best, &cat));
    }
}

#[test]
fn a_device_comes_first_when_its_firmwares_answer_the_identity_request_as_it_does() {
    let cat = chain(4, SAME_REPLY);
    let best = ranked(None, &[ROLAND.to_vec()], &cat);
    assert_eq!(cat[best[0].index].id, "acme/box", "{:?}", slugs(&best, &cat));
    assert!(best[0].is_strong());
}

#[test]
fn the_published_candidates_start_with_the_device_its_firmwares_share_a_usb_id_with() {
    let cat = chain(20, USB_ONLY);
    let out = crate::mcp::match_port(&cat, PORT, Some(USB), &[], a_before_b);
    assert_eq!(out[0]["id"], "acme/box", "{out:?}");
}

#[test]
fn a_firmware_alone_to_carry_the_version_replied_comes_before_its_device() {
    let cat = vec![
        device("box", Some("0.2"), VERSIONED),
        fw("old", "box", Some("0.2"), VERSIONED),
        fw("new", "box", Some("0.3"), VERSIONED),
    ];
    let best = ranked(None, &[ROLAND.to_vec()], &cat);
    assert_eq!(cat[best[0].index].slug, "box.new", "{:?}", slugs(&best, &cat));
    assert!(best[0].equally.is_empty(), "alone to carry it: {best:?}");
}

#[test]
fn a_firmware_alone_to_carry_the_port_name_comes_before_its_device() {
    let named = r#"{"usb":[{"vendor_id":4617,"product_id":1}],"ports":["USB MIDI Interface"]}"#;
    let cat = vec![
        device("box", None, USB_ONLY),
        fw("other", "box", None, USB_ONLY),
        fw("named", "box", None, named),
    ];
    let best = ranked(Some(USB), &[], &cat);
    assert_eq!(cat[best[0].index].slug, "box.named", "{:?}", slugs(&best, &cat));
}

/// The proof of its own weighs less than the USB id the device is recognised by.
#[test]
fn a_firmware_alone_to_carry_a_port_name_comes_before_its_device_recognised_by_usb() {
    let port_only = r#"{"ports":["USB MIDI Interface"]}"#;
    let cat = vec![
        device("box", None, USB_ONLY),
        fw("other", "box", None, USB_ONLY),
        fw("named", "box", None, port_only),
    ];
    let best = ranked(Some(USB), &[], &cat);
    assert_eq!(cat[best[0].index].slug, "box.named", "{:?}", slugs(&best, &cat));
}

/// The version of its own weighs less than the device's name found in the port.
#[test]
fn a_firmware_alone_to_carry_the_version_replied_comes_before_its_device_named_by_the_port() {
    let cat = vec![
        Candidate { name: "Wonderbox Studio".into(), ..device("box", None, SAME_REPLY) },
        fw("new", "box", Some("0.3"), VERSIONED),
    ];
    let best = super::super::rank("Wonderbox Studio", None, &[ROLAND.to_vec()], &cat, 3, a_before_b);
    assert_eq!(slugs(&best, &cat), ["box.new", "box"]);
}

#[test]
fn firmwares_sharing_a_version_the_device_does_not_carry_come_before_it_tied_together() {
    let cat = vec![
        device("box", Some("0.2"), VERSIONED),
        fw("one", "box", Some("0.3"), VERSIONED),
        fw("two", "box", Some("0.3"), VERSIONED),
    ];
    let best = ranked(None, &[ROLAND.to_vec()], &cat);
    assert_eq!(slugs(&best, &cat), ["box.one", "box.two", "box"]);
    assert_eq!(best[0].equally, [2], "the other firmware, not the device");
    assert_eq!(best[1].equally, [1], "the other firmware, not the device");
}

#[test]
fn two_distinct_devices_keep_the_order_of_their_best_ranked_card() {
    let named = r#"{"usb":[{"vendor_id":4617,"product_id":1}],"ports":["USB MIDI Interface"]}"#;
    let cat = vec![device("aaa", None, USB_ONLY), device("zzz", None, named)];
    assert_eq!(slugs(&ranked(Some(USB), &[], &cat), &cat), ["zzz", "aaa"]);
}

#[test]
fn two_distinct_devices_matching_equally_name_each_other() {
    let cat = vec![device("box", None, USB_ONLY), fw("community", "box", None, USB_ONLY), device("zzz", None, USB_ONLY)];
    let best = ranked(Some(USB), &[], &cat);
    let of = |id: usize| best.iter().find(|r| r.index == id).unwrap_or_else(|| panic!("{best:?}"));
    assert!(of(0).equally.contains(&2), "{best:?}");
    assert!(of(2).equally.contains(&0), "{best:?}");
}

#[test]
fn a_firmware_the_reply_contradicts_does_not_pass_before_its_device() {
    let named_and_versioned = r#"{"reply":[240,126,{"device_id":true},6,2,65,89,1,0,0],"ports":["Wonderbox Studio Community"],
        "firmware":{"decode":"raw_bytes","at":[10,11,12,13]}}"#;
    let usb_and_versioned = r#"{"reply":[240,126,{"device_id":true},6,2,65,89,1,0,0],"usb":[{"vendor_id":4617,"product_id":1}],
        "firmware":{"decode":"raw_bytes","at":[10,11,12,13]}}"#;
    // The reply says 0.3.0.0; each card is for 0.1 and holds something its device does not.
    for (sign, id, usb) in [("name", VERSIONED, None), ("port rule", named_and_versioned, None), ("usb id", usb_and_versioned, Some(USB))] {
        let cat = vec![
            Candidate { name: "Wonderbox Studio".into(), ..device("box", None, VERSIONED) },
            Candidate { name: "Wonderbox Studio Community".into(), ..fw("community", "box", Some("0.1"), id) },
        ];
        let best = super::super::rank("Wonderbox Studio Community", usb, &[ROLAND.to_vec()], &cat, 3, a_before_b);
        assert_eq!(slugs(&best, &cat), ["box", "box.community"], "{sign}");
    }
}
