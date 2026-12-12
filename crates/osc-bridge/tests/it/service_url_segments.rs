//! An identifier put in the path of a request to the service stays one escaped segment; a driver
//! id `<maker>/<name>` is two.
//!
//! No network: the service is a fake one on a local port (`common`).

use crate::common::{online_in, temp, FakeSynthHub};
use osc_bridge::synthub::online::Online;

const USER: &str = "0123456789abcdef0123456789abcdef";
const IDS: [&str; 6] = ["a/b", "p1?channel=9", "p1#top", "100%", "p1%2Fx", "../trust"];

fn decoded(segment: &str) -> String {
    let bytes = segment.as_bytes();
    let (mut out, mut at) = (Vec::new(), 0);
    while at < bytes.len() {
        match (bytes[at], segment.get(at + 1..at + 3).and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(byte)) => { out.push(byte); at += 3; }
            (byte, _) => { out.push(byte); at += 1; }
        }
    }
    String::from_utf8(out).unwrap()
}

/// The URL the service received for the one request of `ask`, account delivery apart.
fn url_of(ask: impl FnOnce(&Online)) -> String {
    let dir = temp("url-segments");
    let server = FakeSynthHub::start(dir.path(), None);
    ask(&online_in(&server.base, dir.path()));
    let received = server.received.lock().unwrap();
    let urls: Vec<&String> = received.iter().map(|(_, url, _)| url).filter(|u| !u.starts_with("/v1/access/")).collect();
    assert_eq!(urls.len(), 1, "{urls:?}");
    urls[0].clone()
}

/// The one segment of `url` between `before` and `after`, decoded.
fn segment_between(url: &str, before: &str, after: &str) -> String {
    let segment = url.strip_prefix(before).and_then(|r| r.strip_suffix(after))
        .unwrap_or_else(|| panic!("{url} is not {before}<segment>{after}"));
    assert!(!segment.contains(['/', '?', '#']), "{url}: one segment");
    decoded(segment)
}

#[test]
fn a_preset_identifier_stays_one_escaped_segment_of_the_messages_path() {
    for id in IDS {
        let url = url_of(|o| { let _ = o.preset_messages(id, None); });
        assert_eq!(segment_between(&url, "/v1/presets/", "/messages"), id, "{url}");
        let url = url_of(|o| { let _ = o.preset_messages(id, Some(3)); });
        assert_eq!(segment_between(&url, "/v1/presets/", "/messages?channel=3"), id, "{url}");
    }
}

#[test]
fn a_preset_identifier_stays_one_escaped_segment_of_the_upload_path() {
    for id in IDS {
        let url = url_of(|o| { let _ = o.upload(USER, id, "audio", b"x"); });
        assert_eq!(segment_between(&url, &format!("/u/{USER}/v1/presets/"), "/audio"), id, "{url}");
    }
}

#[test]
fn a_device_name_that_is_no_driver_id_stays_one_escaped_segment() {
    for name in ["a/b/c", "box?all=1", "acme/box?all=1", "box#top", "100%"] {
        let url = url_of(|o| { let _ = o.variants(name); });
        assert_eq!(segment_between(&url, "/v1/devices/", ""), name, "{url}");
    }
}

#[test]
fn a_well_formed_driver_id_keeps_its_two_segments() {
    for id in ["acme/box", "arturia/microfreak.vendor.fw-1.0"] {
        assert_eq!(url_of(|o| { let _ = o.variants(id); }), format!("/v1/devices/{id}"));
    }
}
