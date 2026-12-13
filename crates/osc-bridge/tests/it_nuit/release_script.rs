//! Behaviour of the release scripts: scripts/release.sh <version> builds the Linux x86_64 and the
//! Windows x86_64 binaries (gnu targets, the Windows one cross-built) and deposits them with
//! .github/workflows/deposit-release.sh <version> <binaries folder>. Nothing is published when a
//! build or a send fails, and a remote send checks the server's host key. The real cargo and rsync
//! are replaced by fakes at the head of the PATH (the release script calls cargo only). The two
//! macOS programs are not built here: the release reads them from the folder
//! scripts/build-macos.sh left (OSC_BRIDGE_MACOS_BINARIES), checks it, and deposits all four.
//!
//! The release script runs from a copy inside a throwaway git repository, so its version and tree
//! checks read a tree this test controls. After a deposit it pushes the tag `v<version>` to the
//! repository `OSC_BRIDGE_RELEASE_REMOTE` names. The fake git logs each call, fails a push on
//! demand, and hands everything else to the real git, against local bare repositories only.
//!
//! Environment: OSC_BRIDGE_DEPOSIT_TARGET (local folder or user@host:path), OSC_BRIDGE_DEPOSIT_KEY,
//! OSC_BRIDGE_DEPOSIT_KNOWN_HOSTS (the file of the server's known host keys; a remote deposit
//! without it sends nothing), OSC_BRIDGE_MACOS_BINARIES (the folder of the macOS programs).
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use sha2::{Digest, Sha256};

use crate::common;

const LINUX: &str = "x86_64-unknown-linux-gnu";
const WINDOWS: &str = "x86_64-pc-windows-gnu";
const MACOS: [&str; 2] = ["osc-bridge-macos-arm64", "osc-bridge-macos-x86_64"];
const ASSETS: [&str; 4] = ["osc-bridge-linux-x86_64", "osc-bridge-windows-x86_64.exe", MACOS[0], MACOS[1]];

pub(crate) fn sha256(path: &Path) -> String {
    Sha256::digest(std::fs::read(path).unwrap()).iter().map(|b| format!("{b:02x}")).collect()
}

/// The sums file of the given files of `dir`, in the format of `sha256sum`.
fn sums_of(dir: &Path, names: &[&str]) -> String {
    names.iter().map(|n| format!("{}  {n}\n", sha256(&dir.join(n)))).collect()
}

pub(crate) fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub(crate) const VERSION: &str = "1.2.3";

/// The files of the repository the release script reads or runs, copied into the throwaway one.
const COPIED: [&str; 3] = ["scripts/release.sh", "scripts/sync_version.py", ".github/workflows/deposit-release.sh"];

/// A command that never reads the machine's git configuration nor an inherited repository.
pub(crate) fn isolated(mut c: Command) -> Command {
    for v in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "OSC_BRIDGE_RELEASE_REMOTE"] {
        c.env_remove(v);
    }
    c.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1");
    for who in ["AUTHOR", "COMMITTER"] {
        c.env(format!("GIT_{who}_NAME"), "release test").env(format!("GIT_{who}_EMAIL"), "release@test.invalid");
    }
    c
}

fn real_git() -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|d| d.join("git"))
        .find(|p| p.is_file())
        .expect("git is installed")
}

fn deposit_script() -> PathBuf {
    repo().join(".github/workflows/deposit-release.sh")
}

