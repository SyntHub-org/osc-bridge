//! Behaviour of `scripts/publish-registry.sh v<version>`: for the tag of the version of
//! `server.json`, it waits a bounded time for npm to serve that version, downloads the pinned
//! `mcp-publisher`, checks its SHA-256, logs in by DNS for `synthub.org` with `MCP_PRIVATE_KEY`
//! and publishes `server.json` once. It succeeds without publishing when the registry already
//! holds that version.
//!
//! Environment: `OSC_BRIDGE_PUBLISH_WAIT_SECONDS` and `OSC_BRIDGE_PUBLISH_RETRY_SECONDS` (the wait
//! for npm, as `publish-npm.sh`), `OSC_BRIDGE_REGISTRY_URL` (the registry's base address),
//! `OSC_BRIDGE_MCP_PUBLISHER_BASE` (the base address of the tool's releases) and
//! `OSC_BRIDGE_MCP_PUBLISHER_SHA256` (the expected SHA-256 of the downloaded archive, instead of
//! the pinned one). npm is a fake at the head of the PATH; the registry and the releases are one
//! local server, and the archive it serves holds a fake `mcp-publisher`.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::common;

const VERSION: &str = "1.2.3";
const NAME: &str = "org.synthub/osc-bridge";
const KEY: &str = "4f1c9a7e2b8d63015ac4e9f7b2d8016c3e5a9b4d7f2081c6a3e5d9b7f4c2a810";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// npm serves FAKE_NPM_PRESENT once it has been asked FAKE_NPM_HIDDEN times.
const FAKE_NPM: &str = r#"#!/usr/bin/env bash
echo "$*" >> "$FAKE_LOG/npm"
n=$(wc -l < "$FAKE_LOG/npm")
if [ -n "$FAKE_NPM_PRESENT" ] && [ "$n" -gt "${FAKE_NPM_HIDDEN:-0}" ] \
  && [[ " $* " == *" @roomi-fields/osc-bridge@$FAKE_NPM_PRESENT "* ]]; then
  echo "$FAKE_NPM_PRESENT"
  exit 0
fi
echo "npm error code E404" >&2
exit 1
"#;

/// The tool in the archive: it logs each call, keeps what `publish` is given, and fails the
/// subcommand named by FAKE_PUBLISHER_FAIL.
const FAKE_PUBLISHER: &str = r#"#!/usr/bin/env bash
echo "$*" >> "$FAKE_LOG/publisher"
if [ "$1" = publish ]; then
  file=server.json
  for a in "${@:2}"; do case "$a" in *.json) file=$a ;; esac; done
  cat "$file" >> "$FAKE_LOG/published"
  wc -l < "$FAKE_LOG/npm" > "$FAKE_LOG/npm-looks-at-publish"
fi
[ "$1" = "$FAKE_PUBLISHER_FAIL" ] && { echo "mcp-publisher: $1 refused" >&2; exit 1; }
exit 0
"#;

/// The registry, holding NAME at the versions given, and the releases of the tool.
struct Server {
    base: String,
    downloads: Arc<Mutex<Vec<String>>>,
}

