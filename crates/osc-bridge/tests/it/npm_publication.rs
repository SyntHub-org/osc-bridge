// @lit .gitlab-ci.yml npm/package.json
//! The npm package is published by the GitLab project that hosts the repository, as npm's trusted
//! publisher: the package declares that project, and `.gitlab-ci.yml` publishes on a version tag,
//! on GitLab.com's shared runners, with identity tokens and no stored npm token.

use std::path::{Path, PathBuf};

use regex::Regex;
use yaml_rust2::{Yaml, YamlLoader};

pub(crate) fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn the_npm_package_declares_the_gitlab_project_that_publishes_it_with_its_case() {
    let text = std::fs::read_to_string(repo().join("npm/package.json")).unwrap();
    let package: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(package["repository"]["url"], "git+https://gitlab.com/Roomi-Fields/osc-bridge.git");
}

pub(crate) fn pipeline() -> Yaml {
    let text = std::fs::read_to_string(repo().join(".gitlab-ci.yml")).expect(".gitlab-ci.yml exists");
    let mut documents = YamlLoader::load_from_str(&text).expect(".gitlab-ci.yml is YAML");
    documents.pop().expect("a pipeline")
}

/// The lines of a script entry: a string, or a list of strings.
pub(crate) fn lines(value: &Yaml) -> Vec<String> {
    match value {
        Yaml::String(s) => vec![s.clone()],
        Yaml::Array(v) => v.iter().flat_map(lines).collect(),
        _ => vec![],
    }
}

/// Every string of the pipeline, keys included.
fn strings(value: &Yaml) -> Vec<String> {
    match value {
        Yaml::Hash(h) => h.iter().flat_map(|(k, v)| strings(k).into_iter().chain(strings(v))).collect(),
        Yaml::Array(v) => v.iter().flat_map(strings).collect(),
        other => lines(other),
    }
}

/// The one job that runs `scripts/publish-npm.sh`.
fn publishing_job(pipeline: &Yaml) -> &Yaml {
    let jobs: Vec<&Yaml> = pipeline
        .as_hash()
        .expect("a mapping of jobs")
        .values()
        .filter(|job| job.as_hash().is_some() && lines(&job["script"]).iter().any(|l| l.contains("scripts/publish-npm.sh")))
        .collect();
    assert_eq!(jobs.len(), 1, "one job publishes by scripts/publish-npm.sh");
    jobs[0]
}

/// A key of the publishing job, or the pipeline's default for it.
fn setting<'a>(pipeline: &'a Yaml, key: &str) -> &'a Yaml {
    let job = &publishing_job(pipeline)[key];
    if !job.is_badvalue() {
        return job;
    }
    let default = &pipeline["default"];
    if default.as_hash().is_some() && !default[key].is_badvalue() {
        return &default[key];
    }
    &pipeline[key]
}

