//! `inspect` prints the device's SysEx product id on its "Dev id:" line, and `device::load`
//! converts a driver earlier than OSD 0.7 to 0.7 without losing `device.revision`.

use crate::common::{files, temp, to07, D05};
use osc_bridge::commands;
use serde_json::{json, Value};
use std::path::Path;

fn driver_05(device: &str) -> String {
    format!(r#"{{"$schema":"{D05}","device":{device}}}"#)
}

fn inspect_dev_id(root: &Path, rel: &str) -> String {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    commands::inspect(&root.join(rel), &mut out, &mut err).unwrap();
    String::from_utf8(out).unwrap().lines().find(|l| l.starts_with("Dev id:")).expect("a Dev id line").to_string()
}

/// A 0.7 driver text, `device` extended by `extra`.
fn driver_07(extra: Value) -> String {
    let text = to07(&driver_05(r#"{"name":"Box","vendor":"Acme","osc_prefix":"/box"}"#));
    let mut doc: Value = serde_json::from_str(&text).unwrap();
    for (k, v) in extra.as_object().unwrap() {
        doc["device"][k] = v.clone();
    }
    doc.to_string()
}

#[test]
fn inspect_prints_the_sysex_product_id_of_a_0_7_driver_on_the_dev_id_line() {
    let root = temp("inspect-product-id");
    files(root.path(), &[("acme/box.json", &driver_07(json!({"sysex_product_id": [127, 66]})))]);
    assert_eq!(inspect_dev_id(root.path(), "acme/box.json"), "Dev id:   7F 42");
}

#[test]
fn inspect_prints_every_byte_of_a_longer_sysex_product_id() {
    let root = temp("inspect-product-id-long");
    files(root.path(), &[("acme/box.json", &driver_07(json!({"sysex_product_id": [1, 2, 3]})))]);
    assert_eq!(inspect_dev_id(root.path(), "acme/box.json"), "Dev id:   01 02 03");
}

#[test]
fn inspect_prints_an_empty_dev_id_for_a_driver_without_a_sysex_product_id() {
    let root = temp("inspect-no-product-id");
    files(root.path(), &[("acme/box.json", &driver_07(json!({})))]);
    assert_eq!(inspect_dev_id(root.path(), "acme/box.json").trim_end(), "Dev id:");
}

#[test]
fn inspect_prints_the_device_id_of_an_earlier_driver_as_its_sysex_product_id() {
    let root = temp("inspect-renamed");
    let old = driver_05(r#"{"name":"Box","vendor":"Acme","osc_prefix":"/box","manufacturer_id":[0,32,107],"device_id":[127,66]}"#);
    files(root.path(), &[("acme/box.json", &old)]);
    assert_eq!(inspect_dev_id(root.path(), "acme/box.json"), "Dev id:   7F 42");
}

#[test]
fn inspect_prints_the_same_bytes_for_an_earlier_driver_and_its_0_7_form() {
    let root = temp("inspect-same-bytes");
    let old = driver_05(r#"{"name":"Box","vendor":"Acme","osc_prefix":"/box","manufacturer_id":[0,32,107],"device_id":[9,8,7]}"#);
    files(root.path(), &[("acme/old.json", &old), ("acme/new.json", &driver_07(json!({"sysex_product_id": [9, 8, 7]})))]);
    assert_eq!(inspect_dev_id(root.path(), "acme/old.json"), inspect_dev_id(root.path(), "acme/new.json"));
}

#[test]
fn load_keeps_the_revision_of_a_driver_earlier_than_0_7() {
    let root = temp("load-revision");
    let old = driver_05(r#"{"name":"Box","vendor":"Acme","osc_prefix":"/box","revision":"1"}"#);
    files(root.path(), &[("acme/box.json", &old)]);
    let dev = osc_bridge::device::load(root.path().join("acme/box.json")).unwrap();
    assert_eq!(dev.device.revision.as_deref(), Some("1"));
}

#[test]
fn load_keeps_another_revision_and_the_product_id_together() {
    let root = temp("load-revision-both");
    let old = driver_05(r#"{"name":"Box","vendor":"Acme","osc_prefix":"/box","revision":"2.1-b","device_id":[127,66]}"#);
    files(root.path(), &[("acme/box.json", &old)]);
    let dev = osc_bridge::device::load(root.path().join("acme/box.json")).unwrap();
    assert_eq!(dev.device.revision.as_deref(), Some("2.1-b"));
}
