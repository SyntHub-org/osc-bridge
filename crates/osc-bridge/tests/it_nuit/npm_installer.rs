// @lit-source: the installer is a script that runs on load, with no module interface; the test copies
// npm/scripts/postinstall.js into a temporary package and runs it against a local server.
//! The npm installer downloads the platform binary from the project's download server, verifies it
//! against the SHA256SUMS published beside it, follows redirects only to https://synthub.org, and
//! points to a build from source when it cannot. The server's base address is
//! `OSC_BRIDGE_DOWNLOAD_BASE` (default `https://synthub.org/downloads/osc-bridge`).

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

const BODY: &[u8] = b"#!/bin/sh\necho fake osc-bridge\n";

fn npm_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../npm")
}

fn asset_name() -> &'static str {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "osc-bridge-linux-x86_64"
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "osc-bridge-windows-x86_64.exe"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "osc-bridge-macos-arm64"
    } else {
        "osc-bridge-macos-x86_64"
    }
}

/// The SHA-256 of bytes in hexadecimal, by the node that runs the installer.
fn hex(bytes: &[u8]) -> String {
    let mut child = Command::new("node")
        .args(["-e", "process.stdout.write(require('crypto').createHash('sha256').update(require('fs').readFileSync(0)).digest('hex'))"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("node runs");
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
}

/// A temporary package holding a copy of the installer.
struct Package {
    dir: tempfile::TempDir,
    version: String,
}

impl Package {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
        std::fs::copy(
            npm_dir().join("scripts/postinstall.js"),
            dir.path().join("scripts/postinstall.js"),
        )
        .unwrap();
        std::fs::copy(
            npm_dir().join("package.json"),
            dir.path().join("package.json"),
        )
        .unwrap();
        let pkg: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join("package.json")).unwrap(),
        )
        .unwrap();
        let version = pkg["version"].as_str().unwrap().to_string();
        Package { dir, version }
    }
    fn vendor(&self) -> PathBuf {
        self.dir.path().join("vendor")
    }
    fn vendor_files(&self) -> Vec<String> {
        match std::fs::read_dir(self.vendor()) {
            Ok(rd) => rd
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect(),
            Err(_) => vec![],
        }
    }
    fn run(&self, base: &str) -> (bool, String) {
        let out = Command::new("node")
            .arg(self.dir.path().join("scripts/postinstall.js"))
            .env("OSC_BRIDGE_DOWNLOAD_BASE", base)
            .output()
            .expect("node runs");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), text)
    }
}

type Routes = HashMap<String, (u16, Vec<(String, String)>, Vec<u8>)>;

/// A local server answering fixed routes; every requested path is recorded.
struct Server {
    base: String,
    seen: Arc<Mutex<Vec<String>>>,
}

fn serve(routes: Routes) -> Server {
    let http = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let port = http.server_addr().to_ip().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    std::thread::spawn(move || {
        for req in http.incoming_requests() {
            let url = req.url().to_string();
            seen2.lock().unwrap().push(url.clone());
            match routes.get(&url) {
                Some((status, headers, body)) => {
                    let mut resp =
                        tiny_http::Response::from_data(body.clone()).with_status_code(*status);
                    for (k, v) in headers {
                        resp = resp.with_header(
                            tiny_http::Header::from_bytes(k.as_bytes(), v.as_bytes()).unwrap(),
                        );
                    }
                    let _ = req.respond(resp);
                }
                None => {
                    let _ = req.respond(
                        tiny_http::Response::from_string("not found").with_status_code(404),
                    );
                }
            }
        }
    });
    Server {
        base: format!("http://127.0.0.1:{port}/downloads/osc-bridge"),
        seen,
    }
}

fn ok(body: &[u8]) -> (u16, Vec<(String, String)>, Vec<u8>) {
    (200, vec![], body.to_vec())
}

fn redirect(to: &str) -> (u16, Vec<(String, String)>, Vec<u8>) {
    (302, vec![("Location".into(), to.into())], vec![])
}

