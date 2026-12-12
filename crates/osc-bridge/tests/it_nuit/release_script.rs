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
        // A stand-in for Wine: it runs a Windows binary by its path, then its arguments. It logs
        // each call (arguments, standard input, what the deposit target held at that moment) and
        // answers like the application would; FAKE_WINE_FAIL picks the call that fails: `version`,
        // `mcp`, `silent` (the session exits 0 and answers nothing) or `missing` (exit 127).
        executable(
            &p.join("fakebin/wine"),
            r#"#!/usr/bin/env bash
mkdir -p "$FAKE_LOG/wine"
n=$(ls "$FAKE_LOG/wine" | wc -l)
input=""
if [ ! -t 0 ]; then input=$(cat); fi
{
  echo "args: $*"
  echo "target: $(ls "$OSC_BRIDGE_DEPOSIT_TARGET" 2>/dev/null | tr '\n' ' ')"
  echo "stdin: $input"
} > "$FAKE_LOG/wine/$n"
[ "$FAKE_WINE_FAIL" = "missing" ] && { echo "wine: command not found" >&2; exit 127; }
case "$*" in
  *--version*)
    [ "$FAKE_WINE_FAIL" = "version" ] && { echo "wine: err:module:import_dll" >&2; exit 1; }
    echo "osc-bridge 1.2.3"
    ;;
  *)
    [ "$FAKE_WINE_FAIL" = "mcp" ] && { echo "wine: crashed" >&2; exit 1; }
    [ "$FAKE_WINE_FAIL" = "silent" ] && exit 0
    printf '%s\n' "$input" | while IFS= read -r line; do
      id=$(printf '%s' "$line" | sed -n 's/.*"id" *: *\([0-9]*\).*/\1/p')
      [ -n "$id" ] && echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"protocolVersion\":\"2025-03-26\",\"capabilities\":{},\"serverInfo\":{\"name\":\"osc-bridge\",\"version\":\"1.2.3\"}}}"
    done
    ;;
esac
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
            .env_remove("FAKE_WINE_FAIL")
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

    /// What each fake wine call logged (arguments, standard input, deposit target listing), in order.
    fn wine_calls(&self) -> Vec<String> {
        let dir = self.path("log/wine");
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
        files.into_iter().map(|(_, p)| std::fs::read_to_string(p).unwrap()).collect()
    }

    /// Runs the release script with a Wine call that fails as `how` says.
    fn release_with_wine_failing(&self, how: &str, remote: bool) -> Output {
        let mut c = self.command(&release_script());
        c.arg("1.2.3").env("FAKE_WINE_FAIL", how);
        if remote {
            c.env("OSC_BRIDGE_DEPOSIT_TARGET", "deposit@home.example:/downloads");
            self.remote_env(&mut c, true, false);
        } else {
            c.env("OSC_BRIDGE_DEPOSIT_TARGET", self.path("target"));
        }
        c.output().unwrap()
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

#[test]
fn the_windows_binary_is_started_under_wine_and_answers_the_version_request_before_the_deposit() {
    let rig = Rig::new();
    let out = rig.release_local("1.2.3", None);
    assert!(out.status.success(), "{}", stderr(&out));
    let calls = rig.wine_calls();
    let version = calls.iter().find(|c| c.contains("--version")).unwrap_or_else(|| panic!("no version call: {calls:?}"));
    let line = version.lines().next().unwrap();
    assert!(line.contains(&format!("{WINDOWS}/release/osc-bridge.exe")), "{line}");
    for c in &calls {
        assert!(c.lines().nth(1).unwrap().trim() == "target:", "the deposit target was not empty at the call: {c}");
    }
}

#[test]
fn the_windows_binary_opens_a_minimal_mcp_session_under_wine_before_the_deposit() {
    let rig = Rig::new();
    let out = rig.release_local("1.2.3", None);
    assert!(out.status.success(), "{}", stderr(&out));
    let calls = rig.wine_calls();
    let session = calls
        .iter()
        .find(|c| c.contains("mcp") && c.contains("initialize"))
        .unwrap_or_else(|| panic!("no mcp session call that sends initialize: {calls:?}"));
    assert!(session.lines().next().unwrap().contains("osc-bridge.exe"), "{session}");
    assert!(session.contains("--offline"), "the session does not reach the network: {session}");
}

#[test]
fn only_the_windows_binary_runs_under_wine() {
    let rig = Rig::new();
    assert!(rig.release_local("1.2.3", None).status.success());
    let calls = rig.wine_calls();
    assert!(!calls.is_empty());
    for c in &calls {
        let args = c.lines().next().unwrap();
        assert!(args.contains(".exe"), "{args}");
        assert!(!args.contains(LINUX), "{args}");
    }
}

#[test]
fn a_windows_binary_that_does_not_start_blocks_the_release_with_nothing_deposited() {
    for how in ["version", "mcp", "silent", "missing"] {
        let rig = Rig::new();
        let out = rig.release_with_wine_failing(how, false);
        assert!(!out.status.success(), "{how}");
        assert!(listing(&rig.path("target")).is_empty(), "{how}: {:?}", listing(&rig.path("target")));
        assert!(stderr(&out).to_lowercase().contains("windows"), "{how}: the refusal names the Windows binary: {}", stderr(&out));
    }
}

#[test]
fn a_windows_binary_that_does_not_start_sends_nothing_to_a_remote_target() {
    for how in ["version", "mcp", "silent", "missing"] {
        let rig = Rig::new();
        let out = rig.release_with_wine_failing(how, true);
        assert!(!out.status.success(), "{how}");
        assert!(rig.rsync_calls().is_empty(), "{how}: {:?}", rig.rsync_calls());
    }
}
