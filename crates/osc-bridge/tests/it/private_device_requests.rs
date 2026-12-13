//! What the service receives, and under which account, when a driver is wanted and the `private`
//! list is not empty (PRIVACY.md, « A private device »): a driver the list covers comes from the
//! cache, else it is asked for without the machine's account, which is never created for it; a name
//! the list cannot judge alone is looked up without the account. Counted on a fake service on a
//! local port.

use crate::common::{device05, files, temp, tool_call, ConfigHome, FakeHardware, FakeSynthHub, Fault, Seen, D05, P05};
use osc_bridge::mcp::{DeviceIndex, McpOptions};
use osc_bridge::synthub::catalogue::{from_cache_or_server, tier_rank};
use osc_bridge::synthub::online::{Online, Settings};
use serde_json::json;
use std::path::{Path, PathBuf};

/// The account a machine already has.
const KEPT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// One machine: its settings and account (`ConfigHome`), its cache, and the service's catalogue.
struct Machine {
    home: ConfigHome,
    dir: tempfile::TempDir,
    server: FakeSynthHub,
    private: Vec<String>,
}

impl Machine {
    /// A machine whose private list is `private` (empty: no settings file), with an empty cache,
    /// facing a service that has `served`.
    fn new(private: &[&str], served: &[(&str, &str)]) -> Self {
        let (home, dir) = (ConfigHome::new(), temp("private-requests"));
        files(&dir.path().join("server"), served);
        let server = FakeSynthHub::start(&dir.path().join("server"), None);
        let private: Vec<String> = private.iter().map(|p| p.to_string()).collect();
        if !private.is_empty() {
            Settings { private: private.clone(), ..Settings::default() }.save(&home.settings()).unwrap();
        }
        Self { home, dir, server, private }
    }

    fn keep_account(&self) {
        std::fs::create_dir_all(self.home.account().parent().unwrap()).unwrap();
        std::fs::write(self.home.account(), KEPT).unwrap();
    }

    fn cache(&self) -> PathBuf {
        self.dir.path().join("cache")
    }

    fn cached(&self, list: &[(&str, &str)]) {
        files(&self.cache(), list);
    }

    fn online(&self) -> Online {
        Online::keeping_account_in(&self.server.base, Some(self.home.account()))
    }

    /// The driver of `name`, as the commands that name a device get it.
    fn locate(&self, name: &str) -> anyhow::Result<PathBuf> {
        from_cache_or_server(name, &self.cache(), Some(&self.online()))
    }

    /// One linked MCP session asking for the documentation of `device`.
    fn ask_mcp(&self, device: &str) {
        self.call_mcp("get_device_docs", json!({ "device": device }));
    }

    /// One linked MCP session making one tool call: what it answers.
    fn call_mcp(&self, tool: &str, args: serde_json::Value) -> String {
        let options = McpOptions { devices_dir: None, default_target: "127.0.0.1:9".parse().unwrap(), tier_order: tier_rank, detect_mode: None };
        let input = format!("{}\n", tool_call(1, tool, args));
        let mut out = Vec::new();
        osc_bridge::synthub::mcp::serve_with_midi(options, &self.server.base, Some(self.cache()), &self.private, input.as_bytes(), &mut out,
            &FakeHardware::none().opener()).unwrap();
        String::from_utf8(out).unwrap()
    }

    /// The folder of drivers the person gives with `--devices-dir`.
    fn folder(&self) -> PathBuf {
        self.dir.path().join("mine")
    }