fn routes_for(version: &str, binary: &[u8], sums: Option<String>) -> Routes {
    let dir = format!("/downloads/osc-bridge/v{version}");
    let mut r = Routes::new();
    r.insert(format!("{dir}/{}", asset_name()), ok(binary));
    if let Some(s) = sums {
        r.insert(format!("{dir}/SHA256SUMS"), ok(s.as_bytes()));
    }
    r
}

fn sums_line(body: &[u8], name: &str) -> String {
    format!("{}  {}\n", hex(body), name)
}

#[test]
fn installs_the_binary_whose_sum_matches_sha256sums() {
    let pkg = Package::new();
    let sums = format!(
        "{}{}",
        sums_line(b"other", "osc-bridge-other"),
        sums_line(BODY, asset_name())
    );
    let srv = serve(routes_for(&pkg.version, BODY, Some(sums)));
    let (success, text) = pkg.run(&srv.base);
    assert!(success, "{text}");
    let installed = std::fs::read(pkg.vendor().join(if cfg!(windows) {
        "osc-bridge.exe"
    } else {
        "osc-bridge"
    }))
    .unwrap();
    assert_eq!(installed, BODY);
    let seen = srv.seen.lock().unwrap().clone();
    let dir = format!("/downloads/osc-bridge/v{}/", pkg.version);
    assert!(seen.contains(&format!("{dir}SHA256SUMS")), "{seen:?}");
    assert!(seen.contains(&format!("{dir}{}", asset_name())), "{seen:?}");
}

#[test]
fn refuses_and_removes_a_binary_whose_sum_differs_naming_both_sums() {
    let pkg = Package::new();
    let published = hex(b"what the server should have served");
    let sums = format!("{published}  {}\n", asset_name());
    let srv = serve(routes_for(&pkg.version, BODY, Some(sums)));
    let (success, text) = pkg.run(&srv.base);
    assert!(!success, "{text}");
    assert!(text.contains(&published), "{text}");
    assert!(text.contains(&hex(BODY)), "{text}");
    assert!(pkg.vendor_files().is_empty(), "{:?}", pkg.vendor_files());
}

#[test]
fn stops_when_sha256sums_is_missing() {
    let pkg = Package::new();
    let srv = serve(routes_for(&pkg.version, BODY, None));
    let (success, text) = pkg.run(&srv.base);
    assert!(!success, "{text}");
    assert!(text.contains("SHA256SUMS"), "{text}");
    assert!(pkg.vendor_files().is_empty(), "{:?}", pkg.vendor_files());
}

#[test]
fn stops_when_sha256sums_does_not_list_the_platform_file() {
    let pkg = Package::new();
    let sums = sums_line(BODY, "osc-bridge-some-other-platform");
    let srv = serve(routes_for(&pkg.version, BODY, Some(sums)));
    let (success, text) = pkg.run(&srv.base);
    assert!(!success, "{text}");
    assert!(text.contains(asset_name()), "{text}");
    assert!(pkg.vendor_files().is_empty(), "{:?}", pkg.vendor_files());
}

#[test]
fn stops_when_sha256sums_is_unreadable() {
    let pkg = Package::new();
    let srv = serve(routes_for(
        &pkg.version,
        BODY,
        Some("this is not a sum file\n\u{1}\u{2}".into()),
    ));
    let (success, text) = pkg.run(&srv.base);
    assert!(!success, "{text}");
    assert!(pkg.vendor_files().is_empty(), "{:?}", pkg.vendor_files());
}

#[test]
fn a_failed_download_names_the_address_the_cause_and_the_cargo_fallback() {
    let pkg = Package::new();
    let sums = sums_line(BODY, asset_name());
    // The binary is absent (HTTP 404); the sums are there.
    let mut routes = routes_for(&pkg.version, BODY, Some(sums));
    routes.remove(&format!(
        "/downloads/osc-bridge/v{}/{}",
        pkg.version,
        asset_name()
    ));
    let srv = serve(routes);
    let (success, text) = pkg.run(&srv.base);
    assert!(!success, "{text}");
    assert!(
        text.contains(&format!("{}/v{}/{}", srv.base, pkg.version, asset_name())),
        "{text}"
    );
    assert!(text.contains("404"), "{text}");
    assert!(text.contains("cargo"), "{text}");
    assert!(!text.contains("github.com"), "{text}");
    assert!(pkg.vendor_files().is_empty());
}

