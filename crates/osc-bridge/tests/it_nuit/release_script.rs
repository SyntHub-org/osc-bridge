//! Behaviour of the release scripts: scripts/release.sh <version> builds the Linux x86_64 and the
//! Windows x86_64 binaries (gnu targets, the Windows one cross-built) and deposits them with
//! .github/workflows/deposit-release.sh <version> <binaries folder>. Nothing is published when a
//! build or a send fails, and a remote send checks the server's host key. The real cargo and rsync
//! are replaced by fakes at the head of the PATH (the release script calls cargo only).
//!
//! Environment: OSC_BRIDGE_DEPOSIT_TARGET (local folder or user@host:path), OSC_BRIDGE_DEPOSIT_KEY,
//! OSC_BRIDGE_DEPOSIT_KNOWN_HOSTS (the file of the server's known host keys; a remote deposit
//! without it sends nothing).
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::common;

const LINUX: &str = "x86_64-unknown-linux-gnu";
const WINDOWS: &str = "x86_64-pc-windows-gnu";
const ASSETS: [&str; 2] = ["osc-bridge-linux-x86_64", "osc-bridge-windows-x86_64.exe"];

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn release_script() -> PathBuf {
    repo().join("scripts/release.sh")
}

fn deposit_script() -> PathBuf {
    repo().join(".github/workflows/deposit-release.sh")
}

fn executable(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A work folder holding fake cargo and rsync, their logs, and the places the scripts use.
struct Rig {
    work: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        let work = common::temp("release-script");
        let p = work.path();
        for d in ["fakebin", "log", "cargo-target", "target", "bins", "elsewhere"] {
            std::fs::create_dir_all(p.join(d)).unwrap();
        }
        executable(
            &p.join("fakebin/cargo"),
            r#"#!/usr/bin/env bash
echo "$*" >> "$FAKE_LOG/cargo"
target=""; prev=""
for a in "$@"; do [ "$prev" = "--target" ] && target=$a; prev=$a; done
[ -n "$target" ] && [ "$target" = "$FAKE_CARGO_FAIL" ] && { echo "fake cargo: build failed" >&2; exit 101; }
ext=""; case "$target" in *windows*) ext=.exe;; esac
mkdir -p "$CARGO_TARGET_DIR/$target/release"
printf 'built for %s\n' "$target" > "$CARGO_TARGET_DIR/$target/release/osc-bridge$ext"
"#,
        );
        executable(
            &p.join("fakebin/rsync"),
            r#"#!/usr/bin/env bash
mkdir -p "$FAKE_LOG/rsync"
n=$(ls "$FAKE_LOG/rsync" | wc -l)
printf '%s\n' "$@" > "$FAKE_LOG/rsync/$n"
[ -n "$FAKE_RSYNC_FAIL" ] && { echo "fake rsync: send failed" >&2; exit 23; }
exit 0
"#,
        );
        Rig { work }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.work.path().join(rel)
    }

    fn command(&self, script: &Path) -> Command {
        let mut c = Command::new("bash");
        let path = format!("{}:{}", self.path("fakebin").display(), std::env::var("PATH").unwrap());
        c.arg(script)
            .current_dir(self.path("elsewhere"))
            .env("PATH", path)
            .env("FAKE_LOG", self.path("log"))
            .env("CARGO_TARGET_DIR", self.path("cargo-target"))
            .env_remove("OSC_BRIDGE_DEPOSIT_TARGET")
            .env_remove("OSC_BRIDGE_DEPOSIT_KEY")
            .env_remove("OSC_BRIDGE_DEPOSIT_KNOWN_HOSTS")
            .env_remove("FAKE_CARGO_FAIL")
            .env_remove("FAKE_RSYNC_FAIL");
        c
    }

    /// Runs the release script against the local target folder.
    fn release_local(&self, version: &str, fail_build: Option<&str>) -> Output {
        let mut c = self.command(&release_script());
        c.arg(version).env("OSC_BRIDGE_DEPOSIT_TARGET", self.path("target"));
        if let Some(t) = fail_build {
            c.env("FAKE_CARGO_FAIL", t);
        }
        c.output().unwrap()
    }

    /// Runs the release script against a remote target.
    fn release_remote(&self, known_hosts: bool, fail_build: Option<&str>, fail_send: bool) -> Output {
        let mut c = self.command(&release_script());
        c.arg("1.2.3").env("OSC_BRIDGE_DEPOSIT_TARGET", "deposit@home.example:/downloads");
        self.remote_env(&mut c, known_hosts, fail_send);
        if let Some(t) = fail_build {
            c.env("FAKE_CARGO_FAIL", t);
        }
        c.output().unwrap()
    }

    fn remote_env(&self, c: &mut Command, known_hosts: bool, fail_send: bool) {
        std::fs::write(self.path("key"), "not a real key\n").unwrap();
        std::fs::write(self.path("known_hosts"), "home.example ssh-ed25519 AAAAfake\n").unwrap();
        c.env("OSC_BRIDGE_DEPOSIT_KEY", self.path("key"));
        if known_hosts {
            c.env("OSC_BRIDGE_DEPOSIT_KNOWN_HOSTS", self.path("known_hosts"));
        }
        if fail_send {
            c.env("FAKE_RSYNC_FAIL", "1");
        }
    }

    /// Runs the deposit script alone on a folder of binaries, to a remote target.
    fn deposit_remote(&self, bins: &Path, known_hosts: bool, fail_send: bool) -> Output {
        let mut c = self.command(&deposit_script());
        c.arg("1.2.3").arg(bins).env("OSC_BRIDGE_DEPOSIT_TARGET", "deposit@home.example:/downloads");
        self.remote_env(&mut c, known_hosts, fail_send);
        c.output().unwrap()
    }

    fn bins(&self, names: &[&str]) -> PathBuf {
        let dir = self.path("bins");
        for n in names {
            std::fs::write(dir.join(n), format!("content of {n}\n")).unwrap();
        }
        dir
    }

    /// The arguments of each fake cargo call, in order.
    fn cargo_calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.path("log/cargo"))
            .map(|t| t.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }

    /// The arguments of each fake rsync call, in order of the calls.
    fn rsync_calls(&self) -> Vec<Vec<String>> {
        let dir = self.path("log/rsync");
        let mut files: Vec<(u32, PathBuf)> = std::fs::read_dir(&dir)
            .map(|r| {
                r.map(|e| {
                    let e = e.unwrap();
                    (e.file_name().to_string_lossy().parse().unwrap(), e.path())
                })
                .collect()
            })
            .unwrap_or_default();
        files.sort();
        files
            .into_iter()
            .map(|(_, p)| std::fs::read_to_string(p).unwrap().lines().map(str::to_string).collect())
            .collect()
    }
}