    /// One linked session on the person's folder, holding `list`, making `calls`: what it answers.
    fn call_with_folder(&self, list: &[(&str, &str)], calls: &[(&str, serde_json::Value)]) -> Vec<serde_json::Value> {
        std::fs::create_dir_all(self.folder()).unwrap();
        files(&self.folder(), list);
        let options = McpOptions { devices_dir: Some(self.folder()), default_target: "127.0.0.1:9".parse().unwrap(), tier_order: tier_rank, detect_mode: None };
        let input: String = calls.iter().enumerate().map(|(n, (tool, args))| format!("{}\n", tool_call(n as u64 + 1, tool, args.clone()))).collect();
        let mut out = Vec::new();
        osc_bridge::synthub::mcp::serve_with_midi(options, &self.server.base, Some(self.cache()), &self.private, input.as_bytes(), &mut out,
            &FakeHardware::none().opener()).unwrap();
        String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    /// The tools the service was relayed, under an account.
    fn relayed(&self) -> Vec<String> {
        self.server.forwarded.lock().unwrap().iter().map(|p| p["name"].as_str().unwrap_or_default().to_string()).collect()
    }

    fn requests(&self) -> Vec<Seen> {
        self.server.requests.lock().unwrap().clone()
    }

    /// The requests for a driver: its files, or its variants by name.
    fn lookups(&self) -> Vec<Seen> {
        self.requests().into_iter().filter(|s| s.url.starts_with("/api/v1/devices/") || s.url.starts_with("/v1/devices/")).collect()
    }

    fn assert_no_account_created(&self) {
        let asked: Vec<String> = self.requests().into_iter().map(|s| s.url).filter(|u| u.starts_with("/v1/access/")).collect();
        assert!(asked.is_empty(), "an account was asked for: {asked:?}");
        assert!(!self.home.account().exists(), "an account was kept");
    }
}

fn urls(seen: &[Seen]) -> Vec<&str> {
    let mut u: Vec<&str> = seen.iter().map(|s| s.url.as_str()).collect();
    u.sort_unstable();
    u
}

fn assert_without_account(seen: &[Seen], case: &str) {
    assert!(!seen.is_empty(), "{case}: nothing was asked");
    let signed: Vec<&str> = seen.iter().filter(|s| s.account.is_some()).map(|s| s.url.as_str()).collect();
    assert!(signed.is_empty(), "{case}: asked under the account: {signed:?}");
}

/// The request for `url` was made, and presented an account.
fn assert_with_account(seen: &[Seen], url: &str, case: &str) {
    assert!(seen.iter().any(|s| s.url == url && s.account.is_some()), "{case}: {url} not asked under an account: {:?}",
        seen.iter().map(|s| (&s.url, &s.account)).collect::<Vec<_>>());
}

fn driver(name: &str, prefix: &str) -> String {
    device05(name, prefix, "")
}

/// A driver that takes its MIDI from `midi_of`, a driver of the same maker.
fn built_on(name: &str, prefix: &str, midi_of: &str) -> String {
    format!(r#"{{"$schema":"{D05}","device":{{"name":"{name}","osc_prefix":"{prefix}"}},"midi_of":"{midi_of}"}}"#)
}

fn profile() -> String {
    format!(r#"{{"$schema":"{P05}","identity":{{"family":[1]}}}}"#)
}

/// (private list, the OSC prefix of the cached `acme/box`, the name given)
const CACHED_AND_COVERED: [(&str, &str, &str); 8] = [
    ("acme/box", "/box", "acme/box"),
    ("acme/*", "/box", "acme/box"),
    ("box", "/box", "acme/box"),
    ("acme/box", "/box", "box"),
    ("acme/*", "/box", "box"),
    ("box", "/box", "box"),
    ("acme/box", "/crate", "crate"),
    ("crate", "/crate", "acme/box"),
];

#[test]
fn a_private_driver_in_the_cache_serves_and_nothing_is_asked_of_the_service() {
    for (private, prefix, name) in CACHED_AND_COVERED {
        let served = driver("Box", prefix);
        let machine = Machine::new(&[private], &[("acme/box.json", &served)]);
        machine.cached(&[("acme/box.json", &served)]);
        let found = machine.locate(name);
        assert_eq!(found.unwrap(), machine.cache().join("acme/box.json"), "{private} private, {name}");
        assert_eq!(urls(&machine.requests()), Vec::<&str>::new(), "{private} private, {name}");
        machine.assert_no_account_created();
    }
}

#[test]
fn a_private_driver_missing_from_the_cache_is_asked_for_without_an_account_and_none_is_created() {
    for (private, name) in [("acme/box", "acme/box"), ("acme/*", "acme/box"), ("box", "box"), ("box", "acme/box")] {
        let served = driver("Box", "/box");
        let machine = Machine::new(&[private], &[("acme/box.json", &served), ("acme/box.md", "# Box")]);
        let found = machine.locate(name).unwrap();
        assert_eq!(found, machine.cache().join("acme/box.json"), "{private} private, {name}");
        assert!(found.is_file());
        assert_without_account(&machine.requests(), &format!("{private} private, {name}"));
        machine.assert_no_account_created();
    }
}

#[test]
fn the_account_the_machine_has_is_not_presented_for_a_private_driver() {
    for (private, name) in [("acme/box", "acme/box"), ("box", "box")] {
        let served = driver("Box", "/box");
        let machine = Machine::new(&[private], &[("acme/box.json", &served)]);
        machine.keep_account();
        machine.locate(name).unwrap();
        assert_without_account(&machine.requests(), &format!("{private} private, {name}"));
        assert_eq!(std::fs::read_to_string(machine.home.account()).unwrap(), KEPT, "the account is left as it was");
    }
}

#[test]
fn a_device_the_list_does_not_cover_is_asked_for_under_the_account() {
    // (private list, the name given): no list, or a list this name is judged not to be on.
    for (private, name) in [(vec![], "acme/box"), (vec![], "box"), (vec!["korg/*"], "acme/box")] {
        let served = driver("Box", "/box");
        let machine = Machine::new(&private, &[("acme/box.json", &served)]);
        machine.locate(name).unwrap();
        let lookups = machine.lookups();
        assert!(lookups.iter().all(|s| s.account.is_some()), "{private:?}, {name}: {:?}", urls(&lookups));
        assert_with_account(&lookups, "/api/v1/devices/acme/box.json", &format!("{private:?}, {name}"));
    }
}

#[test]
fn an_uncovered_cached_driver_is_checked_under_the_account_when_the_list_is_not_empty() {
    let served = driver("Box", "/box");
    let machine = Machine::new(&["acme/synth"], &[("acme/box.json", &served)]);
    machine.cached(&[("acme/box.json", &served), ("acme/synth.json", &driver("Synth", "/synth"))]);
    for name in ["acme/box", "box"] {
        machine.server.forget_requests();
        machine.locate(name).unwrap();
        assert_with_account(&machine.lookups(), "/api/v1/devices/acme/box.json", name);
    }
}

/// (private list, the name no cached driver resolves, the path of the service's answer about it,
/// the driver it designates, that driver's OSC prefix): the list covers the designated driver.
const UNJUDGED_AND_COVERED: [(&str, &str, &str, &str, &str); 5] = [
    ("acme/*", "synth", "/v1/devices/synth", "acme/synth", "synth"),
    ("acme/synth", "gadget", "/v1/devices/gadget", "acme/synth", "gadget"),
    ("gadget", "acme/synth", "/v1/devices/acme/synth", "acme/synth", "gadget"),
    ("synth", "other", "/v1/devices/other", "acme/synth", "synth"),
    // A prefix of the list written with its slash.
    ("/gadget", "acme/synth", "/v1/devices/acme/synth", "acme/synth", "gadget"),
];

/// A machine whose service answers `path` with the driver `id` of prefix `slug`.
fn designating(private: &str, path: &str, id: &str, slug: &str) -> Machine {
    let served = driver("Synth", &format!("/{slug}"));
    let machine = Machine::new(&[private], &[(&format!("{id}.json"), &served)]);
    machine.server.canned.lock().unwrap().insert(path.to_string(), json!({ "best": id, "variants": [{ "id": id, "slug": slug }] }));
    machine
}

#[test]
fn a_name_the_list_cannot_judge_alone_that_designates_a_private_device_is_asked_for_without_an_account() {
    for (private, name, path, id, slug) in UNJUDGED_AND_COVERED {
        let machine = designating(private, path, id, slug);
        let case = format!("{private} private, {name}");
        assert_eq!(machine.locate(name).unwrap(), machine.cache().join(format!("{id}.json")), "{case}");
        assert_without_account(&machine.requests(), &case);
        machine.assert_no_account_created();
    }
}

/// (private list, the name no cached driver resolves): the service designates `acme/synth`,
/// prefix `synth`, which the list does not cover.
const UNJUDGED_AND_NOT_COVERED: [(&str, &str); 3] = [("korg/*", "synth"), ("korg/minilogue", "synth"), ("gadget", "acme/synth")];

#[test]
fn a_name_the_list_cannot_judge_alone_is_looked_up_without_an_account_then_an_uncovered_driver_asked_for_under_it() {
    for (private, name) in UNJUDGED_AND_NOT_COVERED {
        let machine = designating(private, &format!("/v1/devices/{name}"), "acme/synth", "synth");
        let case = format!("{private} private, {name}");
        machine.locate(name).unwrap();
        let requests = machine.requests();
        assert!(requests[0].account.is_none() && !requests[0].url.starts_with("/v1/access/"),
            "{case}: the name is first looked up without an account, {} came first", requests[0].url);
        assert_with_account(&requests, "/api/v1/devices/acme/synth.json", &case);
    }
}

/// A driver `acme/clone` built on `acme/core`, which names their maker's profile.
fn built_catalogue() -> Vec<(&'static str, String)> {
    let core = device05("Core", "/core", r#","identity":{"profile":"acme","ports":["Core"]}"#);
    vec![
        ("acme/clone.json", built_on("Core", "/clone", "acme/core")),
        ("acme/clone.md", "# Clone".to_string()),
        ("acme/core.json", core),
        ("acme/core.md", "# Core".to_string()),
        ("acme/_profile.json", profile()),
    ]
}

fn machine_with_built(private: &[&str]) -> Machine {
    let served = built_catalogue();
    let served: Vec<(&str, &str)> = served.iter().map(|(p, t)| (*p, t.as_str())).collect();
    Machine::new(private, &served)
}

#[test]
fn everything_a_private_driver_downloads_is_asked_for_without_an_account() {
    let machine = machine_with_built(&["acme/clone"]);
    machine.locate("acme/clone").unwrap();
    let requests = machine.requests();
    assert_eq!(urls(&requests), ["/api/v1/devices/acme/_profile.json", "/api/v1/devices/acme/clone.json", "/api/v1/devices/acme/clone.md",
        "/api/v1/devices/acme/core.json", "/api/v1/devices/acme/core.md"]);
    assert_without_account(&requests, "acme/clone private");
    machine.assert_no_account_created();
}

#[test]
fn a_private_file_an_uncovered_driver_is_built_on_is_asked_for_without_the_account() {
    for private in ["acme/core", "core"] {
        let machine = machine_with_built(&[private]);
        // A prefix is judged on the cached copy of the file that carries it.
        if private == "core" {
            machine.cached(&[("acme/core.json", &built_catalogue()[2].1), ("acme/_profile.json", &profile())]);
        }
        machine.locate("acme/clone").unwrap();
        let requests = machine.requests();
        for url in ["/api/v1/devices/acme/core.json", "/api/v1/devices/acme/core.md"] {
            let of: Vec<Seen> = requests.iter().filter(|s| s.url == url).cloned().collect();
            assert_without_account(&of, &format!("{private} private, {url}"));
        }
        for url in ["/api/v1/devices/acme/clone.json", "/api/v1/devices/acme/clone.md"] {
            assert_with_account(&requests, url, &format!("{private} private"));
        }
    }
}

#[test]
fn a_file_an_uncovered_driver_is_built_on_that_designates_a_private_device_is_asked_for_without_the_account() {
    // `gizmo` is the prefix of `acme/core`, which is not cached: its id alone does not tell the list covers it.
    let core = device05("Core", "/gizmo", r#","identity":{"profile":"acme","ports":["Core"]}"#);
    let mut served = built_catalogue();
    served[2].1 = core;
    let served: Vec<(&str, &str)> = served.iter().map(|(p, t)| (*p, t.as_str())).collect();
    let machine = Machine::new(&["gizmo"], &served);
    for (id, slug) in [("acme/clone", "clone"), ("acme/core", "gizmo")] {
        machine.server.canned.lock().unwrap().insert(format!("/v1/devices/{id}"),
            json!({ "best": id, "variants": [{ "id": id, "slug": slug }] }));
    }
    machine.locate("acme/clone").unwrap();
    let requests = machine.requests();
    for url in ["/v1/devices/acme/core", "/api/v1/devices/acme/core.json", "/api/v1/devices/acme/core.md"] {
        let of: Vec<Seen> = requests.iter().filter(|s| s.url == url).cloned().collect();
        assert_without_account(&of, url);
    }
    for url in ["/api/v1/devices/acme/clone.json", "/api/v1/devices/acme/clone.md"] {
        assert_with_account(&requests, url, "gizmo private");
    }
}

#[test]
fn a_linked_mcp_server_asks_for_the_private_file_of_an_uncovered_driver_without_the_account() {
    let machine = machine_with_built(&["acme/core"]);
    machine.keep_account();
    machine.ask_mcp("acme/clone");
    let lookups = machine.lookups();
    for url in ["/api/v1/devices/acme/core.json", "/api/v1/devices/acme/core.md"] {
        let of: Vec<Seen> = lookups.iter().filter(|s| s.url == url).cloned().collect();
        assert_without_account(&of, url);
    }
    assert_with_account(&lookups, "/api/v1/devices/acme/clone.json", "acme/clone");
}

#[test]
fn a_private_driver_refused_without_an_account_gets_none_and_is_not_asked_again_with_one() {
    // (private list, name, whether the machine already has an account)
    for (private, name, kept) in [("acme/box", "acme/box", false), ("acme/box", "acme/box", true), ("box", "box", false),
        ("korg/*", "box", false), ("korg/*", "box", true)] {
        let served = driver("Box", "/box");
        let machine = Machine::new(&[private], &[("acme/box.json", &served)]);
        if kept { machine.keep_account(); }
        *machine.server.signed_only.lock().unwrap() = true;
        let case = format!("{private} private, {name}, account kept: {kept}");
        let refused = machine.locate(name);
        assert!(refused.is_err(), "{case}: the person gets the error, not {refused:?}");
        let requests = machine.requests();
        assert_eq!(requests.len(), 1, "{case}: one request, not replayed: {:?}", urls(&requests));
        assert_without_account(&requests, &case);
        if kept {
            assert_eq!(std::fs::read_to_string(machine.home.account()).unwrap(), KEPT, "{case}");
        } else {
            machine.assert_no_account_created();
        }
    }
}

/// `osc-bridge privacy` on a machine that caches no driver.
fn run_privacy(machine: &Machine, private: &[&str], public: &[&str]) -> anyhow::Result<String> {
    let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let index = DeviceIndex::build(&machine.cache(), tier_rank);
    osc_bridge::synthub::mcp::privacy(&machine.home.settings(), &index, Some(&machine.online()), None, &names(private), &names(public))
}

fn listed(machine: &Machine) -> Vec<String> {
    Settings::load(Some(Path::new(&machine.home.settings()))).unwrap().private
}

/// The list `osc-bridge privacy` writes.
fn privacy(machine: &Machine, private: &[&str], public: &[&str]) -> Vec<String> {
    run_privacy(machine, private, public).unwrap();
    listed(machine)
}

#[test]
fn a_privacy_lookup_refused_without_an_account_is_the_error_and_none_is_created_or_presented() {
    // (--private, --public, whether the machine already has an account)
    let cases: [(&[&str], &[&str], bool); 4] =
        [(&[], &["synth"], false), (&[], &["synth"], true), (&["synth"], &[], false), (&["synth"], &[], true)];
    for (private, public, kept) in cases {
        let machine = designating("acme/synth", "/v1/devices/synth", "acme/synth", "synth");
        if kept { machine.keep_account(); }
        *machine.server.signed_only.lock().unwrap() = true;
        let case = format!("--private {private:?} --public {public:?}, account kept: {kept}");
        let refused = run_privacy(&machine, private, public);
        assert!(refused.is_err(), "{case}: the person gets the error, not {refused:?}");
        assert_eq!(listed(&machine), ["acme/synth"], "{case}: the list is left as it was");
        let requests = machine.requests();
        assert_eq!(requests.len(), 1, "{case}: one request, not replayed: {:?}", urls(&requests));
        assert_without_account(&requests, &case);
        if !kept { machine.assert_no_account_created(); }
    }
}

#[test]
fn making_a_device_private_looks_its_name_up_without_an_account_and_writes_the_list() {
    // (name given, the entry written, whether the machine already has an account)
    for (name, written, kept) in [("synth", "acme/synth", false), ("synth", "acme/synth", true), ("acme/synth", "acme/synth", false)] {
        let machine = designating("korg/minilogue", &format!("/v1/devices/{name}"), "acme/synth", "synth");
        if kept { machine.keep_account(); }
        assert_eq!(privacy(&machine, &[name], &[]), ["korg/minilogue", written], "{name}");
        assert_without_account(&machine.requests(), &format!("--private {name}, account kept: {kept}"));
        if !kept { machine.assert_no_account_created(); }
    }
}

#[test]
fn making_a_device_public_looks_its_name_up_without_an_account_and_writes_the_list() {
    for kept in [false, true] {
        let machine = designating("acme/synth", "/v1/devices/synth", "acme/synth", "synth");
        if kept { machine.keep_account(); }
        assert_eq!(privacy(&machine, &[], &["synth"]), Vec::<String>::new());
        assert_without_account(&machine.requests(), &format!("--public synth, account kept: {kept}"));
        if !kept { machine.assert_no_account_created(); }
    }
}

#[test]
fn a_linked_mcp_server_looks_up_an_unjudged_name_without_the_account_and_does_not_ask_for_a_private_driver() {
    for (private, name, path, id, slug) in UNJUDGED_AND_COVERED {
        let machine = designating(private, path, id, slug);
        machine.keep_account();
        machine.ask_mcp(name);
        let lookups = machine.lookups();
        let case = format!("{private} private, {name}");
        assert_without_account(&lookups, &case);
        assert!(lookups.iter().all(|s| s.url.starts_with("/v1/devices/")), "{case}: the driver is not asked for: {:?}", urls(&lookups));
    }
}

#[test]
fn a_linked_mcp_server_relays_no_tool_about_a_device_a_lookup_designated_as_private() {
    for (private, name, path, id, slug) in UNJUDGED_AND_COVERED {
        let machine = designating(private, path, id, slug);
        machine.keep_account();
        let answer = machine.call_mcp("report_result", json!({ "device": name, "outcome": "works" }));
        let case = format!("{private} private, {name}");
        let relayed = machine.server.forwarded.lock().unwrap().clone();
        assert!(relayed.is_empty(), "{case}: relayed to the service: {relayed:?}");
        assert!(answer.contains("private on this machine"), "{case}: the answer says the device is private: {answer}");
    }
}

#[test]
fn a_linked_mcp_server_asks_for_an_uncovered_driver_under_the_account_after_looking_its_name_up_without_it() {
    for (private, name) in UNJUDGED_AND_NOT_COVERED {
        let machine = designating(private, &format!("/v1/devices/{name}"), "acme/synth", "synth");
        machine.keep_account();
        machine.ask_mcp(name);
        let lookups = machine.lookups();
        let case = format!("{private} private, {name}");
        assert!(lookups.first().is_some_and(|s| s.account.is_none()), "{case}: {:?}", urls(&lookups));
        assert_with_account(&lookups, "/api/v1/devices/acme/synth.json", &case);
    }
}

// ---- a folder of the person's own (`--devices-dir`): the names are judged all the same ----

/// The calls that send something about a device to the service.
fn sending(device: &str) -> [(&'static str, serde_json::Value); 4] {
    [("report_result", json!({ "device": device, "outcome": "works" })),
     ("report_mapping", json!({ "device": device, "label": "Cutoff", "cc": 74, "channel": 1 })),
     ("submit_fix", json!({ "device": device, "content": "{}" })),
     ("share_preset", json!({ "device": device, "name": "Warm", "own_sound": true, "hex": "F0 42 F7" }))]
}

/// A driver of the person's folder that the list of these tests does not cover.
fn own_driver() -> (&'static str, String) {
    ("acme/other.json", driver("Other", "/other"))
}

#[test]
fn with_a_folder_of_ones_own_another_name_of_a_private_device_sends_nothing_and_says_it_is_private() {
    for (private, name, path, id, slug) in UNJUDGED_AND_COVERED {
        let machine = designating(private, path, id, slug);
        machine.keep_account();
        // A driver of the person's own that none of these names stands for.
        let spare = driver("Spare", "/spare");
        let replies = machine.call_with_folder(&[("acme/spare.json", &spare)], &sending(name));
        let case = format!("{private} private, {name}");
        assert_eq!(machine.relayed(), Vec::<String>::new(), "{case}");
        assert_eq!(replies.len(), 4, "{case}");
        for reply in &replies {
            assert!(reply.to_string().contains("is private on this machine"), "{case}: {reply}");
        }
    }
}

#[test]
fn with_a_folder_of_ones_own_the_trust_of_a_private_device_under_another_name_is_not_asked_of_the_service() {
    let machine = designating("acme/synth", "/v1/devices/gadget", "acme/synth", "gadget");
    let replies = machine.call_with_folder(&[], &[("get_trust", json!({ "device": "gadget" }))]);
    assert_eq!(machine.relayed(), Vec::<String>::new());
    assert!(replies[0].to_string().contains("acme/synth is private on this machine"), "{}", replies[0]);
}

#[test]
fn with_a_folder_of_ones_own_a_name_the_service_cannot_judge_stays_on_the_machine() {
    for (private, name) in [("acme/synth", "gadget"), ("gadget", "acme/synth")] {
        let machine = Machine::new(&[private], &[]);
        machine.keep_account();
        machine.server.faults.lock().unwrap().push(Fault { times: usize::MAX, ..Fault::once(&format!("/v1/devices/{name}")) });
        let replies = machine.call_with_folder(&[], &sending(name));
        let case = format!("{private} private, {name}");
        assert_eq!(machine.relayed(), Vec::<String>::new(), "{case}");
        for reply in &replies {
            assert!(reply.to_string().contains("is private on this machine"), "{case}: {reply}");
        }
    }
}

#[test]
fn with_a_folder_of_ones_own_a_name_is_looked_up_without_the_account() {
    for (private, name, path, id, slug) in UNJUDGED_AND_COVERED {
        let machine = designating(private, path, id, slug);
        machine.keep_account();
        machine.call_with_folder(&[], &[("report_result", json!({ "device": name, "outcome": "works" }))]);
        let case = format!("{private} private, {name}");
        assert_without_account(&machine.lookups(), &case);
        assert_eq!(urls(&machine.lookups()), [path], "{case}: the name alone is asked, no driver");
    }
}

#[test]
fn with_a_folder_of_ones_own_a_device_that_is_not_private_is_still_reported_and_the_folder_is_left_as_it_was() {
    for (private, name) in UNJUDGED_AND_NOT_COVERED {
        let machine = designating(private, &format!("/v1/devices/{name}"), "acme/synth", "synth");
        let (file, own) = own_driver();
        machine.call_with_folder(&[(file, &own)], &[("report_result", json!({ "device": name, "outcome": "works" }))]);
        let case = format!("{private} private, {name}");
        assert_eq!(machine.relayed(), ["report_result"], "{case}");
        let drivers: Vec<Seen> = machine.lookups().into_iter().filter(|s| s.url.starts_with("/api/v1/devices/")).collect();
        assert!(drivers.is_empty(), "{case}: a driver was asked for: {:?}", urls(&drivers));
        assert_eq!(std::fs::read_to_string(machine.folder().join(file)).unwrap(), own, "{case}");
        let held: Vec<_> = std::fs::read_dir(machine.folder().join("acme")).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(held, ["other.json"], "{case}");
        assert_eq!(std::fs::read_dir(machine.folder()).unwrap().count(), 1, "{case}");
        assert!(!machine.cache().exists(), "{case}: something was cached");
    }
}

#[test]
fn with_a_folder_of_ones_own_a_name_the_list_judges_alone_is_not_looked_up() {
    // (private list, the name given): no list, a driver of the folder under its prefix or id, an id
    // no prefix of the list could stand for.
    for (private, name) in [(vec![], "gadget"), (vec![], "acme/synth"), (vec!["acme/synth"], "other"),
                            (vec!["acme/synth"], "acme/other"), (vec!["acme/synth"], "acme/box")] {
        let machine = Machine::new(&private, &[]);
        let (file, own) = own_driver();
        machine.call_with_folder(&[(file, &own)], &[("report_result", json!({ "device": name, "outcome": "works" }))]);
        let case = format!("{private:?}, {name}");
        assert_eq!(machine.relayed(), ["report_result"], "{case}");
        assert_eq!(urls(&machine.lookups()), Vec::<&str>::new(), "{case}");
    }
}

#[test]
fn with_a_folder_of_ones_own_a_tool_that_stays_here_asks_the_service_nothing_about_the_name() {
    for name in ["gadget", "other", "acme/synth"] {
        let machine = designating("acme/synth", "/v1/devices/gadget", "acme/synth", "gadget");
        machine.keep_account();
        let (file, own) = own_driver();
        let calls: Vec<(&str, serde_json::Value)> = ["list_routes", "get_device_docs", "export_device", "list_roles"]
            .into_iter().map(|tool| (tool, json!({ "device": name }))).collect();
        machine.call_with_folder(&[(file, &own)], &calls);
        // The trust list, read once as every linked session does.
        assert_eq!(urls(&machine.requests()), ["/v1/trust"], "{name}");
    }
}