#[test]
fn a_network_failure_names_the_address_the_cause_and_the_cargo_fallback() {
    let pkg = Package::new();
    // A port nobody listens on.
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let base = format!("http://127.0.0.1:{port}/downloads/osc-bridge");
    let (success, text) = pkg.run(&base);
    assert!(!success, "{text}");
    assert!(text.contains(&base), "{text}");
    assert!(text.contains("ECONNREFUSED"), "{text}");
    assert!(text.contains("cargo"), "{text}");
}

#[test]
fn refuses_a_redirect_to_another_host_naming_the_target() {
    let pkg = Package::new();
    let dir = format!("/downloads/osc-bridge/v{}", pkg.version);
    let target = "http://127.0.0.1:9/elsewhere/binary";
    let mut routes = Routes::new();
    routes.insert(
        format!("{dir}/SHA256SUMS"),
        ok(sums_line(BODY, asset_name()).as_bytes()),
    );
    routes.insert(format!("{dir}/{}", asset_name()), redirect(target));
    let srv = serve(routes);
    let (success, text) = pkg.run(&srv.base);
    assert!(!success, "{text}");
    assert!(text.contains(target), "{text}");
    assert!(text.contains("cargo"), "{text}");
    assert!(pkg.vendor_files().is_empty());
}

#[test]
fn refuses_a_redirect_of_sha256sums_to_another_host_naming_the_target() {
    let pkg = Package::new();
    let dir = format!("/downloads/osc-bridge/v{}", pkg.version);
    let target = "https://evil.example.com/SHA256SUMS";
    let mut routes = Routes::new();
    routes.insert(format!("{dir}/SHA256SUMS"), redirect(target));
    routes.insert(format!("{dir}/{}", asset_name()), ok(BODY));
    let srv = serve(routes);
    let (success, text) = pkg.run(&srv.base);
    assert!(!success, "{text}");
    assert!(text.contains(target), "{text}");
    assert!(pkg.vendor_files().is_empty());
}

#[test]
fn refuses_a_redirect_to_synthub_org_over_plain_http() {
    let pkg = Package::new();
    let dir = format!("/downloads/osc-bridge/v{}", pkg.version);
    let target = format!(
        "http://synthub.org/downloads/osc-bridge/v{}/{}",
        pkg.version,
        asset_name()
    );
    let mut routes = Routes::new();
    routes.insert(
        format!("{dir}/SHA256SUMS"),
        ok(sums_line(BODY, asset_name()).as_bytes()),
    );
    routes.insert(format!("{dir}/{}", asset_name()), redirect(&target));
    let srv = serve(routes);
    let (success, text) = pkg.run(&srv.base);
    assert!(!success, "{text}");
    assert!(text.contains(&target), "{text}");
    assert!(pkg.vendor_files().is_empty());
}

// ---- launcher ----

#[test]
fn launcher_without_binary_points_to_npm_reinstall_and_the_synthub_download_page() {
    // The launcher resolves vendor/ next to itself: a copy in a bare package has no binary.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("bin")).unwrap();
    std::fs::copy(
        npm_dir().join("bin/osc-bridge.js"),
        dir.path().join("bin/osc-bridge.js"),
    )
    .unwrap();
    let out = Command::new("node")
        .arg(dir.path().join("bin/osc-bridge.js"))
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out.status.success());
    assert!(text.contains("npm install"), "{text}");
    assert!(text.contains("synthub.org/downloads/osc-bridge"), "{text}");
    assert!(!text.contains("github.com"), "{text}");
}
