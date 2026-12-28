// @lit-source: the rule reads the installer, the launcher and the two READMEs by definition.
// @lit README.md npm/README.md npm/bin/osc-bridge.js npm/scripts/postinstall.js
//! No download or install link of osc-bridge points to the GitHub releases of the repository.

use std::path::{Path, PathBuf};

fn npm_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../npm")
}

/// True when a line points at the repository's releases, release downloads or release badge.
fn github_release_link(text: &str) -> Vec<String> {
    let banned = [
        "github.com/roomi-fields/osc-bridge/releases",
        "img.shields.io/github/v/release/roomi-fields/osc-bridge",
    ];
    text.lines()
        .filter(|l| banned.iter().any(|b| l.contains(b)))
        .map(|l| l.trim().to_string())
        .collect()
}

#[test]
fn installer_launcher_and_readmes_carry_no_github_release_link() {
    for rel in ["scripts/postinstall.js", "bin/osc-bridge.js", "README.md"] {
        let text = std::fs::read_to_string(npm_dir().join(rel)).unwrap();
        assert!(
            github_release_link(&text).is_empty(),
            "{rel}: {:?}",
            github_release_link(&text)
        );
    }
    let root = std::fs::read_to_string(npm_dir().join("../README.md")).unwrap();
    assert!(
        github_release_link(&root).is_empty(),
        "README.md: {:?}",
        github_release_link(&root)
    );
}

#[test]
fn the_release_link_rule_flags_release_paths_and_the_badge_and_keeps_other_repositories() {
    assert!(
        !github_release_link("[x](https://github.com/roomi-fields/osc-bridge/releases)").is_empty()
    );
    assert!(!github_release_link(
        "https://github.com/roomi-fields/osc-bridge/releases/download/v1/a"
    )
    .is_empty());
    assert!(!github_release_link(
        "![](https://img.shields.io/github/v/release/roomi-fields/osc-bridge)"
    )
    .is_empty());
    assert!(
        github_release_link("https://github.com/roomi-fields/open-synth-descriptors").is_empty()
    );
    assert!(github_release_link("https://github.com/roomi-fields/osc-bridge/issues").is_empty());
}
