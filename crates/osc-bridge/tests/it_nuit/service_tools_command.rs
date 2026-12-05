//! The command that refreshes the embedded copy:
//! `cargo run -p osc-bridge --example refresh_service_tools [-- <checkout>]`, run at the root of
//! the repository. The example is built here and run in a made-up root, so the paths it takes from
//! the directory it is run in never touch this repository.

use crate::common::service_tools::{checkout, reference_saying, repository, COPY, KEPT};
use crate::common::temp;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const EXAMPLE: &str = "refresh_service_tools";

fn built() -> PathBuf {
    let run = Command::new(env!("CARGO"))
        .args(["build", "--offline", "--message-format=json", "-p", "osc-bridge", "--example", EXAMPLE])
        .current_dir(repository())
        .output()
        .unwrap();
    assert!(run.status.success(), "the example {EXAMPLE} does not build:\n{}", String::from_utf8_lossy(&run.stderr));
    String::from_utf8_lossy(&run.stdout).lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|m| m["target"]["name"] == EXAMPLE && m["executable"].is_string())
        .map(|m| PathBuf::from(m["executable"].as_str().unwrap()))
        .expect("cargo names no executable for the example")
}

#[test]
fn the_command_refreshes_the_copy_from_the_neighbouring_or_the_given_checkout_and_fails_without_a_source() {
    let example = built();
    let world = temp("refresh-service-tools");
    let root = world.path().join("engine");
    let copy = root.join(COPY);
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    std::fs::write(&copy, KEPT).unwrap();
    let run = |given: Option<&Path>| -> Output { Command::new(&example).args(given).current_dir(&root).output().unwrap() };
    let said = |o: &Output| String::from_utf8_lossy(&o.stderr).into_owned();

    let missing = run(None);
    assert!(!missing.status.success(), "no neighbouring checkout: the command succeeds");
    assert!(said(&missing).contains("mcp-tools.json"), "{}", said(&missing));
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), KEPT);

    let neighbour = reference_saying("From the neighbouring folder.");
    checkout(world.path(), "synthub-server", &neighbour);
    let done = run(None);
    assert!(done.status.success(), "{}", said(&done));
    assert_eq!(std::fs::read(&copy).unwrap(), neighbour.as_bytes());

    let given = reference_saying("From the checkout given.");
    let done = run(Some(&checkout(world.path(), "elsewhere", &given)));
    assert!(done.status.success(), "{}", said(&done));
    assert_eq!(std::fs::read(&copy).unwrap(), given.as_bytes());
}
