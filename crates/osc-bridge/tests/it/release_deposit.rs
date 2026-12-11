// @lit-source: the rule that no release step goes through a GitHub release reads the deposit script and the release flow by definition.
//! No step of the release's build and deposit flow (the deposit script, the release workflow) goes
//! through a GitHub release.

use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn script() -> PathBuf {
    repo().join(".github/workflows/deposit-release.sh")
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
fn deposit_script_and_release_build_flow_go_through_no_github_release() {
    let script = std::fs::read_to_string(script()).unwrap();
    assert!(github_release_step(&script).is_empty(), "{:?}", github_release_step(&script));
    let flow = std::fs::read_to_string(repo().join(".github/workflows/release.yml")).unwrap();
    // The MCP registry download is a tool fetched from another repository, not an osc-bridge release.
    let own: Vec<String> = github_release_step(&flow)
        .into_iter()
        .filter(|l| !l.contains("modelcontextprotocol/registry"))
        .collect();
    assert!(own.is_empty(), "{own:?}");
}

#[test]
fn the_release_step_rule_flags_release_uploads_and_keeps_other_lines() {
    assert!(!github_release_step("uses: softprops/action-gh-release@abc").is_empty());
    assert!(!github_release_step("gh release create v1 a b").is_empty());
    assert!(!github_release_step("curl https://github.com/roomi-fields/osc-bridge/releases/download/v1/a").is_empty());
    assert!(github_release_step("# gh release is not used").is_empty());
    assert!(github_release_step("rsync -rt dir/ host:/downloads/").is_empty());
}
