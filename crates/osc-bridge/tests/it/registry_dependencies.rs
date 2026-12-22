// @lit Cargo.lock deny.toml
//! The `osd` reader and `osd-formats` come from crates.io, one version of each, and no
//! dependency is taken from a git repository.

const LOCK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock");
const DENY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../deny.toml");
const REGISTRY: &str = "registry+https://github.com/rust-lang/crates.io-index";

fn parsed(path: &str) -> toml::Table {
    std::fs::read_to_string(path).unwrap().parse().unwrap()
}

#[test]
fn the_build_holds_one_osd_and_one_osd_formats_at_0_8_0_from_the_registry() {
    let lock = parsed(LOCK);
    for name in ["osd", "osd-formats"] {
        let found: Vec<(Option<&str>, Option<&str>)> = lock["package"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["name"].as_str() == Some(name))
            .map(|p| {
                (
                    p["version"].as_str(),
                    p.get("source").and_then(|s| s.as_str()),
                )
            })
            .collect();
        assert_eq!(found, [(Some("0.8.0"), Some(REGISTRY))], "{name}");
    }
}

#[test]
fn the_dependency_policy_allows_no_git_source() {
    let deny = parsed(DENY);
    let allowed = deny["sources"]
        .get("allow-git")
        .and_then(|a| a.as_array())
        .map_or(0, Vec::len);
    assert_eq!(allowed, 0, "allow-git");
}
