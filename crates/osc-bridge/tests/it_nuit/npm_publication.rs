//! Behaviour of `scripts/publish-npm.sh v<version>`: it publishes the package of `npm/`, public and
//! with provenance, once the download server's `SHA256SUMS` of that version lists the four programs.
//! It waits a bounded time for a deposit not visible yet, refuses anything else, and succeeds
//! without publishing when npm already holds the version.
//!
//! Environment: `OSC_BRIDGE_DOWNLOAD_BASE` (the download server's base address, as the npm installer
//! reads it), `OSC_BRIDGE_PUBLISH_WAIT_SECONDS` (the bound of the wait) and
//! `OSC_BRIDGE_PUBLISH_RETRY_SECONDS` (the pause between two looks). npm is a fake at the head of
//! the PATH; the server is local.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

use crate::common;

const VERSION: &str = "1.2.3";
const PACKAGE: &str = "@roomi-fields/osc-bridge";
const ASSETS: [&str; 4] = [
    "osc-bridge-linux-x86_64",
    "osc-bridge-windows-x86_64.exe",
    "osc-bridge-macos-arm64",
    "osc-bridge-macos-x86_64",
];

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A fake npm: it logs each call, answers for the versions it holds (FAKE_NPM_PRESENT) and says
/// an absent one either as an E404 error or as an empty answer (FAKE_NPM_ABSENT=empty).
const FAKE_NPM: &str = r#"#!/usr/bin/env bash
mkdir -p "$FAKE_LOG/npm"
n=$(ls "$FAKE_LOG/npm" | wc -l)
sub=""; spec=""; dir=""; prev=""
for a in "$@"; do
  case "$a" in
    -*) ;;
    *) if [ "$prev" = "--prefix" ]; then dir=$a
       elif [ -z "$sub" ]; then sub=$a
       elif [ -z "$spec" ]; then spec=$a; fi ;;
  esac
  prev=$a
done
[ "$sub" = "publish" ] && [ -n "$spec" ] && [ -d "$spec" ] && dir=$spec
[ -n "$dir" ] || dir=$PWD
{
  echo "sub: $sub"
  echo "args: $*"
  echo "dir: $(cd "$dir" 2>/dev/null && pwd -P)"
} > "$FAKE_LOG/npm/$n"
case "$sub" in
  view|info|show|v)
    case "$spec" in
      *@[0-9]*)
        if [ -n "$FAKE_NPM_PRESENT" ] && [[ "$spec" == *@"$FAKE_NPM_PRESENT" ]]; then echo "$FAKE_NPM_PRESENT"; exit 0; fi
        [ "$FAKE_NPM_ABSENT" = "empty" ] && exit 0
        echo "npm error code E404" >&2; exit 1 ;;
      *)
        if [ -n "$FAKE_NPM_PRESENT" ]; then echo "[\"0.0.1\", \"$FAKE_NPM_PRESENT\"]"; else echo '["0.0.1"]'; fi ;;
    esac ;;
  publish)
    [ -n "$FAKE_NPM_PRESENT" ] && { echo "npm error code E403 cannot publish over the previously published versions" >&2; exit 1; }
    [ -n "$FAKE_NPM_PUBLISH_FAIL" ] && { echo "npm error code E401" >&2; exit 1; }
    ;;
  *) [ "$1" = "--version" ] && echo 11.6.0 ;;
esac
exit 0
"#;

/// A download server: the `SHA256SUMS` of the versions given, hidden for the first `hidden` looks.
struct Server {
    base: String,
    looks: Arc<Mutex<Vec<String>>>,
}

