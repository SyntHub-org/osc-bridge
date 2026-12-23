use super::*;
use crate::mcp::{catalogue_tool, hardware_candidates, hex_bytes, match_port, DeviceIndex, McpOptions};
use base64::Engine;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

mod printed_detection;

/// The drivers the tests read: a few of the catalogue's, and synthetic ones.
const FIXTURES: &str = "tests/fixtures/devices";

fn neutral(_: &str) -> u8 { 0 }

/// An order that puts the tier whose name starts with the later letter first: the fixture
/// folder's two cards of `acme/box` (`contributed`, `vendor-doc`) are then told apart without
/// the test knowing the catalogue's tiers.
fn later_letter_first(tier: &str) -> u8 { 255 - tier.bytes().next().unwrap_or(0) }

fn fixtures() -> DeviceIndex {
    DeviceIndex::build(Path::new(FIXTURES), neutral)
}

fn test_opts() -> McpOptions {
    McpOptions {
        devices_dir: Some(PathBuf::from(FIXTURES)),
        default_target: "127.0.0.1:7777".parse().unwrap(),
        tier_order: neutral,
        detect_mode: None,
    }
}

#[test]
fn the_privacy_command_records_choices_by_catalogue_id() {
    let dir = tempfile::Builder::new().prefix("osc-bridge-privacy-").tempdir().unwrap();
    let path = dir.path().join("settings.toml");
    let devices = fixtures();
    let shown = privacy(&path, &devices, None, None, &[], &[]).unwrap();
    assert!(shown.contains("Linked to the SyntHub server") && shown.contains("Private devices: none"), "{shown}");
    assert!(!path.exists(), "showing writes nothing");
    let shown = privacy(&path, &devices, None, Some(true), &["minilogue".into()], &[]).unwrap();
    assert!(shown.contains("Offline") && shown.contains("korg/minilogue"), "{shown}");
    assert_eq!(crate::synthub::online::Settings::load(Some(&path)).unwrap(),
        crate::synthub::online::Settings { offline: true, private: vec!["korg/minilogue".into()] });
    assert!(privacy(&path, &devices, None, None, &["no-such-synth".into()], &[]).is_err());
    privacy(&path, &devices, None, Some(false), &[], &["korg/minilogue".into()]).unwrap();
    assert_eq!(crate::synthub::online::Settings::load(Some(&path)).unwrap(), crate::synthub::online::Settings::default());
}

#[test]
fn a_private_device_keeps_its_reports_on_the_machine() {
    let index = fixtures();
    let opts = test_opts();
    // Never reached: the refusal comes first.
    let link = Link { private: vec!["korg/minilogue".into()], ..Link::new("http://127.0.0.1:9") };
    for (tool, args) in [("report_result", json!({"device": "korg/minilogue", "outcome": "works"})),
                         ("report_mapping", json!({"device": "minilogue", "address": "/filter/cutoff", "cc": 43})),
                         ("submit_fix", json!({"device": "korg/minilogue", "content": "{}"})),
                         ("share_preset", json!({"device": "korg/minilogue", "name": "Warm", "own_sound": true, "hex": "F0 42 F7"}))] {
        let err = call_tool(tool, &args, &opts, &index, &link).unwrap_err();
        assert!(err.contains("private on this machine") && err.contains("private list"), "{tool}: {err}");
    }
    let driver = json!({"driver": {"device": {"name": "minilogue", "vendor": "KORG", "osc_prefix": "/minilogue"}}});
    assert!(call_tool("submit_driver", &driver, &opts, &index, &link).unwrap_err().contains("private"));
    let trust = call_tool("get_trust", &json!({"device": "korg/minilogue"}), &opts, &index, &link).unwrap();
    let body = &trust["structuredContent"];
    assert_eq!(body["device"], json!("korg/minilogue"), "answered on the machine, the server is never asked");
    assert_eq!(body["status"], json!("unreported"), "{body}");
    assert_eq!(body["addresses"], json!({}), "{body}");
    assert!(body.get("overall").is_none() && body.get("private").is_none(), "{body}");
    let vendor = Link { private: vec!["korg/*".into()], ..Link::new("http://127.0.0.1:9") };
    assert!(call_tool("report_result", &json!({"device": "korg/ms2000", "outcome": "works"}), &opts, &index, &vendor)
        .unwrap_err().contains("private"));
    let other = call_tool("report_result", &json!({"device": "arturia/minilab3", "outcome": "works"}), &opts, &index, &vendor).unwrap_err();
    assert!(other.contains("could not be reached"), "another device is shared: {other}");
}

