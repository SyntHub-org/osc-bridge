// @lit-source: the installer is a script that runs on load, with no module interface; the test copies
// npm/scripts/postinstall.js into a temporary package and runs it with node against a local server.
//! The npm installer installs a binary only after its sum is verified, leaves no file under the
//! binary's name when the sum differs or when the install is interrupted mid-write, installs the
//! verified binary on the next run, installs the macOS program of the machine's architecture, and
//! names the four covered platforms on any other. The platform the
//! installer sees is set by a preload script; the server's address is OSC_BRIDGE_DOWNLOAD_BASE.
#![cfg(unix)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};

use sha2::{Digest, Sha256};

const BODY: &[u8] = b"#!/bin/sh\necho fake osc-bridge\n";
const ASSET: &str = "osc-bridge-linux-x86_64";

fn npm_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../npm")
}

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

type Files = HashMap<String, Vec<u8>>;

/// One local server for the whole file: it answers the paths registered by each test (each test
/// has its own path prefix) and records every requested path.
struct Server {
    port: u16,
    files: Arc<Mutex<Files>>,
    seen: Arc<Mutex<Vec<String>>>,
}

fn server() -> &'static Server {
    static SERVER: OnceLock<Server> = OnceLock::new();
    SERVER.get_or_init(|| {
        let http = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = http.server_addr().to_ip().unwrap().port();
        let files: Arc<Mutex<Files>> = Arc::default();
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let (f, s) = (files.clone(), seen.clone());
        std::thread::spawn(move || {
            for req in http.incoming_requests() {
                let url = req.url().to_string();
                s.lock().unwrap().push(url.clone());
                let body = f.lock().unwrap().get(&url).cloned();
                let _ = match body {
                    Some(b) => req.respond(tiny_http::Response::from_data(b)),
                    None => req.respond(tiny_http::Response::from_string("not found").with_status_code(404)),
                };
            }
        });
        Server { port, files, seen }
    })
}

/// One test's view of the server: a private path prefix and the package under test.
struct Case {
    tag: &'static str,
    dir: tempfile::TempDir,
    version: String,
}

impl Case {
    fn new(tag: &'static str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
        for f in ["scripts/postinstall.js", "package.json"] {
            std::fs::copy(npm_dir().join(f), dir.path().join(f)).unwrap();
        }
        let pkg: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.path().join("package.json")).unwrap()).unwrap();
        let version = pkg["version"].as_str().unwrap().to_string();
        Case { tag, dir, version }
    }

    fn base(&self) -> String {
        format!("http://127.0.0.1:{}/{}/downloads/osc-bridge", server().port, self.tag)
    }

    fn url_path(&self, name: &str) -> String {
        format!("/{}/downloads/osc-bridge/v{}/{name}", self.tag, self.version)
    }

    /// Publishes the binary served under the platform's name, with the sums file that lists these bytes.
    fn publish(&self, served: &[u8], listed: &[u8]) {
        self.publish_as(ASSET, served, listed);
    }

    fn publish_as(&self, asset: &str, served: &[u8], listed: &[u8]) {
        let mut files = server().files.lock().unwrap();
        files.insert(self.url_path(asset), served.to_vec());
        files.insert(self.url_path("SHA256SUMS"), format!("{}  {asset}\n", hex(listed)).into_bytes());
    }

    fn requests(&self) -> Vec<String> {
        let prefix = format!("/{}/", self.tag);
        server().seen.lock().unwrap().iter().filter(|u| u.starts_with(&prefix)).cloned().collect()
    }

    fn vendor_files(&self) -> Vec<String> {
        match std::fs::read_dir(self.dir.path().join("vendor")) {
            Ok(rd) => rd.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect(),
            Err(_) => vec![],
        }
    }

    fn installed(&self) -> Option<Vec<u8>> {
        std::fs::read(self.dir.path().join("vendor/osc-bridge")).ok()
    }

    /// Runs the installer under a preload script that sets the platform and arch it sees.
    fn run(&self, platform: &str, arch: &str, extra_preload: &str) -> (bool, String) {
        let preload = self.dir.path().join("preload.js");
        std::fs::write(
            &preload,
            format!(
                "Object.defineProperty(process,'platform',{{value:'{platform}'}});\nObject.defineProperty(process,'arch',{{value:'{arch}'}});\n{extra_preload}\n"
            ),
        )
        .unwrap();
        let out = Command::new("node")
            .arg("-r")
            .arg(&preload)
            .arg(self.dir.path().join("scripts/postinstall.js"))
            .env("OSC_BRIDGE_DOWNLOAD_BASE", self.base())
            .output()
            .expect("node runs");
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        (out.status.success(), text)
    }
}

