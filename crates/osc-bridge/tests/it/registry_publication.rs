// @lit .gitlab-ci.yml server.json npm/package.json
//! The MCP registry entry is `org.synthub/osc-bridge`, proved by the domain synthub.org: the
//! manifest `server.json` and the npm package name it, declare the same GitLab repository and
//! version, and `.gitlab-ci.yml` publishes it on a version tag, after the npm publication.

use serde_json::Value;
use yaml_rust2::Yaml;

use crate::npm_publication::{assert_runs_on_version_tags_only, lines, pipeline, repo};

const NAME: &str = "org.synthub/osc-bridge";
const REPOSITORY: &str = "https://gitlab.com/Roomi-Fields/osc-bridge";

fn manifest(path: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(repo().join(path)).unwrap()).unwrap()
}

#[test]
fn the_registry_manifest_is_named_under_the_synthub_domain() {
    assert_eq!(manifest("server.json")["name"], NAME);
}

#[test]
fn the_npm_package_carries_the_registry_name_as_its_mcp_name() {
    assert_eq!(manifest("npm/package.json")["mcpName"], NAME);
}

#[test]
fn the_registry_manifest_declares_the_gitlab_repository_of_the_npm_package() {
    let server = manifest("server.json");
    assert_eq!(server["repository"]["source"], "gitlab");
    let url = server["repository"]["url"].as_str().expect("a repository address");
    assert_eq!(url.trim_end_matches(".git"), REPOSITORY);
    let npm = manifest("npm/package.json");
    let npm_url = npm["repository"]["url"].as_str().unwrap();
    assert_eq!(npm_url.trim_start_matches("git+").trim_end_matches(".git"), url.trim_end_matches(".git"));
}

#[test]
fn the_registry_manifest_gives_the_version_of_the_npm_package() {
    let server = manifest("server.json");
    let npm = manifest("npm/package.json");
    assert_eq!(server["version"], npm["version"]);
    let listed = server["packages"].as_array().unwrap();
    let package = listed.iter().find(|p| p["registryType"] == "npm").expect("the npm package");
    assert_eq!(package["identifier"], npm["name"]);
    assert_eq!(package["version"], npm["version"]);
}

/// The name and body of the one job whose script runs `script`.
fn job_running<'a>(pipeline: &'a Yaml, script: &str) -> (&'a str, &'a Yaml) {
    let jobs: Vec<(&str, &Yaml)> = pipeline
        .as_hash()
        .expect("a mapping of jobs")
        .iter()
        .filter(|(_, job)| job.as_hash().is_some() && lines(&job["script"]).iter().any(|l| l.contains(script)))
        .map(|(name, job)| (name.as_str().expect("a job name"), job))
        .collect();
    assert_eq!(jobs.len(), 1, "one job runs {script}");
    jobs[0]
}

#[test]
fn the_gitlab_flow_publishes_the_tag_to_the_registry_by_the_publication_script() {
    let pipeline = pipeline();
    let (name, job) = job_running(&pipeline, "scripts/publish-registry.sh");
    assert_eq!(name, "publish-registry");
    let script = lines(&job["script"]).join("\n");
    let call = regex::Regex::new(r#"scripts/publish-registry\.sh\s+"?\$\{?CI_COMMIT_(TAG|REF_NAME)\b"#).unwrap();
    assert!(call.is_match(&script), "the script is given the tag: {script}");
}

#[test]
fn the_gitlab_flow_publishes_to_the_registry_on_version_tags_only() {
    let pipeline = pipeline();
    let (_, job) = job_running(&pipeline, "scripts/publish-registry.sh");
    assert_runs_on_version_tags_only(&pipeline, job);
}

#[test]
fn the_gitlab_flow_publishes_to_the_registry_after_the_npm_publication() {
    let pipeline = pipeline();
    let (npm_name, npm) = job_running(&pipeline, "scripts/publish-npm.sh");
    let (_, registry) = job_running(&pipeline, "scripts/publish-registry.sh");
    let needs_npm = registry["needs"].as_vec().is_some_and(|needs| {
        needs.iter().any(|n| n.as_str().or_else(|| n["job"].as_str()) == Some(npm_name))
    });
    let stages: Vec<String> = lines(&pipeline["stages"]);
    let stage = |job: &Yaml| stages.iter().position(|s| Some(s.as_str()) == job["stage"].as_str());
    let later_stage = registry["needs"].is_badvalue() && matches!((stage(npm), stage(registry)), (Some(a), Some(b)) if b > a);
    assert!(needs_npm || later_stage, "nothing makes the registry wait for npm: {registry:?}");
}