fn serve(versions: &[&str], sums: Option<String>, hidden: usize) -> Server {
    let http = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}/downloads/osc-bridge", http.server_addr());
    let looks = Arc::new(Mutex::new(Vec::new()));
    let seen = looks.clone();
    let served: Vec<String> = versions.iter().map(|v| format!("/downloads/osc-bridge/v{v}/SHA256SUMS")).collect();
    std::thread::spawn(move || {
        for req in http.incoming_requests() {
            let url = req.url().to_string();
            let before = {
                let mut seen = seen.lock().unwrap();
                seen.push(url.clone());
                seen.len() - 1
            };
            let _ = match &sums {
                Some(s) if served.contains(&url) && before >= hidden => req.respond(tiny_http::Response::from_string(s.clone())),
                _ => req.respond(tiny_http::Response::from_string("not found").with_status_code(404)),
            };
        }
    });
    Server { base, looks }
}

fn sums(names: &[&str]) -> Option<String> {
    Some(names.iter().map(|n| format!("{}  {n}\n", "a".repeat(64))).collect())
}

/// A throwaway checkout holding the publication script and the npm package at VERSION.
struct Rig {
    work: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        let work = common::temp("npm-publication");
        let rig = Rig { work };
        for d in ["repo/scripts", "repo/npm", "fakebin", "log"] {
            std::fs::create_dir_all(rig.path(d)).unwrap();
        }
        std::fs::copy(repo().join("scripts/publish-npm.sh"), rig.path("repo/scripts/publish-npm.sh"))
            .expect("scripts/publish-npm.sh exists");
        let mut package: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(repo().join("npm/package.json")).unwrap()).unwrap();
        package["version"] = VERSION.into();
        std::fs::write(rig.path("repo/npm/package.json"), serde_json::to_string_pretty(&package).unwrap()).unwrap();
        let npm = rig.path("fakebin/npm");
        std::fs::write(&npm, FAKE_NPM).unwrap();
        std::fs::set_permissions(&npm, std::fs::Permissions::from_mode(0o755)).unwrap();
        rig
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.work.path().join(rel)
    }

    /// The publication of `tag`, with no stored npm token; `timeout` ends a wait that has no bound.
    fn publish(&self, tag: &str, server: &Server, wait_seconds: u32) -> Command {
        let mut c = Command::new("timeout");
        let path = format!("{}:{}", self.path("fakebin").display(), std::env::var("PATH").unwrap());
        c.args(["90", "bash", "scripts/publish-npm.sh", tag])
            .current_dir(self.path("repo"))
            .env("PATH", path)
            .env("FAKE_LOG", self.path("log"))
            .env("OSC_BRIDGE_DOWNLOAD_BASE", &server.base)
            .env("OSC_BRIDGE_PUBLISH_WAIT_SECONDS", wait_seconds.to_string())
            .env("OSC_BRIDGE_PUBLISH_RETRY_SECONDS", "1");
        for v in ["NPM_TOKEN", "NODE_AUTH_TOKEN", "FAKE_NPM_PRESENT", "FAKE_NPM_ABSENT", "FAKE_NPM_PUBLISH_FAIL"] {
            c.env_remove(v);
        }
        c
    }

    /// The publications asked of npm (a dry run is none), each as its log.
    fn publications(&self) -> Vec<String> {
        std::fs::read_dir(self.path("log/npm"))
            .map(|r| r.map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap()).collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
            .filter(|c| c.starts_with("sub: publish\n") && !c.contains("--dry-run"))
            .collect()
    }

    /// The one publication is that of `npm/`, public and with provenance.
    fn assert_published_once(&self, out: &Output) {
        assert!(out.status.success(), "{}", said(out));
        let calls = self.publications();
        assert_eq!(calls.len(), 1, "{calls:?}");
        let call = &calls[0];
        let dir = self.path("repo/npm").canonicalize().unwrap();
        assert!(call.lines().any(|l| l == format!("dir: {}", dir.display())), "not the package of npm/: {call}");
        let package: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("package.json")).unwrap()).unwrap();
        assert_eq!(package["name"], PACKAGE);
        let config = &package["publishConfig"];
        assert!(
            call.contains("--access public") || call.contains("--access=public") || config["access"] == "public",
            "not public: {call}"
        );
        assert!(
            (call.contains("--provenance") && !call.contains("--provenance=false")) || config["provenance"] == true,
            "no provenance: {call}"
        );
    }

    fn assert_refused(&self, out: &Output, case: &str) {
        assert!(!out.status.success(), "{case}: {}", said(out));
        assert_ne!(out.status.code(), Some(124), "{case}: the wait has no bound");
        assert!(self.publications().is_empty(), "{case}: {:?}", self.publications());
    }
}