pub(crate) fn executable(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A work folder holding fake cargo and rsync, their logs, and the places the scripts use.
pub(crate) struct Rig {
    work: tempfile::TempDir,
}

impl Rig {
    pub(crate) fn new() -> Self {
        let work = common::temp("release-script");
        let p = work.path();
        std::fs::create_dir_all(p.join("fakebin")).unwrap();
        // A stand-in for git in front of the real one: it logs each call, notes what the deposit
        // target held when a push ran, and fails the push when FAKE_GIT_PUSH_FAIL is set.
        executable(
            &p.join("fakebin/git"),
            r#"#!/usr/bin/env bash
echo "$*" >> "$FAKE_LOG/git"
for a in "$@"; do
  if [ "$a" = "push" ]; then
    echo "target: $(ls "$OSC_BRIDGE_DEPOSIT_TARGET" 2>/dev/null | tr '\n' ' ')" >> "$FAKE_LOG/push"
    [ -n "$FAKE_GIT_PUSH_FAIL" ] && { echo "fatal: fake push failed" >&2; exit 128; }
  fi
done
exec "$REAL_GIT" "$@"
"#,
        );
        for d in ["fakebin", "log", "cargo-target", "target", "bins", "elsewhere"] {
            std::fs::create_dir_all(p.join(d)).unwrap();
        }
        executable(
            &p.join("fakebin/cargo"),
            r#"#!/usr/bin/env bash
echo "$*" >> "$FAKE_LOG/cargo"
[ -n "$FAKE_CARGO_COMMITS" ] && "$REAL_GIT" -C "$FAKE_REPO" commit -q --allow-empty -m "committed during the build"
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
        let rig = Rig { work };
        rig.init_repositories();
        rig
    }

    /// The throwaway repository, clean, every version mirror at VERSION, and two bare ones:
    /// `origin` (its remote) and `release.git` (the one a release pushes its tag to).
    fn init_repositories(&self) {
        let root = self.path("repo");
        for f in COPIED {
            std::fs::create_dir_all(root.join(f).parent().unwrap()).unwrap();
            std::fs::copy(repo().join(f), root.join(f)).unwrap();
        }
        let write = |rel: &str, text: String| {
            std::fs::create_dir_all(root.join(rel).parent().unwrap()).unwrap();
            std::fs::write(root.join(rel), text).unwrap();
        };
        write("Cargo.toml", format!("[workspace.package]\nversion = \"{VERSION}\"\n"));
        write("npm/package.json", format!("{{\n  \"name\": \"@roomi-fields/osc-bridge\",\n  \"version\": \"{VERSION}\"\n}}\n"));
        write(
            ".claude-plugin/plugin.json",
            format!("{{\n  \"version\": \"{VERSION}\",\n  \"args\": [\"@roomi-fields/osc-bridge@{VERSION}\"]\n}}\n"),
        );
        for rel in ["server.json", "mcpb/manifest.json"] {
            write(rel, format!("{{\n  \"version\": \"{VERSION}\"\n}}\n"));
        }
        // The script that builds the macOS programs, run from the same tree.
        if repo().join("scripts/build-macos.sh").is_file() {
            std::fs::copy(repo().join("scripts/build-macos.sh"), root.join("scripts/build-macos.sh")).unwrap();
        }
        write(".gitignore", "target/\n__pycache__/\n*.ignored\n".to_string());
        self.git(&["init", "-q", "-b", "main"]);
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "release"]);
        for bare in ["origin.git", "release.git"] {
            self.git(&["init", "-q", "--bare", self.path(bare).to_str().unwrap()]);
        }
        self.git(&["remote", "add", "origin", self.path("origin.git").to_str().unwrap()]);
        self.macos_folder();
    }

    /// Writes afresh the folder of the macOS programs, as a successful build of the present commit
    /// and version leaves it, and gives its path.
    fn macos_folder(&self) -> PathBuf {
        let dir = self.path("macos");
        std::fs::create_dir_all(&dir).unwrap();
        for name in MACOS {
            std::fs::write(dir.join(name), format!("mac program {name}\n")).unwrap();
        }
        std::fs::write(dir.join("commit"), format!("{}\n", self.git(&["rev-parse", "HEAD"]))).unwrap();
        std::fs::write(dir.join("version"), format!("{VERSION}\n")).unwrap();
        std::fs::write(dir.join("SHA256SUMS"), sums_of(&dir, &MACOS)).unwrap();
        dir
    }

    /// Runs the real git in the throwaway repository and gives its output.
    pub(crate) fn git(&self, args: &[&str]) -> String {
        let mut c = isolated(Command::new(real_git()));
        let out = c.arg("-C").arg(self.path("repo")).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", stderr(&out));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// The tags of one of the bare repositories, each with the commit it stands on.
    fn tags(&self, bare: &str) -> Vec<(String, String)> {
        let dir = self.path(bare);
        let names = self.git(&["--git-dir", dir.to_str().unwrap(), "tag", "--list"]);
        names
            .lines()
            .map(|n| {
                let commit = self.git(&["--git-dir", dir.to_str().unwrap(), "rev-parse", &format!("{n}^{{commit}}")]);
                (n.to_string(), commit)
            })
            .collect()
    }

    fn push_log(&self) -> Vec<String> {
        std::fs::read_to_string(self.path("log/push"))
            .map(|t| t.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }

    fn release_script(&self) -> PathBuf {
        self.path("repo/scripts/release.sh")
    }

    /// The release command of `version` to the local target, ready to be given more environment.
    pub(crate) fn release(&self, version: &str) -> Command {
        let mut c = self.command(&self.release_script());
        c.arg(version).env("OSC_BRIDGE_DEPOSIT_TARGET", self.path("target"));
        c
    }

    /// Nothing was built, deposited, sent or pushed.
    pub(crate) fn assert_nothing_happened(&self, out: &Output, case: &str) {
        assert!(!out.status.success(), "{case}: the release went through");
        assert!(self.cargo_calls().is_empty(), "{case}: {:?}", self.cargo_calls());
        assert!(listing(&self.path("target")).is_empty(), "{case}: {:?}", listing(&self.path("target")));
        assert!(self.rsync_calls().is_empty(), "{case}");
        assert!(self.push_log().is_empty(), "{case}: {:?}", self.push_log());
        assert!(self.tags("release.git").is_empty(), "{case}");
    }

    pub(crate) fn path(&self, rel: &str) -> PathBuf {
        self.work.path().join(rel)
    }

    pub(crate) fn command(&self, script: &Path) -> Command {
        let mut c = isolated(Command::new("bash"));
        let path = format!("{}:{}", self.path("fakebin").display(), std::env::var("PATH").unwrap());
        c.arg(script)
            .current_dir(self.path("elsewhere"))
            .env("PATH", path)
            .env("FAKE_LOG", self.path("log"))
            .env("FAKE_REPO", self.path("repo"))
            .env("REAL_GIT", real_git())
            .env("OSC_BRIDGE_MACOS_BINARIES", self.path("macos"))
            .env_remove("FAKE_CARGO_COMMITS")
            .env_remove("FAKE_GIT_PUSH_FAIL")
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
        let mut c = self.command(&self.release_script());
        c.arg(version).env("OSC_BRIDGE_DEPOSIT_TARGET", self.path("target"));
        if let Some(t) = fail_build {
            c.env("FAKE_CARGO_FAIL", t);
        }
        c.output().unwrap()
    }

    /// Runs the release script against a remote target.
    fn release_remote(&self, known_hosts: bool, fail_build: Option<&str>, fail_send: bool) -> Output {
        let mut c = self.command(&self.release_script());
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
    pub(crate) fn cargo_calls(&self) -> Vec<String> {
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
        let mut c = self.command(&self.release_script());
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

pub(crate) fn listing(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|r| r.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

pub(crate) fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn all_but(missing: &str) -> Vec<&'static str> {
    ASSETS.into_iter().filter(|a| *a != missing).collect()
}

/// The transport command of a fake rsync call: the argument that follows -e.
fn transport(call: &[String]) -> String {
    let i = call.iter().position(|a| a == "-e").expect("rsync is given a transport command");
    call[i + 1].clone()
}

#[test]
fn release_builds_the_linux_and_windows_gnu_binaries_and_deposits_the_four_programs() {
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
    for name in MACOS {
        assert_eq!(std::fs::read(dir.join(name)).unwrap(), std::fs::read(rig.path("macos").join(name)).unwrap(), "{name}");
    }
}

#[test]
fn deposited_sums_file_lists_exactly_the_four_programs() {
    let rig = Rig::new();
    assert!(rig.release_local(VERSION, None).status.success());
    let text = std::fs::read_to_string(rig.path("target/v1.2.3/SHA256SUMS")).unwrap();
    let mut names: Vec<String> = text
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| l[64..].trim_start_matches([' ', '*']).to_string())
        .collect();
    names.sort();
    let mut want = ASSETS;
    want.sort_unstable();
    assert_eq!(names, want);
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
    for missing in ASSETS {
        let rig = Rig::new();
        let bins = rig.bins(&all_but(missing));
        let mut c = rig.command(&deposit_script());
        c.arg("1.2.3").arg(&bins).env("OSC_BRIDGE_DEPOSIT_TARGET", rig.path("target"));
        let out = c.output().unwrap();
        assert!(!out.status.success(), "without {missing}");
        assert!(listing(&rig.path("target")).is_empty(), "without {missing}");
    }
}

#[test]
fn a_version_missing_one_binary_sends_neither_the_folder_nor_the_ready_marker() {
    for missing in ASSETS {
        let rig = Rig::new();
        let bins = rig.bins(&all_but(missing));
        let out = rig.deposit_remote(&bins, true, false);
        assert!(!out.status.success(), "without {missing}");
        assert!(rig.rsync_calls().is_empty(), "without {missing}: {:?}", rig.rsync_calls());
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

#[test]
fn a_release_of_another_version_than_the_npm_package_stops_before_any_build_or_deposit() {
    for version in ["1.2.4", "1.2", "v1.2.3"] {
        let rig = Rig::new();
        let out = rig.release(version).env("OSC_BRIDGE_RELEASE_REMOTE", rig.path("release.git")).output().unwrap();
        rig.assert_nothing_happened(&out, version);
    }
}

#[test]
fn a_release_whose_version_mirrors_differ_stops_before_any_build_or_deposit() {
    for mirror in ["Cargo.toml", ".claude-plugin/plugin.json", "server.json", "mcpb/manifest.json"] {
        let rig = Rig::new();
        let file = rig.path("repo").join(mirror);
        let text = std::fs::read_to_string(&file).unwrap().replace(VERSION, "1.2.2");
        std::fs::write(&file, text).unwrap();
        rig.git(&["commit", "-q", "-am", "a mirror drifts"]);
        rig.macos_folder();
        let out = rig.release(VERSION).env("OSC_BRIDGE_RELEASE_REMOTE", rig.path("release.git")).output().unwrap();
        rig.assert_nothing_happened(&out, mirror);
    }
}

#[test]
fn a_release_from_a_tree_with_uncommitted_or_untracked_files_stops_before_any_build_or_deposit() {
    for case in ["modified", "staged", "deleted", "untracked", "untracked in a folder"] {
        let rig = Rig::new();
        let root = rig.path("repo");
        match case {
            "modified" | "staged" => {
                let file = root.join("scripts/sync_version.py");
                let text = std::fs::read_to_string(&file).unwrap();
                std::fs::write(&file, format!("{text}# edited\n")).unwrap();
                if case == "staged" {
                    rig.git(&["add", "-A"]);
                }
            }
            "deleted" => std::fs::remove_file(root.join("server.json")).unwrap(),
            "untracked" => std::fs::write(root.join("notes.txt"), "draft\n").unwrap(),
            _ => {
                std::fs::create_dir_all(root.join("crates/new")).unwrap();
                std::fs::write(root.join("crates/new/lib.rs"), "\n").unwrap();
            }
        }
        let out = rig.release(VERSION).env("OSC_BRIDGE_RELEASE_REMOTE", rig.path("release.git")).output().unwrap();
        rig.assert_nothing_happened(&out, case);
    }
}

#[test]
fn an_ignored_file_does_not_stop_the_release() {
    let rig = Rig::new();
    std::fs::write(rig.path("repo/local.ignored"), "kept on this machine\n").unwrap();
    let out = rig.release(VERSION).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!listing(&rig.path("target/v1.2.3")).is_empty());
}

#[test]
fn a_deposited_release_pushes_its_version_tag_to_the_named_repository_after_the_deposit() {
    let rig = Rig::new();
    let built = rig.git(&["rev-parse", "HEAD"]);
    let out = rig.release(VERSION).env("OSC_BRIDGE_RELEASE_REMOTE", rig.path("release.git")).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(rig.tags("release.git"), [("v1.2.3".to_string(), built)]);
    assert!(rig.tags("origin.git").is_empty(), "only the named repository receives the tag");
    let pushes = rig.push_log();
    assert!(!pushes.is_empty() && pushes.iter().all(|l| l.contains("v1.2.3")), "pushed before the deposit: {pushes:?}");
}

#[test]
fn the_pushed_tag_stands_on_the_commit_that_was_built() {
    let rig = Rig::new();
    let built = rig.git(&["rev-parse", "HEAD"]);
    let out = rig
        .release(VERSION)
        .env("OSC_BRIDGE_RELEASE_REMOTE", rig.path("release.git"))
        .env("FAKE_CARGO_COMMITS", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_ne!(rig.git(&["rev-parse", "HEAD"]), built, "the branch moved during the build");
    assert_eq!(rig.tags("release.git"), [("v1.2.3".to_string(), built)]);
}

/// The command a message gives to push the tag: from `git` to the end of the line naming the push.
fn push_command(out: &Output) -> String {
    let said = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    said.lines()
        .filter(|l| !l.starts_with("fatal:"))
        .find_map(|l| {
            let start = l.find("git ")?;
            let command = l[start..].trim_end_matches(['.', '`', '"', '\'', ' ']);
            (command.contains("push") && command.contains("v1.2.3")).then(|| command.to_string())
        })
        .unwrap_or_else(|| panic!("no git push command for v1.2.3 in: {said}"))
}

#[test]
fn a_release_without_a_named_repository_pushes_nothing_and_says_the_command_to_run() {
    for unset in [true, false] {
        let rig = Rig::new();
        let mut c = rig.release(VERSION);
        if !unset {
            c.env("OSC_BRIDGE_RELEASE_REMOTE", "");
        }
        let out = c.output().unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
        assert!(!listing(&rig.path("target/v1.2.3")).is_empty());
        assert!(rig.push_log().is_empty(), "{:?}", rig.push_log());
        assert!(rig.tags("origin.git").is_empty() && rig.tags("release.git").is_empty());
        let command = push_command(&out);
        assert!(command.contains("push"), "{command}");
    }
}

#[test]
fn a_failed_tag_push_exits_in_error_and_says_the_command_that_replays_it_without_depositing_again() {
    let rig = Rig::new();
    let built = rig.git(&["rev-parse", "HEAD"]);
    let remote = rig.path("release.git");
    let out = rig
        .release(VERSION)
        .env("OSC_BRIDGE_RELEASE_REMOTE", &remote)
        .env("FAKE_GIT_PUSH_FAIL", "1")
        .output()
        .unwrap();
    assert!(!out.status.success(), "a failed push is an error");
    assert!(!listing(&rig.path("target/v1.2.3")).is_empty(), "the deposit stays");
    assert!(rig.tags("release.git").is_empty());
    let command = push_command(&out);
    assert!(command.contains(remote.to_str().unwrap()), "{command}");
    assert!(!command.contains("release.sh"), "{command}");
    let mut replay = isolated(Command::new("bash"));
    let replayed = replay.arg("-c").arg(&command).current_dir(rig.path("repo")).output().unwrap();
    assert!(replayed.status.success(), "{command}: {}", stderr(&replayed));
    assert_eq!(rig.tags("release.git"), [("v1.2.3".to_string(), built)]);
}

#[test]
fn a_failed_build_pushes_no_tag() {
    for failing in [LINUX, WINDOWS] {
        let rig = Rig::new();
        let out = rig
            .release(VERSION)
            .env("OSC_BRIDGE_RELEASE_REMOTE", rig.path("release.git"))
            .env("FAKE_CARGO_FAIL", failing)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{failing}");
        assert!(rig.push_log().is_empty(), "{failing}: {:?}", rig.push_log());
        assert!(rig.tags("release.git").is_empty(), "{failing}");
    }
}

#[test]
fn a_failed_deposit_pushes_no_tag() {
    for how in ["send", "already deposited"] {
        let rig = Rig::new();
        let mut c = rig.release(VERSION);
        if how == "send" {
            c.env("OSC_BRIDGE_DEPOSIT_TARGET", "deposit@home.example:/downloads");
            rig.remote_env(&mut c, true, true);
        } else {
            std::fs::create_dir_all(rig.path("target/v1.2.3")).unwrap();
        }
        let out = c.env("OSC_BRIDGE_RELEASE_REMOTE", rig.path("release.git")).output().unwrap();
        assert!(!out.status.success(), "{how}");
        assert!(rig.push_log().is_empty(), "{how}: {:?}", rig.push_log());
        assert!(rig.tags("release.git").is_empty(), "{how}");
    }
}

/// The release is refused: nothing is built, deposited, sent or pushed.
fn assert_release_refused(rig: &Rig, mut release: Command, case: &str) {
    let out = release.env("OSC_BRIDGE_RELEASE_REMOTE", rig.path("release.git")).output().unwrap();
    rig.assert_nothing_happened(&out, case);
}

#[test]
fn a_release_without_the_folder_of_the_macos_programs_stops_before_any_build_or_deposit() {
    for case in ["unset", "empty", "no such folder", "empty folder"] {
        let rig = Rig::new();
        let mut release = rig.release(VERSION);
        match case {
            "unset" => release.env_remove("OSC_BRIDGE_MACOS_BINARIES"),
            "empty" => release.env("OSC_BRIDGE_MACOS_BINARIES", ""),
            "no such folder" => release.env("OSC_BRIDGE_MACOS_BINARIES", rig.path("nowhere")),
            _ => release.env("OSC_BRIDGE_MACOS_BINARIES", rig.path("bins")),
        };
        assert_release_refused(&rig, release, case);
    }
}

#[test]
fn a_macos_folder_lacking_a_file_stops_the_release_before_any_build_or_deposit() {
    for name in [MACOS[0], MACOS[1], "commit", "version", "SHA256SUMS"] {
        let rig = Rig::new();
        std::fs::remove_file(rig.path("macos").join(name)).unwrap();
        assert_release_refused(&rig, rig.release(VERSION), name);
    }
}

#[test]
fn a_macos_folder_of_another_commit_or_version_stops_the_release_before_any_build_or_deposit() {
    let other = "0123456789abcdef0123456789abcdef01234567\n";
    for (name, text) in [("commit", other), ("commit", ""), ("version", "1.2.2\n"), ("version", "1.2.30\n"), ("version", "")] {
        let rig = Rig::new();
        std::fs::write(rig.path("macos").join(name), text).unwrap();
        assert_release_refused(&rig, rig.release(VERSION), &format!("{name} = {text:?}"));
    }
    // The folder of the commit before this one.
    let rig = Rig::new();
    rig.git(&["commit", "-q", "--allow-empty", "-m", "a later commit"]);
    assert_release_refused(&rig, rig.release(VERSION), "folder of the previous commit");
}

#[test]
fn a_macos_sums_file_that_does_not_list_both_programs_stops_the_release_before_any_build_or_deposit() {
    for listed in [vec![MACOS[0]], vec![MACOS[1]], vec![]] {
        let rig = Rig::new();
        let folder = rig.path("macos");
        std::fs::write(folder.join("SHA256SUMS"), sums_of(&folder, &listed)).unwrap();
        assert_release_refused(&rig, rig.release(VERSION), &format!("{listed:?}"));
    }
}

#[test]
fn a_macos_program_that_has_not_the_listed_sum_stops_the_release_before_any_build_or_deposit() {
    for name in MACOS {
        for (case, content) in [("truncated", "mac pro"), ("of another run", "another run of the build\n"), ("emptied", "")] {
            let rig = Rig::new();
            std::fs::write(rig.path("macos").join(name), content).unwrap();
            assert_release_refused(&rig, rig.release(VERSION), &format!("{name} {case}"));
        }
    }
}