fn listing(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|r| r.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The transport command of a fake rsync call: the argument that follows -e.
fn transport(call: &[String]) -> String {
    let i = call.iter().position(|a| a == "-e").expect("rsync is given a transport command");
    call[i + 1].clone()
}

#[test]
fn release_builds_the_linux_and_windows_gnu_binaries_and_deposits_exactly_those_two() {
    let rig = Rig::new();
    let out = rig.release_local("1.2.3", None);
    assert!(out.status.success(), "{}", stderr(&out));
    let calls = rig.cargo_calls();
    for triple in [LINUX, WINDOWS] {
        assert!(
            calls.iter().any(|c| c.contains("build") && c.contains("--release") && c.contains(&format!("--target {triple}"))),
            "{triple}: {calls:?}"
        );
    }
    assert!(calls.iter().all(|c| !c.contains("darwin") && !c.contains("apple")), "{calls:?}");
    let dir = rig.path("target/v1.2.3");
    let mut want: Vec<String> = ASSETS.iter().map(|a| a.to_string()).collect();
    want.push("SHA256SUMS".into());
    want.sort();
    assert_eq!(listing(&dir), want);
    assert_eq!(std::fs::read_to_string(dir.join(ASSETS[0])).unwrap(), format!("built for {LINUX}\n"));
    assert_eq!(std::fs::read_to_string(dir.join(ASSETS[1])).unwrap(), format!("built for {WINDOWS}\n"));
}

#[test]
fn deposited_sums_file_lists_exactly_the_two_binaries() {
    let rig = Rig::new();
    assert!(rig.release_local("0.9.1", None).status.success());
    let text = std::fs::read_to_string(rig.path("target/v0.9.1/SHA256SUMS")).unwrap();
    let mut names: Vec<String> = text
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| l[64..].trim_start_matches([' ', '*']).to_string())
        .collect();
    names.sort();
    assert_eq!(names, ASSETS);
}

