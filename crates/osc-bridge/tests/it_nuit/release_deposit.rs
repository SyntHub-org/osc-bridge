// The deposit script runs as a process against local folders (target read from `OSC_BRIDGE_DEPOSIT_TARGET`).
//! Behaviour of `.github/workflows/deposit-release.sh`: the version folder, the sums file, the refusals.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::common;

use sha2::{Digest, Sha256};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn script() -> PathBuf {
    repo().join(".github/workflows/deposit-release.sh")
}

/// The file names the npm installer downloads (npm/scripts/postinstall.js, `ASSETS`).
const ASSETS: [&str; 4] = [
    "osc-bridge-linux-x86_64",
    "osc-bridge-windows-x86_64.exe",
    "osc-bridge-macos-arm64",
    "osc-bridge-macos-x86_64",
];

/// A folder holding the four binaries, each with its own content.
fn binaries(dir: &Path, skip: Option<&str>) {
    std::fs::create_dir_all(dir).unwrap();
    for (i, a) in ASSETS.iter().enumerate() {
        if Some(*a) != skip {
            std::fs::write(dir.join(a), format!("binary {i} of {a}\n").repeat(i + 1)).unwrap();
        }
    }
}

/// Runs `deposit-release.sh <version> <binaries folder>`; the target is read from the environment.
fn deposit(version: &str, bins: &Path, target: Option<&Path>) -> Output {
    let mut c = Command::new("bash");
    c.arg(script()).arg(version).arg(bins).env_remove("OSC_BRIDGE_DEPOSIT_TARGET");
    if let Some(t) = target {
        c.env("OSC_BRIDGE_DEPOSIT_TARGET", t);
    }
    c.output().unwrap()
}

fn sha256(path: &Path) -> String {
    let h = Sha256::digest(std::fs::read(path).unwrap());
    h.iter().map(|b| format!("{b:02x}")).collect()
}

/// The line shape npm/scripts/postinstall.js accepts: 64 hex digits, a space, a space or star, the name.
fn installer_accepts(line: &str) -> Option<(String, String)> {
    let (sum, rest) = line.split_at_checked(64)?;
    if !sum.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let name = rest.strip_prefix("  ").or_else(|| rest.strip_prefix(" *"))?;
    (!name.is_empty()).then(|| (sum.to_lowercase(), name.to_string()))
}

fn listing(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|r| r.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

#[test]
fn deposit_creates_the_version_folder_with_the_four_binaries_unchanged() {
    let work = common::temp("deposit");
    let (bins, target) = (work.path().join("bins"), work.path().join("target"));
    std::fs::create_dir_all(&target).unwrap();
    binaries(&bins, None);
    let out = deposit("1.2.3", &bins, Some(&target));
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let dir = target.join("v1.2.3");
    for a in ASSETS {
        assert_eq!(std::fs::read(dir.join(a)).unwrap(), std::fs::read(bins.join(a)).unwrap(), "{a}");
    }
    let mut want: Vec<String> = ASSETS.iter().map(|a| a.to_string()).collect();
    want.push("SHA256SUMS".into());
    want.sort();
    assert_eq!(listing(&dir), want);
}

#[test]
fn deposited_sums_file_has_one_installer_accepted_line_per_binary_with_the_right_sum() {
    let work = common::temp("deposit-sums");
    let (bins, target) = (work.path().join("bins"), work.path().join("target"));
    std::fs::create_dir_all(&target).unwrap();
    binaries(&bins, None);
    assert!(deposit("0.9.10", &bins, Some(&target)).status.success());
    let dir = target.join("v0.9.10");
    let text = std::fs::read_to_string(dir.join("SHA256SUMS")).unwrap();
    let mut seen = Vec::new();
    for line in text.lines().filter(|l| !l.is_empty()) {
        let (sum, name) = installer_accepts(line).unwrap_or_else(|| panic!("line refused: {line:?}"));
        assert_eq!(sum, sha256(&dir.join(&name)), "{name}");
        seen.push(name);
    }
    seen.sort();
    let mut want: Vec<String> = ASSETS.iter().map(|a| a.to_string()).collect();
    want.sort();
    assert_eq!(seen, want);
}

#[test]
fn deposit_of_another_version_adds_its_own_folder_and_leaves_the_first() {
    let work = common::temp("deposit-two");
    let (bins, target) = (work.path().join("bins"), work.path().join("target"));
    std::fs::create_dir_all(&target).unwrap();
    binaries(&bins, None);
    assert!(deposit("1.0.0", &bins, Some(&target)).status.success());
    assert!(deposit("1.0.1", &bins, Some(&target)).status.success());
    assert_eq!(listing(&target), ["v1.0.0", "v1.0.1"]);
    assert_eq!(listing(&target.join("v1.0.0")).len(), ASSETS.len() + 1);
}

#[test]
fn deposit_without_a_target_fails_and_deposits_nothing() {
    let work = common::temp("deposit-no-target");
    let bins = work.path().join("bins");
    binaries(&bins, None);
    let out = deposit("1.2.3", &bins, None);
    assert!(!out.status.success());
    assert!(!String::from_utf8_lossy(&out.stderr).is_empty());
    assert_eq!(listing(work.path()), ["bins"]);
}

#[test]
fn deposit_missing_any_one_binary_fails_and_deposits_nothing() {
    for missing in ASSETS {
        let work = common::temp("deposit-missing");
        let (bins, target) = (work.path().join("bins"), work.path().join("target"));
        std::fs::create_dir_all(&target).unwrap();
        binaries(&bins, Some(missing));
        let out = deposit("1.2.3", &bins, Some(&target));
        assert!(!out.status.success(), "{missing} missing");
        assert!(listing(&target).is_empty(), "{missing} missing: {:?}", listing(&target));
    }
}
