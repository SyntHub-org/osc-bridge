//! A proof that several firmware cards of one device share recognises that device, even when its
//! own card does not declare it. A card reaches its device by `midi_of` or by its own identifier
//! (`<device>.<firmware>`).

use super::*;

const PORT: &str = "USB MIDI Interface";
const USB: (u16, u16) = (0x1209, 0x0001);
const USB_ONLY: &str = r#"{"usb":[{"vendor_id":4617,"product_id":1}]}"#;
const USB_AND_PORT: &str = r#"{"usb":[{"vendor_id":4617,"product_id":1}],"ports":["USB MIDI Interface"]}"#;
const OTHER_USB: &str = r#"{"usb":[{"vendor_id":1,"product_id":2}]}"#;
const SAME_REPLY: &str = r#"{"reply":[240,126,{"device_id":true},6,2,65,89,1,0,0]}"#;
const VERSIONED: &str = r#"{"reply":[240,126,{"device_id":true},6,2,65,89,1,0,0],"firmware":{"decode":"raw_bytes","at":[10,11,12,13]}}"#;

/// The card of the device `acme/<slug>`, which declares none of the proofs of these tests, in the
/// tier the caller's order puts last.
fn device(slug: &str) -> Candidate {
    Candidate { tier: "b".into(), ..with_id(slug, None, OTHER_USB) }
}

/// The firmware card `acme/<slug>`, attached by its identifier alone, in the tier the caller's
/// order puts first.
fn card(slug: &str, firmware: Option<&str>, id: &str) -> Candidate {
    Candidate { tier: "a".into(), ..with_id(slug, firmware, id) }
}

/// The same card naming `acme/<of>` by `midi_of`.
fn of(of: &str, card: Candidate) -> Candidate {
    Candidate { midi_of: Some(format!("acme/{of}")), ..card }
}

/// `count` firmware cards of `acme/box`, the device last in the catalogue.
fn firmwares(count: usize, id: &str, linked: bool) -> Vec<Candidate> {
    let mut cat: Vec<Candidate> = (0..count).map(|n| {
        let c = card(&format!("box.fw{n:02}"), None, id);
        if linked { of("box", c) } else { c }
    }).collect();
    cat.push(device("box"));
    cat
}

fn ranked(port: &str, usb: Option<(u16, u16)>, replies: &[Vec<u8>], cat: &[Candidate]) -> Vec<Ranked> {
    super::super::rank(port, usb, replies, cat, 3, a_before_b)
}

/// `acme/box` is first, once, with the strong proof `kind`.
fn assert_device_first(best: &[Ranked], cat: &[Candidate], kind: &str) {
    assert_eq!(best.first().map(|r| cat[r.index].id.as_str()), Some("acme/box"), "{:?}", slugs(best, cat));
    assert_eq!(slugs(best, cat).iter().filter(|s| *s == "box").count(), 1, "{:?}", slugs(best, cat));
    assert!(best[0].proofs.iter().any(|p| p.nature == Nature::Strong && p.kind == kind), "{best:?}");
}

#[test]
fn a_device_comes_first_on_the_usb_id_its_firmwares_share_and_it_does_not_declare() {
    for linked in [true, false] {
        for count in [2, 3, 20] {
            let cat = firmwares(count, USB_ONLY, linked);
            assert_device_first(&ranked(PORT, Some(USB), &[], &cat), &cat, "usb id");
        }
    }
}

#[test]
fn a_device_with_no_identity_at_all_comes_first_on_the_proof_its_firmwares_share() {
    let mut cat = firmwares(3, USB_ONLY, true);
    cat.last_mut().unwrap().identity = None;
    assert_device_first(&ranked(PORT, Some(USB), &[], &cat), &cat, "usb id");
}

#[test]
fn a_device_designated_by_its_name_alone_comes_first_with_the_proof_its_firmwares_share() {
    for count in [2, 20] {
        let mut cat = firmwares(count, USB_ONLY, true);
        cat.last_mut().unwrap().name = "Wonderbox Studio".into();
        assert_device_first(&ranked("Wonderbox Studio", Some(USB), &[], &cat), &cat, "usb id");
    }
}

#[test]
fn the_published_candidates_start_with_the_device_that_does_not_declare_the_shared_proof() {
    for count in [2, 20] {
        let cat = firmwares(count, USB_ONLY, false);
        let out = crate::mcp::match_port(&cat, PORT, Some(USB), &[], a_before_b);
        assert_eq!(out[0]["id"], "acme/box", "{out:?}");
        assert_eq!(out.iter().filter(|c| c["id"] == "acme/box").count(), 1, "{out:?}");
    }
}

#[test]
fn a_firmware_with_a_proof_of_its_own_comes_before_the_device_that_enters_behind_it() {
    let cat = vec![card("box.plain", None, USB_ONLY), card("box.named", None, USB_AND_PORT), device("box")];
    let best = ranked(PORT, Some(USB), &[], &cat);
    assert_eq!(slugs(&best, &cat), ["box.named", "box", "box.plain"]);
}

#[test]
fn a_device_comes_first_on_the_identity_reply_its_firmwares_share_and_it_does_not_declare() {
    for count in [2, 20] {
        let cat = firmwares(count, SAME_REPLY, false);
        assert_device_first(&ranked(PORT, None, &[ROLAND.to_vec()], &cat), &cat, "identity reply");
    }
}