/// An index of the drivers `(id, name, OSC prefix)` written in a folder of its own.
fn cached(drivers: &[(&str, &str, &str)]) -> (tempfile::TempDir, DeviceIndex) {
    let root = tempfile::Builder::new().prefix("osc-bridge-cached-").tempdir().unwrap();
    for (id, name, prefix) in drivers {
        let path = root.path().join(format!("{id}.json"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!(r#"{{"$schema":"https://w3id.org/osd/0.5/device.schema.json","device":{{"name":"{name}","vendor":"Acme","osc_prefix":"{prefix}"}}}}"#)).unwrap();
    }
    let index = DeviceIndex::build(root.path(), neutral);
    assert_eq!(index.entries.len(), drivers.len());
    (root, index)
}

/// What `report_result` about `device` answers on a linked copy that cannot reach the server.
fn reported(private: &[&str], index: &DeviceIndex, device: &str) -> String {
    let link = Link { private: private.iter().map(|p| p.to_string()).collect(), ..Link::new("http://127.0.0.1:9") };
    call_tool("report_result", &json!({"device": device, "outcome": "works"}), &test_opts(), index, &link).unwrap_err()
}

#[test]
fn a_private_entry_covers_the_device_written_with_hyphens_underscores_or_spaces_without_the_server() {
    let (_root, index) = cached(&[]);
    for entry in ["novation/bass_station_ii", "novation/bass-station-ii"] {
        for name in ["Novation Bass Station II", "novation/bass-station-ii", "novation/bass_station_ii"] {
            let err = reported(&[entry], &index, name);
            assert!(err.contains("private on this machine") && err.contains("private list"), "{entry} / {name}: {err}");
        }
    }
    for name in ["Novation/Bass_Station_II", "NOVATION/bass-station-ii"] {
        let err = reported(&["novation/bass_station_ii"], &index, name);
        assert!(err.contains("private on this machine"), "{name}: {err}");
    }
    let other = reported(&["novation/bass_station_ii"], &index, "Novation Summit");
    assert!(!other.contains("private on this machine"), "another model is not private: {other}");
}

#[test]
fn a_hyphenated_entry_of_a_cached_driver_covers_the_other_drivers_of_its_osc_prefix() {
    let (_root, index) = cached(&[("acme/big_box", "Big Box", "/bigbx"), ("other/twin", "Twin", "/bigbx"),
                                  ("other/pad", "Pad", "/pad")]);
    for entry in ["acme/big_box", "acme/big-box"] {
        let err = reported(&[entry], &index, "other/twin");
        assert!(err.contains("private on this machine"), "{entry}: {err}");
        let other = reported(&[entry], &index, "other/pad");
        assert!(!other.contains("private on this machine"), "{entry}: {other}");
    }
    // Capitals in the call: the cached driver is still found, by its id or its OSC prefix.
    for (entry, name) in [("bigbx", "Acme/Big_Box"), ("acme/big_box", "BigBx"), ("Acme/Big_Box", "other/twin"),
                          ("acme/*", "bigbx"), ("acme/*", "BigBx"), ("other/*", "bigbx"), ("Other/*", "BigBx")] {
        let err = reported(&[entry], &index, name);
        assert!(err.contains("private on this machine"), "{entry} / {name}: {err}");
    }
}

#[test]
fn privacy_public_removes_the_entry_written_with_the_other_separator() {
    let dir = tempfile::Builder::new().prefix("osc-bridge-public-").tempdir().unwrap();
    let path = dir.path().join("settings.toml");
    let (_root, index) = cached(&[]);
    for (listed, public) in [("novation/bass_station_ii", "novation/bass-station-ii"),
                             ("novation/bass-station-ii", "novation/bass_station_ii"),
                             ("novation/bass_station_ii", "Novation/Bass_Station_II")] {
        for kept in [&[][..], &["novation/*"], &["novation/bass_station_rack"]] {
            let private: Vec<String> = [listed].iter().chain(kept).map(|p| p.to_string()).collect();
            Settings { private, ..Settings::default() }.save(&path).unwrap();
            privacy(&path, &index, None, None, &[], &[public.to_string()]).unwrap();
            let left = Settings::load(Some(&path)).unwrap().private;
            assert_eq!(left, kept, "{listed} made public as {public}");
            assert_eq!(Settings::covers(&left, listed, listed), kept == ["novation/*"], "{listed} with {kept:?}");
        }
    }
}

/// A standard MIDI file header: `MThd`, block length 6, format 1, 2 tracks, 480 ticks.
const MIDI_HEADER: [u8; 14] = *b"MThd\0\0\0\x06\0\x01\0\x02\x01\xE0";
const KEY: &[u8] = b"-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\n-----END OPENSSH PRIVATE KEY-----\n";
const TEXT: &[u8] = b"just some notes, not a sound\n";

fn syx_of(len: usize) -> Vec<u8> {
    let mut v = vec![0xF0];
    v.resize(len - 1, 0x01);
    v.push(0xF7);
    v
}

/// Read one local file given for `field`, as the tool does.
fn read_one(field: &str, bytes: &[u8]) -> Result<(Value, Option<Vec<u8>>), String> {
    let dir = tempfile::Builder::new().prefix("osc-bridge-share-").tempdir().unwrap();
    let path = dir.path().join("p.dat");
    std::fs::write(&path, bytes).unwrap();
    read_local_files(&json!({ field: path.display().to_string() }))
}

#[test]
fn a_text_file_or_a_private_key_is_never_sent_for_any_of_the_three_fields() {
    for field in ["file", "midi_file", "audio_file"] {
        for bytes in [TEXT, KEY, b"" as &[u8]] {
            let err = read_one(field, bytes).unwrap_err();
            assert!(err.contains(field), "{field}: the refusal names the field: {err}");
        }
    }
    assert!(read_one("file", TEXT).unwrap_err().contains("SysEx"));
    assert!(read_one("midi_file", TEXT).unwrap_err().contains("MIDI"));
    let audio = read_one("audio_file", KEY).unwrap_err();
    assert!(audio.contains("mp3") && audio.contains("ogg") && audio.contains("m4a") && audio.contains("webm"), "{audio}");
}

#[test]
fn a_midi_file_is_sent_only_with_the_full_standard_header() {
    for format in [0u8, 1, 2] {
        let mut h = MIDI_HEADER;
        h[9] = format;
        let mut with_track = h.to_vec();
        with_track.extend_from_slice(b"MTrk\0\0\0\0");
        assert!(read_one("midi_file", &with_track).is_ok(), "format {format}");
    }
    let mut bad_format = MIDI_HEADER;
    bad_format[9] = 3;
    let mut bad_length = MIDI_HEADER;
    bad_length[7] = 7;
    let mut wrong_magic = MIDI_HEADER;
    wrong_magic[3] = b'e';
    for bytes in [&b"MThd"[..], &MIDI_HEADER[..13], &bad_format, &bad_length, &wrong_magic, b"MThd and then some text"] {
        assert!(read_one("midi_file", bytes).unwrap_err().contains("midi_file"), "{bytes:?}");
    }
}

#[test]
fn an_audio_file_is_recognised_by_its_first_bytes() {
    let mut m4a = vec![0, 0, 0, 0x18];
    m4a.extend_from_slice(b"ftypM4A ");
    for (what, bytes) in [("mp3 tag", b"ID3\x04\0\0\0\0\0\0".to_vec()), ("mp3 frame", vec![0xFF, 0xFB, 0x90, 0x00]),
                          ("mp3 MPEG 2.5 frame", vec![0xFF, 0xE3, 0x90, 0x00]), ("ogg", b"OggS\0\x02".to_vec()), ("m4a", m4a),
                          ("webm", vec![0x1A, 0x45, 0xDF, 0xA3, 0x01])] {
        let (sent, audio) = read_one("audio_file", &bytes).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(sent, json!({}), "{what}");
        assert_eq!(audio, Some(bytes), "{what}");
    }
    let mut ftyp_at_0 = b"ftyp".to_vec();
    ftyp_at_0.extend_from_slice(&[0; 8]);
    for (what, bytes) in [("midi", MIDI_HEADER.to_vec()), ("pdf", b"%PDF-1.7\n".to_vec()), ("text", TEXT.to_vec()), ("key", KEY.to_vec()),
                          ("sync without the E/F nibble", vec![0xFF, 0xC3, 0x90, 0x00]),
                          ("reserved version", vec![0xFF, 0xEB, 0x90, 0x00]),
                          ("reserved layer", vec![0xFF, 0xF9, 0x90, 0x00]),
                          ("bitrate index 1111", vec![0xFF, 0xFB, 0xF0, 0x00]),
                          ("ftyp at the wrong place", ftyp_at_0), ("lower-case ogg", b"oggs".to_vec())] {
        assert!(read_one("audio_file", &bytes).unwrap_err().contains("audio_file"), "{what}");
    }
}

#[test]
fn a_file_over_the_servers_size_is_refused_on_the_machine() {
    const KB64: usize = 64 * 1024;
    assert!(read_one("file", &syx_of(KB64)).is_ok());
    let err = read_one("file", &syx_of(KB64 + 1)).unwrap_err();
    assert!(err.contains("file") && err.contains("64"), "{err}");
    let mut midi = MIDI_HEADER.to_vec();
    midi.resize(KB64, 0);
    assert!(read_one("midi_file", &midi).is_ok());
    midi.push(0);
    let err = read_one("midi_file", &midi).unwrap_err();
    assert!(err.contains("midi_file") && err.contains("64"), "{err}");
    let mut ogg = b"OggS".to_vec();
    ogg.resize(1024 * 1024, 0);
    assert!(read_one("audio_file", &ogg).is_ok(), "an audio preview may reach 1 MB");
    ogg.push(0);
    assert!(read_one("audio_file", &ogg).unwrap_err().contains("audio_file"));
}

#[test]
fn a_refused_field_sends_nothing_of_the_others() {
    let dir = tempfile::Builder::new().prefix("osc-bridge-share-").tempdir().unwrap();
    let w = |name: &str, bytes: &[u8]| { let p = dir.path().join(name); std::fs::write(&p, bytes).unwrap(); p.display().to_string() };
    let (syx, mid) = (w("p.syx", &[0xF0, 0x42, 0xF7]), w("p.mid", &MIDI_HEADER));
    let (ogg, junk) = (w("p.ogg", b"OggS"), w("p.txt", TEXT));
    assert!(read_local_files(&json!({"file": syx, "midi_file": junk, "audio_file": ogg})).unwrap_err().contains("midi_file"));
    assert!(read_local_files(&json!({"file": junk, "midi_file": mid, "audio_file": ogg})).unwrap_err().contains("file"));
    assert!(read_local_files(&json!({"file": syx, "midi_file": mid, "audio_file": junk})).unwrap_err().contains("audio_file"));
    // Through the tool: the refusal comes before any request (the server here is unreachable).
    let link = Link::new("http://127.0.0.1:9");
    let err = share_with_files(&link, "share_preset", &json!({"device": "korg/minilogue", "file": syx, "midi_file": mid, "audio_file": junk})).unwrap_err();
    assert!(err.contains("audio_file") && !err.contains("could not be reached"), "{err}");
}

#[test]
fn a_presets_files_on_this_machine_are_read_before_sharing() {
    let dir = tempfile::Builder::new().prefix("osc-bridge-share-").tempdir().unwrap();
    let (syx, mid, ogg) = (dir.path().join("p.syx"), dir.path().join("p.mid"), dir.path().join("p.ogg"));
    std::fs::write(&syx, [0xF0, 0x42, 0x30, 0x01, 0xF7, 0xF0, 0x42, 0x30, 0x02, 0xF7]).unwrap();
    std::fs::write(&mid, MIDI_HEADER).unwrap();
    std::fs::write(&ogg, b"OggS").unwrap();
    let p = |f: &PathBuf| f.display().to_string();
    let (sent, audio) = read_local_files(&json!({"device": "korg/minilogue", "file": p(&syx), "midi_file": p(&mid),
        "audio_file": p(&ogg)})).unwrap();
    assert_eq!(sent, json!({"device": "korg/minilogue", "hex": "F0 42 30 01 F7 F0 42 30 02 F7", "midi_base64": base64::engine::general_purpose::STANDARD.encode(MIDI_HEADER)}));
    assert_eq!(audio.as_deref(), Some(&b"OggS"[..]));
    assert!(read_local_files(&json!({"file": p(&syx), "hex": "F0 F7"})).unwrap_err().contains("not both"));
}

type Shared<T> = std::sync::Arc<std::sync::Mutex<Vec<T>>>;

/// A stand-in for the hosted server, on a free local port: it delivers
/// accounts by its challenge (answering 401 to an id it did not issue, like
/// the real one), hands out the drivers under `root` one at a time (a file and
/// its notes, a device's variants, the drivers matching MIDI ports), answers
/// the catalogue tools, gives a fixed trust list, and answers every forwarded
/// tool call with the tool's name. The forwarded calls it received are in the
/// returned list, and the bodies of the detect requests in the second.
fn fake_server(root: &Path) -> (String, Shared<String>, Shared<Value>) {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let detects = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (root, seen, asked_detect) = (root.to_path_buf(), calls.clone(), detects.clone());
    std::thread::spawn(move || {
        let index = DeviceIndex::build(&root, later_letter_first);
        let mut issued: Vec<String> = Vec::new();
        let challenge = json!({ "challenge": "fake", "algorithm": "sha256", "bits": 4, "deliver": "/v1/access/deliver" }).to_string();
        for mut req in server.incoming_requests() {
            let mut body = String::new();
            let _ = std::io::Read::read_to_string(req.as_reader(), &mut body);
            let url = req.url().to_string();
            let file = |rel: &str| std::fs::read_to_string(root.join(rel)).ok();
            let (status, reply) = match url.as_str() {
                "/v1/access/challenge" => (200, challenge.clone()),
                "/v1/access/deliver" => {
                    let id = format!("{:032x}", issued.len() + 1);
                    issued.push(id.clone());
                    (200, json!({ "id": id, "user_id": id, "mcp_path": format!("/u/{id}/mcp"), "tier": "free" }).to_string())
                }
                "/v1/trust" => (200, json!({ "devices": { "korg/minilogue": { "status": "unconfirmed" } } }).to_string()),
                u if u.starts_with("/api/v1/devices/") => match file(&u["/api/v1/devices/".len()..]) {
                    Some(text) => (200, text),
                    None => (404, "not found\n".into()),
                },
                u if u.starts_with("/v1/devices/") => match index.find(&u["/v1/devices/".len()..]) {
                    Some(best) => {
                        let variants: Vec<Value> = index.entries.iter().filter(|e| e.slug == best.slug)
                            .map(|e| json!({ "id": e.id, "slug": e.slug })).collect();
                        (200, json!({ "best": best.id, "variants": variants }).to_string())
                    }
                    None => (404, json!({ "error": "no such device" }).to_string()),
                },
                "/v1/detect" => {
                    let asked: Value = serde_json::from_str(&body).unwrap();
                    asked_detect.lock().unwrap().push(asked.clone());
                    let cat = hardware_candidates(&index);
                    let ports: Vec<Value> = asked["ports"].as_array().unwrap().iter().map(|p| {
                        let replies: Vec<Vec<u8>> = p["replies_hex"].as_array().into_iter().flatten()
                            .map(|h| crate::librarian::parse_hex(h.as_str().unwrap()).unwrap()).collect();
                        json!({ "port": p["port"], "devices": match_port(&cat, p["port"].as_str().unwrap(), None, &replies, neutral) })
                    }).collect();
                    (200, json!({ "ports": ports }).to_string())
                }
                "/mcp" => {
                    let rpc: Value = serde_json::from_str(&body).unwrap();
                    let result = catalogue_tool(rpc["params"]["name"].as_str().unwrap(), &rpc["params"]["arguments"], &index, &|_| None)
                        .unwrap().unwrap();
                    (200, json!({ "jsonrpc": "2.0", "id": 1, "result": result }).to_string())
                }
                u if u.starts_with("/u/") && u.ends_with("/mcp") => {
                    let id = &u[3..u.len() - 4];
                    if issued.iter().any(|i| i == id) {
                        let rpc: Value = serde_json::from_str(&body).unwrap();
                        let name = rpc["params"]["name"].as_str().unwrap().to_string();
                        seen.lock().unwrap().push(name.clone());
                        (200, json!({ "jsonrpc": "2.0", "id": 1, "result": { "content": [{ "type": "text", "text": name }] } }).to_string())
                    } else {
                        // Unknown account: the service answers 401 with the challenge itself.
                        (401, challenge.clone())
                    }
                }
                _ => (404, "{}".into()),
            };
            let _ = req.respond(tiny_http::Response::from_string(reply).with_status_code(status));
        }
    });
    (base, calls, detects)
}

#[test]
fn a_call_names_the_driver_it_needs() {
    let call = |name: &str, args: Value| json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": name, "arguments": args}});
    assert_eq!(driver_wanted(&call("list_routes", json!({"device": "minilogue"}))), Some("minilogue"));
    assert_eq!(driver_wanted(&call("get_device_docs", json!({"device": "korg/minilogue"}))), Some("korg/minilogue"));
    assert_eq!(driver_wanted(&call("list_routes", json!({"slug": "minilogue"}))), None, "slug no longer names a device");
    assert_eq!(driver_wanted(&call("export_device", json!({"device": "korg/minilogue", "format": "midnam"}))), Some("korg/minilogue"));
    assert_eq!(driver_wanted(&call("report_result", json!({"device": "minilogue", "outcome": "works"}))), Some("minilogue"));
    assert_eq!(driver_wanted(&call("list_devices", json!({"query": "korg"}))), None, "the server lists them");
    assert_eq!(driver_wanted(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})), None);
}

#[test]
fn a_local_copy_fetches_the_drivers_it_needs_and_forwards_reports() {
    let dir = tempfile::Builder::new().prefix("osc-bridge-link-").tempdir().unwrap();
    let tmp = dir.path();
    let cache = tmp.join("cache");
    let (base, calls, _) = fake_server(Path::new(FIXTURES));
    let link = Link { client: crate::synthub::online::Online::keeping_account_in(&base, Some(tmp.join("user"))), ..Link::new("unused") };

    // By slug, its best variant; with its notes and the driver it takes its MIDI from.
    let fetched = crate::synthub::catalogue::fetch(&link.client, "microfreak_tools", &cache).unwrap();
    assert_eq!(fetched, cache.join("arturia/microfreak.vendor.fw-microfreak-tools-0.1.0.json"));
    assert!(fetched.with_extension("md").is_file() && cache.join("arturia/microfreak.json").is_file());
    assert_eq!(crate::device::load(&fetched).unwrap().device.osc_prefix, "/microfreak_tools");
    assert_eq!(crate::synthub::catalogue::fetch(&link.client, "box", &cache).unwrap(), cache.join("acme/box.vendor.fw-2.json"));
    assert!(crate::synthub::catalogue::fetch(&link.client, "acme/none", &cache).unwrap_err().to_string().contains("no driver acme/none"));
    assert!(link.client.fetch_driver("../secret", &cache).is_err());
    assert_eq!(DeviceIndex::build(&cache, neutral).entries.len(), 3, "only what was asked for is on this machine");

    // The server lists and matches the drivers; what is cached here is not the catalogue.
    let opts = McpOptions { devices_dir: None, ..test_opts() };
    let index = DeviceIndex::build(&cache, neutral);
    let listed = call_tool("list_devices", &json!({"query": "minilogue"}), &opts, &index, &link).unwrap();
    assert_eq!(listed["structuredContent"]["devices"][0]["device"], "korg/minilogue", "{listed}");
    let matched = link.client.detect(&[json!({"port": "minilogue MIDI 1"})]).unwrap();
    assert_eq!(matched[0]["devices"][0]["id"], "korg/minilogue", "{matched:?}");
    let acme = crate::recognition::Identity { manufacturer: vec![0, 33, 9], family: 1, model: 1, version: [2, 0, 0, 0] };
    let matched = link.client.detect(&[json!({"port": "USB MIDI", "replies_hex": [hex_bytes(&acme.reply())]})]).unwrap();
    assert_eq!(matched[0]["devices"][0]["firmware"], "2.0.0.0", "{matched:?}");

    // Reports go out under the account kept on this machine.
    let user = link.client.account().unwrap();
    assert_eq!(std::fs::read_to_string(tmp.join("user")).unwrap(), user, "the account is kept");
    let reported = call_tool("report_result", &json!({"device": "korg/minilogue", "outcome": "works", "firmware": "2.10"}),
        &opts, &index, &link).unwrap();
    assert_eq!(reported["content"][0]["text"], "report_result", "{reported}");

    std::fs::write(tmp.join("user"), "0".repeat(32)).unwrap();
    let relinked = Link { client: crate::synthub::online::Online::keeping_account_in(&base, Some(tmp.join("user"))), ..Link::new("unused") };
    let trust = call_tool("get_trust", &json!({"device": "korg/minilogue"}), &opts, &index, &relinked).unwrap();
    assert_eq!(trust["content"][0]["text"], "get_trust", "an account the server forgot is replaced: {trust}");
    assert_ne!(std::fs::read_to_string(tmp.join("user")).unwrap(), "0".repeat(32));
    assert_eq!(*calls.lock().unwrap(), ["report_result", "get_trust"]);
}

#[test]
fn the_link_answers_a_local_tool_with_the_text_the_local_answer_gives() {
    let dir = tempfile::Builder::new().prefix("osc-bridge-link-").tempdir().unwrap();
    let (base, calls, _) = fake_server(Path::new(FIXTURES));
    let link = Link { client: crate::synthub::online::Online::keeping_account_in(&base, Some(dir.path().join("user"))), ..Link::new("unused") };
    let index = fixtures();
    let opts = test_opts();
    let unreachable = json!({ "target": "127.0.0.1:9" });
    for (tool, args) in [("list_links", unreachable.clone()), ("add_link", json!({ "to": "/b" })),
                         ("get_device_docs", json!({ "device": "korg/minilogue" })),
                         ("list_routes", json!({ "slug": "minilogue" })),
                         ("restore_presets", json!({ "device": "acme/box", "out_port": "0", "file": "x.syx" }))] {
        let through = call_tool(tool, &args, &opts, &index, &link);
        let local = crate::mcp::call_local(tool, &args, &test_opts(), &index, &crate::midi_port::open_hardware,
            &crate::mcp::Known { trust: Value::Null, candidates: Vec::new(), status: &|_| None, private: &|_| false });
        assert_eq!(through, local, "{tool}");
    }
    assert!(calls.lock().unwrap().is_empty(), "a local tool never goes to the service");
}

// ---- the capture `detect --write` leaves ----------------------------------------------------

/// One MIDI port whose device answers the identity request and two maker requests.
#[derive(Clone, Default)]
struct DialoguePort {
    heard: Heard,
}

type Heard = std::sync::Arc<std::sync::Mutex<Vec<(String, Vec<u8>)>>>;

const DIALOGUE_PORT: &str = "Alpha:Alpha MIDI 1 20:0";
const IDENTITY_ANSWER: [u8; 17] = [0xF0, 0x7E, 0x00, 0x06, 0x02, 0x00, 0x21, 0x32, 0x01, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0xF7];
const ASKED: [[u8; 4]; 2] = [[0xF0, 0x7D, 0x01, 0xF7], [0xF0, 0x7D, 0x02, 0xF7]];
const ANSWERED: [[u8; 4]; 2] = [[0xF0, 0x7D, 0x11, 0xF7], [0xF0, 0x7D, 0x12, 0xF7]];

impl crate::midi_port::Midi for DialoguePort {
    fn outputs(&self) -> Vec<String> {
        vec![DIALOGUE_PORT.to_string()]
    }
    fn send(&mut self, port: &str, messages: &[Vec<u8>], _why: &str) -> Result<(), String> {
        let mut heard = self.heard.lock().unwrap();
        for m in messages {
            if let Some(at) = ASKED.iter().position(|r| r.as_slice() == m.as_slice()) {
                heard.push((port.to_string(), ANSWERED[at].to_vec()));
            }
        }
        Ok(())
    }
    fn received(&mut self, _wait: std::time::Duration) -> Vec<(String, Vec<u8>)> {
        std::mem::take(&mut *self.heard.lock().unwrap())
    }
    fn capture(&mut self, _probe: bool, _wait: std::time::Duration, _probes: &[crate::recognition::Probe], _consent: &[String])
        -> anyhow::Result<crate::capture::Capture> {
        let mut capture = crate::capture::Capture::new(self.outputs(), self.outputs(), crate::capture::Asound::default());
        capture.requests.push(crate::capture::Request { port: DIALOGUE_PORT.into(), bytes: crate::recognition::IDENTITY_REQUEST.to_vec() });
        capture.received.push(crate::capture::Received { port: crate::midi_port::PortId { name: DIALOGUE_PORT.into(), rank: 0 },
            bytes: IDENTITY_ANSWER.to_vec(), ms: 5 });
        Ok(capture)
    }
}

/// A service asking the port for each request of `ASKED` in turn, then answering `last`.
fn dialogue_server(last: (u16, Value)) -> String {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    std::thread::spawn(move || {
        for mut req in server.incoming_requests() {
            let mut body = String::new();
            let _ = std::io::Read::read_to_string(req.as_reader(), &mut body);
            let asked: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let done = asked["ports"][0]["asked_hex"].as_array().map_or(0, Vec::len);
            let (status, reply) = match ASKED.get(done) {
                Some(request) => (200, json!({ "ports": [{ "port": DIALOGUE_PORT, "next": { "request_hex": hex_bytes(request) } }] })),
                None => last.clone(),
            };
            let _ = req.respond(tiny_http::Response::from_string(reply.to_string()).with_status_code(status));
        }
    });
    base
}

fn written_after(last: (u16, Value)) -> (anyhow::Result<String>, crate::capture::Capture) {
    let dir = tempfile::Builder::new().prefix("osc-bridge-write-").tempdir().unwrap();
    std::fs::write(dir.path().join("user"), "0123456789abcdef0123456789abcdef\n").unwrap();
    let client = crate::synthub::online::Online::keeping_account_in(&dialogue_server(last), Some(dir.path().join("user")));
    let port = DialoguePort::default();
    let open = move || -> anyhow::Result<Box<dyn crate::midi_port::Midi>> { Ok(Box::new(port.clone())) };
    let file = dir.path().join("detection.json");
    let out = detection_text(&open, &client, &dir.path().join("cache"), &[], true, Some(&file), &["Alpha".to_string()], neutral);
    (out, crate::capture::Capture::read(&file).unwrap())
}

fn assert_holds_the_whole_dialogue(capture: &crate::capture::Capture) {
    let sent: Vec<&[u8]> = capture.requests.iter().map(|r| r.bytes.as_slice()).collect();
    assert_eq!(sent, [&crate::recognition::IDENTITY_REQUEST[..], &ASKED[0], &ASKED[1]], "every request sent");
    let got: Vec<&[u8]> = capture.received.iter().map(|r| r.bytes.as_slice()).collect();
    assert_eq!(got, [&IDENTITY_ANSWER[..], &ANSWERED[0], &ANSWERED[1]], "every reply received");
}

#[test]
fn the_capture_written_by_the_detect_command_holds_every_request_and_reply_of_the_dialogue() {
    let recognised = json!({ "ports": [{ "port": DIALOGUE_PORT, "devices": [{ "id": "example/synth", "name": "Example Synth",
        "probability": 95, "proofs": [{ "nature": "strong", "kind": "identity reply" }] }] }] });
    let (out, capture) = written_after((200, recognised));
    out.unwrap();
    assert_holds_the_whole_dialogue(&capture);
}

#[test]
fn the_capture_is_written_whole_when_the_detection_ends_on_a_refusal_of_the_service() {
    let (out, capture) = written_after((400, json!({ "error": "each port needs its name" })));
    assert!(out.unwrap_err().to_string().contains("each port needs its name"));
    assert_holds_the_whole_dialogue(&capture);
}
