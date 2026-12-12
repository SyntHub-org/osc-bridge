//! A device the person keeps private stays private under every name it goes by: its catalogue id,
//! a variant of it, its OSC prefix, its maker's `maker/*`; and a copy whose settings cannot be read
//! keeps everything to itself. The three doors to the service (the driver asked for, the
//! fingerprint shared, the learn mode's share) give the same verdict for the same name and the
//! same settings, counted on a fake service on a local port.

use crate::common::{temp, tool_call, ConfigHome, FakeHardware, FakeSynthHub};
use osc_bridge::mcp::McpOptions;
use osc_bridge::synthub::online::{Settings, Sharing};
use serde_json::{json, Value};
use std::path::Path;

const IDENTITY: [u8; 15] = [0xF0, 0x7E, 0x00, 0x06, 0x02, 0x00, 0x20, 0x6B, 0x04, 0x00, 0x02, 0x00, 0x01, 0x00, 0xF7];
const VARIANT: &str = "synthstrom/deluge.vendor.fw-community-1.2.1";

fn options() -> McpOptions {
    McpOptions {
        devices_dir: None,
        default_target: "127.0.0.1:9".parse().unwrap(),
        tier_order: osc_bridge::synthub::catalogue::tier_rank,
        detect_mode: None,
    }
}

/// One linked session on `hardware` making `calls`, the private list given as the settings hold it.
fn session(home: &ConfigHome, server: &FakeSynthHub, cache: &Path, private: &[&str], hardware: &FakeHardware, calls: &[(&str, Value)]) -> Vec<Value> {
    let private: Vec<String> = private.iter().map(|p| p.to_string()).collect();
    Settings { private: private.clone(), ..Settings::default() }.save(&home.settings()).unwrap();
    run(server, cache, &private, hardware, calls)
}