fn serve(held: &[&str], archive: Vec<u8>) -> Server {
    let http = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", http.server_addr());
    let downloads = Arc::new(Mutex::new(Vec::new()));
    let seen = downloads.clone();
    let held: Vec<String> = held.iter().map(|v| v.to_string()).collect();
    std::thread::spawn(move || {
        for req in http.incoming_requests() {
            let url = req.url().replace("%2F", "/").replace("%2f", "/");
            if url.starts_with("/releases/") {
                seen.lock().unwrap().push(url);
                let _ = req.respond(tiny_http::Response::from_data(archive.clone()));
                continue;
            }
            let (path, query) = url.split_once('?').unwrap_or((url.as_str(), ""));
            let entry = |v: &String| json!({ "server": { "name": NAME, "version": v } });
            let listing = || json!({ "servers": held.iter().map(entry).collect::<Vec<_>>(), "metadata": {} });
            let versions = format!("/servers/{NAME}/versions");
            let found: Option<Value> = if path.ends_with(&versions) {
                (!held.is_empty()).then(listing)
            } else if let Some((_, version)) = path.split_once(&format!("{versions}/")) {
                held.iter().find(|v| *v == version || version == "latest").map(entry)
            } else if path.ends_with("/servers") && query.contains("osc-bridge") {
                Some(listing())
            } else {
                None
            };
            let _ = match found {
                Some(body) => req.respond(tiny_http::Response::from_string(body.to_string())),
                None => req.respond(tiny_http::Response::from_string(r#"{"status":404}"#).with_status_code(404)),
            };
        }
    });
    Server { base, downloads }
}

/// A throwaway checkout holding the script, the two manifests at VERSION and the doubles.
struct Rig {
    work: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        let rig = Rig { work: common::temp("registry-publication") };
        for d in ["repo/scripts", "repo/npm", "fakebin", "log", "tool", "tmp"] {
            std::fs::create_dir_all(rig.path(d)).unwrap();
        }
        std::fs::copy(repo().join("scripts/publish-registry.sh"), rig.path("repo/scripts/publish-registry.sh"))
            .expect("scripts/publish-registry.sh exists");
        for file in ["server.json", "npm/package.json"] {
            let text = std::fs::read_to_string(repo().join(file)).unwrap();
            let mut manifest: Value = serde_json::from_str(&text).unwrap();
            manifest["version"] = VERSION.into();
            if let Some(packages) = manifest.get_mut("packages") {
                packages[0]["version"] = VERSION.into();
            }
            rig.write_json(&format!("repo/{file}"), &manifest);
        }
        rig.executable("fakebin/npm", FAKE_NPM);
        rig.executable("tool/mcp-publisher", FAKE_PUBLISHER);
        let packed = Command::new("tar")
            .args(["-czf", "mcp-publisher.tar.gz", "-C", "tool", "mcp-publisher"])
            .current_dir(rig.work.path())
            .status()
            .unwrap();
        assert!(packed.success());
        rig
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.work.path().join(rel)
    }

    fn write_json(&self, rel: &str, value: &Value) {
        std::fs::write(self.path(rel), serde_json::to_string_pretty(value).unwrap()).unwrap();
    }

    fn executable(&self, rel: &str, text: &str) {
        std::fs::write(self.path(rel), text).unwrap();
        std::fs::set_permissions(self.path(rel), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn archive(&self) -> Vec<u8> {
        std::fs::read(self.path("mcp-publisher.tar.gz")).unwrap()
    }

    fn archive_sha256(&self) -> String {
        let out = Command::new("sha256sum").arg(self.path("mcp-publisher.tar.gz")).output().unwrap();
        String::from_utf8(out.stdout).unwrap().split_whitespace().next().unwrap().to_string()
    }

    fn server(&self, held: &[&str]) -> Server {
        serve(held, self.archive())
    }

    /// The publication of `tag`, npm serving VERSION and the archive having the expected digest.
    /// `timeout` ends a wait that has no bound; no address but the local one is reachable.
    fn publish(&self, tag: &str, server: &Server) -> Command {
        let mut c = Command::new("timeout");
        let path = format!("{}:{}", self.path("fakebin").display(), std::env::var("PATH").unwrap());
        c.args(["90", "bash", "scripts/publish-registry.sh", tag])
            .current_dir(self.path("repo"))
            .env("PATH", path)
            .env("TMPDIR", self.path("tmp"))
            .env("FAKE_LOG", self.path("log"))
            .env("FAKE_NPM_PRESENT", VERSION)
            .env("MCP_PRIVATE_KEY", KEY)
            .env("OSC_BRIDGE_PUBLISH_WAIT_SECONDS", "30")
            .env("OSC_BRIDGE_PUBLISH_RETRY_SECONDS", "1")
            .env("OSC_BRIDGE_REGISTRY_URL", &server.base)
            .env("OSC_BRIDGE_MCP_PUBLISHER_BASE", format!("{}/releases", server.base))
            .env("OSC_BRIDGE_MCP_PUBLISHER_SHA256", self.archive_sha256())
            .env("HTTPS_PROXY", "http://127.0.0.1:9")
            .env("https_proxy", "http://127.0.0.1:9")
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1");
        for v in ["FAKE_NPM_HIDDEN", "FAKE_PUBLISHER_FAIL"] {
            c.env_remove(v);
        }
        c
    }

    fn log(&self, name: &str) -> String {
        std::fs::read_to_string(self.path("log").join(name)).unwrap_or_default()
    }

    /// The calls of one subcommand of `mcp-publisher`, as their arguments.
    fn calls(&self, subcommand: &str) -> Vec<String> {
        let log = self.log("publisher");
        log.lines().filter(|l| l.split(' ').next() == Some(subcommand)).map(str::to_string).collect()
    }

    /// Logged in by DNS for synthub.org with the key, then `server.json` published, once.
    fn assert_published_once(&self, out: &Output) {
        assert!(out.status.success(), "{}", said(out));
        let logins = self.calls("login");
        assert_eq!(logins.len(), 1, "{logins:?}");
        let words: Vec<&str> = logins[0].split([' ', '=']).collect();
        assert_eq!(words[1], "dns", "{words:?}");
        for (flag, value) in [("--domain", "synthub.org"), ("--private-key", KEY)] {
            assert!(words.windows(2).any(|w| w == [flag, value]), "{flag}: {words:?}");
        }
        assert_eq!(self.calls("publish").len(), 1, "{}", self.log("publisher"));
        let log = self.log("publisher");
        assert!(log.find("login").unwrap() < log.find("publish").unwrap(), "{log}");
        let published: Value = serde_json::from_str(&self.log("published")).expect("one manifest");
        let manifest: Value =
            serde_json::from_str(&std::fs::read_to_string(self.path("repo/server.json")).unwrap()).unwrap();
        assert_eq!(published, manifest);
        assert_secret(out, "published");
    }

    fn assert_refused(&self, out: &Output, case: &str) {
        assert!(!out.status.success(), "{case}: {}", said(out));
        assert_ne!(out.status.code(), Some(124), "{case}: the wait has no bound");
        assert!(self.calls("publish").is_empty(), "{case}: {}", self.log("publisher"));
        assert_secret(out, case);
    }
}

fn said(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

fn assert_secret(out: &Output, case: &str) {
    assert!(!said(out).contains(KEY), "{case}: the key is written in the output");
}

#[test]
fn the_tagged_version_served_by_npm_is_published_once_after_a_dns_login() {
    let rig = Rig::new();
    let server = rig.server(&[]);
    let out = rig.publish("v1.2.3", &server).output().unwrap();
    rig.assert_published_once(&out);
}

#[test]
fn a_version_npm_does_not_serve_yet_is_waited_for_then_published() {
    let rig = Rig::new();
    let server = rig.server(&[]);
    let out = rig.publish("v1.2.3", &server).env("FAKE_NPM_HIDDEN", "2").output().unwrap();
    rig.assert_published_once(&out);
    let looks: usize = rig.log("npm-looks-at-publish").trim().parse().unwrap();
    assert!(looks >= 3, "published after {looks} looks at npm");
}

#[test]
fn a_registry_holding_only_another_version_receives_the_tagged_one() {
    let rig = Rig::new();
    let server = rig.server(&["1.2.2"]);
    let out = rig.publish("v1.2.3", &server).output().unwrap();
    rig.assert_published_once(&out);
}

#[test]
fn a_replay_on_a_version_the_registry_already_holds_succeeds_without_publishing_again() {
    let rig = Rig::new();
    let server = rig.server(&["1.2.2", VERSION]);
    let out = rig.publish("v1.2.3", &server).output().unwrap();
    assert!(out.status.success(), "{}", said(&out));
    assert!(rig.calls("publish").is_empty(), "{}", rig.log("publisher"));
    assert_secret(&out, "replay");
}

#[test]
fn a_tag_that_is_not_the_version_of_server_json_publishes_nothing() {
    for tag in ["v1.2.4", "v1.2", "1.2.3", "v1.2.3-rc.1"] {
        let rig = Rig::new();
        let server = rig.server(&[]);
        // npm and its package agree with the tag: server.json alone refuses it.
        let other = tag.trim_start_matches('v');
        let text = std::fs::read_to_string(rig.path("repo/npm/package.json")).unwrap();
        let mut package: Value = serde_json::from_str(&text).unwrap();
        package["version"] = other.into();
        rig.write_json("repo/npm/package.json", &package);
        let out = rig
            .publish(tag, &server)
            .env("FAKE_NPM_PRESENT", other)
            .env("OSC_BRIDGE_PUBLISH_WAIT_SECONDS", "3")
            .output()
            .unwrap();
        rig.assert_refused(&out, tag);
    }
}

#[test]
fn a_missing_or_empty_key_publishes_nothing() {
    for key in [None, Some("")] {
        let rig = Rig::new();
        let server = rig.server(&[]);
        let mut command = rig.publish("v1.2.3", &server);
        match key {
            Some(empty) => command.env("MCP_PRIVATE_KEY", empty),
            None => command.env_remove("MCP_PRIVATE_KEY"),
        };
        let out = command.output().unwrap();
        rig.assert_refused(&out, &format!("key {key:?}"));
    }
}

#[test]
fn a_version_npm_never_serves_publishes_nothing_once_the_wait_is_over() {
    let rig = Rig::new();
    let server = rig.server(&[]);
    let out = rig
        .publish("v1.2.3", &server)
        .env("FAKE_NPM_PRESENT", "1.2.2")
        .env("OSC_BRIDGE_PUBLISH_WAIT_SECONDS", "3")
        .output()
        .unwrap();
    rig.assert_refused(&out, "npm serves 1.2.2 only");
    assert!(!rig.log("npm").is_empty(), "npm was never asked");
}

#[test]
fn a_tool_without_the_expected_sha256_is_never_run() {
    // No expected digest given: the pinned one, which the fake archive does not have.
    for expected in [None, Some("0".repeat(64))] {
        let rig = Rig::new();
        let server = rig.server(&[]);
        let mut command = rig.publish("v1.2.3", &server);
        match &expected {
            Some(digest) => command.env("OSC_BRIDGE_MCP_PUBLISHER_SHA256", digest),
            None => command.env_remove("OSC_BRIDGE_MCP_PUBLISHER_SHA256"),
        };
        let out = command.output().unwrap();
        rig.assert_refused(&out, &format!("expected {expected:?}"));
        assert!(!server.downloads.lock().unwrap().is_empty(), "the tool was never downloaded");
        assert_eq!(rig.log("publisher"), "", "an unchecked tool ran");
    }
}

#[test]
fn a_login_or_a_publication_the_tool_refuses_ends_in_error_without_writing_the_key() {
    for (refused, publications) in [("login", 0), ("publish", 1)] {
        let rig = Rig::new();
        let server = rig.server(&[]);
        let out = rig.publish("v1.2.3", &server).env("FAKE_PUBLISHER_FAIL", refused).output().unwrap();
        assert!(!out.status.success(), "{refused}: {}", said(&out));
        assert_eq!(rig.calls("publish").len(), publications, "{refused}: {}", rig.log("publisher"));
        assert_secret(&out, refused);
    }
}