fn said(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

#[test]
fn a_deposited_version_is_published_from_npm_folder_public_and_with_provenance() {
    for absent in ["e404", "empty"] {
        let rig = Rig::new();
        let server = serve(&[VERSION], sums(&ASSETS), 0);
        let out = rig.publish("v1.2.3", &server, 30).env("FAKE_NPM_ABSENT", absent).output().unwrap();
        rig.assert_published_once(&out);
        assert!(server.looks.lock().unwrap().iter().any(|u| u.ends_with("/v1.2.3/SHA256SUMS")));
    }
}

#[test]
fn a_deposit_not_visible_yet_is_waited_for_then_published() {
    let rig = Rig::new();
    let server = serve(&[VERSION], sums(&ASSETS), 2);
    let out = rig.publish("v1.2.3", &server, 60).output().unwrap();
    rig.assert_published_once(&out);
    assert!(server.looks.lock().unwrap().len() >= 3);
}

#[test]
fn a_version_never_deposited_publishes_nothing_once_the_wait_is_over() {
    let rig = Rig::new();
    let server = serve(&[VERSION], None, 0);
    let out = rig.publish("v1.2.3", &server, 3).output().unwrap();
    rig.assert_refused(&out, "no SHA256SUMS");
    assert!(said(&out).contains("SHA256SUMS"), "{}", said(&out));
}

#[test]
fn a_deposit_that_does_not_list_the_four_programs_publishes_nothing() {
    let signature = format!("{}.sig", ASSETS[3]);
    // Each program left out in turn, nothing listed, and a signature standing in for its program.
    let mut cases: Vec<Vec<&str>> =
        ASSETS.iter().map(|missing| ASSETS.iter().copied().filter(|a| a != missing).collect()).collect();
    cases.push(vec![]);
    cases.push(vec![ASSETS[0], ASSETS[1], ASSETS[2], signature.as_str()]);
    for listed in cases {
        let rig = Rig::new();
        let server = serve(&[VERSION], sums(&listed), 0);
        let out = rig.publish("v1.2.3", &server, 3).output().unwrap();
        rig.assert_refused(&out, &format!("{listed:?}"));
    }
}

#[test]
fn a_tag_that_is_not_the_version_of_the_npm_package_publishes_nothing() {
    for tag in ["v1.2.4", "v1.2", "1.2.3", "v1.2.3-rc.1"] {
        let rig = Rig::new();
        let server = serve(&["1.2.4", "1.2", "1.2.3", "1.2.3-rc.1"], sums(&ASSETS), 0);
        let out = rig.publish(tag, &server, 3).output().unwrap();
        rig.assert_refused(&out, tag);
    }
}

#[test]
fn a_replay_on_a_version_npm_already_holds_succeeds_without_publishing_again() {
    let rig = Rig::new();
    let server = serve(&[VERSION], sums(&ASSETS), 0);
    let out = rig.publish("v1.2.3", &server, 30).env("FAKE_NPM_PRESENT", VERSION).output().unwrap();
    assert!(out.status.success(), "{}", said(&out));
    assert!(rig.publications().is_empty(), "{:?}", rig.publications());
}

#[test]
fn a_publication_npm_refuses_ends_in_error() {
    let rig = Rig::new();
    let server = serve(&[VERSION], sums(&ASSETS), 0);
    let out = rig.publish("v1.2.3", &server, 30).env("FAKE_NPM_PUBLISH_FAIL", "1").output().unwrap();
    assert!(!out.status.success(), "{}", said(&out));
    assert_eq!(rig.publications().len(), 1);
}