fn run(server: &FakeSynthHub, cache: &Path, private: &[String], hardware: &FakeHardware, calls: &[(&str, Value)]) -> Vec<Value> {
    let input: String = calls.iter().enumerate().map(|(n, (tool, args))| format!("{}\n", tool_call(n as u64 + 1, tool, args.clone()))).collect();
    let mut out = Vec::new();
    osc_bridge::synthub::mcp::serve_with_midi(options(), &server.base, Some(cache.to_path_buf()), private, input.as_bytes(), &mut out,
        &hardware.opener()).unwrap();
    String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn hardware() -> FakeHardware {
    FakeHardware::device("Deluge MIDI 1", &IDENTITY)
}

/// The requests for a driver (its file, or its variants by slug) the service received.
fn driver_requests(server: &FakeSynthHub) -> Vec<String> {
    server.requests.lock().unwrap().iter().map(|s| s.url.clone())
        .filter(|u| u.starts_with("/api/v1/devices/") || u.starts_with("/v1/devices/")).collect()
}

fn fingerprint_posts(server: &FakeSynthHub) -> usize {
    server.requests.lock().unwrap().iter().filter(|s| s.method == "POST" && s.url == "/v1/fingerprints").count()
}

/// Asks for the driver of `name`: how many driver requests the service received.
fn driver_door(private: &[&str], name: &str) -> usize {
    let (home, dir, server) = (ConfigHome::new(), temp("private-driver"), FakeSynthHub::start(Path::new("/nonexistent"), None));
    session(&home, &server, &dir.path().join("cache"), private, &FakeHardware::none(), &[("get_device_docs", json!({ "device": name }))]);
    driver_requests(&server).len()
}

/// Shares the fingerprint of `vendor` `model` through the client: how many were posted.
fn fingerprint_door(private: &[&str], vendor: &str, model: &str) -> usize {
    let (dir, server) = (temp("private-fingerprint"), FakeSynthHub::start(Path::new("/nonexistent"), None));
    let file = dir.path().join("osc-bridge").join("settings.toml");
    Settings { private: private.iter().map(|p| p.to_string()).collect(), ..Settings::default() }.save(&file).unwrap();
    let online = crate::common::online_in(&server.base, dir.path());
    let said = online.share_fingerprint(&file, vendor, model, "1.2.1", &json!({ "ports": { "outputs": [["deluge"]] } }));
    assert!(matches!(said, Sharing::Sent | Sharing::Withheld(_) | Sharing::Failed(_)));
    fingerprint_posts(&server)
}

/// Shares the fingerprint of the device on the port `Deluge` in the learn mode of the MCP tool.
fn learn_door(private: &[&str], vendor: &str, model: &str) -> usize {
    let (home, dir, server) = (ConfigHome::new(), temp("private-learn"), FakeSynthHub::start(Path::new("/nonexistent"), None));
    session(&home, &server, &dir.path().join("cache"), private, &hardware(), &[("detect_hardware", json!({
        "learn": true, "listen_ms": 1000, "share_fingerprint": "Deluge", "vendor": vendor, "model": model, "firmware": "1.2.1" }))]);
    fingerprint_posts(&server)
}

/// (what the person made private, how the driver is named, maker and model of the shared fingerprint, private?)
const CASES: [(&str, &str, &str, &str, bool); 12] = [
    (VARIANT, "synthstrom/deluge", "Synthstrom", "Deluge", true),
    (VARIANT, "deluge", "Synthstrom", "Deluge", true),
    (VARIANT, VARIANT, "Synthstrom", "Deluge", true),
    (VARIANT, "synthstrom/deluge.vendor.fw-3.0.0", "Synthstrom", "Deluge", true),
    ("synthstrom/deluge", "synthstrom/deluge.vendor.fw-3.0.0", "Synthstrom", "Deluge", true),
    ("synthstrom/deluge", "deluge", "Synthstrom", "Deluge", true),
    ("deluge", "synthstrom/deluge", "Synthstrom", "Deluge", true),
    ("deluge", "synthstrom/deluge.vendor.fw-3.0.0", "Synthstrom", "Deluge", true),
    ("synthstrom/*", "synthstrom/deluge.vendor.fw-3.0.0", "Synthstrom", "Deluge", true),
    ("korg/minilogue", "synthstrom/deluge", "Synthstrom", "Deluge", false),
    ("synthstrom/deluge", "synthstrom/deluge2", "Synthstrom", "Deluge 2", false),
    ("deluge", "mystery-synth", "Mystery", "Synth", false),
];

#[test]
fn a_private_device_is_not_asked_for_under_any_name_it_goes_by_and_another_one_still_is() {
    for (private, name, _, _, is_private) in CASES {
        let asked = driver_door(&[private], name);
        assert_eq!(asked == 0, is_private, "{private} private, driver named {name}: {asked} request(s)");
    }
}

#[test]
fn a_private_device_does_not_share_its_fingerprint_under_any_name_it_goes_by_and_another_one_still_does() {
    for (private, _, vendor, model, is_private) in CASES {
        let posted = fingerprint_door(&[private], vendor, model);
        assert_eq!(posted == 0, is_private, "{private} private, fingerprint of {vendor} {model}: {posted} post(s)");
    }
}

#[test]
fn a_private_device_does_not_share_its_fingerprint_in_the_learn_mode_and_another_one_still_does() {
    for (private, _, vendor, model, is_private) in CASES {
        let posted = learn_door(&[private], vendor, model);
        assert_eq!(posted == 0, is_private, "{private} private, learn share of {vendor} {model}: {posted} post(s)");
    }
}

#[test]
fn the_driver_the_fingerprint_and_the_learn_share_give_the_same_verdict_for_the_same_device_and_settings() {
    for (private, name, vendor, model, _) in CASES {
        let verdicts = [driver_door(&[private], name) == 0, fingerprint_door(&[private], vendor, model) == 0, learn_door(&[private], vendor, model) == 0];
        assert!(verdicts.iter().all(|v| *v == verdicts[0]), "{private} private, {name} / {vendor} {model}: driver, fingerprint, learn = {verdicts:?}");
    }
}

#[test]
fn a_private_device_whose_driver_is_cached_is_not_asked_for_under_any_name_it_goes_by() {
    for private in [VARIANT, "synthstrom/deluge", "deluge", "synthstrom/*"] {
        for name in ["synthstrom/deluge", "deluge", VARIANT, "synthstrom/deluge.vendor.fw-3.0.0"] {
            let (home, dir, server) = (ConfigHome::new(), temp("private-cached"), FakeSynthHub::start(Path::new("/nonexistent"), None));
            let cache = dir.path().join("cache");
            crate::common::files(&cache, &[(&format!("{VARIANT}.json"),
                &crate::common::device05("Deluge", "/deluge", ""))]);
            session(&home, &server, &cache, &[private], &FakeHardware::none(), &[("get_device_docs", json!({ "device": name }))]);
            assert_eq!(driver_requests(&server), Vec::<String>::new(), "{private} private, cached, named {name}");
        }
    }
}

#[test]
fn a_tool_naming_a_private_device_by_its_osc_prefix_sends_nothing_to_the_service() {
    let (home, dir, server) = (ConfigHome::new(), temp("private-tools"), FakeSynthHub::start(Path::new("/nonexistent"), None));
    let calls = [("list_routes", json!({ "device": "deluge" })), ("get_device_docs", json!({ "device": "/deluge" })),
                 ("report_mapping", json!({ "device": "deluge", "label": "Cutoff", "cc": 74, "channel": 1 }))];
    session(&home, &server, &dir.path().join("cache"), &[VARIANT], &FakeHardware::none(), &calls);
    assert_eq!(driver_requests(&server), Vec::<String>::new());
    assert!(server.forwarded.lock().unwrap().is_empty(), "{:?}", server.forwarded.lock().unwrap());
}

// ---- the doubt is private: unreadable settings keep everything here ----

const BROKEN: &str = "offline = true\nprivate = [\n";

#[test]
fn unreadable_settings_keep_the_driver_request_from_the_service() {
    let (home, dir, server) = (ConfigHome::new(), temp("private-broken-driver"), FakeSynthHub::start(Path::new("/nonexistent"), None));
    std::fs::create_dir_all(home.settings().parent().unwrap()).unwrap();
    std::fs::write(home.settings(), BROKEN).unwrap();
    run(&server, &dir.path().join("cache"), &[], &FakeHardware::none(), &[("get_device_docs", json!({ "device": "acme/box" }))]);
    assert_eq!(driver_requests(&server), Vec::<String>::new());
}

#[test]
fn unreadable_settings_keep_the_learn_share_from_the_service_and_name_the_file() {
    let (home, dir, server) = (ConfigHome::new(), temp("private-broken-learn"), FakeSynthHub::start(Path::new("/nonexistent"), None));
    std::fs::create_dir_all(home.settings().parent().unwrap()).unwrap();
    std::fs::write(home.settings(), BROKEN).unwrap();
    let replies = run(&server, &dir.path().join("cache"), &[], &hardware(), &[("detect_hardware", json!({
        "learn": true, "listen_ms": 1000, "share_fingerprint": "Deluge", "vendor": "Synthstrom", "model": "Deluge", "firmware": "1.2.1" }))]);
    assert_eq!(fingerprint_posts(&server), 0);
    assert!(replies[0].to_string().contains("settings.toml"), "{}", replies[0]);
}

#[test]
fn unreadable_settings_keep_the_fingerprint_from_the_service_and_name_the_file() {
    let (dir, server) = (temp("private-broken-share"), FakeSynthHub::start(Path::new("/nonexistent"), None));
    let file = dir.path().join("osc-bridge").join("settings.toml");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, BROKEN).unwrap();
    let online = crate::common::online_in(&server.base, dir.path());
    let said = online.share_fingerprint(&file, "Synthstrom", "Deluge", "1.2.1", &json!({}));
    let Sharing::Failed(why) = said else { panic!("{said:?}") };
    assert!(why.contains("settings.toml"), "{why}");
    assert_eq!(fingerprint_posts(&server), 0);
}