/// A preload that writes half of whatever the installer writes under vendor/, then kills the process.
const KILL_MID_WRITE: &str = r#"
const fs = require('node:fs');
const die = () => { process.kill(process.pid, 'SIGKILL'); Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 10000); };
const half = (d) => { const b = Buffer.from(d); return b.subarray(0, Math.floor(b.length / 2)); };
let inside = false;
const wf = fs.writeFileSync;
fs.writeFileSync = function (p, d, ...r) {
  if (typeof p !== 'string' || String(p).includes('vendor')) { inside = true; wf.call(fs, p, half(d), ...r); die(); }
  return wf.call(fs, p, d, ...r);
};
const ws = fs.writeSync;
fs.writeSync = function (fd, b, ...r) {
  if (!inside && typeof fd === 'number' && fd > 2) { ws.call(fs, fd, half(b), ...r); die(); }
  return ws.call(fs, fd, b, ...r);
};
const pw = fs.promises.writeFile;
fs.promises.writeFile = async function (p, d, ...r) {
  if (typeof p !== 'string' || String(p).includes('vendor')) { inside = true; await pw.call(fs.promises, p, half(d), ...r); die(); }
  return pw.call(fs.promises, p, d, ...r);
};
"#;

#[test]
fn a_sum_mismatch_leaves_no_file_under_the_binary_name_and_the_next_install_gets_the_verified_binary() {
    let case = Case::new("mismatch");
    case.publish(b"corrupted bytes", BODY);
    let (success, text) = case.run("linux", "x64", "");
    assert!(!success, "{text}");
    assert!(case.installed().is_none(), "{:?}", case.vendor_files());
    // The server now serves the right bytes: the next install downloads and installs them.
    case.publish(BODY, BODY);
    let (success, text) = case.run("linux", "x64", "");
    assert!(success, "{text}");
    assert_eq!(case.installed().as_deref(), Some(BODY));
}

#[test]
fn an_install_killed_mid_write_leaves_no_file_under_the_binary_name_and_the_next_install_gets_the_verified_binary() {
    let case = Case::new("killed");
    case.publish(BODY, BODY);
    let (success, _) = case.run("linux", "x64", KILL_MID_WRITE);
    assert!(!success, "the installer was killed mid-write");
    assert!(case.installed().is_none(), "partial binary kept: {:?}", case.vendor_files());
    let (success, text) = case.run("linux", "x64", "");
    assert!(success, "{text}");
    assert_eq!(case.installed().as_deref(), Some(BODY));
}

#[test]
fn a_finished_install_leaves_only_the_binary_in_vendor() {
    let case = Case::new("clean");
    case.publish(BODY, BODY);
    let (success, text) = case.run("linux", "x64", "");
    assert!(success, "{text}");
    assert_eq!(case.vendor_files(), ["osc-bridge"]);
}

/// The two Macs: the architecture node reports and the program published for it.
const MACS: [(&str, &str, &str); 2] =
    [("arm64", "osc-bridge-macos-arm64", "mac-arm"), ("x64", "osc-bridge-macos-x86_64", "mac-intel")];

#[test]
fn a_mac_gets_the_program_of_its_architecture_verified_and_executable() {
    use std::os::unix::fs::PermissionsExt;
    for (arch, asset, tag) in MACS {
        let case = Case::new(tag);
        case.publish_as(asset, BODY, BODY);
        let (success, text) = case.run("darwin", arch, "");
        assert!(success, "{arch}: {text}");
        assert_eq!(case.installed().as_deref(), Some(BODY), "{arch}");
        assert_eq!(case.vendor_files(), ["osc-bridge"], "{arch}");
        let mode = std::fs::metadata(case.dir.path().join("vendor/osc-bridge")).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111, "{arch}: {mode:o}");
        assert!(case.requests().contains(&case.url_path(asset)), "{arch}: {:?}", case.requests());
    }
}

#[test]
fn a_mac_installs_nothing_when_the_sum_differs_or_is_absent() {
    for (arch, asset, _) in MACS {
        for (case_name, listed_as, listed) in [
            (if arch == "arm64" { "mac-arm-differs" } else { "mac-intel-differs" }, asset, &b"other bytes"[..]),
            (if arch == "arm64" { "mac-arm-unlisted" } else { "mac-intel-unlisted" }, ASSET, BODY),
        ] {
            let case = Case::new(case_name);
            case.publish_as(listed_as, BODY, listed);
            server().files.lock().unwrap().insert(case.url_path(asset), BODY.to_vec());
            let (success, text) = case.run("darwin", arch, "");
            assert!(!success, "{case_name}: {text}");
            assert!(text.contains(asset), "{case_name}: {text}");
            assert!(case.installed().is_none(), "{case_name}: {:?}", case.vendor_files());
        }
    }
}

#[test]
fn an_uncovered_platform_is_told_the_four_covered_platforms() {
    for (platform, arch, tag) in
        [("linux", "arm64", "linux-arm"), ("win32", "arm64", "win-arm"), ("freebsd", "x64", "bsd"), ("darwin", "ia32", "mac-32")]
    {
        let case = Case::new(tag);
        case.publish(BODY, BODY);
        let (success, text) = case.run(platform, arch, "");
        assert!(!success, "{platform}-{arch}: {text}");
        for covered in ["linux-x64", "win32-x64", "darwin-x64", "darwin-arm64"] {
            assert!(text.contains(covered), "{platform}-{arch} does not name {covered}: {text}");
        }
        assert!(!text.to_lowercase().contains("not supported"), "{platform}-{arch}: {text}");
        assert!(case.requests().is_empty(), "{platform}-{arch}: {:?}", case.requests());
        assert!(case.vendor_files().is_empty(), "{platform}-{arch}");
    }
}
