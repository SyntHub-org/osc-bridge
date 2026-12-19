//! The command that refreshes the embedded copy:
//! `cargo run -p osc-bridge --example refresh_service_tools [-- <address>]`, run at the root of
//! the repository. The example is built here and run in a made-up root, so the paths it takes from
//! the directory it is run in never touch this repository. The service is a local stand-in.

use crate::common::service_tools::{copy_tools, list_reply, nowhere, repository, written, FakeService, COPY, KEPT};
use crate::common::temp;
use serde_json::Value;
use std::path::PathBuf;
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
fn the_command_refreshes_the_copy_from_the_address_given_and_fails_when_the_service_is_out_of_reach() {
    let example = built();
    let world = temp("refresh-service-tools");
    let root = world.path().join("engine");
    let copy = root.join(COPY);
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    std::fs::write(&copy, KEPT).unwrap();
    let run = |address: &str| -> Output { Command::new(&example).arg(address).current_dir(&root).output().unwrap() };
    let said = |o: &Output| String::from_utf8_lossy(&o.stderr).into_owned();

    let gone = nowhere();
    let missing = run(&gone);
    assert!(!missing.status.success(), "no service: the command succeeds");
    assert!(said(&missing).contains(&gone), "{}", said(&missing));
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), KEPT);

    let tools = copy_tools();
    let service = FakeService::start(vec![(200, list_reply(&tools[..4], Some("next"))), (200, list_reply(&tools[4..], None))]);
    let done = run(&service.base);
    assert!(done.status.success(), "{}", said(&done));
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), written(&tools));
}