/// Runs `body` with the settings of a configuration folder of its own holding unreadable text,
/// and the cache folder of its own too.
fn with_unreadable_settings<T>(body: impl FnOnce() -> T) -> T {
    let home = ConfigHome::new();
    let cache = temp("private-broken-cache");
    std::fs::create_dir_all(home.settings().parent().unwrap()).unwrap();
    std::fs::write(home.settings(), BROKEN).unwrap();
    let before: Vec<_> = ["XDG_CACHE_HOME", "LOCALAPPDATA"].into_iter().map(|k| (k, std::env::var_os(k))).collect();
    for (k, _) in &before { std::env::set_var(k, cache.path()); }
    let done = body();
    for (k, v) in before {
        match v { Some(v) => std::env::set_var(k, v), None => std::env::remove_var(k) }
    }
    done
}

#[test]
fn unreadable_settings_refuse_the_catalogue_search_with_an_error_naming_the_file() {
    let error = with_unreadable_settings(|| osc_bridge::synthub::catalogue::locate(Path::new("acme/box")).unwrap_err());
    assert!(format!("{error:#}").contains("settings.toml"), "{error:#}");
}

#[test]
fn unreadable_settings_refuse_detect_with_an_error_naming_the_file() {
    let none = FakeHardware::none();
    let error = with_unreadable_settings(|| osc_bridge::synthub::mcp::print_detection(&none.opener(), None, true, None, None, &[],
        osc_bridge::synthub::catalogue::tier_rank).unwrap_err());
    assert!(format!("{error:#}").contains("settings.toml"), "{error:#}");
}

#[test]
fn the_settings_file_says_the_private_list_holds_at_the_relay_and_what_private_port_is_for() {
    let text = Settings::default().render();
    let comments = text.lines().filter_map(|l| l.strip_prefix('#')).map(str::trim).collect::<Vec<_>>().join(" ");
    assert!(comments.contains("relay") && comments.contains("--private-port"), "{text}");
    assert!(!comments.contains("nothing about them is sent to the server ("), "{text}");
    assert!(!comments.contains("nothing about them is sent to the server."), "{text}");
}
