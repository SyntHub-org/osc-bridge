// @lit-source: the rule that no release step goes through a GitHub release reads the deposit and release scripts by definition.
//! No step of the release (the build script, the deposit script) goes through a GitHub release, and
//! the GitHub release flow no longer exists.

use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// True when a line goes through a GitHub release (the release page or API, the release action, the `gh release` command).
fn github_release_step(text: &str) -> Vec<String> {
    let banned = [
        "github.com/roomi-fields/osc-bridge/releases",
        "action-gh-release",
        "gh release",
        "gh api repos",
        "/releases/",
    ];
    text.lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .filter(|l| banned.iter().any(|b| l.contains(b)))
        .map(|l| l.trim().to_string())
        .collect()
}

#[test]
fn deposit_and_release_scripts_go_through_no_github_release() {
    for rel in [".github/workflows/deposit-release.sh", "scripts/release.sh"] {
        let text = std::fs::read_to_string(repo().join(rel)).unwrap();
        assert!(github_release_step(&text).is_empty(), "{rel}: {:?}", github_release_step(&text));
    }
}

#[test]
fn the_github_release_flow_is_gone_from_the_repository_and_from_the_flow_list() {
    assert!(!repo().join(".github/workflows/release.yml").exists());
    let pkg: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(repo().join("package.json")).unwrap()).unwrap();
    let flux = pkg["grillhouse"]["flux"].as_object().unwrap();
    assert!(flux.keys().all(|k| !k.contains("release.yml")), "{:?}", flux.keys().collect::<Vec<_>>());
}

#[test]
fn no_release_script_nor_installer_names_a_macos_binary() {
    for rel in [".github/workflows/deposit-release.sh", "scripts/release.sh", "npm/scripts/postinstall.js"] {
        let text = std::fs::read_to_string(repo().join(rel)).unwrap().to_lowercase();
        for banned in ["osc-bridge-macos", "apple-darwin", "darwin-arm64", "darwin-x64"] {
            assert!(!text.contains(banned), "{rel} names {banned}");
        }
    }
}

#[test]
fn the_release_step_rule_flags_release_uploads_and_keeps_other_lines() {
    assert!(!github_release_step("uses: softprops/action-gh-release@abc").is_empty());
    assert!(!github_release_step("gh release create v1 a b").is_empty());
    assert!(!github_release_step("curl https://github.com/roomi-fields/osc-bridge/releases/download/v1/a").is_empty());
    assert!(github_release_step("# gh release is not used").is_empty());
    assert!(github_release_step("rsync -rt dir/ host:/downloads/").is_empty());
}

#[test]
fn the_platforms_flow_on_github_is_gone_from_the_repository_and_from_the_flow_list() {
    assert!(!repo().join(".github/workflows/platforms.yml").exists());
    let pkg: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(repo().join("package.json")).unwrap()).unwrap();
    let flux = pkg["grillhouse"]["flux"].as_object().unwrap();
    assert!(flux.keys().all(|k| !k.contains("platforms.yml")), "{:?}", flux.keys().collect::<Vec<_>>());
}