#[test]
fn the_firmwares_of_the_version_replied_come_before_the_device_tied_together() {
    let cat = vec![
        card("box.one", Some("0.3"), VERSIONED),
        card("box.two", Some("0.3"), VERSIONED),
        card("box.old", Some("0.1"), VERSIONED),
        device("box"),
    ];
    let best = ranked(PORT, None, &[ROLAND.to_vec()], &cat);
    assert_eq!(slugs(&best, &cat)[..3], ["box.one", "box.two", "box"]);
    assert_eq!(best[0].equally, [1], "the other firmware, not the device");
    assert_eq!(best[1].equally, [0], "the other firmware, not the device");
}

#[test]
fn no_firmware_passes_the_device_when_none_is_for_the_version_replied() {
    let cat = vec![card("box.one", Some("0.1"), VERSIONED), card("box.two", Some("0.2"), VERSIONED), device("box")];
    assert_device_first(&ranked(PORT, None, &[ROLAND.to_vec()], &cat), &cat, "identity reply");
}

#[test]
fn a_variant_named_after_its_device_is_weighed_against_it_without_midi_of() {
    for name in ["box.community", "box.vendor.nom-1.2.2"] {
        let cat = vec![card(name, None, USB_ONLY), Candidate { tier: "b".into(), ..with_id("box", None, USB_ONLY) }];
        assert_eq!(slugs(&ranked(PORT, Some(USB), &[], &cat), &cat), ["box", name]);
    }
}

#[test]
fn a_card_whose_identifier_only_begins_like_the_device_is_not_its_variant() {
    let cat = vec![card("boxer.one", None, USB_ONLY), card("box-pro", None, USB_ONLY), device("box")];
    let best = ranked(PORT, Some(USB), &[], &cat);
    assert!(!slugs(&best, &cat).contains(&"box".to_string()), "{:?}", slugs(&best, &cat));
}

#[test]
fn a_midi_of_naming_a_card_of_the_catalogue_prevails_over_the_identifier() {
    let cat = vec![
        of("zzz", card("box.one", None, USB_ONLY)),
        of("zzz", card("box.two", None, USB_ONLY)),
        device("box"),
        device("zzz"),
    ];
    let best = ranked(PORT, Some(USB), &[], &cat);
    assert_eq!(slugs(&best, &cat), ["zzz", "box.one", "box.two"]);
}

#[test]
fn a_proof_shared_by_firmwares_of_two_devices_adds_neither() {
    let cat = vec![
        card("box.one", None, USB_ONLY),
        card("box.two", None, USB_ONLY),
        card("zzz.one", None, USB_ONLY),
        card("zzz.two", None, USB_ONLY),
        device("box"),
        device("zzz"),
    ];
    let best = super::super::rank(PORT, Some(USB), &[], &cat, usize::MAX, a_before_b);
    assert_eq!(slugs(&best, &cat), ["box.one", "box.two", "zzz.one", "zzz.two"]);
}

#[test]
fn a_proof_of_a_single_firmware_does_not_add_its_device() {
    let cat = vec![card("box.one", None, USB_ONLY), device("box")];
    assert_eq!(slugs(&ranked(PORT, Some(USB), &[], &cat), &cat), ["box.one"]);
}

#[test]
fn the_device_that_enters_is_tied_with_its_firmwares_answering_alike_and_leads_them() {
    for count in [2, 20] {
        let cat = firmwares(count, SAME_REPLY, true);
        let out = crate::mcp::match_port(&cat, PORT, None, &[ROLAND.to_vec()], a_before_b);
        assert_eq!(out[0]["id"], "acme/box", "{out:?}");
        assert_eq!(out.len(), count + 1, "{out:?}");
        assert!(out.iter().all(|c| c["state"] == "tied"), "{out:?}");
    }
}

#[test]
fn the_device_that_enters_on_the_usb_id_names_the_firmwares_of_its_score_without_a_tie() {
    let cat = firmwares(4, USB_ONLY, true);
    let out = crate::mcp::match_port(&cat, PORT, Some(USB), &[], a_before_b);
    assert_eq!(out[0]["id"], "acme/box", "{out:?}");
    assert!(out.iter().all(|c| c["state"] != "tied"), "{out:?}");
    let mut others: Vec<&str> = out[0]["equally_matching"].as_array().expect("equally_matching")
        .iter().filter_map(|v| v.as_str()).collect();
    others.sort();
    assert_eq!(others, ["acme/box.fw00", "acme/box.fw01", "acme/box.fw02", "acme/box.fw03"]);
}

#[test]
fn a_device_comes_first_when_its_firmwares_share_a_port_rule_beside_the_proof() {
    const REPLY_AND_PORT: &str = r#"{"reply":[240,126,{"device_id":true},6,2,65,89,1,0,0],"ports":["USB MIDI Interface"]}"#;
    for (id, usb, replies, kind) in [
        (USB_AND_PORT, Some(USB), vec![], "usb id"),
        (REPLY_AND_PORT, None, vec![ROLAND.to_vec()], "identity reply"),
    ] {
        let cat = firmwares(2, id, true);
        assert_device_first(&ranked(PORT, usb, &replies, &cat), &cat, kind);
    }
}

#[test]
fn a_device_comes_first_when_its_firmwares_share_the_maker_of_the_reply_beside_the_proof() {
    let mut cat = firmwares(2, SAME_REPLY, true);
    for c in cat.iter_mut().filter(|c| c.midi_of.is_some()) {
        c.manufacturer_id = vec![ROLAND[5]];
    }
    let best = ranked(PORT, None, &[ROLAND.to_vec()], &cat);
    assert_device_first(&best, &cat, "identity reply");
    assert!(best[0].proofs.iter().any(|p| p.kind == "maker"), "{best:?}");
}