#[test]
fn a_failed_build_of_either_binary_stops_the_release_with_nothing_deposited() {
    for failing in [LINUX, WINDOWS] {
        let rig = Rig::new();
        let out = rig.release_local("1.2.3", Some(failing));
        assert!(!out.status.success(), "{failing}");
        assert!(listing(&rig.path("target")).is_empty(), "{failing}: {:?}", listing(&rig.path("target")));
    }
}

#[test]
fn a_failed_build_sends_nothing_to_a_remote_target() {
    for failing in [LINUX, WINDOWS] {
        let rig = Rig::new();
        let out = rig.release_remote(true, Some(failing), false);
        assert!(!out.status.success(), "{failing}");
        assert!(rig.rsync_calls().is_empty(), "{failing}: {:?}", rig.rsync_calls());
    }
}

#[test]
fn a_version_missing_one_binary_is_not_deposited_locally() {
    for kept in ASSETS {
        let rig = Rig::new();
        let bins = rig.bins(&[kept]);
        let mut c = rig.command(&deposit_script());
        c.arg("1.2.3").arg(&bins).env("OSC_BRIDGE_DEPOSIT_TARGET", rig.path("target"));
        let out = c.output().unwrap();
        assert!(!out.status.success(), "only {kept}");
        assert!(listing(&rig.path("target")).is_empty(), "only {kept}");
    }
}

#[test]
fn a_version_missing_one_binary_sends_neither_the_folder_nor_the_ready_marker() {
    for kept in ASSETS {
        let rig = Rig::new();
        let bins = rig.bins(&[kept]);
        let out = rig.deposit_remote(&bins, true, false);
        assert!(!out.status.success(), "only {kept}");
        assert!(rig.rsync_calls().is_empty(), "only {kept}: {:?}", rig.rsync_calls());
    }
}

#[test]
fn a_failed_send_exits_in_error_and_never_sends_the_ready_marker() {
    let rig = Rig::new();
    let bins = rig.bins(&ASSETS);
    let out = rig.deposit_remote(&bins, true, true);
    assert!(!out.status.success());
    let calls = rig.rsync_calls();
    assert!(!calls.is_empty(), "the send was attempted");
    assert!(calls.iter().all(|c| c.iter().all(|a| !a.ends_with(".pret"))), "{calls:?}");
}

#[test]
fn a_successful_send_ends_with_the_ready_marker_after_the_version_folder() {
    let rig = Rig::new();
    let bins = rig.bins(&ASSETS);
    let out = rig.deposit_remote(&bins, true, false);
    assert!(out.status.success(), "{}", stderr(&out));
    let calls = rig.rsync_calls();
    let marker: Vec<usize> = calls
        .iter()
        .enumerate()
        .filter(|(_, c)| c.iter().any(|a| a.ends_with("v1.2.3.pret")))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(marker, [calls.len() - 1], "{calls:?}");
    assert!(calls[..calls.len() - 1].iter().any(|c| c.iter().any(|a| a.contains("v1.2.3.tmp"))), "{calls:?}");
}

#[test]
fn a_remote_deposit_without_the_known_hosts_file_sends_nothing() {
    let rig = Rig::new();
    let bins = rig.bins(&ASSETS);
    let out = rig.deposit_remote(&bins, false, false);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("OSC_BRIDGE_DEPOSIT_KNOWN_HOSTS"), "{}", stderr(&out));
    assert!(rig.rsync_calls().is_empty(), "{:?}", rig.rsync_calls());
}

#[test]
fn every_send_refuses_a_server_whose_host_key_is_not_in_the_given_file() {
    let rig = Rig::new();
    let bins = rig.bins(&ASSETS);
    let out = rig.deposit_remote(&bins, true, false);
    assert!(out.status.success(), "{}", stderr(&out));
    let known = rig.path("known_hosts");
    let calls = rig.rsync_calls();
    assert!(calls.len() >= 2, "{calls:?}");
    for call in &calls {
        let t = transport(call);
        assert!(t.contains(&format!("UserKnownHostsFile={}", known.display())), "{t}");
        assert!(t.contains("StrictHostKeyChecking=yes"), "{t}");
        assert!(!t.contains("StrictHostKeyChecking=no") && !t.contains("accept-new"), "{t}");
        assert!(!t.contains("/dev/null"), "{t}");
        assert!(t.contains("-4") && t.contains(&rig.path("key").display().to_string()), "{t}");
    }
}