#[test]
fn the_gitlab_flow_publishes_the_tagged_version_by_the_publication_script() {
    let pipeline = pipeline();
    let script = lines(&publishing_job(&pipeline)["script"]).join("\n");
    let call = Regex::new(r#"scripts/publish-npm\.sh\s+"?\$\{?CI_COMMIT_(TAG|REF_NAME)\b"#).unwrap();
    assert!(call.is_match(&script), "the script is given the tag: {script}");
}

#[test]
fn the_gitlab_flow_runs_on_version_tags_only_however_the_pipeline_was_started() {
    let pipeline = pipeline();
    assert_runs_on_version_tags_only(&pipeline, publishing_job(&pipeline));
}

/// Every rule that lets `job` run asks for a version tag, and none asks for a person.
pub(crate) fn assert_runs_on_version_tags_only(pipeline: &Yaml, job: &Yaml) {
    let rules = if job["rules"].is_badvalue() { &pipeline["workflow"]["rules"] } else { &job["rules"] };
    let rules = rules.as_vec().expect("rules say when the publication runs");
    let admitting: Vec<&Yaml> = rules.iter().filter(|r| r["when"].as_str() != Some("never")).collect();
    assert!(!admitting.is_empty(), "{rules:?}");
    let on_tag = Regex::new(r"\$CI_COMMIT_TAG\s*=~\s*/(.+)/").unwrap();
    for rule in admitting {
        assert_ne!(rule["when"].as_str(), Some("manual"), "a deposited version publishes by itself");
        let condition = rule["if"].as_str().unwrap_or_else(|| panic!("a rule without condition: {rule:?}"));
        assert!(!condition.contains("||"), "{condition}");
        assert!(!condition.contains("CI_PIPELINE_SOURCE"), "a replayed pipeline publishes too: {condition}");
        let pattern = on_tag.captures(condition).unwrap_or_else(|| panic!("not a version tag condition: {condition}"));
        let tag = Regex::new(&pattern[1]).unwrap();
        for version in ["v0.27.0", "v1.2.3", "v10.20.30"] {
            assert!(tag.is_match(version), "{version} is refused by {condition}");
        }
        for other in ["0.27.0", "nightly", "vnext", "dev-v1.0.0"] {
            assert!(!tag.is_match(other), "{other} is admitted by {condition}");
        }
    }
}

#[test]
fn the_gitlab_flow_asks_for_the_identity_tokens_of_npm_and_sigstore() {
    let pipeline = pipeline();
    let tokens = setting(&pipeline, "id_tokens");
    assert!(tokens.as_hash().is_some(), "id_tokens");
    for (name, audience) in [("NPM_ID_TOKEN", "npm:registry.npmjs.org"), ("SIGSTORE_ID_TOKEN", "sigstore")] {
        assert!(tokens[name].as_hash().is_some(), "{name}");
        let aud = lines(&tokens[name]["aud"]);
        assert_eq!(aud, [audience], "{name}");
    }
}

#[test]
fn the_gitlab_flow_reads_no_stored_npm_token() {
    let written = strings(&pipeline()).join("\n");
    for stored in ["NPM_TOKEN", "NODE_AUTH_TOKEN", "_authToken"] {
        assert!(!written.contains(stored), "{stored} in .gitlab-ci.yml");
    }
}

#[test]
fn the_gitlab_flow_runs_on_the_shared_runners_of_gitlab_com() {
    let pipeline = pipeline();
    let tags = lines(setting(&pipeline, "tags"));
    assert!(tags.iter().all(|t| t.starts_with("saas-")), "tags select a private runner: {tags:?}");
}

#[test]
fn the_gitlab_flow_publishes_with_an_npm_that_knows_trusted_publishing() {
    let pipeline = pipeline();
    let image = setting(&pipeline, "image");
    let image = image
        .as_str()
        .or_else(|| image.as_hash().and_then(|_| image["name"].as_str()))
        .expect("an image name");
    let node = Regex::new(r"(^|/)node:(\d+)(\.(\d+))?").unwrap().captures(image).unwrap_or_else(|| panic!("a node image: {image}"));
    let major: u32 = node[2].parse().unwrap();
    let minor: Option<u32> = node.get(4).map(|m| m.as_str().parse().unwrap());
    // Node 24.5 is the first to ship npm 11.5.1.
    let shipped = major > 24 || (major == 24 && minor.is_none_or(|m| m >= 5));
    let mut script = lines(setting(&pipeline, "before_script"));
    script.extend(lines(&publishing_job(&pipeline)["script"]));
    let upgrade = Regex::new(
        r#"npm (install|i) (-g|--global) ['"]?npm@['"]?\^?(latest|1[2-9]|11(\.x|\.5\.[1-9]|\.([6-9]|[1-9]\d)|['"\s]|$))"#,
    )
    .unwrap();
    assert!(shipped || script.iter().any(|l| upgrade.is_match(l)), "npm below 11.5.1 in {image}: {script:?}");
}
